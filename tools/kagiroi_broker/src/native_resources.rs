//! Resources observed while the child is still behind the exec gate.
//! The launch signature protects these identities; it does not authorize a
//! path outside the exact Active owner or turn partial output into a result.
use crate::{cargo_tool, protected_data as data};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const CONTRACT: &str = "NativeExecutionResourcesV4";
const PRODUCER_CONTRACT: &str = "NativeExecutionResourcesV5";
const ADMISSION_CONTRACT: &str = "NativeExecutionResourcesV6";
const MAX_CAPSULE_BYTES: usize = 256 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObjectIdentity {
    pub device: u64,
    pub inode: u64,
    pub uid: u32,
    pub mode: u32,
}
impl ObjectIdentity {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            uid: metadata.uid(),
            mode: metadata.mode() & 0o7777,
        }
    }
    fn valid(&self, mode: u32) -> bool {
        self.inode > 0 && self.uid == unsafe { libc::geteuid() } && self.mode == mode
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectoryBinding {
    pub path: PathBuf,
    pub identity: ObjectIdentity,
    pub created_unix_ns: u64,
}
impl DirectoryBinding {
    pub(crate) fn observe(path: &Path, private: bool) -> io::Result<Self> {
        if !canonical_shape(path) {
            return Err(data::invalid("native_resource_directory_path_invalid"));
        }
        let directory = if private {
            data::Directory::private(path)?
        } else {
            data::Directory::protected(path)?
        };
        let metadata = fs::symlink_metadata(path)?;
        let created_at = metadata.created()?;
        let created = created_at
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| data::invalid("native_resource_directory_creation_time_invalid"))?;
        let value = Self {
            path: path.into(),
            identity: ObjectIdentity::of(&metadata),
            created_unix_ns: u64::try_from(created.as_nanos()).map_err(|_| {
                data::invalid("native_resource_directory_creation_time_out_of_range")
            })?,
        };
        let after = fs::symlink_metadata(path)?;
        if !after.is_dir()
            || after.file_type().is_symlink()
            || ObjectIdentity::of(&after) != value.identity
            || after.created()? != created_at
            || !directory.unchanged()
        {
            return Err(data::invalid("native_resource_directory_changed"));
        }
        Ok(value)
    }
    pub(crate) fn unchanged(&self, private: bool) -> bool {
        Self::observe(&self.path, private).is_ok_and(|other| other == *self)
    }
    pub(crate) fn valid(&self, private: bool) -> bool {
        canonical_shape(&self.path)
            && self.identity.inode > 0
            && self.created_unix_ns > 0
            && self.identity.uid == unsafe { libc::geteuid() }
            && self.identity.mode <= 0o7777
            && self.identity.mode & 0o022 == 0
            && (!private || self.identity.mode == 0o700)
    }
    /// Every field of this signed binding that `observed` does not carry
    /// under `devices`, for a rejection record. Diagnostic only: equality is
    /// decided by `devices.directory(self) == observed`.
    pub(crate) fn differences(&self, observed: &Self, devices: DeviceRule) -> Vec<Value> {
        let mut out = Vec::new();
        difference(
            &mut out,
            "path".into(),
            json!(self.path),
            json!(observed.path),
        );
        self.identity
            .differences_into(&observed.identity, devices, "", &mut out);
        difference(
            &mut out,
            "created_unix_ns".into(),
            json!(self.created_unix_ns),
            json!(observed.created_unix_ns),
        );
        out
    }
}

impl ObjectIdentity {
    pub(crate) fn differences_into(
        &self,
        observed: &Self,
        devices: DeviceRule,
        prefix: &str,
        out: &mut Vec<Value>,
    ) {
        let required = devices.device(self.device);
        if required != observed.device {
            out.push(
                json!({"field":format!("{prefix}device"),"signed":self.device,
                "observed":observed.device,"required":required}),
            );
        }
        for (name, signed, seen) in [
            ("inode", self.inode, observed.inode),
            ("uid", u64::from(self.uid), u64::from(observed.uid)),
            ("mode", u64::from(self.mode), u64::from(observed.mode)),
        ] {
            difference(out, format!("{prefix}{name}"), json!(signed), json!(seen));
        }
    }
}

pub(crate) fn difference(out: &mut Vec<Value>, field: String, signed: Value, observed: Value) {
    if signed != observed {
        out.push(json!({"field":field,"signed":signed,"observed":observed}));
    }
}

/// Which device number a signed identity must have when it is checked now.
/// `st_dev` is assigned at mount time: after the host restarts, the same APFS
/// volume can report another number. Only a bundle that an earlier flight
/// published (reached through a pointer or a history sample) is checked with
/// `Workspace`; the live owner, the flight being closed now and a stopped
/// owner that recovery finishes keep `Signed`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DeviceRule {
    /// The signed device number itself.
    Signed,
    /// The device that the workspace root is on now. Path, inode, uid, mode
    /// and birth time stay exactly the signed values, so the object must be
    /// the same directory entry on the workspace's own volume.
    Workspace(u64),
}
impl DeviceRule {
    /// The rule for a recorded bundle of `workspace`: the device of the
    /// canonical workspace root directory as observed now.
    pub(crate) fn recorded(workspace: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(workspace)?;
        if !canonical_shape(workspace)
            || !metadata.is_dir()
            || metadata.file_type().is_symlink()
            || fs::canonicalize(workspace)? != workspace
        {
            return Err(data::invalid("native_resource_workspace_device_invalid"));
        }
        Ok(Self::Workspace(metadata.dev()))
    }
    pub(crate) fn device(self, signed: u64) -> u64 {
        match self {
            Self::Signed => signed,
            Self::Workspace(device) => device,
        }
    }
    /// The identity an object signed as `signed` must have now.
    pub(crate) fn identity(self, signed: &ObjectIdentity) -> ObjectIdentity {
        ObjectIdentity {
            device: self.device(signed.device),
            ..signed.clone()
        }
    }
    /// The binding a directory signed as `signed` must have now.
    pub(crate) fn directory(self, signed: &DirectoryBinding) -> DirectoryBinding {
        DirectoryBinding {
            identity: self.identity(&signed.identity),
            ..signed.clone()
        }
    }
    /// The directory signed as `signed` is still at its path with every field
    /// this rule requires; otherwise a mismatch naming the differing fields.
    pub(crate) fn require_directory(
        self,
        signed: &DirectoryBinding,
        private: bool,
        reason: &'static str,
    ) -> io::Result<()> {
        match DirectoryBinding::observe(&signed.path, private) {
            Ok(observed) if observed == self.directory(signed) => Ok(()),
            Ok(observed) => Err(IdentityMismatch::error(
                reason,
                &signed.path,
                self,
                signed.differences(&observed, self),
            )),
            Err(error) => Err(IdentityMismatch::unobserved(
                reason,
                &signed.path,
                self,
                &error,
            )),
        }
    }
    pub(crate) fn value(self) -> Value {
        match self {
            Self::Signed => json!({"kind":"signed"}),
            Self::Workspace(device) => json!({"kind":"workspace_device","device":device}),
        }
    }
}

const MAX_DIFFERENCES: usize = 32;

/// A signed identity that the current observation does not match. Its message
/// is the reason code alone, so every existing reason stays the same; the
/// detail is diagnostic data for a rejection record and authorizes nothing.
#[derive(Debug)]
pub(crate) struct IdentityMismatch {
    reason: &'static str,
    detail: Value,
}
impl std::fmt::Display for IdentityMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason)
    }
}
impl std::error::Error for IdentityMismatch {}
impl IdentityMismatch {
    pub(crate) fn error(
        reason: &'static str,
        subject: &Path,
        devices: DeviceRule,
        mut differences: Vec<Value>,
    ) -> io::Error {
        let count = differences.len();
        differences.truncate(MAX_DIFFERENCES);
        Self::new(
            reason,
            json!({"subject":subject,"device_rule":devices.value(),"differences":differences,
                "difference_count":count,"observation_error":null}),
        )
    }
    pub(crate) fn unobserved(
        reason: &'static str,
        subject: &Path,
        devices: DeviceRule,
        error: &io::Error,
    ) -> io::Error {
        Self::new(
            reason,
            json!({"subject":subject,"device_rule":devices.value(),"differences":[],
                "difference_count":0,"observation_error":error.to_string()}),
        )
    }
    fn new(reason: &'static str, detail: Value) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, Self { reason, detail })
    }
    /// The detail of a mismatch error, if `error` is one.
    pub(crate) fn detail(error: &io::Error) -> Option<&Value> {
        error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<Self>())
            .map(|mismatch| &mismatch.detail)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CargoCapsule {
    pub directory: DirectoryBinding,
    pub path: PathBuf,
    pub identity: ObjectIdentity,
    pub byte_len: u64,
    pub digest: String,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
}
impl CargoCapsule {
    /// The bytes were already hashed by Capsule::prepare. Keep the complete
    /// observed metadata, including ctime, and avoid another large hash while
    /// the child is behind its five-second exec gate.
    pub(crate) fn from_prepared(owner: &Path, entry: &Value, digest: &str) -> io::Result<Self> {
        let directory = DirectoryBinding::observe(&owner.join("native-cargo-capsule"), true)?;
        let path = directory.path.join("cargo");
        let get = |name: &str| {
            entry[name]
                .as_u64()
                .ok_or_else(|| data::invalid("native_resource_prepared_entry_invalid"))
        };
        let value = Self {
            directory,
            path,
            identity: ObjectIdentity {
                device: get("device")?,
                inode: get("inode")?,
                uid: u32::try_from(get("uid")?)
                    .map_err(|_| data::invalid("native_resource_uid_invalid"))?,
                mode: u32::try_from(get("mode")?)
                    .map_err(|_| data::invalid("native_resource_mode_invalid"))?,
            },
            byte_len: get("size")?,
            digest: digest.into(),
            mtime_ns: entry["mtime_ns"]
                .as_i64()
                .ok_or_else(|| data::invalid("native_resource_mtime_invalid"))?,
            ctime_ns: entry["ctime_ns"]
                .as_i64()
                .ok_or_else(|| data::invalid("native_resource_ctime_invalid"))?,
        };
        if value.entry() != *entry || !value.valid(owner) {
            return Err(data::invalid("native_resource_prepared_binding_invalid"));
        }
        value.verify_before_exec()?;
        Ok(value)
    }
    fn entry(&self) -> Value {
        serde_json::json!({"device":self.identity.device,"inode":self.identity.inode,
            "uid":self.identity.uid,"mode":self.identity.mode,"size":self.byte_len,
            "mtime_ns":self.mtime_ns,"ctime_ns":self.ctime_ns})
    }
    pub(crate) fn verify_before_exec(&self) -> io::Result<()> {
        let directory = DirectoryBinding::observe(&self.directory.path, true)?;
        let before = fs::symlink_metadata(&self.path)?;
        if directory != self.directory
            || !before.is_file()
            || before.file_type().is_symlink()
            || before.nlink() != 1
            || cargo_tool::entry_identity(&self.path)? != self.entry()
        {
            return Err(data::invalid("native_resource_capsule_changed"));
        }
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&self.path)?;
        let before = data::Identity::from(&before);
        let names = fs::read_dir(&directory.path)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        if names != [std::ffi::OsString::from("cargo")]
            || data::Identity::from(&opened.metadata()?) != before
            || !before.unchanged(&self.path)
            || !directory.unchanged(true)
        {
            return Err(data::invalid("native_resource_capsule_not_exclusive"));
        }
        Ok(())
    }
    fn valid(&self, owner: &Path) -> bool {
        self.directory.path == owner.join("native-cargo-capsule")
            && self.directory.valid(true)
            && self.path == self.directory.path.join("cargo")
            && self.identity.valid(0o500)
            && self.byte_len > 0
            && self.byte_len <= MAX_CAPSULE_BYTES as u64
            && self.digest.strip_prefix("sha256:").is_some_and(data::hex64)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreparedFile {
    pub directory: DirectoryBinding,
    pub path: PathBuf,
    pub identity: ObjectIdentity,
    pub created_unix_ns: u64,
}
impl PreparedFile {
    pub(crate) fn observe(path: &Path, descriptor: &File) -> io::Result<Self> {
        Self::observe_file(path, descriptor, true, &[1])
    }
    /// A durable control record uses the same inode/birth/namespace binding
    /// as an empty reservation, but its bytes are already present.
    pub(crate) fn observe_existing(path: &Path, descriptor: &File) -> io::Result<Self> {
        Self::observe_file(path, descriptor, false, &[1])
    }
    fn observe_file(
        path: &Path,
        descriptor: &File,
        empty: bool,
        links: &[u64],
    ) -> io::Result<Self> {
        if !canonical_shape(path) {
            return Err(data::invalid("native_resource_stdout_path_invalid"));
        }
        let directory = DirectoryBinding::observe(
            path.parent()
                .ok_or_else(|| data::invalid("native_resource_stdout_parent_missing"))?,
            false,
        )?;
        let opened = descriptor.metadata()?;
        let current = fs::symlink_metadata(path)?;
        let before = data::Identity::from(&opened);
        if !opened.is_file()
            || !current.is_file()
            || current.file_type().is_symlink()
            || (empty && opened.len() != 0)
            || !links.contains(&opened.nlink())
            || !ObjectIdentity::of(&opened).valid(0o600)
            || before != data::Identity::from(&current)
            || before != data::Identity::from(&descriptor.metadata()?)
            || !before.unchanged(path)
            || !directory.unchanged(false)
        {
            return Err(data::invalid("native_resource_stdout_fd_mismatch"));
        }
        Ok(Self {
            directory,
            path: path.into(),
            identity: ObjectIdentity::of(&opened),
            created_unix_ns: created_ns(&opened)?,
        })
    }
    fn valid(&self) -> bool {
        canonical_shape(&self.path)
            && self.directory.valid(false)
            && self.path.parent() == Some(self.directory.path.as_path())
            && self.identity.valid(0o600)
            && self.created_unix_ns > 0
    }
    pub(crate) fn from_value(value: &Value, path: &Path) -> io::Result<Self> {
        let record: Self = serde_json::from_value(value.clone())
            .map_err(|_| data::invalid("native_resource_file_record_invalid"))?;
        if !record.valid()
            || record.path != path
            || serde_json::to_value(&record).map_err(io::Error::other)? != *value
        {
            return Err(data::invalid("native_resource_file_binding_invalid"));
        }
        Ok(record)
    }
    pub(crate) fn identity_at(&self, path: &Path, links: &[u64]) -> io::Result<data::Identity> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || !links.contains(&metadata.nlink())
            || ObjectIdentity::of(&metadata) != self.identity
            || created_ns(&metadata)? != self.created_unix_ns
        {
            return Err(data::invalid("native_resource_file_identity_changed"));
        }
        Ok(data::Identity::from(&metadata))
    }
}

fn created_ns(metadata: &fs::Metadata) -> io::Result<u64> {
    let time = metadata
        .created()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| data::invalid("native_resource_creation_time_invalid"))?;
    u64::try_from(time.as_nanos())
        .map_err(|_| data::invalid("native_resource_creation_time_out_of_range"))
}

fn canonical_shape(path: &Path) -> bool {
    path.to_str().is_some()
        && path.is_absolute()
        && data::normalized(path).is_ok_and(|value| value == path)
}

/// The exact readonly resource handoff inherited at gated exec. Historical
/// validation checks its signed shape; launch additionally reopens/hash-checks
/// the original file and Flight compares the still-open descriptor identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AdmissionResource {
    schema: String,
    fd: i32,
    path: PathBuf,
    digest: String,
    identity: data::Identity,
    bytes: u64,
    readonly: bool,
}
impl AdmissionResource {
    fn valid(&self, owner: &Path) -> bool {
        self.schema == crate::host_admission::HANDOFF_SCHEMA
            && self.fd == crate::supervise::ADMISSION_FD
            && self.readonly
            && self.path.parent() == Some(owner.join("host-admission-handoffs").as_path())
            && canonical_shape(&self.path)
            && self
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| {
                    s.len() <= 160
                        && s.ends_with(".json")
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
                })
            && (1..=65536).contains(&self.bytes)
            && self.identity.size == self.bytes
            && self.identity.nlink == 1
            && self.identity.inode > 0
            && self.identity.mode & 0o177777 == 0o100600
            && self.identity.uid == unsafe { libc::geteuid() }
            && self.digest.strip_prefix("sha256:").is_some_and(|h| {
                h.len() == 64
                    && h.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    }
    fn verify(&self, owner: &Path) -> io::Result<()> {
        if !self.valid(owner) {
            return Err(data::invalid("native_resource_admission_shape_invalid"));
        }
        let blob = data::Blob::read(&self.path, 65536, Some(0o600))?;
        if blob.identity != self.identity
            || blob.digest != self.digest
            || blob.bytes.len() as u64 != self.bytes
        {
            return Err(data::invalid("native_resource_admission_changed"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    contract: String,
    pub(crate) cargo_capsule: Option<CargoCapsule>,
    pub(crate) stdout_stage: Option<PreparedFile>,
    pub(crate) immutable_payload: Option<PreparedFile>,
    pub(crate) owner_publications: Option<crate::reserved_publication::Bindings>,
    pub(crate) capture_control: Option<PreparedFile>,
    pub(crate) development_writer: Option<crate::devcycle::writer::Claim>,
    pub(crate) development_snapshot: Option<DirectoryBinding>,
    pub(crate) development_copy_key: Option<String>,
    /// The feedback-only observation reservation (plan §6.16 deviation (a)).
    /// Absent from every record that predates the feedback lane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) feedback_observation: Option<PreparedFile>,
    /// Only V5 may contain this exact producer kind. Omission preserves
    /// every pre-existing V4 byte; it is not an old-reader fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) containerization_producer: Option<crate::containerization_producer::Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) host_admission: Option<AdmissionResource>,
}
impl Default for Resources {
    fn default() -> Self {
        Self {
            contract: CONTRACT.into(),
            cargo_capsule: None,
            stdout_stage: None,
            immutable_payload: None,
            owner_publications: None,
            capture_control: None,
            development_writer: None,
            development_snapshot: None,
            development_copy_key: None,
            feedback_observation: None,
            containerization_producer: None,
            host_admission: None,
        }
    }
}
impl Resources {
    pub(crate) fn capsule(capsule: CargoCapsule) -> Self {
        Self {
            cargo_capsule: Some(capsule),
            ..Self::default()
        }
    }
    pub(crate) fn captured(
        capsule: CargoCapsule,
        output: PreparedFile,
        payload: PreparedFile,
        control: PreparedFile,
    ) -> Self {
        Self {
            cargo_capsule: Some(capsule),
            stdout_stage: Some(output),
            immutable_payload: Some(payload),
            capture_control: Some(control),
            ..Self::default()
        }
    }
    pub(crate) fn with_publications(
        mut self,
        publications: crate::reserved_publication::Bindings,
    ) -> Self {
        self.owner_publications = Some(publications);
        self
    }
    pub fn value(&self) -> Value {
        serde_json::to_value(self).expect("resource record uses JSON primitives")
    }
    pub(crate) fn with_development_writer(
        mut self,
        claim: Option<crate::devcycle::writer::Claim>,
    ) -> Self {
        self.development_writer = claim;
        self
    }
    pub(crate) fn with_development_snapshot(mut self, root: Option<DirectoryBinding>) -> Self {
        self.development_snapshot = root;
        self
    }
    pub(crate) fn with_development_copy_key(mut self, key: Option<String>) -> Self {
        self.development_copy_key = key;
        self
    }
    #[cfg(test)]
    pub(crate) fn with_feedback_observation(mut self, binding: Option<PreparedFile>) -> Self {
        self.feedback_observation = binding;
        self
    }
    pub(crate) fn with_containerization_producer(
        mut self,
        binding: crate::containerization_producer::Binding,
    ) -> Self {
        self.contract = if self.host_admission.is_some() {
            ADMISSION_CONTRACT
        } else {
            PRODUCER_CONTRACT
        }
        .into();
        self.containerization_producer = Some(binding);
        self
    }
    pub(crate) fn with_host_admission(mut self, descriptor: &Value) -> io::Result<Self> {
        self.host_admission = Some(
            serde_json::from_value(descriptor.clone())
                .map_err(|_| data::invalid("native_resource_admission_record_invalid"))?,
        );
        self.contract = ADMISSION_CONTRACT.into();
        Ok(self)
    }
    /// The one lane reservation beside the owner stems, if any.
    pub(crate) fn extra_reservation(&self) -> Option<&PreparedFile> {
        self.capture_control
            .as_ref()
            .or(self.feedback_observation.as_ref())
    }
    /// Historical schema validation does not require the mutable files to
    /// remain present after the owner's successful cleanup.
    pub fn from_value(value: &Value, owner: &Path) -> io::Result<Self> {
        let record: Self = serde_json::from_value(value.clone())
            .map_err(|_| data::invalid("native_resource_record_invalid"))?;
        let contract = if record.host_admission.is_some() {
            ADMISSION_CONTRACT
        } else if record.containerization_producer.is_some() {
            PRODUCER_CONTRACT
        } else {
            CONTRACT
        };
        if record.contract != contract
            || !canonical_shape(owner)
            || record
                .host_admission
                .as_ref()
                .is_some_and(|binding| !binding.valid(owner))
            || record
                .cargo_capsule
                .as_ref()
                .is_some_and(|v| !v.valid(owner))
            || record.stdout_stage.as_ref().is_some_and(|v| !v.valid())
            || record.immutable_payload.as_ref().is_some_and(|v| {
                !v.valid()
                    || v.path != owner.join("captured-stdout.bin")
                    || v.directory.path != owner
            })
            || (record.stdout_stage.is_some() && record.cargo_capsule.is_none())
            || record.stdout_stage.is_some() != record.immutable_payload.is_some()
            || record.stdout_stage.is_some() != record.capture_control.is_some()
            || record.development_writer.is_some() != record.development_snapshot.is_some()
            || record.development_writer.is_some() != record.development_copy_key.is_some()
            || (record.capture_control.is_some() && record.feedback_observation.is_some())
            || (record.containerization_producer.is_some()
                && (record.cargo_capsule.is_some()
                    || record.stdout_stage.is_some()
                    || record.immutable_payload.is_some()
                    || record.capture_control.is_some()
                    || record.feedback_observation.is_some()
                    || record.development_writer.is_some()
                    || record.development_snapshot.is_some()
                    || record.development_copy_key.is_some()))
            || record
                .stdout_stage
                .as_ref()
                .zip(record.immutable_payload.as_ref())
                .is_some_and(|(a, b)| {
                    a.identity.device == b.identity.device && a.identity.inode == b.identity.inode
                })
            || record.value() != *value
        {
            return Err(data::invalid("native_resource_binding_invalid"));
        }
        if let Some(bindings) = &record.owner_publications {
            bindings.validate(owner)?;
        }
        if let Some(control) = &record.capture_control {
            crate::reserved_publication::validate_binding(
                control,
                owner,
                crate::reserved_publication::CONTROL,
            )?;
        }
        if let Some(observation) = &record.feedback_observation {
            crate::reserved_publication::validate_binding(
                observation,
                owner,
                crate::reserved_publication::FEEDBACK,
            )?;
        }
        if let Some(claim) = &record.development_writer {
            claim.validate()?;
        }
        if let Some(root) = &record.development_snapshot {
            crate::devcycle::snapshot::tree::validate_reservation(owner, root)?;
        }
        if let Some(key) = &record.development_copy_key {
            crate::devcycle::snapshot::preparation::authentication::validate_key(key)?;
        }
        if let Some(producer) = &record.containerization_producer {
            producer.validate(owner)?;
        }
        Ok(record)
    }
    pub fn verify_before_exec(
        &self,
        owner: &Path,
        output: Option<&File>,
        payload: Option<&File>,
    ) -> io::Result<()> {
        Self::from_value(&self.value(), owner)?;
        if let Some(binding) = &self.host_admission {
            binding.verify(owner)?;
        }
        if let Some(producer) = &self.containerization_producer {
            producer.verify_empty(owner)?;
        }
        if let Some(claim) = &self.development_writer {
            claim.verify_current()?;
        }
        if let Some(root) = &self.development_snapshot {
            crate::devcycle::snapshot::tree::verify_empty(owner, root)?;
        }
        if let Some(publications) = &self.owner_publications {
            publications.verify_empty(owner, self.extra_reservation())?;
        }
        if let Some(control) = self.extra_reservation() {
            control.identity_at(&control.path, &[1])?;
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(&control.path)?;
            if PreparedFile::observe(&control.path, &file)? != *control {
                return Err(data::invalid("native_resource_control_binding_changed"));
            }
        }
        if let Some(capsule) = &self.cargo_capsule {
            capsule.verify_before_exec()?;
        }
        match (&self.stdout_stage, output) {
            (Some(stage), Some(descriptor))
                if PreparedFile::observe(&stage.path, descriptor)? == *stage => {}
            (None, None) => {}
            _ => return Err(data::invalid("native_resource_stdout_binding_changed")),
        }
        match (&self.immutable_payload, payload) {
            (Some(binding), Some(descriptor))
                if PreparedFile::observe(&binding.path, descriptor)? == *binding => {}
            (None, None) => {}
            _ => return Err(data::invalid("native_resource_payload_binding_changed")),
        }
        Ok(())
    }
    pub(crate) fn check_publication_namespace(&self, owner: &Path) -> io::Result<()> {
        self.owner_publications
            .as_ref()
            .ok_or_else(|| data::invalid("native_resource_owner_publications_missing"))?
            .check_namespace(owner, self.extra_reservation())
    }

    /// The signed path is still constrained by the exact frozen Active input.
    /// Recovery must apply this before either process or filesystem effects.
    pub fn validate_active(&self, active: &crate::scheduler::Active) -> io::Result<()> {
        Self::from_value(&self.value(), &active.owner_evidence_root)?;
        if self.host_admission.is_some()
            != crate::host_admission::frozen_requirement_required(active)?
        {
            return Err(data::invalid(
                "native_resource_host_admission_requirement_mismatch",
            ));
        }
        let command: Option<Vec<Vec<u8>>> = active.value["result_seed"]["command"]
            .as_array()
            .and_then(|args| {
                args.iter()
                    .map(|arg| arg.as_str().map(|arg| arg.as_bytes().to_vec()))
                    .collect()
            });
        let producer_required = command
            .as_ref()
            .and_then(|command| crate::containerization_producer::Kind::detect(command))
            .is_some();
        if self.containerization_producer.is_some() != producer_required {
            return Err(data::invalid(
                "native_resource_containerization_producer_mismatch",
            ));
        }
        if let Some(producer) = &self.containerization_producer {
            producer.validate_active(active)?;
        }
        match (
            &self.development_writer,
            active.value["result_seed"]["artifact_writer"]["required"].as_bool(),
        ) {
            (Some(claim), Some(true)) => claim.validate_active(active)?,
            (None, Some(false)) => {}
            _ => return Err(data::invalid("native_resource_development_writer_mismatch")),
        }
        if self.feedback_observation.is_some()
            != (active.value["result_seed"]["feedback_only_broker_observation"]["required"] == true)
        {
            return Err(data::invalid(
                "native_resource_feedback_observation_mismatch",
            ));
        }
        self.owner_publications
            .as_ref()
            .ok_or_else(|| data::invalid("native_resource_owner_publications_missing"))?
            .validate(&active.owner_evidence_root)?;
        let wrapper = &active.value["wrapper_capsule"];
        match (wrapper["required"].as_bool(), &self.cargo_capsule) {
            (Some(false), None) => {}
            (Some(true), Some(capsule))
                if wrapper["directory_path"]
                    == capsule.directory.path.to_string_lossy().as_ref()
                    && wrapper["path"] == capsule.path.to_string_lossy().as_ref() => {}
            _ => return Err(data::invalid("native_resource_active_capsule_mismatch")),
        }
        let capture = &active.value["capture"];
        match (capture["required"].as_bool(), &self.stdout_stage) {
            (Some(false), None) => {}
            (Some(true), Some(stage)) => {
                let root = active.value["owner_repo_root"]
                    .as_str()
                    .ok_or_else(|| data::invalid("native_resource_active_root_missing"))?;
                let relative = capture["stage_path"]
                    .as_str()
                    .ok_or_else(|| data::invalid("native_resource_active_stage_missing"))?;
                if Path::new(relative).is_absolute()
                    || data::absolute(Path::new(root), Path::new(relative))? != stage.path
                {
                    return Err(data::invalid("native_resource_active_stdout_mismatch"));
                }
            }
            _ => return Err(data::invalid("native_resource_active_stdout_mismatch")),
        }
        match (capture["required"].as_bool(), &self.immutable_payload) {
            (Some(false), None) => {}
            (Some(true), Some(payload))
                if capture["immutable_payload_path"] == payload.path.to_string_lossy().as_ref() => {
            }
            _ => return Err(data::invalid("native_resource_active_payload_mismatch")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::OpenOptions,
        io::Write,
        os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink},
    };

    struct Fixture {
        _temporary: tempfile::TempDir,
        owner: PathBuf,
        capsule: PathBuf,
        stage: PathBuf,
        output: File,
        payload: File,
        resources: Resources,
    }
    fn fixture() -> Fixture {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let owner = root.join("owner");
        crate::fsio::create_private_dirs(&owner.join("native-cargo-capsule")).unwrap();
        let capsule = owner.join("native-cargo-capsule/cargo");
        fs::write(&capsule, b"bound executable bytes").unwrap();
        fs::set_permissions(&capsule, fs::Permissions::from_mode(0o500)).unwrap();
        let stage = root.join("stdout.stage");
        let output = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&stage)
            .unwrap();
        let payload = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(owner.join("captured-stdout.bin"))
            .unwrap();
        let prepared = data::Blob::read(&capsule, MAX_CAPSULE_BYTES, Some(0o500)).unwrap();
        let resources = Resources::captured(
            CargoCapsule::from_prepared(
                &owner,
                &cargo_tool::entry_identity(&capsule).unwrap(),
                &prepared.digest,
            )
            .unwrap(),
            PreparedFile::observe(&stage, &output).unwrap(),
            PreparedFile::observe(&owner.join("captured-stdout.bin"), &payload).unwrap(),
            crate::reserved_publication::Reserved::prepare(
                &owner,
                crate::reserved_publication::CONTROL,
            )
            .unwrap()
            .binding,
        );
        Fixture {
            _temporary: temporary,
            owner,
            capsule,
            stage,
            output,
            payload,
            resources,
        }
    }

    #[test]
    fn replacement_output_with_identical_empty_bytes_cannot_replace_the_real_descriptor() {
        let f = fixture();
        f.resources
            .verify_before_exec(&f.owner, Some(&f.output), Some(&f.payload))
            .unwrap();
        let original = f.stage.with_extension("original");
        fs::rename(&f.stage, &original).unwrap();
        let replacement = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&f.stage)
            .unwrap();
        assert_eq!(replacement.metadata().unwrap().len(), 0);
        assert!(PreparedFile::observe(&f.stage, &f.output).is_err());
        assert!(
            f.resources
                .verify_before_exec(&f.owner, Some(&replacement), Some(&f.payload))
                .is_err()
        );
        assert_eq!(fs::read(original).unwrap(), b"");
        assert_eq!(fs::read(&f.stage).unwrap(), b"");
    }

    #[test]
    fn capsule_replacement_content_links_mode_and_namespace_changes_are_rejected() {
        for mutation in [
            "same_bytes",
            "different_bytes",
            "hardlink",
            "mode",
            "extra",
            "directory",
            "symlink",
        ] {
            let f = fixture();
            let original = f.owner.join("original-cargo");
            match mutation {
                "same_bytes" | "different_bytes" | "symlink" => {
                    fs::rename(&f.capsule, &original).unwrap();
                    if mutation == "symlink" {
                        symlink(&original, &f.capsule).unwrap();
                    } else {
                        fs::write(
                            &f.capsule,
                            if mutation == "same_bytes" {
                                b"bound executable bytes".as_slice()
                            } else {
                                b"foreign bytes".as_slice()
                            },
                        )
                        .unwrap();
                        fs::set_permissions(&f.capsule, fs::Permissions::from_mode(0o500)).unwrap();
                    }
                }
                "hardlink" => fs::hard_link(&f.capsule, &original).unwrap(),
                "mode" => {
                    fs::set_permissions(&f.capsule, fs::Permissions::from_mode(0o700)).unwrap()
                }
                "extra" => fs::write(f.capsule.parent().unwrap().join("foreign"), b"keep").unwrap(),
                "directory" => {
                    fs::rename(
                        f.capsule.parent().unwrap(),
                        f.owner.join("original-directory"),
                    )
                    .unwrap();
                    crate::fsio::create_private_dirs(f.capsule.parent().unwrap()).unwrap();
                    fs::write(&f.capsule, b"bound executable bytes").unwrap();
                    fs::set_permissions(&f.capsule, fs::Permissions::from_mode(0o500)).unwrap();
                }
                _ => unreachable!(),
            }
            let before = fs::read(&f.capsule).unwrap();
            assert!(
                f.resources
                    .verify_before_exec(&f.owner, Some(&f.output), Some(&f.payload))
                    .is_err(),
                "{mutation}"
            );
            assert_eq!(
                fs::read(&f.capsule).unwrap(),
                before,
                "verification preserves {mutation}"
            );
        }
    }

    #[test]
    fn historical_resource_validation_does_not_claim_current_cleanup_or_output_success() {
        let mut f = fixture();
        let historical = f.resources.value();
        f.output.write_all(b"partial child output").unwrap();
        f.output.sync_all().unwrap();
        assert!(
            f.resources
                .verify_before_exec(&f.owner, Some(&f.output), Some(&f.payload))
                .is_err()
        );
        fs::remove_file(&f.capsule).unwrap();
        fs::remove_dir(f.capsule.parent().unwrap()).unwrap();
        assert_eq!(
            Resources::from_value(&historical, &f.owner).unwrap(),
            f.resources
        );
        assert_eq!(fs::read(&f.stage).unwrap(), b"partial child output");
    }

    #[test]
    fn in_place_capsule_change_cannot_hide_behind_restored_length_mode_and_mtime() {
        let f = fixture();
        let before = fs::metadata(&f.capsule).unwrap();
        crate::test_files::next_file_time();
        fs::set_permissions(&f.capsule, fs::Permissions::from_mode(0o700)).unwrap();
        let mut writer = OpenOptions::new().write(true).open(&f.capsule).unwrap();
        writer
            .write_all(&vec![b'x'; before.len() as usize])
            .unwrap();
        writer.sync_all().unwrap();
        writer
            .set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
            .unwrap();
        fs::set_permissions(&f.capsule, fs::Permissions::from_mode(0o500)).unwrap();
        let after = fs::metadata(&f.capsule).unwrap();
        assert_eq!(ObjectIdentity::of(&after), ObjectIdentity::of(&before));
        assert_eq!(after.len(), before.len());
        assert_eq!(
            (after.mtime(), after.mtime_nsec()),
            (before.mtime(), before.mtime_nsec())
        );
        assert!(
            f.resources
                .verify_before_exec(&f.owner, Some(&f.output), Some(&f.payload))
                .is_err()
        );
    }

    #[test]
    fn non_utf8_resource_paths_are_rejected_before_record_serialization() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        let f = fixture();
        let path = f.owner.join(OsString::from_vec(vec![0xff]));
        assert!(DirectoryBinding::observe(&path, true).is_err());
        assert!(PreparedFile::observe(&path, &f.output).is_err());
    }

    #[test]
    fn producer_omission_preserves_the_existing_v4_serialized_bytes() {
        let expected = br#"{"capture_control":null,"cargo_capsule":null,"contract":"NativeExecutionResourcesV4","development_copy_key":null,"development_snapshot":null,"development_writer":null,"immutable_payload":null,"owner_publications":null,"stdout_stage":null}"#;
        assert_eq!(
            serde_json::to_vec(&Resources::default().value()).unwrap(),
            expected
        );
        let f = fixture();
        let feedback = crate::reserved_publication::Reserved::prepare(
            &f.owner,
            crate::reserved_publication::FEEDBACK,
        )
        .unwrap()
        .binding;
        for resources in [
            f.resources.clone(),
            Resources::default().with_feedback_observation(Some(feedback)),
        ] {
            let mut legacy = serde_json::json!({
                "contract":CONTRACT,
                "cargo_capsule":resources.cargo_capsule,
                "stdout_stage":resources.stdout_stage,
                "immutable_payload":resources.immutable_payload,
                "owner_publications":resources.owner_publications,
                "capture_control":resources.capture_control,
                "development_writer":resources.development_writer,
                "development_snapshot":resources.development_snapshot,
                "development_copy_key":resources.development_copy_key,
            });
            if let Some(observation) = &resources.feedback_observation {
                legacy["feedback_observation"] = serde_json::to_value(observation).unwrap();
            }
            assert_eq!(
                serde_json::to_vec(&resources.value()).unwrap(),
                serde_json::to_vec(&legacy).unwrap()
            );
            assert_eq!(Resources::from_value(&legacy, &f.owner).unwrap(), resources);
        }
    }

    #[test]
    fn producer_contract_and_kind_are_exact_without_v4_fallback() {
        use crate::containerization_producer::{Binding, Kind};
        for kind in [Kind::SwiftRunner, Kind::BoundaryPolicyWorkload] {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let action = "a".repeat(64);
            let source = "b".repeat(64);
            let nonce = "c".repeat(64);
            let owner = root
                .join("out/run/build-broker/owner-artifacts-v2")
                .join(&action)
                .join(format!("1.{nonce}"));
            crate::fsio::create_private_dirs(&owner).unwrap();
            let binding = Binding::prepare(
                kind,
                &root,
                &source,
                &action,
                1,
                &nonce,
                &owner,
                crate::containerization_producer::plan_auth::Signer::new()
                    .unwrap()
                    .verification_key(),
                &mut |_| panic!("no previous receipt in this fixture"),
            )
            .unwrap();
            let resources = Resources::default().with_containerization_producer(binding);
            assert_eq!(resources.value()["contract"], PRODUCER_CONTRACT);
            resources.verify_before_exec(&owner, None, None).unwrap();
            assert_eq!(
                Resources::from_value(&resources.value(), &owner).unwrap(),
                resources
            );
            for mutation in [
                "v4-plus-producer",
                "v5-without-producer",
                "unknown-version",
                "unknown-kind",
                "multiple-kinds",
                "unknown-optional",
            ] {
                let mut value = resources.value();
                match mutation {
                    "v4-plus-producer" => value["contract"] = serde_json::json!(CONTRACT),
                    "v5-without-producer" => {
                        value
                            .as_object_mut()
                            .unwrap()
                            .remove("containerization_producer");
                    }
                    "unknown-version" => {
                        value["contract"] = serde_json::json!("NativeExecutionResourcesV99")
                    }
                    "unknown-kind" => {
                        value["containerization_producer"]["kind"] =
                            serde_json::json!("kernel_build")
                    }
                    "multiple-kinds" => {
                        value["containerization_producer"]["kind"] =
                            serde_json::json!(["swift_runner", "boundary_policy_workload"])
                    }
                    "unknown-optional" => {
                        value["containerization_producer_extra"] = serde_json::json!({})
                    }
                    _ => unreachable!(),
                }
                assert!(
                    Resources::from_value(&value, &owner).is_err(),
                    "{kind:?} {mutation}"
                );
            }
            let extra = crate::reserved_publication::Reserved::prepare(
                &owner,
                crate::reserved_publication::FEEDBACK,
            )
            .unwrap()
            .binding;
            let mixed = resources.with_feedback_observation(Some(extra));
            assert!(Resources::from_value(&mixed.value(), &owner).is_err());
        }
    }

    #[test]
    fn resource_schema_rejects_omissions_unknown_fields_foreign_owner_and_unbound_stdout() {
        let f = fixture();
        for key in [
            "contract",
            "cargo_capsule",
            "stdout_stage",
            "immutable_payload",
            "development_writer",
            "development_snapshot",
            "development_copy_key",
        ] {
            let mut record = f.resources.value();
            record.as_object_mut().unwrap().remove(key);
            assert!(
                Resources::from_value(&record, &f.owner).is_err(),
                "missing {key}"
            );
        }
        let mut record = f.resources.value();
        record["acceptance_eligible"] = Value::Bool(true);
        assert!(Resources::from_value(&record, &f.owner).is_err());
        for legacy in [
            "NativeExecutionResourcesV1",
            "NativeExecutionResourcesV2",
            "NativeExecutionResourcesV3",
        ] {
            let mut record = f.resources.value();
            record["contract"] = Value::String(legacy.into());
            assert!(
                Resources::from_value(&record, &f.owner).is_err(),
                "{legacy}"
            );
        }
        let mut record = f.resources.value();
        record["cargo_capsule"] = Value::Null;
        assert!(Resources::from_value(&record, &f.owner).is_err());
        assert!(Resources::from_value(&f.resources.value(), &f.owner.join("foreign")).is_err());
        assert!(
            Resources::default()
                .verify_before_exec(&f.owner, Some(&f.output), Some(&f.payload))
                .is_err()
        );
    }

    /// Pairing row `test_negative_path_identity_and_bounds`: the signed
    /// capsule record binds the exact owner path and a bounded, non-empty
    /// size. Every path outside `<owner>/native-cargo-capsule/cargo`, a
    /// relative or `..` spelling of it, and a size of 0 or above the bound
    /// is rejected; the bound itself is admitted. (An interior `.` is the
    /// same path component sequence and names the same object.)
    #[test]
    fn capsule_record_path_and_size_bounds_are_exact() {
        let f = fixture();
        let original = f.resources.value();
        assert_eq!(
            Resources::from_value(&original, &f.owner).unwrap(),
            f.resources
        );
        let directory = f.owner.join("native-cargo-capsule");
        let other = f.owner.parent().unwrap().join("other-owner");
        let cases: Vec<(&str, &str, Value)> = vec![
            (
                "relative-path",
                "/path",
                Value::from("native-cargo-capsule/cargo"),
            ),
            (
                "parent-component",
                "/path",
                Value::from(format!(
                    "{}/../native-cargo-capsule/cargo",
                    directory.display()
                )),
            ),
            (
                "other-name",
                "/path",
                Value::from(directory.join("cargo2").to_string_lossy().into_owned()),
            ),
            (
                "owner-root",
                "/path",
                Value::from(f.owner.join("cargo").to_string_lossy().into_owned()),
            ),
            (
                "other-owner",
                "/path",
                Value::from(
                    other
                        .join("native-cargo-capsule/cargo")
                        .to_string_lossy()
                        .into_owned(),
                ),
            ),
            (
                "directory-other-owner",
                "/directory/path",
                Value::from(
                    other
                        .join("native-cargo-capsule")
                        .to_string_lossy()
                        .into_owned(),
                ),
            ),
            (
                "directory-parent-component",
                "/directory/path",
                Value::from(format!("{}/x/../native-cargo-capsule", f.owner.display())),
            ),
            ("empty", "/byte_len", Value::from(0u64)),
            (
                "above-bound",
                "/byte_len",
                Value::from(MAX_CAPSULE_BYTES as u64 + 1),
            ),
            ("digest-shape", "/digest", Value::from("sha256:xyz")),
            ("digest-unlabelled", "/digest", Value::from("a".repeat(64))),
            ("writable-mode", "/identity/mode", Value::from(0o700u32)),
            ("missing-inode", "/identity/inode", Value::from(0u64)),
        ];
        for (case, pointer, replacement) in cases {
            let mut changed = original.clone();
            *changed
                .pointer_mut(&format!("/cargo_capsule{pointer}"))
                .unwrap_or_else(|| panic!("{case}: {pointer}")) = replacement;
            assert!(
                Resources::from_value(&changed, &f.owner).is_err(),
                "capsule record accepted {case}"
            );
        }
        let mut bounded = original.clone();
        bounded["cargo_capsule"]["byte_len"] = Value::from(MAX_CAPSULE_BYTES as u64);
        assert!(
            Resources::from_value(&bounded, &f.owner).is_ok(),
            "the exact bound is admitted"
        );
        // The same record is never valid for another owner root.
        assert!(Resources::from_value(&original, &other).is_err());
    }
    #[test]
    fn admission_descriptor_has_a_separate_signed_contract_and_exact_file_identity() {
        let temp = tempfile::tempdir().unwrap();
        let owner = fs::canonicalize(temp.path()).unwrap();
        let dir = owner.join("host-admission-handoffs");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("grant-1.json");
        data::write_json(&path, &serde_json::json!({"fixture":"readonly-resource"})).unwrap();
        let blob = data::Blob::read(&path, 65536, Some(0o600)).unwrap();
        let descriptor = serde_json::json!({"schema":crate::host_admission::HANDOFF_SCHEMA,
            "fd":crate::supervise::ADMISSION_FD,"path":path,"digest":blob.digest,
            "identity":blob.identity,"bytes":blob.bytes.len(),"readonly":true});
        let resource = Resources::default()
            .with_host_admission(&descriptor)
            .unwrap();
        assert_eq!(resource.value()["contract"], ADMISSION_CONTRACT);
        resource.verify_before_exec(&owner, None, None).unwrap();
        for (field, bad) in [
            ("fd", serde_json::json!(198)),
            ("readonly", serde_json::json!(false)),
            ("path", serde_json::json!(owner.join("elsewhere.json"))),
        ] {
            let mut changed = resource.value();
            changed["host_admission"][field] = bad;
            assert!(Resources::from_value(&changed, &owner).is_err(), "{field}");
        }
        let mut downgraded = resource.value();
        downgraded["contract"] = serde_json::json!(CONTRACT);
        assert!(Resources::from_value(&downgraded, &owner).is_err());
        let mut missing = resource.value();
        missing.as_object_mut().unwrap().remove("host_admission");
        assert!(Resources::from_value(&missing, &owner).is_err());
        fs::rename(&path, dir.join("retained-original.json")).unwrap();
        data::write_json(&path, &serde_json::json!({"fixture":"readonly-resource"})).unwrap();
        assert!(
            resource.verify_before_exec(&owner, None, None).is_err(),
            "same bytes on a replacement inode are not the opened resource"
        );
        assert!(
            Resources::from_value(&resource.value(), &owner).is_ok(),
            "historical signed resource shape is independent of mutable live path existence"
        );
    }

    fn fields(differences: &[Value]) -> Vec<&str> {
        differences
            .iter()
            .map(|d| d["field"].as_str().unwrap())
            .collect()
    }

    /// A host restart may give the same volume another `st_dev`. Only the
    /// workspace rule (recorded bundles) accepts that one change, and only
    /// on the workspace's device; any other signed field still differs.
    #[test]
    fn the_workspace_device_rule_changes_only_the_device_of_a_signed_directory() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = fs::canonicalize(temp.path()).unwrap();
        let path = workspace.join("signed");
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let observed = DirectoryBinding::observe(&path, true).unwrap();
        let device = observed.identity.device;
        let rule = DeviceRule::recorded(&workspace).unwrap();
        assert_eq!(rule, DeviceRule::Workspace(device));
        assert_eq!(DeviceRule::Signed.directory(&observed), observed);
        assert_eq!(rule.directory(&observed), observed);

        // Signed before a restart: only the device number differs.
        let mut rebooted = observed.clone();
        rebooted.identity.device = device + 1;
        assert_eq!(rule.directory(&rebooted), observed);
        assert!(rebooted.differences(&observed, rule).is_empty());
        assert_ne!(DeviceRule::Signed.directory(&rebooted), observed);
        assert_eq!(
            rebooted.differences(&observed, DeviceRule::Signed),
            [json!({"field":"device","signed":device + 1,"observed":device,"required":device + 1})]
        );
        // The object is on another volume than the workspace: the same
        // inode number there is not the signed directory.
        let elsewhere = DeviceRule::Workspace(device + 7);
        assert_ne!(elsewhere.directory(&rebooted), observed);
        assert_eq!(
            fields(&rebooted.differences(&observed, elsewhere)),
            ["device"]
        );

        // Every other signed field is still exact under both rules.
        let cases: [(&str, fn(&mut DirectoryBinding)); 5] = [
            ("inode", |b| b.identity.inode += 1),
            ("created_unix_ns", |b| b.created_unix_ns += 1),
            ("uid", |b| b.identity.uid += 1),
            ("mode", |b| b.identity.mode = 0o500),
            ("path", |b| b.path = b.path.with_file_name("other")),
        ];
        for (field, change) in cases {
            let mut signed = rebooted.clone();
            change(&mut signed);
            for devices in [rule, DeviceRule::Signed] {
                assert_ne!(devices.directory(&signed), observed, "{field}");
            }
            assert_eq!(fields(&signed.differences(&observed, rule)), [field]);
        }
        assert!(DeviceRule::recorded(&workspace.join("missing")).is_err());
        assert!(DeviceRule::recorded(&path.join("..")).is_err());
    }

    #[test]
    fn an_identity_mismatch_keeps_its_reason_as_the_message_and_bounds_its_fields() {
        let differences = (0..40)
            .map(|i| json!({"field":format!("nodes/{i}/inode"),"signed":i,"observed":i + 1}))
            .collect();
        let error = IdentityMismatch::error(
            "snapshot_tree_original_binding_mismatch",
            Path::new("/workspace/out/cycles/one"),
            DeviceRule::Workspace(9),
            differences,
        );
        assert_eq!(error.to_string(), "snapshot_tree_original_binding_mismatch");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let detail = IdentityMismatch::detail(&error).unwrap();
        assert_eq!(detail["difference_count"], 40);
        assert_eq!(detail["differences"].as_array().unwrap().len(), 32);
        assert_eq!(
            detail["device_rule"],
            json!({"kind":"workspace_device","device":9})
        );
        assert!(IdentityMismatch::detail(&data::invalid("other")).is_none());
    }
}
