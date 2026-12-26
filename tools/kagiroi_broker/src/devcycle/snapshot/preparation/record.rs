//! The canonical preparation description is shared by its producer and reader.
//! Source descriptions are historical metadata, never authority to reread or
//! mutate those mutable source paths during recovery.
use super::{authentication, checked_relative, data, fsio};
use crate::{
    devcycle,
    native_resources::{DeviceRule, DirectoryBinding, IdentityMismatch},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reference {
    pub path: PathBuf,
    pub digest: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Source {
    pub relative: PathBuf,
    pub source: PathBuf,
    pub source_identity: data::Identity,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Limits {
    max_file_bytes: u64,
    max_total_bytes: u64,
    max_nodes: usize,
    max_depth: usize,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    schema: String,
    contract: String,
    state: String,
    pub active: Reference,
    action_id: String,
    lease_epoch: u64,
    owner_nonce: String,
    owner_pid: u32,
    pub source_generation: String,
    admission_generation: String,
    cycle_id: String,
    workspace: PathBuf,
    artifact_root: PathBuf,
    pub owner: DirectoryBinding,
    pub original_root: DirectoryBinding,
    original_writer: devcycle::writer::Claim,
    pub cycles: DirectoryBinding,
    pub temporary: PathBuf,
    pub canonical: PathBuf,
    pub invalidated: PathBuf,
    pub candidate: Reference,
    pub files: Vec<Source>,
    pub directories: Vec<Source>,
    manifest: String,
    limits: Limits,
    planned_total_bytes: u64,
    copy_contents: String,
    effect_class: String,
    role: String,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
    authentication: authentication::Authentication,
}

pub(crate) struct Expected<'a> {
    pub workspace: &'a Path,
    pub artifact: &'a Path,
    pub owner_root: &'a Path,
    pub action: &'a str,
    pub epoch: u64,
    pub nonce: &'a str,
    pub admission_generation: &'a str,
    pub active_path: &'a Path,
    pub active_digest: &'a str,
    pub owner_pid: u32,
    pub writer: &'a devcycle::writer::Claim,
    pub root: &'a DirectoryBinding,
    /// The owner directory as observed now.
    pub owner: &'a DirectoryBinding,
    /// The device rule `owner` is compared with: `Signed` except for a
    /// bundle that an earlier flight published.
    pub devices: DeviceRule,
    pub copy_key: &'a str,
}

pub(crate) struct Validated {
    pub nodes: BTreeMap<PathBuf, Option<u64>>,
    pub next_verification_key: String,
}

fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && path.to_str().is_some()
        && data::normalized(path).is_ok_and(|normalized| normalized == path)
}
fn input_identity(identity: &data::Identity, directory: bool) -> bool {
    identity.inode > 0
        && identity.uid == unsafe { libc::geteuid() }
        && identity.mode & 0o022 == 0
        && identity.mode & (libc::S_IFMT as u32)
            == if directory {
                libc::S_IFDIR as u32
            } else {
                libc::S_IFREG as u32
            }
        && if directory {
            identity.nlink > 0
        } else {
            identity.nlink == 1
        }
}
fn nested_input(path: &Path) -> bool {
    path.components().next().is_some_and(|first| {
        super::super::DIRECTORIES
            .iter()
            .any(|name| first.as_os_str() == *name)
    })
}

impl Record {
    pub(crate) fn ordered_nodes(&self) -> Vec<PathBuf> {
        self.directories
            .iter()
            .chain(self.files.iter())
            .map(|entry| entry.relative.clone())
            .chain(std::iter::once("cycle-manifest.json".into()))
            .collect()
    }
    pub(crate) fn validate_for_intent(
        &self,
        owner_root: &Path,
        resources: &crate::native_resources::Resources,
        intent: &Value,
        devices: DeviceRule,
    ) -> io::Result<Validated> {
        let owner = DirectoryBinding::observe(owner_root, true)?;
        let writer = resources
            .development_writer
            .as_ref()
            .ok_or_else(|| data::invalid("snapshot_intent_signed_writer_missing"))?;
        let root = resources
            .development_snapshot
            .as_ref()
            .ok_or_else(|| data::invalid("snapshot_intent_signed_root_missing"))?;
        let copy_key = resources
            .development_copy_key
            .as_deref()
            .ok_or_else(|| data::invalid("snapshot_intent_signed_copy_key_missing"))?;
        let expected = Expected {
            workspace: &self.workspace,
            artifact: &self.artifact_root,
            owner_root,
            action: intent["action_id"]
                .as_str()
                .ok_or_else(|| data::invalid("snapshot_intent_action_missing"))?,
            epoch: intent["lease_epoch"]
                .as_u64()
                .ok_or_else(|| data::invalid("snapshot_intent_epoch_missing"))?,
            nonce: intent["owner_nonce"]
                .as_str()
                .ok_or_else(|| data::invalid("snapshot_intent_nonce_missing"))?,
            admission_generation: &self.admission_generation,
            active_path: Path::new(
                intent["active"]["path"]
                    .as_str()
                    .ok_or_else(|| data::invalid("snapshot_intent_active_path_missing"))?,
            ),
            active_digest: intent["active"]["digest"]
                .as_str()
                .ok_or_else(|| data::invalid("snapshot_intent_active_digest_missing"))?,
            owner_pid: self.owner_pid,
            writer,
            root,
            owner: &owner,
            devices,
            copy_key,
        };
        let validated = self.validate(&expected)?;
        let snapshot = &intent["snapshot"];
        if snapshot["artifact_root"] != json!(self.artifact_root)
            || snapshot["cycle_id"] != self.cycle_id
            || snapshot["temporary_directory"] != json!(self.temporary)
            || snapshot["canonical_directory"] != json!(self.canonical)
            || snapshot["invalidated_directory"] != json!(self.invalidated)
            || intent["candidate_result"]["path"] != json!(self.candidate.path)
            || intent["candidate_result"]["digest"] != self.candidate.digest
            || intent["writer_claim"] != json!(writer)
            || snapshot["original_tree"]["nodes"][""]["identity"] != json!(root.identity)
            || snapshot["original_tree"]["nodes"][""]["created_unix_ns"] != root.created_unix_ns
        {
            return Err(data::invalid("snapshot_intent_preparation_binding_invalid"));
        }
        Ok(validated)
    }
    pub(crate) fn parse(value: &Value) -> io::Result<Self> {
        let record: Self = serde_json::from_value(value.clone())
            .map_err(|_| data::invalid("snapshot_preparation_record_invalid"))?;
        if serde_json::to_value(&record).map_err(io::Error::other)? != *value {
            return Err(data::invalid(
                "snapshot_preparation_record_encoding_invalid",
            ));
        }
        Ok(record)
    }
    pub(crate) fn validate(&self, expected: &Expected<'_>) -> io::Result<Validated> {
        let next_verification_key = authentication::verify(
            &serde_json::to_value(self).map_err(io::Error::other)?,
            expected.copy_key,
            0,
        )?;
        // Recovery validates the signed original plan without reopening mutable inputs.
        let envelope = if self.limits.max_total_bytes == super::super::MULTI_LIVE_BYTES {
            super::super::CopyLimits::MULTI_LIVE
        } else {
            super::super::CopyLimits::STANDARD
        };
        if envelope == super::super::CopyLimits::MULTI_LIVE {
            let paths = self.files.iter().map(|file| file.relative.as_path());
            let scenarios = paths
                .clone()
                .filter(|path| {
                    path.starts_with("live")
                        && path.components().count() == 3
                        && path
                            .file_name()
                            .is_some_and(|name| name == "dev-loop-closeout.json")
                })
                .take(2)
                .count();
            if scenarios < 2
                || !paths
                    .into_iter()
                    .any(|path| path == Path::new("live/development-cycle-live-requirements.json"))
            {
                return Err(data::invalid("snapshot_preparation_contract_invalid"));
            }
        }
        let limits = Limits {
            max_file_bytes: super::super::MAX_FILE,
            max_total_bytes: envelope.bytes,
            max_nodes: if envelope == super::super::CopyLimits::MULTI_LIVE
                && self.limits.max_nodes == super::super::PREVIOUS_MULTI_LIVE_NODES
            {
                // An interrupted publication retains the bound signed by its owner.
                super::super::PREVIOUS_MULTI_LIVE_NODES
            } else {
                envelope.nodes
            },
            max_depth: super::super::tree::MAX_DEPTH,
        };
        if expected.devices.directory(&self.owner) != *expected.owner {
            return Err(IdentityMismatch::error(
                "snapshot_preparation_contract_invalid",
                &self.owner.path,
                expected.devices,
                self.owner.differences(expected.owner, expected.devices),
            ));
        }
        if self.schema != "kagiroi.build_broker.snapshot_preparation.v1"
            || self.contract != "NativeSnapshotPreparationV1"
            || self.state != "original_copy_planned"
            || self.active.path != expected.active_path
            || self.active.digest != expected.active_digest
            || self.action_id != expected.action
            || self.lease_epoch != expected.epoch
            || self.owner_nonce != expected.nonce
            || self.owner_pid != expected.owner_pid
            || self.workspace != expected.workspace
            || self.artifact_root != expected.artifact
            || self.owner.path != expected.owner_root
            || self.original_root != *expected.root
            || self.original_writer != *expected.writer
            || self.admission_generation != expected.admission_generation
            || !data::hex64(&self.source_generation)
            || !devcycle::cycle_id(&json!(self.cycle_id))
            || !self.owner.valid(true)
            || !self.original_root.valid(true)
            || !self.cycles.valid(false)
            || self.cycles.path != super::super::cycles_root(expected.artifact)
            || self.temporary
                != self
                    .cycles
                    .path
                    .join(format!(".{}.{}.tmp", self.cycle_id, self.owner_pid))
            || self.canonical != self.cycles.path.join(&self.cycle_id)
            || self.invalidated
                != self.cycles.path.join(format!(
                    ".invalidated-publication-{}-{}-{}",
                    self.action_id, self.lease_epoch, self.owner_nonce
                ))
            || !absolute(&self.candidate.path)
            || !data::digest(&json!(self.candidate.digest))
            || self.manifest != "cycle-manifest.json"
            || self.limits != limits
            || self.copy_contents != "mutable_until_snapshot_intent"
            || self.effect_class != "local_snapshot_preparation"
            || self.role != "diagnostic_fallback"
            || self.acceptance_eligible
            || self.release_proof
            || self.direct_merge
            || self
                .files
                .len()
                .saturating_add(self.directories.len())
                .saturating_add(2)
                > limits.max_nodes
            || !self
                .files
                .windows(2)
                .all(|pair| pair[0].relative < pair[1].relative)
            || !self
                .directories
                .windows(2)
                .all(|pair| pair[0].relative < pair[1].relative)
        {
            return Err(data::invalid("snapshot_preparation_contract_invalid"));
        }
        let mut nodes = BTreeMap::new();
        for entry in &self.directories {
            checked_relative(&entry.relative)?;
            if !nested_input(&entry.relative)
                || entry.source != expected.artifact.join(&entry.relative)
                || !input_identity(&entry.source_identity, true)
                || nodes.insert(entry.relative.clone(), None).is_some()
            {
                return Err(data::invalid(
                    "snapshot_preparation_directory_description_invalid",
                ));
            }
        }
        let mut total = 0u64;
        let mut candidate = false;
        for entry in &self.files {
            checked_relative(&entry.relative)?;
            let provisional = entry.relative == Path::new("provisional-broker-result.json");
            let expected_source = if provisional {
                self.candidate.path.clone()
            } else {
                expected.artifact.join(&entry.relative)
            };
            if (!provisional
                && !nested_input(&entry.relative)
                && !super::super::FILES
                    .iter()
                    .any(|name| entry.relative == Path::new(name)))
                || entry.source != expected_source
                || !input_identity(&entry.source_identity, false)
                || entry.source_identity.size > limits.max_file_bytes
                || (provisional && entry.source_identity.size > 1 << 20)
                || nodes
                    .insert(entry.relative.clone(), Some(entry.source_identity.size))
                    .is_some()
            {
                return Err(data::invalid(
                    "snapshot_preparation_file_description_invalid",
                ));
            }
            candidate |= provisional;
            total = total
                .checked_add(entry.source_identity.size)
                .filter(|total| *total <= limits.max_total_bytes)
                .ok_or_else(|| data::invalid("snapshot_preparation_input_size_limit"))?;
        }
        if !candidate
            || total != self.planned_total_bytes
            || nodes
                .insert(
                    "cycle-manifest.json".into(),
                    Some(fsio::MAX_RECEIPT_BYTES as u64),
                )
                .is_some()
        {
            return Err(data::invalid("snapshot_preparation_input_roster_invalid"));
        }
        for relative in nodes.keys() {
            let parent = relative.parent().unwrap();
            if !parent.as_os_str().is_empty() && nodes.get(parent) != Some(&None) {
                return Err(data::invalid("snapshot_preparation_parent_not_declared"));
            }
        }
        Ok(Validated {
            nodes,
            next_verification_key,
        })
    }
}
