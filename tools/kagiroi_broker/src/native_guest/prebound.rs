//! Original ActiveV2 -> frozen guest prebound. No process is signalled here.
use super::workload::Workload;
use crate::record_signature::Key;
use crate::{fsio, protected_data as data, scheduler::Active, supervise};
use data::{Blob, Directory};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
};

pub mod writer;

pub const CONTRACT: &str = "NativeGuestPreboundV1";
pub const DIRECTORY: &str = "native-guest-supervision-v1";
pub const MAIN_LAUNCH_CONTRACT: &str = "NativeGuestLaunchV1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: String,
    contract: String,
    implementation: String,
    role: String,
    execution_class: String,
    workload: Workload,
    action_id: String,
    lease_epoch: u64,
    owner_nonce: String,
    owner_pid: i32,
    owner_start_token: String,
    source_generation: String,
    invocation_digest: String,
    semantic_env_digest: String,
    policy_sha256: String,
    projection_digest: String,
    launch_contract: String,
    launch_record_path: PathBuf,
    launch_timeout_ms: u64,
    launch_verification_key: String,
    terminal_path: PathBuf,
    created_at: String,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
}

fn digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(data::hex64)
}

pub(super) fn key(value: &str) -> io::Result<Key> {
    Key::parse(value).map_err(|_| data::invalid("native_guest_verification_key_invalid"))
}

pub fn directory(owner: &Path) -> PathBuf {
    owner.join(DIRECTORY)
}
pub fn path(owner: &Path) -> PathBuf {
    directory(owner).join("prebound.json")
}
pub fn launch_path(owner: &Path) -> PathBuf {
    directory(owner).join("launch.json")
}
pub fn terminal_path(owner: &Path) -> PathBuf {
    directory(owner).join("terminal.json")
}
fn record(value: &Value, owner: &Path) -> io::Result<Record> {
    let invalid = || data::invalid("native_guest_prebound_record_invalid");
    let record: Record = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    if serde_json::to_value(&record).map_err(|_| invalid())? != *value
        || record.schema != "kagiroi.build_broker.native_guest_prebound.v1"
        || record.contract != CONTRACT
        || record.implementation != "kagiroi-broker"
        || record.role != "diagnostic_fallback"
        || record.execution_class != record.workload.execution_class()
        || !data::hex64(&record.action_id)
        || record.lease_epoch == 0
        || !data::hex64(&record.owner_nonce)
        || record.owner_pid <= 1
        || !digest(&record.owner_start_token)
        || !data::hex64(&record.source_generation)
        || !data::hex64(&record.invocation_digest)
        || !digest(&record.semantic_env_digest)
        || !digest(&record.policy_sha256)
        || !digest(&record.projection_digest)
        || record.launch_contract != MAIN_LAUNCH_CONTRACT
        || record.launch_record_path.as_os_str() != launch_path(owner).as_os_str()
        || record.launch_timeout_ms != supervise::LAUNCH_TIMEOUT_MS
        || key(&record.launch_verification_key).is_err()
        || record.terminal_path.as_os_str() != terminal_path(owner).as_os_str()
        || record.created_at.is_empty()
        || record.acceptance_eligible
        || record.release_proof
        || record.direct_merge
    {
        return Err(invalid());
    }
    Ok(record)
}

/// A read-only historical binding. A current actor must additionally retain
/// and recheck the actual Active inode, source/policy and OS owner identity.
pub struct Frozen {
    blob: Blob,
    held: data::HeldBlob,
    owner: Directory,
    directory: Directory,
    record: Record,
}

impl Frozen {
    pub fn read(active: &Active) -> io::Result<Self> {
        if active.custody != crate::scheduler::Custody::NativeGuest {
            return Err(data::invalid("native_guest_custody_family_mismatch"));
        }
        let owner = &active.owner_evidence_root;
        let owner_directory = Directory::private(owner)?;
        let directory = Directory::private(&directory(owner))?;
        let blob = Blob::read(&path(owner), fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        let value = blob.json()?;
        let record = record(&value, owner)?;
        let custody = &active.value["process_custody"];
        let seed_identity = &active.value["result_seed"]["action_identity"];
        if blob.bytes != data::encode(&value)
            || !data::keys(
                custody,
                &[
                    "required",
                    "prebound_path",
                    "terminal_path",
                    "prebound_digest",
                ],
            )
            || custody["required"] != true
            || custody["prebound_path"] != path(owner).to_string_lossy().as_ref()
            || custody["terminal_path"] != terminal_path(owner).to_string_lossy().as_ref()
            || custody["prebound_digest"] != blob.digest
            || record.execution_class != active.execution_class
            || record.action_id != active.action
            || record.lease_epoch != active.epoch
            || record.owner_nonce != active.nonce
            || i64::from(record.owner_pid) != active.pid
            || record.owner_start_token != format!("sha256:{}", active.identity)
            || record.source_generation != active.generation
            || seed_identity["invocation_digest"] != record.invocation_digest
            || seed_identity["semantic_env_digest"] != record.semantic_env_digest
            || !namespace_clean(owner)
            || !owner_directory.unchanged()
            || !directory.unchanged()
            || !blob.unchanged()
        {
            return Err(data::invalid("native_guest_prebound_not_frozen"));
        }
        let held = blob.hold()?;
        Ok(Self {
            blob,
            held,
            owner: owner_directory,
            directory,
            record,
        })
    }

    pub fn unchanged(&self) -> bool {
        self.owner.unchanged()
            && self.directory.unchanged()
            && self.held.unchanged()
            && namespace_clean(&self.owner.path)
    }
    pub fn blob(&self) -> &Blob {
        &self.blob
    }
    pub fn workload(&self) -> Workload {
        self.record.workload
    }
    pub fn main_verification_key(&self) -> &str {
        &self.record.launch_verification_key
    }
    /// SHA-256 of the immutable projection record bytes. A workload's
    /// domain-separated semantic projection digest is a separate input.
    pub fn projection_record_digest(&self) -> &str {
        &self.record.projection_digest
    }
    pub fn owner(&self) -> &Path {
        &self.owner.path
    }
}

fn namespace_clean(owner: &Path) -> bool {
    ![".prebound.stage.json", ".prebound.write.json"]
        .iter()
        .any(|name| fsio::lexists(&directory(owner).join(name)))
        && !["native-process-supervision-v1", "process-custody-v1"]
            .iter()
            .any(|name| fsio::lexists(&owner.join(name)))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) fn fixture() -> (tempfile::TempDir, Active, Value) {
    tests::fixture()
}
