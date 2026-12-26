//! One episode may reconcile a mutable artifact root at a time. A writer lock
//! never authorizes adoption of old bytes or removal of unknown resources.
use super::{Context, data};
use crate::native_resources::{DirectoryBinding, PreparedFile};
use crate::{fsio, hostproc};
use data::{Blob, Directory};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{DirBuilderExt, OpenOptionsExt},
};
use std::{fs, io, path::Path};
pub(crate) mod retirement;

pub fn path_digest(artifact: &Path) -> String {
    let mut bytes = b"BuildFlightBrokerV1.artifact-writer\0".to_vec();
    bytes.extend_from_slice(artifact.as_os_str().as_bytes());
    bytes.push(0);
    fsio::sha256_hex(&bytes)
}

pub struct Writer {
    directory: Directory,
    meta: Blob,
    pub path_digest: String,
}

/// Frozen while the original child is still behind its exec gate. The native
/// launch signs this claim; a later recovery must match the exact Active and
/// scheduler root before using it to retire a lock.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Claim {
    contract: String,
    base: DirectoryBinding,
    directory: DirectoryBinding,
    metadata: PreparedFile,
    metadata_state: data::Identity,
    value: Value,
    digest: String,
}
impl Claim {
    pub(crate) fn validate_scheduler_root(&self, active_path: &Path) -> io::Result<()> {
        self.validate()?;
        let expected = active_path
            .parent()
            .ok_or_else(|| data::invalid("development_writer_claim_active_path_invalid"))?
            .join("artifact-writers");
        if self.base.path != expected {
            return Err(data::invalid(
                "development_writer_claim_scheduler_root_mismatch",
            ));
        }
        Ok(())
    }
    pub(crate) fn validate(&self) -> io::Result<()> {
        let digest = self.value["artifact_path_digest"].as_str().unwrap_or("");
        if self.contract != "NativeDevelopmentWriterClaimV1"
            || !self.base.valid(true)
            || !self.directory.valid(true)
            || self.directory.path != self.base.path.join(format!("{digest}.lock"))
            || self.metadata.directory != self.directory
            || self.metadata.path != self.directory.path.join("meta.json")
            || !data::keys(
                &self.value,
                &[
                    "schema",
                    "pid",
                    "pid_identity",
                    "lease_epoch",
                    "owner_nonce",
                    "action_id",
                    "source_generation",
                    "worktree_identity_digest",
                    "artifact_path_digest",
                ],
            )
            || self.value["schema"] != "kagiroi.build_flight_broker.artifact_writer.v1"
            || !self.value["pid"]
                .as_i64()
                .is_some_and(|p| p > 1 && p <= i32::MAX as i64)
            || !self.value["lease_epoch"].as_u64().is_some_and(|n| n > 0)
            || [
                "pid_identity",
                "owner_nonce",
                "action_id",
                "source_generation",
                "worktree_identity_digest",
                "artifact_path_digest",
            ]
            .iter()
            .any(|k| !self.value[*k].as_str().is_some_and(data::hex64))
            || self.digest != fsio::sha256_label(&data::encode(&self.value))
            || self.metadata_state.device != self.metadata.identity.device
            || self.metadata_state.inode != self.metadata.identity.inode
            || self.metadata_state.uid != self.metadata.identity.uid
            || self.metadata_state.mode & 0o7777 != 0o600
            || self.metadata_state.nlink != 1
            || self.metadata_state.size != data::encode(&self.value).len() as u64
        {
            return Err(data::invalid("development_writer_claim_invalid"));
        }
        PreparedFile::from_value(
            &serde_json::to_value(&self.metadata).map_err(io::Error::other)?,
            &self.metadata.path,
        )?;
        Ok(())
    }
    pub(crate) fn validate_context(&self, context: &Context) -> io::Result<()> {
        self.validate()?;
        if self.value["action_id"] != context.action
            || self.value["lease_epoch"] != context.epoch
            || self.value["owner_nonce"] != context.nonce
            || self.value["source_generation"] != context.admission_generation
            || self.value["artifact_path_digest"] != path_digest(&context.artifact)
        {
            return Err(data::invalid("development_writer_claim_episode_mismatch"));
        }
        Ok(())
    }
    pub(crate) fn validate_active(&self, active: &crate::scheduler::Active) -> io::Result<()> {
        self.validate()?;
        let root = active.value["owner_repo_root"]
            .as_str()
            .ok_or_else(|| data::invalid("development_writer_claim_root_missing"))?;
        let command = active.value["result_seed"]["command"]
            .as_array()
            .and_then(|v| {
                v.iter()
                    .map(|a| a.as_str().map(|s| s.as_bytes().to_vec()))
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| data::invalid("development_writer_claim_command_invalid"))?;
        let artifact = super::artifact_root(Path::new(root), &command)?
            .ok_or_else(|| data::invalid("development_writer_claim_command_unselected"))?;
        if self.value["pid"] != active.pid
            || self.value["pid_identity"] != active.identity
            || self.value["action_id"] != active.action
            || self.value["lease_epoch"] != active.epoch
            || self.value["owner_nonce"] != active.nonce
            || self.value["source_generation"] != active.generation
            || self.value["worktree_identity_digest"] != active.value["worktree_identity_digest"]
            || self.value["artifact_path_digest"] != path_digest(&artifact)
            || active.value["result_seed"]["artifact_writer"]["path_digest"]
                != path_digest(&artifact)
            || active.value["result_seed"]["development_cycle_parent_observation"]["required"]
                != true
        {
            return Err(data::invalid("development_writer_claim_active_mismatch"));
        }
        Ok(())
    }
    pub(crate) fn verify_current(&self) -> io::Result<()> {
        self.validate()?;
        if !self.base.unchanged(true)
            || !self.directory.unchanged(true)
            || !only_meta(&self.directory.path)?
            || self.metadata.identity_at(&self.metadata.path, &[1])? != self.metadata_state
        {
            return Err(data::invalid(
                "development_writer_claim_current_identity_changed",
            ));
        }
        let blob = Blob::read(&self.metadata.path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if blob.identity != self.metadata_state
            || blob.bytes != data::encode(&self.value)
            || blob.digest != self.digest
            || !blob.unchanged()
            || !self.base.unchanged(true)
            || !self.directory.unchanged(true)
        {
            return Err(data::invalid(
                "development_writer_claim_current_bytes_changed",
            ));
        }
        Ok(())
    }
}
impl Writer {
    pub fn acquire(
        base: &Path,
        context: &Context,
        worktree: &str,
        identity: &str,
    ) -> io::Result<Self> {
        let base_identity = Directory::private(base)?;
        let digest = path_digest(&context.artifact);
        let path = base.join(format!("{digest}.lock"));
        let meta_path = path.join("meta.json");
        for attempt in 0..2 {
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let directory = Directory::private(&path)?;
                    if !base_identity.unchanged() {
                        return Err(data::invalid("artifact_writer_base_changed"));
                    }
                    let value = json!({"schema":"kagiroi.build_flight_broker.artifact_writer.v1","pid":std::process::id(),"pid_identity":identity,"lease_epoch":context.epoch,"owner_nonce":context.nonce,"action_id":context.action,"source_generation":context.admission_generation,"worktree_identity_digest":worktree,"artifact_path_digest":digest});
                    fsio::publish_fixed(
                        &meta_path,
                        &path.join(".meta.stage.json"),
                        &path.join(".meta.write.json"),
                        &data::encode(&value),
                    )?;
                    fsio::fsync_dir(base)?;
                    let meta = Blob::read(&meta_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
                    if meta.json()? != value || !directory.unchanged() || !base_identity.unchanged()
                    {
                        return Err(data::invalid("artifact_writer_publication_changed"));
                    }
                    return Ok(Self {
                        directory,
                        meta,
                        path_digest: digest,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt == 0 => {
                    let directory = Directory::private(&path)?;
                    let meta = Blob::read(&meta_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
                    let value = meta.json()?;
                    let pid = value["pid"]
                        .as_i64()
                        .filter(|p| *p > 1 && *p <= i32::MAX as i64)
                        .ok_or_else(|| data::invalid("artifact_writer_pid_invalid"))?
                        as i32;
                    if !data::keys(
                        &value,
                        &[
                            "schema",
                            "pid",
                            "pid_identity",
                            "lease_epoch",
                            "owner_nonce",
                            "action_id",
                            "source_generation",
                            "worktree_identity_digest",
                            "artifact_path_digest",
                        ],
                    ) || value["schema"] != "kagiroi.build_flight_broker.artifact_writer.v1"
                        || value["artifact_path_digest"] != digest
                        || value["owner_nonce"] == context.nonce
                        || !value["lease_epoch"].as_u64().is_some_and(|epoch| epoch > 0)
                        || [
                            "pid_identity",
                            "owner_nonce",
                            "action_id",
                            "source_generation",
                            "worktree_identity_digest",
                        ]
                        .iter()
                        .any(|key| !value[*key].as_str().is_some_and(data::hex64))
                        || hostproc::pid_is_live(pid)
                        || hostproc::identity_status(
                            pid,
                            value["pid_identity"].as_str().unwrap_or(""),
                        ) != hostproc::IDENTITY_STALE
                        || !only_meta(&path)?
                        || !meta.unchanged()
                        || !directory.unchanged()
                        || !base_identity.unchanged()
                    {
                        return Err(data::invalid("artifact_writer_fence_unavailable"));
                    }
                    fs::remove_file(&meta_path)?;
                    fs::remove_dir(&path)?;
                    fsio::fsync_dir(base)?;
                }
                Err(error) => return Err(error),
            }
        }
        Err(data::invalid("artifact_writer_fence_unavailable"))
    }
    pub fn reference(&self) -> Value {
        json!({"required":true,"path_digest":self.path_digest,"lease_bound":true})
    }
    pub(crate) fn claim(&self) -> io::Result<Claim> {
        if !self.unchanged() || !only_meta(&self.directory.path)? {
            return Err(data::invalid("development_writer_changed_before_claim"));
        }
        let descriptor = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&self.meta.path)?;
        let claim = Claim {
            contract: "NativeDevelopmentWriterClaimV1".into(),
            base: DirectoryBinding::observe(self.directory.path.parent().unwrap(), true)?,
            directory: DirectoryBinding::observe(&self.directory.path, true)?,
            metadata: PreparedFile::observe_existing(&self.meta.path, &descriptor)?,
            metadata_state: self.meta.identity.clone(),
            value: self.meta.json()?,
            digest: self.meta.digest.clone(),
        };
        claim.verify_current()?;
        if !self.unchanged() {
            return Err(data::invalid("development_writer_changed_during_claim"));
        }
        Ok(claim)
    }
    pub fn unchanged(&self) -> bool {
        self.directory.unchanged() && self.meta.unchanged()
    }
    pub fn release(self) -> io::Result<()> {
        if !self.unchanged() || !only_meta(&self.directory.path)? {
            return Err(data::invalid("artifact_writer_changed_before_release"));
        }
        fs::remove_file(&self.meta.path)?;
        fs::remove_dir(&self.directory.path)?;
        fsio::fsync_dir(self.directory.path.parent().unwrap())
    }
}
fn only_meta(root: &Path) -> io::Result<bool> {
    let entries = fs::read_dir(root)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    Ok(entries.len() == 1 && entries[0] == "meta.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn context(root: &Path) -> Context {
        Context {
            workspace: root.into(),
            artifact: root.join("current"),
            owner_root: root.join("owner"),
            action: "a".repeat(64),
            epoch: 1,
            nonce: "b".repeat(64),
            admission_generation: "c".repeat(64),
            owner_episode_digest: format!("sha256:{}", "d".repeat(64)),
            semantic_env_digest: format!("sha256:{}", "e".repeat(64)),
        }
    }
    #[test]
    fn writer_blocks_live_owners_and_release_never_removes_rebound_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let context = context(&root);
        let identity = hostproc::pid_identity(std::process::id() as i32).unwrap();
        let writer = Writer::acquire(&root, &context, &"f".repeat(64), &identity).unwrap();
        assert!(Writer::acquire(&root, &context, &"f".repeat(64), &identity).is_err());
        let mut value = writer.meta.json().unwrap();
        value["owner_nonce"] = json!("f".repeat(64));
        data::write_json(&writer.meta.path, &value).unwrap();
        let meta = writer.meta.path.clone();
        assert!(writer.release().is_err());
        assert_eq!(
            Blob::read(&meta, fsio::MAX_RECEIPT_BYTES, Some(0o600))
                .unwrap()
                .json()
                .unwrap(),
            value
        );
    }
    #[test]
    fn writer_releases_only_its_own_complete_lock() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let context = context(&root);
        let identity = hostproc::pid_identity(std::process::id() as i32).unwrap();
        let writer = Writer::acquire(&root, &context, &"f".repeat(64), &identity).unwrap();
        let lock = writer.directory.path.clone();
        assert_eq!(writer.reference()["lease_bound"], true);
        writer.release().unwrap();
        assert!(!lock.exists());
    }

    #[test]
    fn a_dead_owners_writer_is_taken_over_and_a_live_ones_is_not() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let worktree = "f".repeat(64);
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("600")
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let owner = hostproc::pid_identity(pid).unwrap();
        // The record a child process would have left: the same writer with
        // the child's process identity.
        let old = context(&root);
        let writer = Writer::acquire(&root, &old, &worktree, &owner).unwrap();
        let mut value = writer.meta.json().unwrap();
        value["pid"] = json!(pid);
        data::write_json(&writer.meta.path, &value).unwrap();
        let mut next = context(&root);
        next.nonce = "1".repeat(64);
        next.epoch = 2;
        let identity = hostproc::pid_identity(std::process::id() as i32).unwrap();
        let live = Writer::acquire(&root, &next, &worktree, &identity).is_err();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(live, "a live owner keeps its writer");
        let taken = Writer::acquire(&root, &next, &worktree, &identity).unwrap();
        assert_eq!(taken.meta.json().unwrap()["owner_nonce"], json!(next.nonce));
        taken.release().unwrap();
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }
    #[test]
    fn frozen_writer_claim_rejects_foreign_episode_and_same_byte_metadata_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let mut context = context(&root);
        let identity = hostproc::pid_identity(std::process::id() as i32).unwrap();
        let writer = Writer::acquire(&root, &context, &"f".repeat(64), &identity).unwrap();
        let claim = writer.claim().unwrap();
        claim.validate_context(&context).unwrap();
        claim.verify_current().unwrap();
        let decoded: Claim = serde_json::from_value(serde_json::to_value(&claim).unwrap()).unwrap();
        assert_eq!(claim, decoded);
        context.nonce = "f".repeat(64);
        assert!(claim.validate_context(&context).is_err());
        let original = writer.meta.bytes.clone();
        fs::rename(&writer.meta.path, root.join("retained-metadata.json")).unwrap();
        data::write_json(&writer.meta.path, &claim.value).unwrap();
        assert!(claim.verify_current().is_err());
        assert!(writer.claim().is_err());
        assert_eq!(
            fs::read(root.join("retained-metadata.json")).unwrap(),
            original
        );
        assert_eq!(fs::read(&claim.metadata.path).unwrap(), original);
    }

    #[test]
    fn frozen_writer_claim_refuses_unknown_namespace_and_in_place_rewrite() {
        for mutation in ["extra", "rewrite", "parent"] {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let context = context(&root);
            let base = root.join("writers");
            fsio::create_private_dirs(&base).unwrap();
            let identity = hostproc::pid_identity(std::process::id() as i32).unwrap();
            let writer = Writer::acquire(&base, &context, &"f".repeat(64), &identity).unwrap();
            let claim = writer.claim().unwrap();
            match mutation {
                "extra" => fs::write(writer.directory.path.join("foreign"), b"retain").unwrap(),
                "rewrite" => {
                    let mut file = fs::OpenOptions::new()
                        .write(true)
                        .open(&writer.meta.path)
                        .unwrap();
                    std::io::Write::write_all(&mut file, &writer.meta.bytes).unwrap();
                    file.sync_all().unwrap();
                }
                "parent" => {
                    fs::rename(&base, root.join("retained-writers")).unwrap();
                    fsio::create_private_dirs(&base).unwrap();
                    fs::rename(
                        root.join("retained-writers")
                            .join(writer.directory.path.file_name().unwrap()),
                        &writer.directory.path,
                    )
                    .unwrap();
                }
                _ => unreachable!(),
            }
            assert!(claim.verify_current().is_err(), "{mutation}");
            assert!(writer.directory.path.exists());
        }
    }

    #[test]
    fn unknown_writer_metadata_refuses_the_lock_and_is_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let context = context(&root);
        let base = root.join("locks");
        fsio::create_private_dirs(&base).unwrap();
        let path = base.join(format!("{}.lock", path_digest(&context.artifact)));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let meta = path.join("meta.json");
        data::write_json(&meta, &json!({})).unwrap();
        let original = Blob::read(&meta, 1024, Some(0o600)).unwrap();
        let identity = hostproc::pid_identity(std::process::id() as i32).unwrap();
        assert!(Writer::acquire(&base, &context, &"f".repeat(64), &identity).is_err());
        assert!(original.unchanged());
    }
}
