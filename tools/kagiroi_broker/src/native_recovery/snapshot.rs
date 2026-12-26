//! Classify only an authenticated original DevelopmentCycle snapshot. The
//! original terminal frontier, not the presence of a success candidate or a
//! publication decision alone, separates forward completion from abort.
use super::{Binding, Cleanup, DEADLINE_MS, observed_result, publication::Fixed};
use crate::{
    devcycle, evidence, fsio, protected_data as data, reserved_publication as reserved,
    scheduler::Active,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use data::{Blob, Directory};
use devcycle::snapshot::tree;
use reserved::archive::Archive;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicI32},
};
use tree::Grade;

const ABORT_PLAN: &str = "snapshot-abort-plan.json";
const ABORT_TERMINAL: &str = "snapshot-abort-terminal.json";
mod execution;
mod forward;
mod journal;
mod memo;
mod prepared;
pub mod unpublished;
use journal::Journal;
pub(crate) mod retirement;
pub use retirement::FinalizedAbort;
pub use retirement::finalize_abort;

/// One phase's verified bytes of the original snapshot tree. Created only by
/// a complete read (`TreeMode::Establish`) of the exact signed tree for one
/// Active; never serialized. Shared within the phase by reference count, so
/// the retained bytes exist once and are freed when the phase returns.
pub(crate) struct Witness {
    phase: Arc<Phase>,
    active_digest: String,
}
/// The tree witness of one phase and the memo of its pure validations
/// (`memo::Memo`); both live exactly as long as the phase.
pub(crate) struct Phase {
    tree: tree::Witness,
    memo: Arc<memo::Memo>,
    /// The intent bytes the signed tree binding was parsed from.
    intent: Vec<u8>,
}

/// How a validation discharges the tree-content predicate. Every other
/// predicate is evaluated identically in all three modes.
#[derive(Clone, Copy)]
pub(crate) enum TreeMode<'a> {
    /// Readers: SHA-256 of every byte at every check (unchanged behavior).
    Digest,
    /// Phase entry: one complete hashed read that also retains the bytes.
    Establish,
    /// Phase edges: compare every current byte with the phase's witness.
    Reuse(&'a Witness),
}
impl Witness {
    /// A witness serves only the Active and the exact signed tree it read.
    fn require_for(&self, active_digest: &str, binding: &tree::Binding) -> io::Result<()> {
        if self.active_digest != active_digest || self.phase.tree.binding() != binding {
            return Err(data::invalid("native_snapshot_witness_mismatch"));
        }
        Ok(())
    }
}
enum TreeCheck {
    Digest(tree::Binding),
    Bytes(Arc<Phase>),
}
impl TreeCheck {
    fn memo(&self) -> Option<&memo::Memo> {
        match self {
            Self::Digest(_) => None,
            Self::Bytes(phase) => Some(&phase.memo),
        }
    }
    /// A digest tree is hashed at every grade, exactly as before witnesses.
    fn locate(
        &self,
        slots: &[&Path; 3],
        fence: &mut impl FnMut() -> io::Result<()>,
        grade: Grade,
    ) -> io::Result<PathBuf> {
        match self {
            Self::Digest(binding) => binding.locate(slots, fence),
            Self::Bytes(phase) => phase.tree.locate(slots, fence, grade),
        }
    }
}

/// Copy-chain signatures verified on this thread so far (diagnostic): a phase
/// verifies the chain once at its entry and reuses it at every fence.
pub fn signature_verifications() -> u64 {
    devcycle::snapshot::preparation::authentication::signature_verifications()
}

pub fn eligible(active: &Active) -> bool {
    let seed = &active.value["result_seed"];
    let Some(root) = active.value["owner_repo_root"].as_str() else {
        return false;
    };
    let Some(command) = seed["command"].as_array().and_then(|v| {
        v.iter()
            .map(|a| a.as_str().map(|s| s.as_bytes().to_vec()))
            .collect::<Option<Vec<_>>>()
    }) else {
        return false;
    };
    seed["development_cycle_parent_observation"]["required"] == true
        && seed["artifact_writer"]["required"] == true
        && seed["feedback_only_broker_observation"]["required"] == false
        && active.value["capture"]["required"] == false
        && active.value["wrapper_capsule"]["required"] == false
        && devcycle::artifact_root(Path::new(root), &command).is_ok_and(|p| p.is_some())
}

/// Select the explicit snapshot protocol before custody recovery. The actual
/// original terminal classification is fenced and validated by recover_owner.
pub fn route(active: &Active) -> io::Result<bool> {
    if !eligible(active) {
        return Ok(false);
    }
    let started = publication_started(active)?;
    if !started {
        unpublished::admissible(active)?;
    }
    Ok(true)
}

/// Absence is an explicit pre-publication stage, never a parser fallback.
pub(crate) fn publication_started(active: &Active) -> io::Result<bool> {
    let started = publication_started_at(&active.owner_evidence_root)?;
    if started && unpublished::present(active)? {
        return Err(data::invalid("native_snapshot_conflicting_interruption"));
    }
    Ok(started)
}
pub(super) fn publication_started_at(owner: &Path) -> io::Result<bool> {
    for name in [ABORT_PLAN, forward::PLAN, retirement::PLAN] {
        if Fixed::new(owner, name)?.candidate()?.is_some() {
            return Ok(true);
        }
    }
    let intent = Fixed::owner(owner, "snapshot-publication-intent")?;
    if intent.topology()?.0 == 0 {
        if Fixed::owner(owner, "publication-decision")?.topology()?.0 != 0 {
            return Err(data::invalid(
                "native_snapshot_decision_without_intent_or_plan",
            ));
        }
        return Ok(false);
    }
    Ok(true)
}

pub enum Finalized {
    Abort(FinalizedAbort),
    Forward(forward::Closed),
    Unpublished(unpublished::Finalized),
}
impl Finalized {
    pub fn require_current_closed(&self) -> io::Result<()> {
        match self {
            Self::Abort(proof) => proof.require_current_closed(),
            Self::Forward(proof) => proof.require_current_closed(),
            Self::Unpublished(proof) => proof.require_current_closed(),
        }
    }
}
pub fn recover_owner(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<Finalized> {
    if Fixed::new(&active.owner_evidence_root, ABORT_PLAN)?
        .candidate()?
        .is_some()
    {
        if Fixed::new(&active.owner_evidence_root, forward::PLAN)?
            .candidate()?
            .is_some()
        {
            return Err(data::invalid("native_snapshot_conflicting_recovery_plans"));
        }
        return recover_abort_owner(active_path, active, cleanup, interrupt).map(Finalized::Abort);
    }
    let deadline = crate::hostproc::monotonic_ms() + DEADLINE_MS;
    let binding = Binding::load(active)?;
    binding.fence(active_path, active, interrupt, deadline)?;
    cleanup.require_empty_session()?;
    let saved = forward::saved_original(active)?;
    let original = Original::load(
        active_path,
        active,
        saved.as_ref(),
        TreeMode::Digest,
        &mut || super::check_budget(interrupt, deadline),
    )?;
    let archives = saved.as_ref().and_then(|v| v.get("original_publication"));
    let (_, complete) = original.publications(archives)?;
    if complete {
        forward::recover(
            active_path,
            active,
            cleanup,
            original,
            saved.as_ref(),
            interrupt,
            deadline,
        )
        .map(Finalized::Forward)
    } else if saved.is_none() {
        recover_abort_owner(active_path, active, cleanup, interrupt).map(Finalized::Abort)
    } else {
        Err(data::invalid(
            "native_snapshot_forward_plan_without_terminal",
        ))
    }
}

pub fn recover_abort_owner(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<FinalizedAbort> {
    let terminal = Fixed::new(&active.owner_evidence_root, ABORT_TERMINAL)?;
    if terminal.topology()?.0 != 4 {
        recover_abort(active_path, active, cleanup, interrupt)?;
    }
    let closed = validate_abort(active, cleanup)?;
    super::owner::materialize_failure(active_path, active, cleanup, closed.source(), interrupt)?;
    finalize_abort(active_path, active, cleanup, interrupt)
}

fn decoded(value: &Value) -> io::Result<Vec<u8>> {
    let text = value["payload_b64"]
        .as_str()
        .filter(|s| s.len() <= (fsio::MAX_RECEIPT_BYTES + 2) / 3 * 4)
        .ok_or_else(|| data::invalid("native_snapshot_payload_missing_or_oversized"))?;
    let bytes = STANDARD
        .decode(text)
        .map_err(|_| data::invalid("native_snapshot_payload_encoding_invalid"))?;
    if bytes.len() > fsio::MAX_RECEIPT_BYTES
        || STANDARD.encode(&bytes) != text
        || value["digest"] != fsio::sha256_label(&bytes)
    {
        return Err(data::invalid("native_snapshot_payload_digest_invalid"));
    }
    data::unique_json(&bytes)?;
    Ok(bytes)
}
fn payload(path: &Path, bytes: &[u8]) -> Value {
    json!({"path":path,"digest":fsio::sha256_label(bytes),"payload_b64":STANDARD.encode(bytes)})
}
struct Original {
    binding: Binding,
    owner: Directory,
    intent: Arc<Journal>,
    decision: Option<Arc<Journal>>,
    tree: TreeCheck,
    tree_path: PathBuf,
    paths: [PathBuf; 3],
    inputs: Vec<Blob>,
    normal: BTreeMap<&'static str, Vec<u8>>,
}
impl Original {
    fn load(
        active_path: &Path,
        active: &Active,
        saved_plan: Option<&Value>,
        mode: TreeMode<'_>,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        if !eligible(active) {
            return Err(data::invalid("native_snapshot_command_unselected"));
        }
        fence()?;
        let binding = Binding::load(active)?;
        let resources = &binding.launch.resources;
        let claim = resources
            .development_writer
            .as_ref()
            .ok_or_else(|| data::invalid("native_snapshot_writer_missing"))?;
        claim.validate_active(active)?;
        claim.validate_scheduler_root(active_path)?;
        let original_root = resources
            .development_snapshot
            .as_ref()
            .ok_or_else(|| data::invalid("native_snapshot_root_missing"))?;
        let owner = Directory::private(&active.owner_evidence_root)?;
        // A phase's pure validations are memoized against their exact inputs
        // (`memo::Memo`); readers (Digest) evaluate them directly.
        let memo: Option<Arc<memo::Memo>> = match mode {
            TreeMode::Digest => None,
            TreeMode::Establish => Some(Arc::default()),
            TreeMode::Reuse(witness) => Some(witness.phase.memo.clone()),
        };
        let intent_saved = saved_plan.map(|p| &p["original_intent"]);
        let load_intent =
            || Journal::load(&owner.path, "snapshot-publication-intent", intent_saved);
        let intent = match &memo {
            Some(memo) => memo.journal(
                &owner.path,
                "snapshot-publication-intent",
                intent_saved,
                load_intent,
            )?,
            None => load_intent()?.map(Arc::new),
        }
        .ok_or_else(|| data::invalid("native_snapshot_intent_missing"))?;
        let (value, canonical) = match &memo {
            Some(memo) => memo.json(&intent.bytes)?,
            None => {
                let value = Arc::new(data::unique_json(&intent.bytes)?);
                let canonical = data::encode(&value) == intent.bytes;
                (value, canonical)
            }
        };
        if !data::keys(
            &value,
            &[
                "schema",
                "contract",
                "intent",
                "action_id",
                "lease_epoch",
                "owner_nonce",
                "active",
                "snapshot",
                "writer_claim",
                "authentication",
                "candidate_result",
                "blocked_result",
                "blocked_publication",
                "terminal_path",
                "complete",
                "acceptance_eligible",
                "release_proof",
            ],
        ) || value["schema"] != "kagiroi.build_flight_broker.snapshot_publication_intent.v1"
            || value["contract"] != "BuildFlightBrokerV1.SnapshotPublicationIntentV1"
            || value["intent"] != "abort_unless_publication_decision"
            || value["action_id"] != active.action
            || value["lease_epoch"] != active.epoch
            || value["owner_nonce"] != active.nonce
            || value["active"] != json!({"path":active_path,"digest":active.digest})
            || value["writer_claim"] != serde_json::to_value(claim).map_err(io::Error::other)?
            || value["terminal_path"] != json!(active.terminal_path)
            || value["complete"] != true
            || value["acceptance_eligible"] != false
            || value["release_proof"] != false
            || !canonical
        {
            return Err(data::invalid("native_snapshot_intent_contract_invalid"));
        }
        let mut authenticate = || {
            devcycle::snapshot::preparation::authenticate_intent(
                &owner.path,
                resources,
                &value,
                crate::native_resources::DeviceRule::Signed,
                fence,
            )
        };
        let authenticated_inputs = match &memo {
            Some(memo) => memo.authenticate(
                &owner.path,
                &[&binding.prebound.bytes, &binding.launch.blob.bytes],
                resources.value(),
                &intent.bytes,
                authenticate,
            )?,
            None => authenticate()?,
        };
        let descriptor = &value["candidate_result"];
        if !data::keys(descriptor, &["path", "digest", "payload_b64"])
            || !descriptor["path"].as_str().is_some_and(|p| {
                Path::new(p).is_absolute()
                    && data::normalized(Path::new(p)).is_ok_and(|n| n == Path::new(p))
            })
        {
            return Err(data::invalid(
                "native_snapshot_candidate_descriptor_invalid",
            ));
        }
        let candidate = decoded(descriptor)?;
        let result = data::unique_json(&candidate)?;
        let generation = result["source_generation"]["after"]
            .as_str()
            .filter(|s| data::hex64(s))
            .ok_or_else(|| data::invalid("native_snapshot_generation_invalid"))?;
        let workspace = Path::new(active.value["owner_repo_root"].as_str().unwrap());
        let command = result["command"]
            .as_array()
            .and_then(|v| {
                v.iter()
                    .map(|a| a.as_str().map(|s| s.as_bytes().to_vec()))
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| data::invalid("native_snapshot_command_invalid"))?;
        if result["command"] != active.value["result_seed"]["command"] {
            return Err(data::invalid("native_snapshot_command_changed"));
        }
        let artifact = devcycle::artifact_root(workspace, &command)?
            .ok_or_else(|| data::invalid("native_snapshot_artifact_missing"))?;
        let snapshot = &value["snapshot"];
        let id = snapshot["cycle_id"]
            .as_str()
            .filter(|_| devcycle::cycle_id(&snapshot["cycle_id"]))
            .ok_or_else(|| data::invalid("native_snapshot_cycle_id_invalid"))?;
        let cycles = devcycle::snapshot::cycles_root(&artifact);
        let paths = [
            cycles.join(format!(".{id}.{}.tmp", active.pid)),
            cycles.join(id),
            cycles.join(format!(
                ".invalidated-publication-{}-{}-{}",
                active.action, active.epoch, active.nonce
            )),
        ];
        if !data::keys(
            snapshot,
            &[
                "artifact_root",
                "cycle_id",
                "temporary_directory",
                "temporary_manifest_path",
                "canonical_directory",
                "canonical_manifest_path",
                "manifest_digest",
                "invalidated_directory",
                "invalidated_manifest_path",
                "original_tree",
            ],
        ) || snapshot["artifact_root"] != json!(artifact)
            || !data::digest(&snapshot["manifest_digest"])
            || fsio::lexists(&original_root.path)
        {
            return Err(data::invalid("native_snapshot_namespace_invalid"));
        }
        for (i, prefix) in ["temporary", "canonical", "invalidated"].iter().enumerate() {
            if snapshot[format!("{prefix}_directory")] != json!(paths[i])
                || snapshot[format!("{prefix}_manifest_path")]
                    != json!(paths[i].join("cycle-manifest.json"))
            {
                return Err(data::invalid("native_snapshot_frontier_path_invalid"));
            }
        }
        let parse_binding = || -> io::Result<tree::Binding> {
            serde_json::from_value(snapshot["original_tree"].clone())
                .map_err(|_| data::invalid("native_snapshot_tree_binding_invalid"))
        };
        let slots = [paths[0].as_path(), paths[1].as_path(), paths[2].as_path()];
        let (tree, tree_path) = match mode {
            TreeMode::Digest => {
                let tree_binding = parse_binding()?;
                let path = tree_binding.locate(&slots, fence)?;
                (TreeCheck::Digest(tree_binding), path)
            }
            TreeMode::Establish => {
                let tree_binding = parse_binding()?;
                // Every tree node and every signed record stays open for the
                // phase; refuse before opening any if they cannot all fit.
                tree::require_descriptor_budget(
                    tree_binding.node_count() + authenticated_inputs.len() + 64,
                )?;
                let (path, witness) = tree_binding.locate_witness(&slots, fence)?;
                let phase = Phase {
                    tree: witness,
                    memo: memo.clone().unwrap(),
                    intent: intent.bytes.clone(),
                };
                (TreeCheck::Bytes(Arc::new(phase)), path)
            }
            TreeMode::Reuse(witness) => {
                // The binding is a function of the intent bytes: the same
                // bytes are the binding this witness verified.
                if intent.bytes != witness.phase.intent {
                    witness.require_for(&active.digest, &parse_binding()?)?;
                } else if witness.active_digest != active.digest {
                    return Err(data::invalid("native_snapshot_witness_mismatch"));
                }
                // The single content comparison of this validation follows
                // every other predicate (`Closed::require_current_closed`).
                let path = witness.phase.tree.locate(&slots, fence, Grade::Identity)?;
                (TreeCheck::Bytes(witness.phase.clone()), path)
            }
        };
        if tree_path == paths[2] && saved_plan.is_none() {
            return Err(data::invalid("native_snapshot_unplanned_invalidation"));
        }
        devcycle::snapshot::tree::verify_root_at(original_root, &tree_path)?;
        let reference = json!({"required":true,"path":devcycle::snapshot::relative(workspace,&paths[1].join("cycle-manifest.json"))?,"digest":snapshot["manifest_digest"]});
        let manifest_path = tree_path.join("cycle-manifest.json");
        let validate_manifest = || {
            devcycle::snapshot::validate_manifest_at(
                workspace,
                &reference,
                generation,
                &manifest_path,
                match &tree {
                    TreeCheck::Digest(_) => devcycle::snapshot::Payload::Stream,
                    TreeCheck::Bytes(phase) => devcycle::snapshot::Payload::Witness(&phase.tree),
                },
            )
        };
        let (_, manifest, validated_artifact, closeout) = match tree.memo() {
            Some(memo) => memo.manifest(
                workspace,
                &reference,
                generation,
                &manifest_path,
                validate_manifest,
            )?,
            None => validate_manifest()?,
        };
        if validated_artifact != artifact || manifest["cycle_id"] != id {
            return Err(data::invalid("native_snapshot_manifest_identity_invalid"));
        }
        let copied = Blob::read(
            &tree_path.join("provisional-broker-result.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        if copied.bytes != candidate {
            return Err(data::invalid("native_snapshot_original_candidate_changed"));
        }
        let validate_history = || {
            devcycle::history::validate_snapshot_candidate(
                workspace,
                &owner.path,
                &artifact,
                &tree_path,
                &result,
                &closeout,
                &active.action,
                active.epoch,
                &active.nonce,
            )
        };
        match tree.memo() {
            Some(memo) => memo.history(
                workspace,
                &owner.path,
                &artifact,
                &tree_path,
                &result,
                &active.action,
                active.epoch,
                &active.nonce,
                validate_history,
            )?,
            None => validate_history()?,
        };
        let observed = observed_result::validate_development(
            active,
            &candidate,
            &closeout,
            crate::native_supervision::PolicyRule::recorded_for(active)?,
        )?;
        let blocked_result = data::encode(&devcycle::snapshot::aborted_result(&result));
        let publication = |bytes: &[u8], snapshot: Option<&Value>| -> io::Result<Vec<u8>> {
            Ok(data::encode(&data::unique_json(&evidence::publication(
                &evidence::Publication {
                    snapshot,
                    action_id: &active.action,
                    source_generation: generation,
                    epoch: active.epoch,
                    nonce: &active.nonce,
                    result_path: &active.result_path.to_string_lossy(),
                    result_digest_hex: fsio::sha256_hex(bytes).as_str(),
                    terminal_path: &active.terminal_path.to_string_lossy(),
                    transition: &result["authorized_source_transition"],
                },
            ))?))
        };
        let blocked_publication = publication(&blocked_result, None)?;
        let mut expected_result = payload(&active.result_path, &blocked_result);
        expected_result["verdict"] = json!({"status":"awaiting_review","blocked":true,"blocking_reason":"broker_publication_fence_failed","exit_code":78});
        let mut expected_publication = payload(&active.publication_path, &blocked_publication);
        expected_publication["snapshot_required"] = json!(false);
        if value["blocked_result"] != expected_result
            || value["blocked_publication"] != expected_publication
        {
            return Err(data::invalid("native_snapshot_abort_payload_invalid"));
        }
        let original_publication = publication(&candidate, Some(&reference))?;
        let decision_saved = saved_plan.map(|p| &p["original_decision"]);
        let load_decision = || Journal::load(&owner.path, "publication-decision", decision_saved);
        let decision = match tree.memo() {
            Some(memo) => memo.journal(
                &owner.path,
                "publication-decision",
                decision_saved,
                load_decision,
            )?,
            None => load_decision()?.map(Arc::new),
        };
        if let Some(decision) = &decision {
            let expected = json!({"schema":"kagiroi.build_flight_broker.publication_decision.v1","contract":"BuildFlightBrokerV1.PublicationDecisionV1","decision":"abort_unless_owner_terminal_frontier","action_id":active.action,"lease_epoch":active.epoch,"owner_nonce":active.nonce,"active":value["active"],"snapshot_intent":intent.reference(),"original_result":payload(&active.result_path,&candidate),"original_publication":payload(&active.publication_path,&original_publication),"snapshot_manifest":{"path":reference["path"],"digest":reference["digest"],"invalidated_path":snapshot["invalidated_manifest_path"]},"terminal_path":active.terminal_path,"blocked_result":expected_result,"blocked_publication":expected_publication,"complete":true,"acceptance_eligible":false,"release_proof":false});
            if decision.bytes != data::encode(&expected) {
                return Err(data::invalid("native_snapshot_decision_invalid"));
            }
        }
        let diagnostic = evidence::native_diagnostic(&evidence::NativeDiagnostic {
            platform: active.value["native_execution_diagnostic"]["platform"]
                .as_str()
                .unwrap_or(""),
            replacement_contract:
                active.value["native_execution_diagnostic"]["replacement_contract"]
                    .as_str()
                    .unwrap_or(""),
            execution_class: &active.execution_class,
            action_id: &active.action,
            epoch: active.epoch,
            nonce: &active.nonce,
            custody_terminal_path: &observed.custody.path.to_string_lossy(),
            custody_terminal_digest: &observed.custody.digest,
        });
        let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
            snapshot: Some(&reference),
            capture_references: None,
            action_id: &active.action,
            source_generation: generation,
            epoch: active.epoch,
            nonce: &active.nonce,
            result_path: &active.result_path.to_string_lossy(),
            result_digest: &fsio::sha256_label(&candidate),
            publication_path: &active.publication_path.to_string_lossy(),
            publication_digest: &fsio::sha256_label(&original_publication),
            diagnostics: vec![(
                owner
                    .path
                    .join("native-same-posix-session-diagnostic.json")
                    .to_string_lossy()
                    .into_owned(),
                fsio::sha256_label(&diagnostic),
            )],
            custody_terminal_path: &observed.custody.path.to_string_lossy(),
            custody_terminal_digest: &observed.custody.digest,
            status: "done",
            blocked: false,
            reason: "not_applicable",
            exit_code: 0,
        });
        let normal = BTreeMap::from([
            ("result", candidate),
            ("publication", original_publication),
            ("native-same-posix-session-diagnostic", diagnostic),
            ("terminal", terminal),
        ]);
        let original = Self {
            binding,
            owner,
            intent,
            decision,
            tree,
            tree_path,
            paths,
            inputs: [vec![observed.custody, observed.child], authenticated_inputs].concat(),
            normal,
        };
        // A reused witness is checked once more, by content, at the end of
        // the enclosing fence (`abort_reentry`, `Chain::unchanged` or the
        // decision's closure); that check subsumes this intermediate one.
        if !matches!(mode, TreeMode::Reuse(_)) {
            original.check(fence, Grade::Identity)?;
        }
        Ok(original)
    }
    /// Every input read by the load: the authenticated records through the
    /// phase memo's held descriptors (full bytes and identity), the others
    /// read again.
    fn inputs_unchanged(&self) -> bool {
        // inputs = [custody terminal, child receipt] + the authenticated
        // records. The memo's held records stand in for the authenticated
        // part only when they are this load's exact objects and bytes.
        match self
            .tree
            .memo()
            .and_then(|memo| memo.records_unchanged_for(&self.inputs[2..]))
        {
            Some(records) => records && self.inputs[..2].iter().all(Blob::unchanged),
            None => self.inputs.iter().all(Blob::unchanged),
        }
    }
    fn witness(&self, active: &Active) -> Option<Witness> {
        match &self.tree {
            TreeCheck::Bytes(phase) => Some(Witness {
                phase: phase.clone(),
                active_digest: active.digest.clone(),
            }),
            TreeCheck::Digest(_) => None,
        }
    }
    /// An effect fence: a witness tree compares every current byte.
    fn unchanged(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        self.check(fence, Grade::Content)
    }
    fn check(&self, fence: &mut impl FnMut() -> io::Result<()>, grade: Grade) -> io::Result<()> {
        self.resources_at(fence, grade)?;
        if !self.intent.unchanged() || self.decision.as_ref().is_some_and(|d| !d.unchanged()) {
            return Err(data::invalid("native_snapshot_journals_changed"));
        }
        Ok(())
    }
    fn resources_unchanged(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        self.resources_at(fence, Grade::Content)
    }
    fn resources_at(
        &self,
        fence: &mut impl FnMut() -> io::Result<()>,
        grade: Grade,
    ) -> io::Result<()> {
        fence()?;
        devcycle::snapshot::tree::verify_root_at(
            self.binding
                .launch
                .resources
                .development_snapshot
                .as_ref()
                .unwrap(),
            &self.tree_path,
        )?;
        if !self.binding.unchanged()
            || !self.owner.unchanged()
            || !self.inputs_unchanged()
            || self.tree.locate(
                &[&self.paths[0], &self.paths[1], &self.paths[2]],
                fence,
                grade,
            )? != self.tree_path
        {
            return Err(data::invalid("native_snapshot_inputs_changed"));
        }
        Ok(())
    }
    fn publications(&self, saved: Option<&Value>) -> io::Result<(Vec<Archive>, bool)> {
        let bindings = self
            .binding
            .launch
            .resources
            .owner_publications
            .as_ref()
            .ok_or_else(|| data::invalid("native_snapshot_publications_missing"))?;
        let mut originals = Vec::new();
        let mut predecessors_closed = true;
        let mut terminal_complete = false;
        let saved: Option<Vec<Archive>> = saved
            .map(|value| {
                serde_json::from_value(value.clone())
                    .map_err(|_| data::invalid("native_snapshot_saved_publications_invalid"))
            })
            .transpose()?;
        if saved
            .as_ref()
            .is_some_and(|v| v.len() != reserved::OWNER_STEMS.len())
        {
            return Err(data::invalid(
                "native_snapshot_saved_publications_count_invalid",
            ));
        }
        for (index, stem) in reserved::OWNER_STEMS.into_iter().enumerate() {
            let original = match &saved {
                Some(records) => records[index].clone(),
                None => Archive::capture(&self.owner.path, stem, &bindings.files[stem], None)?,
            };
            original.validate(&self.owner.path, &bindings.files[stem], None)?;
            if original.stem != stem {
                return Err(data::invalid(
                    "native_snapshot_saved_publication_stem_invalid",
                ));
            }
            let bytes = original.bytes()?;
            let expected = &self.normal[stem];
            if self.decision.is_none() && (original.original_mask != 1 || !bytes.is_empty()) {
                return Err(data::invalid(
                    "native_snapshot_owner_frontier_without_decision",
                ));
            }
            if (original.original_mask != 1 && bytes != *expected)
                || !expected.starts_with(&bytes)
                || ((!bytes.is_empty() || original.original_mask != 1) && !predecessors_closed)
            {
                return Err(data::invalid(
                    "native_snapshot_original_publication_invalid",
                ));
            }
            if stem == "terminal" {
                terminal_complete = bytes == *expected;
            }
            predecessors_closed &= original.original_mask == 8;
            originals.push(original);
        }
        if terminal_complete && self.tree_path != self.paths[1] {
            return Err(data::invalid(
                "native_snapshot_terminal_without_canonical_tree",
            ));
        }
        Ok((originals, terminal_complete))
    }
}

/// Read-only diagnostic classification; this is not cleanup or adoption
/// authority. Effects additionally require current native custody fences.
pub fn inspect(active_path: &Path, active: &Active) -> io::Result<Value> {
    let original = Original::load(active_path, active, None, TreeMode::Digest, &mut || Ok(()))?;
    original
        .binding
        .launch
        .resources
        .development_writer
        .as_ref()
        .unwrap()
        .verify_current()?;
    let (publications, terminal_complete) = original.publications(None)?;
    original.unchanged(&mut || Ok(()))?;
    Ok(
        json!({"contract":"NativeSnapshotRecoveryInspectionV1","active_digest":active.digest,
        "intent":original.intent.reference(),"decision_present":original.decision.is_some(),"tree_path":original.tree_path,
        "publication_masks":publications.iter().map(|p| (p.stem.clone(),p.original_mask)).collect::<BTreeMap<_,_>>(),
        "original_owner_terminal_complete":terminal_complete,"required_outcome":if terminal_complete {"finish_original_terminal"} else {"abort_original_snapshot"},
        "effect_class":"read_only_diagnostic","role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
    )
}

fn abort_plan(
    active: &Active,
    cleanup: &Cleanup,
    original: &Original,
    archives: &[Archive],
) -> io::Result<Value> {
    // The parse is a function of the exact intent bytes alone.
    let intent = match original.tree.memo() {
        Some(memo) => memo.json(&original.intent.bytes)?.0,
        None => Arc::new(data::unique_json(&original.intent.bytes)?),
    };
    let decision = original.decision.as_ref().map(|d| d.saved());
    Ok(
        json!({"schema":"kagiroi.build_broker.native_snapshot_abort_plan.v1","contract":"NativeSnapshotAbortPlanV1",
        "active_digest":active.digest,"process_cleanup":cleanup.reference(),"decision":"abort_original_snapshot",
        "original_intent":original.intent.saved(),
        "original_decision":decision,"original_publication":archives,"invalidated_tree":original.paths[2],
        "original_manifest_digest":intent["snapshot"]["manifest_digest"],"blocked_result":intent["blocked_result"],"blocked_publication":intent["blocked_publication"],
        "effect_class":"local_snapshot_failure_preservation","authorization_mode":"validated_stale_owner_custody",
        "rollback_posture":"retain_original_bytes_and_inodes","role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
    )
}
fn abort_terminal(active: &Active, plan: &Value, plan_reference: &Value) -> Value {
    json!({"schema":"kagiroi.build_broker.native_snapshot_abort_terminal.v1","contract":"NativeSnapshotAbortV1",
        "state":"snapshot_preserved_for_failure","active_digest":active.digest,"plan":plan_reference,
        "process_cleanup":plan["process_cleanup"],"invalidated_tree":plan["invalidated_tree"],"original_manifest_digest":plan["original_manifest_digest"],
        "original_publications_retained":true,"manifest_rewritten":false,"workload_replayed":false,
        "owner_terminal_required":true,"writer_retirement_required":true,"journal_retirement_required":true,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

/// Historical snapshot-abort proof. Current process and writer retirement
/// authority are checked separately at their effect boundaries.
pub struct Closed {
    pub terminal: Blob,
    plan: Blob,
    original: Original,
    retained: Vec<reserved::archive::Retained>,
    result: Value,
    publication: Vec<u8>,
}
impl Closed {
    pub fn reference(&self) -> Value {
        json!({"path":self.terminal.path,"digest":self.terminal.digest})
    }
    pub fn source(&self) -> &str {
        self.result["source_generation"]["after"].as_str().unwrap()
    }
    pub fn result(&self) -> &Value {
        &self.result
    }
    pub fn publication(&self) -> &[u8] {
        &self.publication
    }
    pub fn unchanged(&self) -> bool {
        self.require_current_closed().is_ok()
    }
    /// The phase's verified tree bytes, when this proof was built from them.
    pub(crate) fn witness(&self, active: &Active) -> Option<Witness> {
        self.original.witness(active)
    }
    /// The exact receipts and signed records this proof read at its entry
    /// (identity and bytes), not merely equal bytes read again later.
    pub(crate) fn inputs_unchanged(&self) -> bool {
        self.original.inputs_unchanged()
    }
    /// Effect-fence grade: a witness tree compares every current byte.
    pub fn require_current_closed(&self) -> io::Result<()> {
        self.require_closed_at(Grade::Content)
    }
    fn require_closed_at(&self, grade: Grade) -> io::Result<()> {
        if !self.plan.unchanged()
            || !self.terminal.unchanged()
            || self.original.tree_path != self.original.paths[2]
            || self.retained.iter().any(|r| !r.unchanged())
        {
            return Err(data::invalid("native_snapshot_abort_closure_changed"));
        }
        self.original.check(&mut || Ok(()), grade)
    }
    pub fn components(&self) -> Vec<Vec<u8>> {
        let mut values = vec![
            self.plan.bytes.clone(),
            self.terminal.bytes.clone(),
            self.original.binding.prebound.bytes.clone(),
            self.original.binding.launch.blob.bytes.clone(),
        ];
        values.extend(self.original.inputs.iter().map(|b| b.bytes.clone()));
        values
    }
}
pub fn validate_abort(active: &Active, cleanup: &Cleanup) -> io::Result<Closed> {
    validate_abort_with(active, cleanup, TreeMode::Digest)
}
/// The same predicates in every mode; only the tree content check differs.
pub(crate) fn validate_abort_with(
    active: &Active,
    cleanup: &Cleanup,
    mode: TreeMode<'_>,
) -> io::Result<Closed> {
    // A phase edge reuses its memo for the large plan: the same full bytes
    // through the held descriptor, then pure parsing and decoding.
    let memo = match mode {
        TreeMode::Reuse(witness) => Some(witness.phase.memo.clone()),
        _ => None,
    };
    let read = |name: &str| -> io::Result<Blob> {
        let fixed = Fixed::new(&active.owner_evidence_root, name)?;
        if fixed.topology()?.0 != 4 {
            return Err(data::invalid("native_snapshot_abort_record_not_final"));
        }
        match &memo {
            Some(memo) => memo.blob(&fixed.path, fsio::MAX_RECEIPT_BYTES, Some(0o600)),
            None => Blob::read(&fixed.path, fsio::MAX_RECEIPT_BYTES, Some(0o600)),
        }
    };
    let plan = read(ABORT_PLAN)?;
    let (value, intent) = match &memo {
        Some(memo) => {
            let value = memo.json(&plan.bytes)?.0;
            let intent = memo.json(&memo.decoded(&value["original_intent"])?)?.0;
            (value, intent)
        }
        None => {
            let value = Arc::new(plan.json()?);
            let intent = data::unique_json(&decoded(&value["original_intent"])?)?;
            (value, Arc::new(intent))
        }
    };
    let active_path = Path::new(
        intent["active"]["path"]
            .as_str()
            .ok_or_else(|| data::invalid("native_snapshot_original_active_path_missing"))?,
    );
    if active_path.file_name() != Some(std::ffi::OsStr::new("active.json")) {
        return Err(data::invalid(
            "native_snapshot_original_active_path_invalid",
        ));
    }
    let original = Original::load(active_path, active, Some(&value), mode, &mut || Ok(()))?;
    let (archives, complete) = original.publications(Some(&value["original_publication"]))?;
    if complete
        || original.tree_path != original.paths[2]
        || *value != abort_plan(active, cleanup, &original, &archives)?
    {
        return Err(data::invalid("native_snapshot_abort_plan_invalid"));
    }
    let terminal = read(ABORT_TERMINAL)?;
    let expected = abort_terminal(
        active,
        &value,
        &json!({"path":plan.path,"digest":plan.digest}),
    );
    if terminal.bytes != data::encode(&expected) {
        return Err(data::invalid("native_snapshot_abort_terminal_invalid"));
    }
    let result = data::unique_json(&decoded(&value["blocked_result"])?)?;
    let publication = decoded(&value["blocked_publication"])?;
    let retained = archives
        .iter()
        .map(|r| r.retained(&active.owner_evidence_root, None))
        .collect::<io::Result<Vec<_>>>()?;
    let closed = Closed {
        terminal,
        plan,
        original,
        retained,
        result,
        publication,
    };
    // Within this validation; callers compare the bytes before an effect.
    // With a reused witness the enclosing fence's final content check covers it.
    if !matches!(mode, TreeMode::Reuse(_)) {
        closed.require_closed_at(Grade::Identity)?;
    }
    Ok(closed)
}

/// The entry predicates of `recover_abort` at the current frontier, as a fresh
/// re-entry with the saved plan would evaluate them: custody, the complete
/// original (journals, signed preparation chain, writer, reserved root,
/// manifest, candidate, history, receipts), the original publication slots
/// and the exact plan. The tree is located by identity and then every byte is
/// compared with the phase witness. Returns the tree's current slot.
fn abort_reentry(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    expected: &Value,
    witness: &Witness,
    mut budget: impl FnMut() -> io::Result<()>,
) -> io::Result<PathBuf> {
    super::validate(active, Some(&cleanup.terminal.digest))?;
    let again = Original::load(
        active_path,
        active,
        Some(expected),
        TreeMode::Reuse(witness),
        &mut budget,
    )?;
    again
        .binding
        .launch
        .resources
        .development_writer
        .as_ref()
        .unwrap()
        .verify_current()?;
    let (archives, complete) = again.publications(Some(&expected["original_publication"]))?;
    if complete || abort_plan(active, cleanup, &again, &archives)? != *expected {
        return Err(data::invalid("native_snapshot_abort_reentry_changed"));
    }
    again.unchanged(&mut budget)?;
    Ok(again.tree_path)
}

/// Caller holds the scheduler lock. This closes the snapshot resource phase,
/// not the owner: the original Active, writer and journals remain until the
/// intent-bound failure terminal and final retirement are independently closed.
pub fn recover_abort(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<Value> {
    let binding = Binding::load(active)?;
    let deadline = crate::hostproc::monotonic_ms() + DEADLINE_MS;
    let fence = || {
        binding.fence(active_path, active, interrupt, deadline)?;
        if !cleanup.unchanged() || cleanup.active_digest != active.digest {
            return Err(data::invalid("native_snapshot_cleanup_changed"));
        }
        cleanup.require_empty_session()
    };
    fence()?;
    let plan_slot = Fixed::new(&active.owner_evidence_root, ABORT_PLAN)?;
    let saved_bytes = plan_slot.candidate()?;
    let saved = saved_bytes
        .as_ref()
        .map(|b| data::unique_json(b))
        .transpose()?;
    let budget = || super::check_budget(interrupt, deadline);
    // The phase's single complete hashed read of the tree.
    let mut original = Original::load(
        active_path,
        active,
        saved.as_ref(),
        TreeMode::Establish,
        &mut budget.clone(),
    )?;
    let witness = original
        .witness(active)
        .ok_or_else(|| data::invalid("native_snapshot_abort_witness_missing"))?;
    original
        .binding
        .launch
        .resources
        .development_writer
        .as_ref()
        .unwrap()
        .verify_current()?;
    let (archives, terminal_complete) =
        original.publications(saved.as_ref().map(|p| &p["original_publication"]))?;
    if terminal_complete {
        return Err(data::invalid(
            "native_snapshot_abort_after_original_terminal_forbidden",
        ));
    }
    let expected = abort_plan(active, cleanup, &original, &archives)?;
    if saved.as_ref().is_some_and(|p| *p != expected) {
        return Err(data::invalid("native_snapshot_abort_plan_changed"));
    }
    let terminal_slot = Fixed::new(&active.owner_evidence_root, ABORT_TERMINAL)?;
    let expected_plan_ref =
        json!({"path":plan_slot.path,"digest":fsio::sha256_label(&data::encode(&expected))});
    let terminal_value = abort_terminal(active, &expected, &expected_plan_ref);
    let terminal_bytes = data::encode(&terminal_value);
    let closed = terminal_slot.candidate()?;
    if (closed.is_some() && saved.is_none())
        || closed.as_ref().is_some_and(|b| *b != terminal_bytes)
    {
        return Err(data::invalid("native_snapshot_abort_terminal_changed"));
    }
    // No action precedes validation of every original slot and snapshot.
    for archive in &archives {
        archive.check(&original.owner.path, None, closed.is_some())?;
    }
    original.unchanged(&mut budget.clone())?;
    // Every effect fence re-evaluates the entry predicates of this phase.
    let reentry = || abort_reentry(active_path, active, cleanup, &expected, &witness, budget);
    let plan = plan_slot.publish(&data::encode(&expected), &mut || {
        fence()?;
        reentry().map(drop)
    })?;
    let check = || {
        fence()?;
        original
            .binding
            .launch
            .resources
            .development_writer
            .as_ref()
            .unwrap()
            .verify_current()?;
        if !plan.unchanged()
            || !original.owner.unchanged()
            || !original.intent.unchanged()
            || original.decision.as_ref().is_some_and(|d| !d.unchanged())
            || !original.inputs_unchanged()
        {
            return Err(data::invalid("native_snapshot_abort_inputs_changed"));
        }
        reentry()
    };
    let mut static_fence = || check().map(drop);
    original.intent.normalize(&mut static_fence)?;
    if let Some(decision) = &original.decision {
        decision.normalize(&mut static_fence)?;
    }
    if closed.is_none() {
        for archive in &archives {
            archive.preserve(&original.owner.path, None, &mut static_fence)?;
        }
        if original.tree_path != original.paths[2] {
            // The rename keeps its complete SHA-256 before and after (§6.9),
            // read through the witness's held descriptors.
            let TreeCheck::Bytes(phase) = &original.tree else {
                return Err(data::invalid("native_snapshot_abort_witness_missing"));
            };
            phase.tree.move_guarded(
                &original.tree_path,
                &original.paths[2],
                &mut budget.clone(),
                &mut static_fence,
            )?;
        }
    }
    let retained = archives
        .iter()
        .map(|a| a.retained(&original.owner.path, None))
        .collect::<io::Result<Vec<_>>>()?;
    let mut closed_fence = || {
        if check()? != original.paths[2] || retained.iter().any(|a| !a.unchanged()) {
            return Err(data::invalid(
                "native_snapshot_abort_preservation_incomplete",
            ));
        }
        fence()
    };
    closed_fence()?;
    let terminal = terminal_slot.publish(&terminal_bytes, &mut closed_fence)?;
    closed_fence()?;
    original.tree_path = original.paths[2].clone();
    original.unchanged(&mut budget.clone())?;
    fence()?;
    Ok(json!({"path":terminal.path,"digest":terminal.digest}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn tree() -> (tempfile::TempDir, PathBuf, tree::Binding) {
        let temp = tempfile::tempdir().unwrap();
        let parent = fs::canonicalize(temp.path()).unwrap().join("cycles");
        let root = parent.join("cycle");
        for directory in [&parent, &root] {
            fs::create_dir(directory).unwrap();
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let file = root.join("cycle-manifest.json");
        fs::write(&file, b"{\"original\":true}\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let binding = tree::Binding::capture(&root, &mut || Ok(())).unwrap();
        (temp, root, binding)
    }

    /// A phase witness is not authority for another Active or another tree.
    #[test]
    fn a_witness_serves_only_its_active_and_its_exact_signed_tree() {
        let (_temp, root, binding) = tree();
        let witness = Witness {
            phase: Arc::new(Phase {
                tree: binding.witness_at(&root, &mut || Ok(())).unwrap(),
                memo: Arc::default(),
                intent: Vec::new(),
            }),
            active_digest: format!("sha256:{}", "a".repeat(64)),
        };
        witness
            .require_for(&witness.active_digest, &binding)
            .unwrap();
        assert!(
            witness
                .require_for(&format!("sha256:{}", "b".repeat(64)), &binding)
                .is_err()
        );
        let (_other_temp, _other_root, other) = tree();
        assert!(witness.require_for(&witness.active_digest, &other).is_err());
    }
}
