//! Immutable DevelopmentCycle bundles. A durable abort intent precedes the
//! exclusive rename; failed or uncertain publication retains its frontier.
use crate::bounded_payload_hash as hash;
pub(crate) mod preparation;
pub(crate) mod tree;
pub use preparation::is_preparation_node_name;
/// Bound for readers enumerating the broker's per-node preparation journal.
pub const MAX_PREPARATION_NODES: usize = tree::MAX_NODES;
use super::{Context, NATIVE_REASON, command_plan_only, cycle_id, data, plan};
use crate::{evidence, fsio};
use base64::{Engine, engine::general_purpose::STANDARD};
use data::{Blob, Directory, Identity};
use serde_json::{Value, json};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

pub const MAX_FILE: u64 = 268_435_456;
pub const MAX_TOTAL: u64 = 536_870_912;
/// Files + directories + the generated snapshot root + its manifest.
pub const MAX_NODES: usize = 1_024;
pub const MAX_DEPTH: usize = 64;

// Three live scenarios including storage restart and two Hello runs produced
// 2,074 physical nodes. Keep room for variation in KLog exports within the
// same byte budget.
const MULTI_LIVE_BYTES: u64 = 768 * 1024 * 1024;
const PREVIOUS_MULTI_LIVE_NODES: usize = 2_048;
pub(crate) const MULTI_LIVE_NODES: usize = 3_072;

#[derive(Clone, Copy, PartialEq, Eq)]
struct CopyLimits {
    bytes: u64,
    nodes: usize,
}

/// Reopen the exact live ledger for a warning-only diagnostic. It cannot
/// authorize live acceptance or change a failed operation into a skip.
pub(super) fn merge_warning_report(root: &Path, cycle: &Value) -> io::Result<Value> {
    let report = Blob::read(
        &root.join("live/development-cycle-live-requirements.json"),
        data::INPUT_MAX_BYTES,
        None,
    )?;
    let live = report.json()?;
    let bound = cycle["phases"].as_array().is_some_and(|phases| {
        let mut rows = phases.iter().filter(|p| p["phase"] == "live");
        rows.next().is_some_and(|phase| {
            phase["status"] == "warning"
                && phase["acceptance_eligible"] == false
                && phase["artifact"]["digest"] == report.digest
                && phase["source_generation"] == cycle["source_generation"]
                && phase["blocking_reason"] == live["blocking_reason"]
        }) && rows.next().is_none()
    });
    if !bound
        || cycle["local_merge_with_warnings"] != true
        || cycle["functional_acceptance_eligible"] != false
        || cycle["acceptance_eligible"] != false
        || cycle["release_proof"] != false
        || cycle["structured_terminal_event"]["event"] != "DevelopmentCycleMergeWithWarnings"
        || live["cycle_id"] != cycle["cycle_id"]
        || live["source_generation"] != cycle["source_generation"]
        || !autogenesis_core::cycle_json_contract::local_merge_warnings_only(&live)
    {
        return Err(data::invalid("invalid_local_merge_warning_report"));
    }
    Ok(live)
}

impl CopyLimits {
    const STANDARD: Self = Self {
        bytes: MAX_TOTAL,
        nodes: MAX_NODES,
    };
    const MULTI_LIVE: Self = Self {
        bytes: MULTI_LIVE_BYTES,
        nodes: MULTI_LIVE_NODES,
    };

    fn for_cycle(root: &Path, cycle: &Value) -> io::Result<Self> {
        if cycle["local_merge_with_warnings"] == true {
            // Only actual, independently validated guest results count toward
            // the existing multi-scenario capacity. Skips consume no slots.
            let live = merge_warning_report(root, cycle)?;
            return Ok(
                if live["completed_requirement_count"]
                    .as_u64()
                    .is_some_and(|n| n >= 2)
                {
                    Self::MULTI_LIVE
                } else {
                    Self::STANDARD
                },
            );
        }
        let Some(phase) = cycle["phases"].as_array().and_then(|phases| {
            phases
                .iter()
                .find(|p| p["phase"] == "live" && p["acceptance_eligible"] == true)
        }) else {
            return Ok(Self::STANDARD);
        };
        let report = Blob::read(
            &root.join("live/development-cycle-live-requirements.json"),
            data::INPUT_MAX_BYTES,
            None,
        )?;
        let live = report.json()?;
        let complete = phase["artifact"]["digest"] == report.digest
            && phase["source_generation"] == cycle["source_generation"]
            && live["schema"] == "kagiroi.autogenesis.development_cycle_live_requirements.v1"
            && live["cycle_id"] == cycle["cycle_id"]
            && live["source_generation"] == cycle["source_generation"]
            && live["required"] == true
            && live["acceptance_eligible"] == true;
        if complete && Self::multiple_completed(&live) {
            Ok(Self::MULTI_LIVE)
        } else {
            Ok(Self::STANDARD)
        }
    }

    fn multiple_completed(live: &Value) -> bool {
        let (Some(requirements), Some(results)) =
            (live["requirements"].as_array(), live["results"].as_array())
        else {
            return false;
        };
        let count = results.len();
        let names = requirements
            .iter()
            .filter_map(|r| r["scenario"].as_str())
            .collect::<BTreeSet<_>>();
        let completed = results
            .iter()
            .filter(|r| {
                r["command_result_ok"] == true
                    && r["acceptance_eligible"] == true
                    && r["validation"]["acceptance_eligible"] == true
            })
            .filter_map(|r| r["scenario"].as_str())
            .collect::<BTreeSet<_>>();
        count >= 2
            && requirements.len() == count
            && names.len() == count
            && !names.contains("")
            && names == completed
            && live["required_requirement_count"].as_u64() == Some(count as u64)
            && live["completed_requirement_count"].as_u64() == Some(count as u64)
    }
}

pub const DIRECTORIES: &[&str] = &["gate-plan", "impact", "live", "preflight"];
pub const FILES: &[&str] = &[
    "artifact-hashes.json",
    "artifact-lifecycle-baseline.json",
    "artifact-lifecycle-closeout.json",
    "broker-process-exit-observation.json",
    "current-cycle-reset.json",
    "development-cycle-slo.json",
    "development-cycle.json",
    "generation-preparation.json",
    "github-actions-state.json",
    "goal-current.json",
    "goal-frontier.json",
    "review-decision.json",
    "runtime-env-no-rebuild.json",
    "runtime-env-no-rebuild.log",
];
pub const SIZE_LIMIT: &str = "development_cycle_snapshot_size_limit_exceeded";

pub(crate) fn aborted_result(receipt: &Value) -> Value {
    let mut blocked = receipt.clone();
    blocked["status"] = json!("awaiting_review");
    blocked["blocked"] = json!(true);
    blocked["blocking_reason"] = json!("broker_publication_fence_failed");
    blocked["execution"]["exit_code"] = json!(78);
    blocked["owner_terminal"] = json!({"path":"","digest":"","adoption_snapshot_digest":""});
    blocked
}

pub fn relative(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let path = path
        .strip_prefix(root)
        .map_err(|_| data::invalid("development_snapshot_path_outside_workspace"))?;
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|p| !matches!(p, Component::Normal(_)))
    {
        return Err(data::invalid("development_snapshot_relative_path_invalid"));
    }
    Ok(path.into())
}
pub fn resolve(root: &Path, value: &Value) -> io::Result<PathBuf> {
    let raw = value
        .as_str()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| data::invalid("development_snapshot_path_missing"))?;
    let path = Path::new(raw);
    if path.is_absolute()
        || data::normalized(path)? != path
        || path
            .components()
            .any(|p| !matches!(p, Component::Normal(_)))
    {
        return Err(data::invalid("development_snapshot_path_not_canonical"));
    }
    Ok(root.join(path))
}
pub fn cycles_root(artifact: &Path) -> PathBuf {
    if artifact.file_name().is_some_and(|name| name == "current") {
        artifact.parent().unwrap().join("cycles")
    } else {
        artifact.join("cycles")
    }
}
pub fn json_file(root: &Path, relative: &str) -> io::Result<Value> {
    Blob::read(&root.join(relative), data::INPUT_MAX_BYTES, None)?.json()
}

struct FileImage {
    source: PathBuf,
    identity: Identity,
}
impl FileImage {
    fn inspect(source: &Path) -> io::Result<Self> {
        let m = fs::symlink_metadata(source)?;
        if !m.is_file()
            || m.file_type().is_symlink()
            || m.uid() != unsafe { libc::geteuid() }
            || m.nlink() != 1
            || m.mode() & 0o022 != 0
            || fs::canonicalize(source)? != source
        {
            return Err(data::invalid(
                "development_snapshot_file_not_protected_regular_data",
            ));
        }
        if m.size() > MAX_FILE {
            return Err(data::invalid(SIZE_LIMIT));
        }
        Ok(Self {
            source: source.into(),
            identity: Identity::from(&m),
        })
    }
    fn stream(
        &self,
        mut destination: Option<&mut File>,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<(String, u64)> {
        fence()?;
        let mut input = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&self.source)?;
        if Identity::from(&input.metadata()?) != self.identity {
            return Err(data::invalid(
                "development_snapshot_source_rebound_before_open",
            ));
        }
        let mut sha = hash::Hasher::new()?;
        let mut observed = 0u64;
        let mut buffer = vec![0; 1 << 20];
        loop {
            fence()?;
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            observed = observed
                .checked_add(n as u64)
                .ok_or_else(|| data::invalid(SIZE_LIMIT))?;
            if observed > self.identity.size || observed > MAX_FILE {
                return Err(data::invalid("development_snapshot_source_grew"));
            }
            sha.update(&buffer[..n])?;
            if let Some(output) = destination.as_deref_mut() {
                output.write_all(&buffer[..n])?;
            }
        }
        if observed != self.identity.size
            || Identity::from(&input.metadata()?) != self.identity
            || !self.identity.unchanged(&self.source)
        {
            return Err(data::invalid(
                "development_snapshot_source_changed_during_copy",
            ));
        }
        if let Some(output) = destination {
            crate::fsio::sync_file(output)?;
        }
        fence()?;
        Ok((hex::encode(sha.finalize()?), observed))
    }
}
struct CopyPlan {
    files: BTreeMap<PathBuf, FileImage>,
    directories: BTreeMap<PathBuf, (Directory, Identity)>,
    total: u64,
    limit: u64,
    node_limit: usize,
}
impl CopyPlan {
    #[cfg(test)]
    fn new() -> Self {
        Self::with_limits(CopyLimits::STANDARD)
    }
    fn with_limits(limits: CopyLimits) -> Self {
        Self {
            files: BTreeMap::new(),
            directories: BTreeMap::new(),
            total: 0,
            limit: limits.bytes,
            node_limit: limits.nodes,
        }
    }
    fn add_file(&mut self, source: &Path, relative: PathBuf) -> io::Result<()> {
        preparation::checked_relative(&relative)?;
        self.check_capacity()?;
        let image = FileImage::inspect(source)?;
        self.total = self
            .total
            .checked_add(image.identity.size)
            .filter(|n| *n <= self.limit)
            .ok_or_else(|| data::invalid(SIZE_LIMIT))?;
        if self.files.insert(relative, image).is_some() {
            return Err(data::invalid("development_snapshot_duplicate_source"));
        }
        Ok(())
    }
    fn add_tree(&mut self, source: &Path, relative: PathBuf) -> io::Result<()> {
        // The read-only physical roster includes its root as the empty path.
        // Prepared allocations still require a nonempty relative path.
        if !relative.as_os_str().is_empty() {
            preparation::checked_relative(&relative)?;
        }
        self.check_capacity()?;
        let directory = Directory::protected(source)?;
        let identity = Identity::at(source)?;
        if self
            .directories
            .insert(relative.clone(), (directory, identity.clone()))
            .is_some()
        {
            return Err(data::invalid("development_snapshot_duplicate_tree"));
        }
        let mut children = fs::read_dir(source)?
            .take(self.node_limit + 1)
            .map(|e| e.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        if children.len() > self.node_limit {
            return Err(data::invalid("snapshot_tree_roster_limit_exceeded"));
        }
        children.sort();
        for child in children {
            let child_relative = relative.join(child.file_name().unwrap());
            if fs::symlink_metadata(&child)?.is_dir() {
                self.add_tree(&child, child_relative)?;
            } else {
                self.add_file(&child, child_relative)?;
            }
        }
        if !identity.unchanged(source) {
            return Err(data::invalid(
                "development_snapshot_tree_changed_during_preflight",
            ));
        }
        Ok(())
    }
    fn check_capacity(&self) -> io::Result<()> {
        if self.files.len() + self.directories.len() >= self.node_limit {
            return Err(data::invalid("snapshot_tree_roster_limit_exceeded"));
        }
        Ok(())
    }
    fn check_complete_capacity(&self) -> io::Result<()> {
        if self.files.len() + self.directories.len() + 2 > self.node_limit {
            return Err(data::invalid("snapshot_tree_roster_limit_exceeded"));
        }
        Ok(())
    }
    fn unchanged(&self) -> bool {
        self.files.values().all(|f| f.identity.unchanged(&f.source))
            && self
                .directories
                .values()
                .all(|(d, i)| d.unchanged() && i.unchanged(&d.path))
    }
}

#[derive(Clone)]
pub struct Closeout {
    pub cycle: Value,
    pub observation: Value,
    pub plan_only: bool,
    snapshot_files: Vec<(PathBuf, Identity)>,
    snapshot_directories: Vec<(PathBuf, Identity)>,
}
impl Closeout {
    #[cfg(test)]
    pub(crate) fn empty_for_tests() -> Self {
        Self {
            cycle: Value::Null,
            observation: Value::Null,
            plan_only: false,
            snapshot_files: Vec::new(),
            snapshot_directories: Vec::new(),
        }
    }
    pub fn snapshot_unchanged(&self) -> bool {
        self.snapshot_files
            .iter()
            .chain(self.snapshot_directories.iter())
            .all(|(path, identity)| identity.unchanged(path))
    }
}
pub fn validate_closeout(
    read_root: &Path,
    artifact: &Path,
    workspace: &Path,
    generation: &str,
    receipt: &Value,
) -> io::Result<Closeout> {
    let cycle = json_file(read_root, "development-cycle.json")?;
    let slo = json_file(read_root, "development-cycle-slo.json")?;
    let observation = json_file(read_root, "broker-process-exit-observation.json")?;
    let review = json_file(read_root, "review-decision.json")?;
    if !cycle_id(&cycle["cycle_id"])
        || cycle["cycle_id"] != slo["cycle_id"]
        || cycle["cycle_id"] != observation["cycle_id"]
    {
        return Err(data::invalid("development_snapshot_cycle_identity_invalid"));
    }
    let command = receipt["command"]
        .as_array()
        .ok_or_else(|| data::invalid("development_snapshot_command_missing"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(|s| s.as_bytes().to_vec())
                .ok_or_else(|| data::invalid("development_snapshot_command_invalid"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let plan_only = command_plan_only(&command)?;
    if cycle["local_merge_with_warnings"] == true {
        if !super::command::allows_merge_warnings(&command) {
            return Err(data::invalid("unexpected_local_merge_warning_snapshot"));
        }
        merge_warning_report(read_root, &cycle)?;
    }
    let reason = if plan_only {
        "DEVELOPMENT_CYCLE_PLAN_ONLY"
    } else {
        NATIVE_REASON
    };
    let status = if plan_only { "planned" } else { "done" };
    let verdict = if plan_only {
        "diagnostic_planned"
    } else {
        "diagnostic_only"
    };
    for value in [&cycle, &slo, &observation, &review] {
        if value["source_generation"] != format!("sha256:{generation}")
            || value["release_proof"] != false
        {
            return Err(data::invalid(
                "development_snapshot_source_or_proof_mismatch",
            ));
        }
    }
    for value in [&cycle, &slo, &observation] {
        if value["acceptance_eligible"] != false
            || value["role"] != "diagnostic_fallback"
            || value["blocking_reason"] != reason
        {
            return Err(data::invalid("development_snapshot_posture_invalid"));
        }
    }
    for value in [&cycle, &observation] {
        if value["plan_only"] != plan_only
            || value["status"] != status
            || value["verdict"] != verdict
            || value["blocked"] != false
        {
            return Err(data::invalid("development_snapshot_closeout_invalid"));
        }
    }
    if cycle["parent_closeout_accepted"] != false
        || observation["goal_closeout_eligible"] != false
        || observation["terminal_to_process_exit_ms"]
            .as_u64()
            .is_none()
        || receipt["schema"] != "kagiroi.build_flight_broker.v1"
        || receipt["contract"] != "BuildFlightBrokerV1"
        || receipt["status"] != "done"
        || receipt["blocked"] != false
        || receipt["blocking_reason"] != "not_applicable"
        || receipt["acceptance_eligible"] != false
        || receipt["release_proof"] != false
        || receipt["publication_complete"] != false
        || receipt["execution"]["role"] != "owner"
        || receipt["execution"]["exit_code"] != 0
        || receipt["source_generation"]["after"] != generation
    {
        return Err(data::invalid(
            "development_snapshot_provisional_result_invalid",
        ));
    }
    let parent = &receipt["development_cycle_parent_observation"];
    let observation_blob = Blob::read(
        &read_root.join("broker-process-exit-observation.json"),
        data::INPUT_MAX_BYTES,
        None,
    )?;
    if parent
        != &json!({"required":true,"accepted":false,"path":artifact.join("broker-process-exit-observation.json"),"digest":observation_blob.digest.strip_prefix("sha256:").unwrap()})
    {
        return Err(data::invalid(
            "development_snapshot_parent_reference_mismatch",
        ));
    }
    if plan_only {
        let inputs = plan::Inputs::read(read_root)?;
        plan::validate(&cycle, &slo, &inputs, artifact, workspace)?;
        if !inputs.unchanged() {
            return Err(data::invalid("development_snapshot_plan_changed"));
        }
    } else {
        super::reuse::validate(read_root, artifact, workspace, &cycle)?;
    }
    Ok(Closeout {
        cycle,
        observation,
        plan_only,
        snapshot_files: Vec::new(),
        snapshot_directories: Vec::new(),
    })
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub manifest_path: PathBuf,
    pub manifest_digest: String,
    pub cycle_id: String,
    active: Blob,
    candidate: Blob,
    intent: Blob,
    tree: tree::Binding,
    writer: super::writer::Claim,
}
impl Snapshot {
    pub fn reference(&self, workspace: &Path) -> io::Result<Value> {
        Ok(
            json!({"required":true,"path":relative(workspace,&self.manifest_path)?,"digest":self.manifest_digest}),
        )
    }

    /// The result is the exact candidate already copied into the snapshot.
    /// A new timestamped rendering would create a second success identity.
    pub fn decide(&self, context: &Context) -> io::Result<Decision> {
        self.writer.validate_context(context)?;
        self.writer.verify_current()?;
        if !self.active.unchanged() || !self.candidate.unchanged() || !self.intent.unchanged() {
            return Err(data::invalid("development_publication_intent_changed"));
        }
        let intent = self.intent.json()?;
        // The intent is checked in full before this read-only walk and again
        // before the decision is published; inside it, each node checks the
        // constant-size Active only.
        self.tree
            .verify_at(self.manifest_path.parent().unwrap(), &mut || {
                if self.active.unchanged() {
                    Ok(())
                } else {
                    Err(data::invalid("development_publication_tree_fence_changed"))
                }
            })?;
        if !self.intent.unchanged() {
            return Err(data::invalid("development_publication_tree_fence_changed"));
        }
        let candidate = self.candidate.json()?;
        let source = candidate["source_generation"]["after"]
            .as_str()
            .ok_or_else(|| data::invalid("development_publication_source_missing"))?;
        let reference = self.reference(&context.workspace)?;
        validate_manifest(&context.workspace, &reference, source)?;
        let result_path = context.owner_root.join("result.json");
        let publication_path = context.owner_root.join("publication.json");
        let terminal_path = context.owner_root.join("terminal.json");
        let publication = data::encode(&data::unique_json(&evidence::publication(
            &evidence::Publication {
                snapshot: Some(&reference),
                action_id: &context.action,
                source_generation: source,
                epoch: context.epoch,
                nonce: &context.nonce,
                result_path: &result_path.to_string_lossy(),
                result_digest_hex: self.candidate.digest.strip_prefix("sha256:").unwrap(),
                terminal_path: &terminal_path.to_string_lossy(),
                transition: &candidate["authorized_source_transition"],
            },
        ))?);
        let value = json!({"schema":"kagiroi.build_flight_broker.publication_decision.v1","contract":"BuildFlightBrokerV1.PublicationDecisionV1","decision":"abort_unless_owner_terminal_frontier","action_id":context.action,"lease_epoch":context.epoch,"owner_nonce":context.nonce,"active":{"path":self.active.path,"digest":self.active.digest},"snapshot_intent":{"path":self.intent.path,"digest":self.intent.digest},"original_result":{"path":result_path,"digest":self.candidate.digest,"payload_b64":STANDARD.encode(&self.candidate.bytes)},"original_publication":{"path":publication_path,"digest":fsio::sha256_label(&publication),"payload_b64":STANDARD.encode(&publication)},"snapshot_manifest":{"path":reference["path"],"digest":reference["digest"],"invalidated_path":intent["snapshot"]["invalidated_manifest_path"]},"terminal_path":terminal_path,"blocked_result":intent["blocked_result"],"blocked_publication":intent["blocked_publication"],"complete":true,"acceptance_eligible":false,"release_proof":false});
        let path = context.owner_root.join("publication-decision.json");
        for name in [
            "result.json",
            ".result.stage.json",
            ".result.write.json",
            "publication.json",
            ".publication.stage.json",
            ".publication.write.json",
            "terminal.json",
        ] {
            if fsio::lexists(&context.owner_root.join(name)) {
                return Err(data::invalid(
                    "development_publication_frontier_exists_before_decision",
                ));
            }
        }
        if !self.active.unchanged() || !self.candidate.unchanged() || !self.intent.unchanged() {
            return Err(data::invalid(
                "development_publication_inputs_changed_before_decision",
            ));
        }
        fsio::publish_fixed(
            &path,
            &context.owner_root.join(".publication-decision.stage.json"),
            &context.owner_root.join(".publication-decision.write.json"),
            &data::encode(&value),
        )?;
        let decision = Blob::read(&path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if decision.bytes != data::encode(&value)
            || !self.active.unchanged()
            || !self.intent.unchanged()
        {
            return Err(data::invalid("development_publication_decision_rebound"));
        }
        Ok(Decision {
            active: self.active.clone(),
            intent: self.intent.clone(),
            record: decision,
            result: self.candidate.bytes.clone(),
            publication,
            reference,
            tree: self.tree.clone(),
            writer: self.writer.clone(),
        })
    }
}

pub struct Decision {
    active: Blob,
    intent: Blob,
    record: Blob,
    pub result: Vec<u8>,
    pub publication: Vec<u8>,
    reference: Value,
    tree: tree::Binding,
    writer: super::writer::Claim,
}
impl Decision {
    pub(crate) fn retire(
        &self,
        context: &Context,
        active: &crate::scheduler::Active,
        bundle: &super::history::Bundle,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<super::writer::retirement::Retired> {
        fence()?;
        self.writer.validate_context(context)?;
        self.writer.verify_current()?;
        let root = Directory::private(&context.owner_root)?;
        if !bundle.unchanged() {
            return Err(data::invalid(
                "development_publication_tree_changed_before_retirement",
            ));
        }
        // The bundle (its own tree walk included) is checked in full before
        // and after this read-only walk; inside it, the Active only.
        self.tree
            .verify_at(bundle.manifest.path.parent().unwrap(), &mut || {
                if self.active.unchanged() {
                    Ok(())
                } else {
                    Err(data::invalid(
                        "development_publication_tree_changed_before_retirement",
                    ))
                }
            })?;
        let terminal = bundle.terminal.json()?;
        let result = Blob::read(
            &context.owner_root.join("result.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        let publication = Blob::read(
            &context.owner_root.join("publication.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        let intent = self.intent.json()?;
        if bundle.terminal.path != context.owner_root.join("terminal.json")
            || terminal["action_id"] != context.action
            || terminal["lease_epoch"] != context.epoch
            || terminal["owner_nonce"] != context.nonce
            || terminal["snapshot_manifest"] != self.reference
            || result.bytes != self.result
            || publication.bytes != self.publication
            || !bundle.unchanged()
            || !self.active.unchanged()
            || !self.intent.unchanged()
            || !self.record.unchanged()
        {
            return Err(data::invalid(
                "development_publication_retirement_binding_mismatch",
            ));
        }
        for key in ["temporary_directory", "invalidated_directory"] {
            let path =
                Path::new(intent["snapshot"][key].as_str().ok_or_else(|| {
                    data::invalid("development_publication_retirement_path_missing")
                })?);
            if fsio::lexists(path) {
                return Err(data::invalid(
                    "development_publication_retirement_snapshot_duplicated",
                ));
            }
        }
        for name in [
            ".publication-decision.stage.json",
            ".publication-decision.write.json",
            ".snapshot-publication-intent.stage.json",
            ".snapshot-publication-intent.write.json",
        ] {
            if fsio::lexists(&context.owner_root.join(name)) {
                return Err(data::invalid(
                    "development_publication_retirement_partial_frontier",
                ));
            }
        }
        if self.active.digest != active.digest {
            return Err(data::invalid(
                "development_publication_retirement_active_changed",
            ));
        }
        let mut guarded = || {
            fence()?;
            if !root.unchanged() || !self.active.unchanged() || !bundle.unchanged() {
                return Err(data::invalid(
                    "development_publication_retirement_inputs_changed",
                ));
            }
            Ok(())
        };
        let writer = super::writer::retirement::retire(
            &self.active.path,
            active,
            &bundle.terminal,
            &self.writer,
            &mut guarded,
        )?;
        let journals = crate::native_recovery::snapshot::retirement::retire_current_journals(
            &context.owner_root,
            &active.digest,
            &bundle.terminal,
            &self.intent,
            &self.record,
            &mut || {
                guarded()?;
                writer.require_current_closed()
            },
        )?;
        guarded()?;
        writer.require_current_closed()?;
        if !journals.unchanged() {
            return Err(data::invalid(
                "development_publication_retirement_changed_after_terminal",
            ));
        }
        Ok(writer)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Frontier {
    Preflight,
    PreparationDurable,
    RootMoved,
    AllocationBound,
    Copied,
    IntentDurable,
    Renamed,
}

pub(crate) fn publish(
    context: &Context,
    generation: &str,
    candidate_path: &Path,
    active_path: &Path,
    active_digest: &str,
    writer_claim: &super::writer::Claim,
    reserved_root: &crate::native_resources::DirectoryBinding,
    signer: &preparation::authentication::CopySigner,
) -> io::Result<Snapshot> {
    publish_with(
        context,
        generation,
        candidate_path,
        active_path,
        active_digest,
        writer_claim,
        reserved_root,
        signer,
        |_| Ok(()),
    )
}
fn publish_with(
    context: &Context,
    generation: &str,
    candidate_path: &Path,
    active_path: &Path,
    active_digest: &str,
    writer_claim: &super::writer::Claim,
    reserved_root: &crate::native_resources::DirectoryBinding,
    signer: &preparation::authentication::CopySigner,
    mut hook: impl FnMut(Frontier) -> io::Result<()>,
) -> io::Result<Snapshot> {
    writer_claim.validate_context(context)?;
    writer_claim.verify_current()?;
    tree::verify_empty(&context.owner_root, reserved_root)?;
    let artifact = Directory::protected(&context.artifact)?;
    relative(&context.workspace, &context.artifact)?;
    let owner = Directory::private(&context.owner_root)?;
    let active = Blob::read(active_path, 1 << 20, Some(0o600))?;
    let active_value = active.json()?;
    if active.digest != active_digest
        || active_value["schema"] != "kagiroi.build_flight_broker.active.v2"
        || active_value["action_id"] != context.action
        || active_value["lease_epoch"] != context.epoch
        || active_value["owner_nonce"] != context.nonce
        || active_value["source_generation"] != context.admission_generation
        || active_value["pid"] != std::process::id()
        || active_value["owner_evidence_root"] != json!(context.owner_root)
    {
        return Err(data::invalid("development_snapshot_active_binding_invalid"));
    }
    for (key, name) in [
        ("result_path", "result.json"),
        ("publication_path", "publication.json"),
        ("terminal_path", "terminal.json"),
    ] {
        if active_value[key] != json!(context.owner_root.join(name))
            || fsio::lexists(&context.owner_root.join(name))
        {
            return Err(data::invalid("development_snapshot_owner_frontier_exists"));
        }
    }
    let intent_path = context.owner_root.join("snapshot-publication-intent.json");
    let intent_stage = context
        .owner_root
        .join(".snapshot-publication-intent.stage.json");
    let intent_write = context
        .owner_root
        .join(".snapshot-publication-intent.write.json");
    if [&intent_path, &intent_stage, &intent_write]
        .iter()
        .any(|p| fsio::lexists(p))
    {
        return Err(data::invalid("development_snapshot_intent_frontier_exists"));
    }
    let candidate = Blob::read(candidate_path, 1 << 20, Some(0o600))?;
    let receipt = candidate.json()?;
    let closeout = validate_closeout(
        &context.artifact,
        &context.artifact,
        &context.workspace,
        generation,
        &receipt,
    )?;
    let id = closeout.cycle["cycle_id"].as_str().unwrap().to_string();
    let mut copy =
        CopyPlan::with_limits(CopyLimits::for_cycle(&context.artifact, &closeout.cycle)?);
    for name in DIRECTORIES {
        let path = context.artifact.join(name);
        if fsio::lexists(&path) {
            copy.add_tree(&path, (*name).into())?;
        }
    }
    for name in FILES {
        let path = context.artifact.join(name);
        if fsio::lexists(&path) {
            copy.add_file(&path, (*name).into())?;
        }
    }
    copy.add_file(candidate_path, "provisional-broker-result.json".into())?;
    // Include the generated root and manifest before creating any copy or
    // preparation record. The signed preparation rechecks this same bound.
    copy.check_complete_capacity()?;
    // Preserve the ordinary manifest and signed plan whenever they fit.
    if copy.total <= MAX_TOTAL && copy.files.len() + copy.directories.len() + 2 <= MAX_NODES {
        copy.limit = MAX_TOTAL;
        copy.node_limit = MAX_NODES;
    }
    hook(Frontier::Preflight)?;
    if !copy.unchanged()
        || !candidate.unchanged()
        || !active.unchanged()
        || !artifact.unchanged()
        || !owner.unchanged()
    {
        return Err(data::invalid(
            "development_snapshot_input_changed_after_preflight",
        ));
    }
    let cycles = cycles_root(&context.artifact);
    if !fsio::lexists(&cycles) {
        fs::DirBuilder::new().mode(0o700).create(&cycles)?;
        fsio::fsync_dir(cycles.parent().unwrap())?;
    }
    let cycles_identity = Directory::protected(&cycles)?;
    let canonical = cycles.join(&id);
    let temporary = cycles.join(format!(".{id}.{}.tmp", std::process::id()));
    let invalidated = cycles.join(format!(
        ".invalidated-publication-{}-{}-{}",
        context.action, context.epoch, context.nonce
    ));
    if [&canonical, &temporary, &invalidated]
        .iter()
        .any(|p| fsio::lexists(p))
    {
        return Err(data::invalid("development_snapshot_destination_exists"));
    }
    let mut preparation_fence = || {
        writer_claim.verify_current()?;
        if active.unchanged()
            && candidate.unchanged()
            && owner.unchanged()
            && artifact.unchanged()
            && cycles_identity.unchanged()
        {
            Ok(())
        } else {
            Err(data::invalid(
                "development_snapshot_preparation_owner_changed",
            ))
        }
    };
    let preparation = preparation::Preparation::create(
        context,
        generation,
        &id,
        &candidate,
        &active,
        writer_claim,
        reserved_root,
        &copy,
        signer,
        &mut preparation_fence,
    )?;
    hook(Frontier::PreparationDurable)?;
    tree::move_empty(&context.owner_root, reserved_root, &temporary, &mut || {
        preparation_fence()?;
        if !preparation.blob.unchanged() {
            return Err(data::invalid("development_snapshot_preparation_changed"));
        }
        writer_claim.verify_current()?;
        if active.unchanged() && candidate.unchanged() && copy.unchanged() && owner.unchanged() {
            Ok(())
        } else {
            Err(data::invalid(
                "development_snapshot_owner_changed_before_tree_move",
            ))
        }
    })?;
    let temporary_identity = Directory::private(&temporary)?;
    preparation.check(true)?;
    hook(Frontier::RootMoved)?;
    let mut allocations = Vec::new();
    for path in copy.directories.keys() {
        allocations.push(preparation.create_directory(path, signer, &mut preparation_fence)?);
        hook(Frontier::AllocationBound)?;
    }
    let mut files = Vec::new();
    for (relative, image) in &copy.files {
        let path = temporary.join(relative);
        let output = preparation.create_file(relative, signer, &mut preparation_fence)?;
        hook(Frontier::AllocationBound)?;
        let (digest, size) = {
            // The observer keeps its original descriptor while the copy uses
            // another descriptor for that same file. Every chunk checks both
            // the still-owned inode/path and the owner/writer fence.
            let mut target = output.file.try_clone()?;
            image.stream(Some(&mut target), &mut || {
                preparation_fence()?;
                output.check()
            })?
        };
        output.check()?;
        allocations.push(output.record.clone());
        drop(output);
        if FileImage::inspect(&path)?.stream(None, &mut preparation_fence)?
            != (digest.clone(), size)
        {
            return Err(data::invalid("development_snapshot_copy_readback_mismatch"));
        }
        files.push(json!({"path":relative,"sha256":digest,"size":size}));
    }
    for relative in copy.directories.keys().rev() {
        fsio::fsync_dir(&temporary.join(relative))?;
    }
    if !copy.unchanged() {
        return Err(data::invalid(
            "development_snapshot_input_changed_during_copy",
        ));
    }
    let receipt_entry = files
        .iter()
        .find(|e| e["path"] == "provisional-broker-result.json")
        .unwrap()
        .clone();
    let external = relative(&context.workspace, candidate_path).ok();
    let manifest = json!({"schema":"kagiroi.autogenesis.development_cycle_snapshot.v2","cycle_id":id,"source_generation":closeout.cycle["source_generation"],"artifact_root":relative(&context.workspace,&context.artifact)?,"git":closeout.cycle.get("git").cloned().unwrap_or(Value::Null),"copy_limits":{"max_file_bytes":MAX_FILE,"max_total_bytes":copy.limit,"observed_total_bytes":copy.total},"files":files,"file_count":files.len(),"provisional_broker_result":receipt_entry,"external_provisional_result":{"path":external,"scope":if external.is_some(){"repo_relative"}else{"git_common_shared_state"},"sha256":receipt_entry["sha256"],"size":receipt_entry["size"]},"release_proof":false,"acceptance_eligible":false,"binding_pending":true,"role":"provisional_native_diagnostic_snapshot","blocking_reason":NATIVE_REASON});
    let temporary_manifest = temporary.join("cycle-manifest.json");
    let manifest_bytes = data::encode(&manifest);
    let mut manifest_output = preparation.create_file(
        Path::new("cycle-manifest.json"),
        signer,
        &mut preparation_fence,
    )?;
    hook(Frontier::AllocationBound)?;
    preparation_fence()?;
    manifest_output.check()?;
    manifest_output.file.write_all(&manifest_bytes)?;
    crate::fsio::sync_file(&manifest_output.file)?;
    manifest_output.check()?;
    allocations.push(manifest_output.record.clone());
    drop(manifest_output);
    let manifest_blob = Blob::read(&temporary_manifest, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    if manifest_blob.bytes != manifest_bytes {
        return Err(data::invalid("development_snapshot_manifest_copy_changed"));
    }
    preparation.check_complete_allocations(&allocations)?;
    let tree_fence = || {
        writer_claim.verify_current()?;
        if active.unchanged() && candidate.unchanged() && copy.unchanged() && owner.unchanged() {
            Ok(())
        } else {
            Err(data::invalid("development_snapshot_tree_owner_changed"))
        }
    };
    // Inside a read-only walk each node checks only the constant-size inputs.
    // The walk performs no effect; the complete fence (every copied source
    // identity) runs immediately before and after it, and before each effect.
    let walk_fence = || {
        writer_claim.verify_current()?;
        if active.unchanged() && candidate.unchanged() && owner.unchanged() {
            Ok(())
        } else {
            Err(data::invalid("development_snapshot_tree_owner_changed"))
        }
    };
    tree_fence()?;
    let original_tree = tree::Binding::capture(&temporary, &mut || walk_fence())?;
    tree_fence()?;
    preparation.check_complete_allocations(&allocations)?;
    for file in manifest["files"].as_array().unwrap() {
        original_tree.require_file(
            Path::new(file["path"].as_str().unwrap()),
            &format!("sha256:{}", file["sha256"].as_str().unwrap()),
            file["size"].as_u64().unwrap(),
        )?;
    }
    original_tree.require_file(
        Path::new("cycle-manifest.json"),
        &manifest_blob.digest,
        manifest_blob.bytes.len() as u64,
    )?;
    tree::verify_root_at(reserved_root, &temporary)?;
    original_tree.require_roster(
        &copy
            .files
            .keys()
            .cloned()
            .chain(std::iter::once(PathBuf::from("cycle-manifest.json")))
            .collect(),
        &copy
            .directories
            .keys()
            .cloned()
            .chain(std::iter::once(PathBuf::new()))
            .collect(),
    )?;
    hook(Frontier::Copied)?;
    let manifest_path = canonical.join("cycle-manifest.json");
    let blocked = aborted_result(&receipt);
    let blocked_bytes = data::encode(&blocked);
    let blocked_digest = fsio::sha256_label(&blocked_bytes);
    let result_path = context.owner_root.join("result.json");
    let publication_path = context.owner_root.join("publication.json");
    let terminal_path = context.owner_root.join("terminal.json");
    let transition = &receipt["authorized_source_transition"];
    let publication_generation = if transition["accepted"] == true {
        generation
    } else {
        &context.admission_generation
    };
    let publication_raw = evidence::publication(&evidence::Publication {
        snapshot: None,
        action_id: &context.action,
        source_generation: publication_generation,
        epoch: context.epoch,
        nonce: &context.nonce,
        result_path: &result_path.to_string_lossy(),
        result_digest_hex: blocked_digest.strip_prefix("sha256:").unwrap(),
        terminal_path: &terminal_path.to_string_lossy(),
        transition,
    });
    let blocked_publication = data::encode(&data::unique_json(&publication_raw)?);
    let mut intent = json!({"schema":"kagiroi.build_flight_broker.snapshot_publication_intent.v1","contract":"BuildFlightBrokerV1.SnapshotPublicationIntentV1","intent":"abort_unless_publication_decision","action_id":context.action,"lease_epoch":context.epoch,"owner_nonce":context.nonce,"active":{"path":active_path,"digest":active_digest},"snapshot":{"artifact_root":context.artifact,"cycle_id":id,"temporary_directory":temporary,"temporary_manifest_path":temporary_manifest,"canonical_directory":canonical,"canonical_manifest_path":manifest_path,"manifest_digest":manifest_blob.digest,"invalidated_directory":invalidated,"invalidated_manifest_path":invalidated.join("cycle-manifest.json"),"original_tree":original_tree},"writer_claim":writer_claim,"candidate_result":{"path":candidate_path,"digest":candidate.digest,"payload_b64":STANDARD.encode(&candidate.bytes)},"blocked_result":{"path":result_path,"digest":blocked_digest,"payload_b64":STANDARD.encode(&blocked_bytes),"verdict":{"status":"awaiting_review","blocked":true,"blocking_reason":"broker_publication_fence_failed","exit_code":78}},"blocked_publication":{"path":publication_path,"digest":fsio::sha256_label(&blocked_publication),"payload_b64":STANDARD.encode(&blocked_publication),"snapshot_required":false},"terminal_path":terminal_path,"complete":true,"acceptance_eligible":false,"release_proof":false});
    signer.sign(&mut intent)?;
    tree_fence()?;
    original_tree.verify_at(&temporary, &mut || walk_fence())?;
    tree_fence()?;
    if !copy.unchanged()
        || !active.unchanged()
        || !candidate.unchanged()
        || !manifest_blob.unchanged()
        || !temporary_identity.unchanged()
        || !cycles_identity.unchanged()
        || !owner.unchanged()
    {
        return Err(data::invalid(
            "development_snapshot_input_changed_before_intent",
        ));
    }
    fsio::publish_fixed(
        &intent_path,
        &intent_stage,
        &intent_write,
        &data::encode(&intent),
    )?;
    let intent_blob = Blob::read(&intent_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    if intent_blob.bytes != data::encode(&intent) {
        return Err(data::invalid(
            "development_snapshot_intent_changed_after_publication",
        ));
    }
    let publication_fence = || {
        tree_fence()?;
        if intent_blob.unchanged() {
            Ok(())
        } else {
            Err(data::invalid(
                "development_snapshot_intent_changed_before_rename",
            ))
        }
    };
    hook(Frontier::IntentDurable)?;
    if !copy.unchanged()
        || !active.unchanged()
        || !manifest_blob.unchanged()
        || !temporary_identity.unchanged()
        || !cycles_identity.unchanged()
    {
        return Err(data::invalid(
            "development_snapshot_input_changed_after_intent",
        ));
    }
    publication_fence()?;
    original_tree.locate(&[&temporary, &canonical, &invalidated], &mut || {
        walk_fence()
    })?;
    // Reads inside the verification walks use the constant-size fence; the
    // rename itself is preceded and followed by the complete one.
    original_tree.move_to_guarded(&temporary, &canonical, &mut || walk_fence(), &mut || {
        publication_fence()
    })?;
    hook(Frontier::Renamed)?;
    publication_fence()?;
    fsio::fsync_dir(&cycles)?;
    if !active.unchanged() || !cycles_identity.unchanged() {
        return Err(data::invalid(
            "development_snapshot_owner_changed_after_rename",
        ));
    }
    let committed = Blob::read(&manifest_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    if committed.bytes != manifest_blob.bytes {
        return Err(data::invalid(
            "development_snapshot_manifest_changed_after_rename",
        ));
    }
    let snapshot = Snapshot {
        manifest_path,
        manifest_digest: committed.digest,
        cycle_id: id,
        active,
        candidate,
        intent: intent_blob,
        tree: original_tree,
        writer: writer_claim.clone(),
    };
    validate_manifest(
        &context.workspace,
        &snapshot.reference(&context.workspace)?,
        generation,
    )?;
    Ok(snapshot)
}

pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())
        .map_err(|_| data::invalid("snapshot_rename_nul"))?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())
        .map_err(|_| data::invalid("snapshot_rename_nul"))?;
    #[cfg(target_os = "macos")]
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        // musl does not expose libc::renameat2. The kernel operation keeps
        // exactly the same atomic no-replace semantics on GNU and musl.
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let result = -1;
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Verify every listed byte and the complete physical roster. A substituted
/// entry, orphan extra file or symlink cannot inherit the manifest's digest.
pub fn validate_manifest(
    workspace: &Path,
    reference: &Value,
    generation: &str,
) -> io::Result<(Blob, Value, PathBuf, Closeout)> {
    let path = resolve(workspace, &reference["path"])?;
    validate_manifest_at(workspace, reference, generation, &path, Payload::Stream)
}

/// How a manifest entry's bytes are checked. Readers stream and hash every
/// listed file. Stale-owner recovery instead supplies the witness of its own
/// complete verified read of this exact tree; the caller then compares every
/// current byte with that read (`tree::Grade::Content`) before any effect.
#[derive(Clone, Copy)]
pub(crate) enum Payload<'a> {
    Stream,
    Witness(&'a tree::Witness),
}

/// Recovery supplies an exact, independently authenticated tree frontier.
/// The manifest's logical identity remains the original canonical snapshot.
pub(crate) fn validate_manifest_at(
    workspace: &Path,
    reference: &Value,
    generation: &str,
    manifest_path: &Path,
    payload: Payload<'_>,
) -> io::Result<(Blob, Value, PathBuf, Closeout)> {
    if !data::keys(reference, &["required", "path", "digest"])
        || reference["required"] != true
        || !data::digest(&reference["digest"])
    {
        return Err(data::invalid("development_snapshot_reference_invalid"));
    }
    let logical_path = resolve(workspace, &reference["path"])?;
    let manifest_blob = Blob::read(manifest_path, fsio::MAX_RECEIPT_BYTES, None)?;
    let manifest = manifest_blob.json()?;
    if manifest_blob.digest != reference["digest"]
        || !data::keys(
            &manifest,
            &[
                "schema",
                "cycle_id",
                "source_generation",
                "artifact_root",
                "git",
                "copy_limits",
                "files",
                "file_count",
                "provisional_broker_result",
                "external_provisional_result",
                "release_proof",
                "acceptance_eligible",
                "binding_pending",
                "role",
                "blocking_reason",
            ],
        )
        || manifest["schema"] != "kagiroi.autogenesis.development_cycle_snapshot.v2"
        || !cycle_id(&manifest["cycle_id"])
        || manifest["source_generation"] != format!("sha256:{generation}")
        || manifest["release_proof"] != false
        || manifest["acceptance_eligible"] != false
        || manifest["binding_pending"] != true
        || manifest["role"] != "provisional_native_diagnostic_snapshot"
        || manifest["blocking_reason"] != NATIVE_REASON
    {
        return Err(data::invalid("development_snapshot_manifest_invalid"));
    }
    let artifact = resolve(workspace, &manifest["artifact_root"])?;
    Directory::protected(&artifact)?;
    let expected = cycles_root(&artifact)
        .join(manifest["cycle_id"].as_str().unwrap())
        .join("cycle-manifest.json");
    if expected != logical_path {
        return Err(data::invalid("development_snapshot_manifest_path_rebound"));
    }
    let root = manifest_path.parent().unwrap();
    let limits = &manifest["copy_limits"];
    let recorded = match limits["max_total_bytes"].as_u64() {
        Some(MAX_TOTAL) => CopyLimits::STANDARD,
        Some(MULTI_LIVE_BYTES)
            if CopyLimits::for_cycle(root, &json_file(root, "development-cycle.json")?)?
                == CopyLimits::MULTI_LIVE =>
        {
            CopyLimits::MULTI_LIVE
        }
        _ => return Err(data::invalid("development_snapshot_limits_invalid")),
    };
    if !data::keys(
        limits,
        &["max_file_bytes", "max_total_bytes", "observed_total_bytes"],
    ) || limits["max_file_bytes"] != MAX_FILE
    {
        return Err(data::invalid("development_snapshot_limits_invalid"));
    }
    let files = manifest["files"]
        .as_array()
        .ok_or_else(|| data::invalid("development_snapshot_files_missing"))?;
    if manifest["file_count"].as_u64() != Some(files.len() as u64)
        || files.len().saturating_add(2) > recorded.nodes
    {
        return Err(data::invalid("development_snapshot_file_count_mismatch"));
    }
    let root_identity = Directory::private(root)?;
    let mut roster = BTreeSet::new();
    let mut total = 0u64;
    let mut images = Vec::new();
    for entry in files {
        if !data::keys(entry, &["path", "sha256", "size"])
            || !entry["sha256"].as_str().is_some_and(data::hex64)
        {
            return Err(data::invalid("development_snapshot_file_entry_invalid"));
        }
        let path = resolve(root, &entry["path"])?;
        if !roster.insert(path.clone()) || path == manifest_path {
            return Err(data::invalid("development_snapshot_duplicate_entry"));
        }
        let image = FileImage::inspect(&path)?;
        if entry["size"].as_u64() != Some(image.identity.size) {
            return Err(data::invalid("development_snapshot_file_size_mismatch"));
        }
        let (digest, size) = match payload {
            Payload::Stream => image.stream(None, &mut || Ok(()))?,
            Payload::Witness(witness) => witness.verified_file(
                path.strip_prefix(root)
                    .map_err(|_| data::invalid("development_snapshot_entry_outside_tree"))?,
                &image.identity,
            )?,
        };
        if entry["sha256"] != digest {
            return Err(data::invalid("development_snapshot_file_digest_mismatch"));
        }
        total = total
            .checked_add(size)
            .filter(|s| *s <= recorded.bytes)
            .ok_or_else(|| data::invalid(SIZE_LIMIT))?;
        images.push(image);
    }
    if limits["observed_total_bytes"].as_u64() != Some(total) {
        return Err(data::invalid("development_snapshot_total_mismatch"));
    }
    // The manifest itself is bounded independently and is not payload bytes.
    let mut physical = CopyPlan {
        limit: recorded.bytes + fsio::MAX_RECEIPT_BYTES as u64,
        ..CopyPlan::with_limits(recorded)
    };
    physical.add_tree(root, PathBuf::new())?;
    let expected: BTreeSet<_> = roster
        .iter()
        .cloned()
        .chain(std::iter::once(manifest_path.to_path_buf()))
        .collect();
    let actual: BTreeSet<_> = physical.files.values().map(|f| f.source.clone()).collect();
    if expected != actual {
        return Err(data::invalid(
            "development_snapshot_physical_roster_mismatch",
        ));
    }
    let provisional = files
        .iter()
        .find(|entry| entry["path"] == "provisional-broker-result.json")
        .ok_or_else(|| data::invalid("development_snapshot_candidate_missing"))?;
    let external = &manifest["external_provisional_result"];
    if manifest["provisional_broker_result"] != *provisional
        || !data::keys(external, &["path", "scope", "sha256", "size"])
        || external["sha256"] != provisional["sha256"]
        || external["size"] != provisional["size"]
        || match external["scope"].as_str() {
            Some("repo_relative") => resolve(workspace, &external["path"]).is_err(),
            Some("git_common_shared_state") => !external["path"].is_null(),
            _ => true,
        }
    {
        return Err(data::invalid(
            "development_snapshot_candidate_descriptor_invalid",
        ));
    }
    let receipt = json_file(root, "provisional-broker-result.json")?;
    let mut closeout = validate_closeout(root, &artifact, workspace, generation, &receipt)?;
    if closeout.cycle["cycle_id"] != manifest["cycle_id"]
        || !manifest_blob.unchanged()
        || !root_identity.unchanged()
        || !physical.unchanged()
        || images
            .iter()
            .any(|image| !image.identity.unchanged(&image.source))
    {
        return Err(data::invalid(
            "development_snapshot_changed_during_validation",
        ));
    }
    closeout.snapshot_files = physical
        .files
        .values()
        .map(|file| (file.source.clone(), file.identity.clone()))
        .collect();
    closeout.snapshot_directories = physical
        .directories
        .values()
        .map(|(directory, identity)| (directory.path.clone(), identity.clone()))
        .collect();
    Ok((manifest_blob, manifest, artifact, closeout))
}

#[cfg(test)]
mod tests {
    use super::super::{parent, tests::normal_parent_fixture};
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Fixture {
        _temp: tempfile::TempDir,
        context: Context,
        candidate: PathBuf,
        active: Blob,
        writer_claim: super::super::writer::Claim,
        reserved_root: crate::native_resources::DirectoryBinding,
        signer: preparation::authentication::CopySigner,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let context = Context {
                workspace: root.clone(),
                artifact: root.join("current"),
                owner_root: root.join("owner"),
                action: "a".repeat(64),
                epoch: 1,
                nonce: "b".repeat(64),
                admission_generation: "c".repeat(64),
                owner_episode_digest: format!("sha256:{}", "d".repeat(64)),
                semantic_env_digest: format!("sha256:{}", "e".repeat(64)),
            };
            normal_parent_fixture(&context, "valid");
            fs::set_permissions(&context.owner_root, fs::Permissions::from_mode(0o700)).unwrap();
            let command: Vec<Vec<u8>> = [
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "dev",
                "--artifact-dir",
                "current",
            ]
            .map(|s| s.as_bytes().to_vec())
            .into();
            let observation = parent::reconcile(
                &context,
                &context.admission_generation,
                0,
                1100,
                &command,
                &parent::History::default(),
            )
            .unwrap();
            assert!(observation.complete);
            let candidate = root.join("candidate.json");
            data::write_json(&candidate,&json!({"schema":"kagiroi.build_flight_broker.v1","contract":"BuildFlightBrokerV1","status":"done","blocked":false,"blocking_reason":"not_applicable","acceptance_eligible":false,"release_proof":false,"publication_complete":false,"execution":{"role":"owner","exit_code":0},"source_generation":{"before":context.admission_generation,"after":context.admission_generation},"owner_terminal":{"path":"","digest":"","adoption_snapshot_digest":""},"authorized_source_transition":{"accepted":false,"contract":"not_applicable","receipt_path":"","receipt_digest":""},"development_cycle_parent_observation":observation.reference(),"command":command.iter().map(|b|String::from_utf8(b.clone()).unwrap()).collect::<Vec<_>>()})).unwrap();
            let active_path = root.join("active.json");
            data::write_json(&active_path,&json!({"schema":"kagiroi.build_flight_broker.active.v2","pid":std::process::id(),"action_id":context.action,"lease_epoch":context.epoch,"owner_nonce":context.nonce,"source_generation":context.admission_generation,"owner_evidence_root":context.owner_root,"result_path":context.owner_root.join("result.json"),"publication_path":context.owner_root.join("publication.json"),"terminal_path":context.owner_root.join("terminal.json")})).unwrap();
            let active = Blob::read(&active_path, 1 << 20, Some(0o600)).unwrap();
            let writers = root.join("writers");
            fs::DirBuilder::new().mode(0o700).create(&writers).unwrap();
            let identity = crate::hostproc::pid_identity(std::process::id() as i32).unwrap();
            let writer = super::super::writer::Writer::acquire(
                &writers,
                &context,
                &"f".repeat(64),
                &identity,
            )
            .unwrap();
            let writer_claim = writer.claim().unwrap();
            let reserved_root = tree::reserve(&context.owner_root).unwrap();
            Self {
                _temp: temp,
                context,
                candidate,
                active,
                writer_claim,
                reserved_root,
                signer: preparation::authentication::CopySigner::new().unwrap(),
            }
        }
        fn publish(&self, hook: impl FnMut(Frontier) -> io::Result<()>) -> io::Result<Snapshot> {
            publish_with(
                &self.context,
                &self.context.admission_generation,
                &self.candidate,
                &self.active.path,
                &self.active.digest,
                &self.writer_claim,
                &self.reserved_root,
                &self.signer,
                hook,
            )
        }
        fn intent(&self) -> Value {
            json_file(&self.context.owner_root, "snapshot-publication-intent.json").unwrap()
        }
    }

    #[test]
    fn preparation_records_root_move_and_each_inode_before_copying_payloads() {
        let fixture = Fixture::new();
        let original_inode = fs::metadata(&fixture.reserved_root.path).unwrap().ino();
        let mut planned = false;
        let mut moved = false;
        let mut allocations = BTreeSet::new();
        let snapshot = fixture
            .publish(|frontier| {
                if frontier == Frontier::PreparationDurable {
                    let plan = json_file(&fixture.context.owner_root, preparation::PLAN)?;
                    assert_eq!(plan["active"]["digest"], fixture.active.digest);
                    assert_eq!(plan["original_root"], json!(fixture.reserved_root));
                    assert_eq!(plan["original_writer"], json!(fixture.writer_claim));
                    assert_eq!(
                        fs::metadata(&fixture.reserved_root.path)?.ino(),
                        original_inode
                    );
                    assert_eq!(fs::read_dir(&fixture.reserved_root.path)?.count(), 0);
                    assert!(!fsio::lexists(Path::new(
                        plan["temporary"].as_str().unwrap()
                    )));
                    planned = true;
                }
                if frontier == Frontier::RootMoved {
                    assert!(planned);
                    let plan = json_file(&fixture.context.owner_root, preparation::PLAN)?;
                    assert_eq!(
                        fs::metadata(Path::new(plan["temporary"].as_str().unwrap()))?.ino(),
                        original_inode
                    );
                    assert!(!fsio::lexists(&fixture.reserved_root.path));
                    moved = true;
                }
                if frontier == Frontier::AllocationBound {
                    assert!(moved);
                    let mut fresh = 0;
                    for entry in fs::read_dir(&fixture.context.owner_root)? {
                        let path = entry?.path();
                        if !path
                            .file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with("snapshot-preparation-node-")
                            || !allocations.insert(path.clone())
                        {
                            continue;
                        }
                        fresh += 1;
                        let record =
                            Blob::read(&path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?.json()?;
                        let data_path = Path::new(record["binding"]["path"].as_str().unwrap());
                        assert_eq!(
                            fs::metadata(data_path)?.ino(),
                            record["binding"]["identity"]["inode"].as_u64().unwrap()
                        );
                        if record["kind"] == "file" {
                            assert_eq!(
                                fs::metadata(data_path)?.len(),
                                0,
                                "allocation must precede every payload write"
                            );
                        }
                    }
                    assert_eq!(fresh, 1);
                }
                Ok(())
            })
            .unwrap();
        assert!(planned && moved && !allocations.is_empty());
        assert_eq!(
            fs::metadata(snapshot.manifest_path.parent().unwrap())
                .unwrap()
                .ino(),
            original_inode
        );
    }

    #[test]
    fn completed_intent_requires_its_final_signature_after_the_valid_allocation_chain() {
        let fixture = Fixture::new();
        fixture.publish(|_| Ok(())).unwrap();
        let resources = crate::native_resources::Resources::default()
            .with_development_writer(Some(fixture.writer_claim.clone()))
            .with_development_snapshot(Some(fixture.reserved_root.clone()))
            .with_development_copy_key(Some(fixture.signer.verification_key().into()));
        let intent = fixture.intent();
        preparation::authenticate_intent(
            &fixture.context.owner_root,
            &resources,
            &intent,
            crate::native_resources::DeviceRule::Signed,
            &mut || Ok(()),
        )
        .unwrap();
        let mut changed = intent.clone();
        changed["authentication"]["signature"] = json!("0".repeat(128));
        let error = preparation::authenticate_intent(
            &fixture.context.owner_root,
            &resources,
            &changed,
            crate::native_resources::DeviceRule::Signed,
            &mut || Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "snapshot_copy_signature_mismatch");
        changed = intent;
        changed["blocked_result"]["verdict"]["exit_code"] = json!(0);
        assert_eq!(
            preparation::authenticate_intent(
                &fixture.context.owner_root,
                &resources,
                &changed,
                crate::native_resources::DeviceRule::Signed,
                &mut || Ok(())
            )
            .unwrap_err()
            .to_string(),
            "snapshot_copy_signature_mismatch"
        );
    }

    #[test]
    fn preparation_rejects_replaced_allocation_or_record_before_payload_write() {
        for mutate_record in [false, true] {
            let fixture = Fixture::new();
            let mut mutated = false;
            let mut foreign = None;
            let result = fixture.publish(|frontier| {
                if frontier != Frontier::AllocationBound || mutated {
                    return Ok(());
                }
                let plan = json_file(&fixture.context.owner_root, preparation::PLAN)?;
                let relative = Path::new(plan["files"][0]["relative"].as_str().unwrap());
                let path = fixture
                    .context
                    .owner_root
                    .join(preparation::node_name(relative)?);
                if !path.is_file() {
                    return Ok(());
                }
                let record = Blob::read(&path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?.json()?;
                let destination = PathBuf::from(record["binding"]["path"].as_str().unwrap());
                assert_eq!(fs::metadata(&destination)?.len(), 0);
                if mutate_record {
                    fs::write(&path, b"{\"foreign\":true}\n")?;
                    foreign = Some((path, b"{\"foreign\":true}\n".to_vec(), destination));
                } else {
                    let saved = fixture.context.owner_root.join("original-empty-allocation");
                    fs::rename(&destination, &saved)?;
                    fs::write(&destination, b"")?;
                    fs::set_permissions(&destination, fs::Permissions::from_mode(0o600))?;
                    foreign = Some((destination, Vec::new(), saved));
                }
                mutated = true;
                Ok(())
            });
            assert!(mutated && result.is_err());
            let (path, bytes, original) = foreign.unwrap();
            assert_eq!(fs::read(path).unwrap(), bytes);
            assert_eq!(fs::metadata(original).unwrap().len(), 0);
            assert!(
                !fixture
                    .context
                    .owner_root
                    .join("snapshot-publication-intent.json")
                    .exists()
            );
        }
    }

    #[test]
    fn snapshot_intent_binds_candidate_and_blocked_payloads_before_immutable_rename() {
        let fixture = Fixture::new();
        let snapshot = fixture
            .publish(|frontier| {
                if frontier == Frontier::IntentDurable {
                    let intent = fixture.intent();
                    assert!(
                        Path::new(intent["snapshot"]["temporary_directory"].as_str().unwrap())
                            .is_dir()
                    );
                    assert!(
                        !Path::new(intent["snapshot"]["canonical_directory"].as_str().unwrap())
                            .exists()
                    );
                    for field in ["candidate_result", "blocked_result", "blocked_publication"] {
                        let bytes = STANDARD
                            .decode(intent[field]["payload_b64"].as_str().unwrap())
                            .unwrap();
                        assert_eq!(fsio::sha256_label(&bytes), intent[field]["digest"]);
                    }
                }
                Ok(())
            })
            .unwrap();
        let (blob, manifest, artifact, closeout) = validate_manifest(
            &fixture.context.workspace,
            &snapshot.reference(&fixture.context.workspace).unwrap(),
            &fixture.context.admission_generation,
        )
        .unwrap();
        assert_eq!(artifact, fixture.context.artifact);
        assert!(!closeout.plan_only);
        assert_eq!(manifest["binding_pending"], true);
        assert_eq!(manifest["acceptance_eligible"], false);
        assert_eq!(manifest["release_proof"], false);
        assert_eq!(
            fixture.intent()["snapshot"]["manifest_digest"],
            snapshot.manifest_digest
        );
        assert!(fixture.publish(|_| Ok(())).is_err());
        assert!(blob.unchanged());
    }

    #[test]
    fn snapshot_preflight_rejects_sizes_and_special_files_before_intent_or_copy() {
        for case in ["file-limit", "total-limit", "symlink", "fifo"] {
            let fixture = Fixture::new();
            let selected = fixture.context.artifact.join("runtime-env-no-rebuild.log");
            match case {
                "file-limit" => File::create(&selected)
                    .unwrap()
                    .set_len(MAX_FILE + 1)
                    .unwrap(),
                "total-limit" => {
                    for name in [
                        "runtime-env-no-rebuild.log",
                        "goal-frontier.json",
                        "current-cycle-reset.json",
                    ] {
                        File::create(fixture.context.artifact.join(name))
                            .unwrap()
                            .set_len(MAX_FILE)
                            .unwrap();
                    }
                }
                "symlink" => std::os::unix::fs::symlink(&fixture.candidate, &selected).unwrap(),
                "fifo" => {
                    let path = std::ffi::CString::new(selected.as_os_str().as_bytes()).unwrap();
                    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
                }
                _ => unreachable!(),
            }
            let started = std::time::Instant::now();
            let result = fixture.publish(|_| Ok(()));
            assert!(result.is_err(), "{case}");
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "{case}"
            );
            assert!(
                !fixture
                    .context
                    .owner_root
                    .join("snapshot-publication-intent.json")
                    .exists()
            );
            assert!(!cycles_root(&fixture.context.artifact).exists());
            assert!(fixture.active.unchanged());
            if case.ends_with("limit") {
                assert_eq!(result.unwrap_err().to_string(), SIZE_LIMIT);
            }
        }
    }

    fn copy_plan(fixture: &Fixture) -> CopyPlan {
        let mut copy = CopyPlan::new();
        for name in DIRECTORIES {
            let path = fixture.context.artifact.join(name);
            if fsio::lexists(&path) {
                copy.add_tree(&path, (*name).into()).unwrap();
            }
        }
        for name in FILES {
            let path = fixture.context.artifact.join(name);
            if fsio::lexists(&path) {
                copy.add_file(&path, (*name).into()).unwrap();
            }
        }
        copy.add_file(&fixture.candidate, "provisional-broker-result.json".into())
            .unwrap();
        copy
    }

    #[test]
    fn completed_live_snapshot_requires_the_bound_report_and_distinct_results() {
        let fixture = Fixture::new();
        let root = &fixture.context.artifact;
        fs::create_dir_all(root.join("live")).unwrap();
        let report = root.join("live/development-cycle-live-requirements.json");
        let results = ["display", "storage"].map(|name| {
            json!({
                "scenario": name, "command_result_ok": true, "acceptance_eligible": true,
                "validation": {"acceptance_eligible": true}
            })
        });
        let mut live = json!({
            "schema": "kagiroi.autogenesis.development_cycle_live_requirements.v1",
            "required": true, "acceptance_eligible": true, "cycle_id": "cycle",
            "source_generation": "source", "required_requirement_count": 2,
            "completed_requirement_count": 2, "requirements": [{"scenario":"display"},{"scenario":"storage"}],
            "results": results
        });
        let select = |value: &Value, generation: &str, bind: bool| {
            data::write_json(&report, value).unwrap();
            let digest = fsio::sha256_label(&fs::read(&report).unwrap());
            let cycle = json!({"cycle_id":"cycle","source_generation": generation,
                "phases":[{"phase":"live","acceptance_eligible":true,"source_generation":generation,
                "artifact":{"digest": if bind {digest} else {String::new()}}}]});
            CopyLimits::for_cycle(root, &cycle).unwrap()
        };
        assert!(select(&live, "source", true) == CopyLimits::MULTI_LIVE);
        assert!(select(&live, "other", true) == CopyLimits::STANDARD);
        assert!(select(&live, "source", false) == CopyLimits::STANDARD);
        live["results"][1]["command_result_ok"] = json!(false);
        assert!(select(&live, "source", true) == CopyLimits::STANDARD);
        live["results"][1] = live["results"][0].clone();
        assert!(select(&live, "source", true) == CopyLimits::STANDARD);
    }

    #[test]
    fn multi_live_snapshot_still_rejects_one_extra_node_or_byte() {
        let fixture = Fixture::new();
        let file = fixture.context.artifact.join("large");
        File::create(&file).unwrap().set_len(MAX_FILE).unwrap();
        let mut copy = CopyPlan::with_limits(CopyLimits::MULTI_LIVE);
        for name in ["one", "two", "three"] {
            copy.add_file(&file, name.into()).unwrap();
        }
        assert_eq!(copy.total, MULTI_LIVE_BYTES);
        let extra = fixture.context.artifact.join("extra");
        fs::write(&extra, b"x").unwrap();
        assert_eq!(
            copy.add_file(&extra, "extra".into())
                .unwrap_err()
                .to_string(),
            SIZE_LIMIT
        );
        let empty = fixture.context.artifact.join("empty");
        fs::write(&empty, []).unwrap();
        for physical_nodes in [2_074, MULTI_LIVE_NODES] {
            for index in copy.files.len()..physical_nodes - 2 {
                copy.add_file(&empty, format!("node-{index}").into())
                    .unwrap();
            }
            copy.check_complete_capacity().unwrap();
        }
        copy.add_file(&empty, "one-more".into()).unwrap();
        assert_eq!(
            copy.check_complete_capacity().unwrap_err().to_string(),
            "snapshot_tree_roster_limit_exceeded"
        );
    }

    #[test]
    fn roster_limit_includes_root_and_manifest_and_rejects_plus_one_before_copy() {
        let fixture = Fixture::new();
        let nodes = fixture.context.artifact.join("preflight/nodes");
        fs::create_dir_all(&nodes).unwrap();
        let base = copy_plan(&fixture);
        let extra = MAX_NODES - (base.files.len() + base.directories.len() + 2);
        for index in 0..extra {
            fs::write(nodes.join(format!("n{index:05}")), b"").unwrap();
        }
        let exact = copy_plan(&fixture);
        assert_eq!(exact.files.len() + exact.directories.len() + 2, MAX_NODES);
        exact.check_complete_capacity().unwrap();
        fs::write(nodes.join("one-more"), b"").unwrap();
        let error = fixture.publish(|_| Ok(())).unwrap_err();
        assert_eq!(error.to_string(), "snapshot_tree_roster_limit_exceeded");
        assert!(!cycles_root(&fixture.context.artifact).exists());
        assert!(!preparation::present(&fixture.context.owner_root).unwrap());
        tree::verify_empty(&fixture.context.owner_root, &fixture.reserved_root).unwrap();
        assert!(fixture.active.unchanged());
    }

    #[test]
    fn exact_file_total_and_depth_bounds_are_preflighted_without_copying() {
        let fixture = Fixture::new();
        let directory = fixture.context.artifact.join("preflight");
        fs::create_dir_all(&directory).unwrap();
        let a = directory.join("a");
        let b = directory.join("b");
        File::create(&a).unwrap().set_len(MAX_FILE).unwrap();
        File::create(&b).unwrap().set_len(MAX_FILE).unwrap();
        let mut exact = CopyPlan::new();
        exact.add_file(&a, "preflight/a".into()).unwrap();
        exact.add_file(&b, "preflight/b".into()).unwrap();
        assert_eq!(exact.total, MAX_TOTAL);
        let extra = directory.join("one-byte");
        fs::write(&extra, b"x").unwrap();
        assert_eq!(
            exact
                .add_file(&extra, "preflight/one-byte".into())
                .unwrap_err()
                .to_string(),
            SIZE_LIMIT
        );
        File::create(&extra).unwrap().set_len(MAX_FILE + 1).unwrap();
        assert_eq!(
            FileImage::inspect(&extra).err().unwrap().to_string(),
            SIZE_LIMIT
        );

        let fixture = Fixture::new();
        let mut relative = PathBuf::from("preflight");
        for _ in 1..MAX_DEPTH {
            relative.push("d");
        }
        assert_eq!(relative.components().count(), MAX_DEPTH);
        fs::create_dir_all(fixture.context.artifact.join(&relative)).unwrap();
        copy_plan(&fixture).check_complete_capacity().unwrap();
        relative.push("one-more");
        fs::create_dir(fixture.context.artifact.join(&relative)).unwrap();
        assert_eq!(
            fixture.publish(|_| Ok(())).unwrap_err().to_string(),
            "snapshot_preparation_relative_path_invalid"
        );
        assert!(!preparation::present(&fixture.context.owner_root).unwrap());
        assert!(!cycles_root(&fixture.context.artifact).exists());
    }

    #[test]
    #[ignore = "copies and hashes 512 MiB (about 30 s); run it when a limit of the snapshot changes"]
    fn publication_and_reader_accept_the_exact_combined_design_bounds() {
        let fixture = Fixture::new();
        let mut relative = PathBuf::from("preflight");
        for _ in 1..MAX_DEPTH - 1 {
            relative.push("d");
        }
        let directory = fixture.context.artifact.join(&relative);
        fs::create_dir_all(&directory).unwrap();
        let before = copy_plan(&fixture);
        let extra = MAX_NODES - (before.files.len() + before.directories.len() + 2);
        assert!(extra >= 2);
        for index in 0..extra {
            fs::write(directory.join(format!("n{index:05}")), b"x").unwrap();
        }
        let a = directory.join("n00000");
        let b = directory.join("n00001");
        OpenOptions::new()
            .write(true)
            .open(&a)
            .unwrap()
            .set_len(MAX_FILE)
            .unwrap();
        let remaining = MAX_TOTAL - copy_plan(&fixture).total;
        assert!(remaining < MAX_FILE);
        OpenOptions::new()
            .write(true)
            .open(&b)
            .unwrap()
            .set_len(1 + remaining)
            .unwrap();
        let exact = copy_plan(&fixture);
        assert_eq!(exact.total, MAX_TOTAL);
        assert_eq!(exact.files.len() + exact.directories.len() + 2, MAX_NODES);
        assert_eq!(
            a.strip_prefix(&fixture.context.artifact)
                .unwrap()
                .components()
                .count(),
            MAX_DEPTH
        );
        let snapshot = fixture.publish(|_| Ok(())).unwrap();
        let (_, manifest, _, _) = validate_manifest(
            &fixture.context.workspace,
            &snapshot.reference(&fixture.context.workspace).unwrap(),
            &fixture.context.admission_generation,
        )
        .unwrap();
        assert_eq!(manifest["copy_limits"]["observed_total_bytes"], MAX_TOTAL);
        let intent = fixture.intent();
        assert_eq!(
            intent["snapshot"]["original_tree"]["nodes"]
                .as_object()
                .unwrap()
                .len(),
            MAX_NODES
        );
        assert!(fixture.active.unchanged());
    }

    #[test]
    fn a_valid_signature_cannot_make_the_previous_node_limit_current() {
        let fixture = Fixture::new();
        let mut original = None;
        let result = fixture.publish(|frontier| {
            if frontier == Frontier::PreparationDurable {
                original = Some(json_file(&fixture.context.owner_root, preparation::PLAN)?);
                return Err(io::Error::new(io::ErrorKind::Interrupted, "before copy"));
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        let original = original.unwrap();
        let owner =
            crate::native_resources::DirectoryBinding::observe(&fixture.context.owner_root, true)
                .unwrap();
        for bound in [MAX_NODES, 16_384] {
            let signer = preparation::authentication::CopySigner::new().unwrap();
            let mut plan = original.clone();
            plan.as_object_mut().unwrap().remove("authentication");
            plan["limits"]["max_nodes"] = json!(bound);
            signer.sign(&mut plan).unwrap();
            preparation::authentication::verify(&plan, signer.verification_key(), 0).unwrap();
            let expected = preparation::record::Expected {
                workspace: &fixture.context.workspace,
                artifact: &fixture.context.artifact,
                owner_root: &fixture.context.owner_root,
                action: &fixture.context.action,
                epoch: fixture.context.epoch,
                nonce: &fixture.context.nonce,
                admission_generation: &fixture.context.admission_generation,
                active_path: &fixture.active.path,
                active_digest: &fixture.active.digest,
                owner_pid: std::process::id(),
                writer: &fixture.writer_claim,
                root: &fixture.reserved_root,
                owner: &owner,
                devices: crate::native_resources::DeviceRule::Signed,
                copy_key: signer.verification_key(),
            };
            let record = preparation::record::Record::parse(&plan).unwrap();
            let result = record.validate(&expected);
            if bound == MAX_NODES {
                assert!(result.is_ok());
            } else {
                assert_eq!(
                    result.err().unwrap().to_string(),
                    "snapshot_preparation_contract_invalid"
                );
            }
        }
        assert_eq!(
            json_file(&fixture.context.owner_root, preparation::PLAN).unwrap(),
            original
        );
        tree::verify_empty(&fixture.context.owner_root, &fixture.reserved_root).unwrap();
    }

    #[test]
    fn snapshot_source_swap_and_rewrite_cannot_cross_the_preflight_fence() {
        for phase in [Frontier::Preflight, Frontier::Copied] {
            let fixture = Fixture::new();
            let selected = fixture.context.artifact.join("runtime-env-no-rebuild.log");
            fs::write(&selected, b"original\n").unwrap();
            let result = fixture.publish(|frontier| {
                if frontier == phase {
                    fs::remove_file(&selected)?;
                    let path = std::ffi::CString::new(selected.as_os_str().as_bytes()).unwrap();
                    if unsafe { libc::mkfifo(path.as_ptr(), 0o600) } != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
            assert!(result.is_err(), "{phase:?}");
            assert!(
                !fixture
                    .context
                    .owner_root
                    .join("snapshot-publication-intent.json")
                    .exists()
            );
            assert!(
                !cycles_root(&fixture.context.artifact)
                    .join("normal-parent")
                    .exists()
            );
        }
    }

    #[test]
    fn snapshot_interruption_keeps_durable_intent_and_owned_tree_for_recovery() {
        for phase in [Frontier::IntentDurable, Frontier::Renamed] {
            let fixture = Fixture::new();
            let result = fixture.publish(|frontier| {
                if frontier == phase {
                    Err(data::invalid("injected-publication-interruption"))
                } else {
                    Ok(())
                }
            });
            assert!(result.is_err());
            let intent = fixture.intent();
            let temporary = Path::new(intent["snapshot"]["temporary_directory"].as_str().unwrap());
            let canonical = Path::new(intent["snapshot"]["canonical_directory"].as_str().unwrap());
            assert_eq!(temporary.is_dir(), phase == Frontier::IntentDurable);
            assert_eq!(canonical.is_dir(), phase == Frontier::Renamed);
            assert!(fixture.active.unchanged());
            assert!(!fixture.context.owner_root.join("terminal.json").exists());
        }
    }

    #[test]
    fn snapshot_tree_writer_and_intent_rebinding_cannot_authorize_a_decision() {
        for phase in [Frontier::IntentDurable, Frontier::Renamed] {
            for case in [
                "empty-directory",
                "file-inode",
                "writer-inode",
                "intent-inode",
            ] {
                let fixture = Fixture::new();
                let result = fixture.publish(|at| {
                    if at != phase {
                        return Ok(());
                    }
                    let intent = fixture.intent();
                    let tree = Path::new(
                        intent["snapshot"][if phase == Frontier::IntentDurable {
                            "temporary_directory"
                        } else {
                            "canonical_directory"
                        }]
                        .as_str()
                        .unwrap(),
                    );
                    if case == "empty-directory" {
                        fs::DirBuilder::new()
                            .mode(0o700)
                            .create(tree.join("foreign-empty"))?;
                    } else {
                        let path = match case {
                            "file-inode" => tree.join("provisional-broker-result.json"),
                            "writer-inode" => PathBuf::from(
                                intent["writer_claim"]["metadata"]["path"].as_str().unwrap(),
                            ),
                            "intent-inode" => fixture
                                .context
                                .owner_root
                                .join("snapshot-publication-intent.json"),
                            _ => unreachable!(),
                        };
                        let bytes = fs::read(&path)?;
                        fs::rename(
                            &path,
                            fixture.context.workspace.join("retained-original-record"),
                        )?;
                        fs::write(&path, &bytes)?;
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
                    }
                    Ok(())
                });
                if let Ok(snapshot) = result {
                    assert!(
                        snapshot.decide(&fixture.context).is_err(),
                        "{phase:?}/{case}"
                    );
                }
                assert!(
                    !fixture
                        .context
                        .owner_root
                        .join("publication-decision.json")
                        .exists(),
                    "{phase:?}/{case}"
                );
                assert!(!fixture.context.owner_root.join("result.json").exists());
                assert!(fixture.active.unchanged());
            }
        }
    }

    #[test]
    fn snapshot_rename_never_replaces_a_destination_that_appeared_after_intent() {
        let fixture = Fixture::new();
        let destination = cycles_root(&fixture.context.artifact).join("normal-parent");
        let result = fixture.publish(|frontier| {
            if frontier == Frontier::IntentDurable {
                fs::create_dir(&destination)?;
                fs::write(destination.join("foreign"), b"retain me\n")?;
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(
            fs::read(destination.join("foreign")).unwrap(),
            b"retain me\n"
        );
        let intent = fixture.intent();
        assert!(Path::new(intent["snapshot"]["temporary_directory"].as_str().unwrap()).is_dir());
        assert!(fixture.active.unchanged());
    }

    #[test]
    fn snapshot_reader_checks_all_payloads_roster_and_posture_even_after_digest_rebinding() {
        for case in ["payload", "extra", "missing", "proof", "path", "duplicate"] {
            let fixture = Fixture::new();
            let snapshot = fixture.publish(|_| Ok(())).unwrap();
            let mut reference = snapshot.reference(&fixture.context.workspace).unwrap();
            let mut manifest = json_file(
                snapshot.manifest_path.parent().unwrap(),
                "cycle-manifest.json",
            )
            .unwrap();
            let root = snapshot.manifest_path.parent().unwrap();
            match case {
                "payload" => fs::write(root.join("development-cycle.json"), b"{}\n").unwrap(),
                "extra" => fs::write(root.join("unlisted"), b"extra\n").unwrap(),
                "missing" => fs::remove_file(root.join("review-decision.json")).unwrap(),
                "proof" => manifest["acceptance_eligible"] = json!(true),
                "path" => manifest["files"][0]["path"] = json!("../candidate.json"),
                "duplicate" => {
                    let entry = manifest["files"][0].clone();
                    manifest["files"].as_array_mut().unwrap().push(entry);
                    manifest["file_count"] = json!(manifest["files"].as_array().unwrap().len());
                }
                _ => unreachable!(),
            }
            if matches!(case, "proof" | "path" | "duplicate") {
                data::write_json(&snapshot.manifest_path, &manifest).unwrap();
                reference["digest"] = json!(fsio::sha256_label(&data::encode(&manifest)));
            }
            assert!(
                validate_manifest(
                    &fixture.context.workspace,
                    &reference,
                    &fixture.context.admission_generation
                )
                .is_err(),
                "{case}"
            );
        }
    }
}
