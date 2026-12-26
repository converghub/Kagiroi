//! Recover an undecided capture, preserving any validated provisional owner
//! publication before restoring the preimage. A durable commit decision can
//! only enter the separate forward transition.
use super::{
    Cleanup, DEADLINE_MS, capture_inputs::Inputs, capture_provisional::Provisional,
    capture_resources, publication::Fixed,
};
use crate::{
    capture::{self, Snapshot, journal, rollback},
    fsio, hostproc, protected_data as data,
    scheduler::Active,
};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicI32, Ordering},
};

const PLAN: &str = "capture-journal-recovery-plan.json";
const TERMINAL: &str = "capture-journal-recovery-terminal.json";

fn undecided(value: &Value) -> bool {
    matches!(
        value["state"].as_str(),
        Some("preparing" | "prepared" | "published" | "rolled_back")
    )
}
fn no_control(paths: &capture::Paths) -> io::Result<()> {
    if [
        &paths.control,
        &paths.journal.with_extension("terminal-stage.json"),
    ]
    .iter()
    .any(|p| fsio::lexists(p))
    {
        return Err(data::invalid(
            "native_capture_rollback_control_frontier_present",
        ));
    }
    Ok(())
}
/// Route only from a validated durable frontier, never from parser failure.
pub fn precommit_route(active: &Active) -> io::Result<bool> {
    let paths = capture_resources::paths(active)?;
    let value = journal::frontier(&paths.journal)?;
    if !undecided(&value) {
        return Ok(false);
    }
    no_control(&paths)?;
    Ok(true)
}

impl Inputs {
    fn payload(&self, progress: &mut impl FnMut() -> io::Result<()>) -> io::Result<Snapshot> {
        let reserved = self
            .binding
            .launch
            .resources
            .immutable_payload
            .as_ref()
            .ok_or_else(|| data::invalid("native_capture_rollback_payload_missing"))?;
        reserved.identity_at(&self.paths.payload, &[1])?;
        if !reserved.directory.unchanged(true) {
            return Err(data::invalid(
                "native_capture_rollback_payload_parent_changed",
            ));
        }
        Snapshot::read_with(&self.paths.payload, &[1], progress)
    }
    fn files(
        &self,
        closed: bool,
        fence: &mut impl FnMut() -> io::Result<()>,
        progress: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        no_control(&self.paths)?;
        if !self.unchanged() || fsio::lexists(&self.paths.capsule_dir) {
            return Err(data::invalid("native_capture_rollback_inputs_changed"));
        }
        rollback::validate_frontier(
            &self.paths,
            &self.old,
            &self.captured,
            self.binding.launch.resources.stdout_stage.as_ref().unwrap(),
            fence,
            progress,
            closed,
        )
    }
}

fn rolled_back(inputs: &Inputs, original: &Value) -> Value {
    let mut value = original.clone();
    value["state"] = json!("rolled_back");
    value["complete"] = json!(true);
    value["rollback_complete"] = json!(true);
    value["rollback_owner_evidence"] =
        journal::rollback_evidence(&inputs.core, true, &inputs.custody.digest);
    value
}
fn plan(
    active: &Active,
    cleanup: &Cleanup,
    inputs: &Inputs,
    original: &Value,
    payload: &Value,
    provisional: &Provisional,
) -> io::Result<Value> {
    if cleanup.active_digest != active.digest
        || journal::core(original)? != inputs.core
        || !undecided(original)
        || payload["kind"] != "present"
        || (original["state"] == "rolled_back" && *original != rolled_back(inputs, original))
    {
        return Err(data::invalid("native_capture_rollback_plan_inputs_invalid"));
    }
    let observed = Snapshot::from_old(payload)?
        .ok_or_else(|| data::invalid("native_capture_rollback_payload_invalid"))?;
    let reserved = inputs
        .binding
        .launch
        .resources
        .immutable_payload
        .as_ref()
        .unwrap();
    let declared = Snapshot::from_bound(
        reserved,
        payload["byte_len"].as_u64().unwrap(),
        payload["digest"].as_str().unwrap(),
    )?;
    if observed != declared
        || payload["byte_len"].as_u64().unwrap() > inputs.core["staged_byte_len"].as_u64().unwrap()
        || (original["state"] != "preparing"
            && original["state"] != "rolled_back"
            && (payload["digest"] != inputs.core["staged_digest"]
                || payload["byte_len"] != inputs.core["staged_byte_len"]))
    {
        return Err(data::invalid(
            "native_capture_rollback_payload_binding_invalid",
        ));
    }
    Ok(
        json!({"schema":"kagiroi.build_broker.native_capture_journal_recovery_plan.v1",
        "contract":"NativeCaptureJournalRecoveryV1","active_digest":active.digest,
        "launch_digest":inputs.binding.launch.blob.digest,"process_cleanup":cleanup.reference(),
        "original_journal":original,"restored_journal":rolled_back(inputs, original),
        "retained_payload":payload,"provisional_publication":provisional.value(),"normal_custody":{"path":inputs.custody.path,"digest":inputs.custody.digest},
        "normal_capsule":{"path":inputs.capsule.path,"digest":inputs.capsule.digest},
        "effect_class":"local_capture_preimage_restoration","authorization_mode":"validated_stale_owner_custody",
        "rollback_posture":"restore_original_and_retain_diagnostic_output","role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
    )
}
fn terminal(path: &Path, digest: &str, value: &Value) -> Value {
    json!({"schema":"kagiroi.build_broker.native_capture_journal_recovery_terminal.v1",
        "contract":"NativeCaptureJournalRecoveryV1","plan":{"path":path,"digest":digest},
        "active_digest":value["active_digest"],"process_cleanup":value["process_cleanup"],
        "restored_journal_digest":fsio::sha256_label(&data::encode(&value["restored_journal"])),
        "preimage_restored":true,"producer_success_claimed":false,"complete":true,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

pub struct Closed {
    inputs: Inputs,
    plan: Blob,
    pub terminal: Blob,
    journal: Blob,
    payload: Value,
    provisional: Provisional,
    retained: Vec<crate::reserved_publication::archive::Retained>,
}
impl Closed {
    pub fn reference(&self) -> Value {
        json!({"required":true,"terminal_path":self.terminal.path,"terminal_digest":self.terminal.digest})
    }
    pub fn unchanged(&self) -> bool {
        self.inputs.unchanged()
            && self.plan.unchanged()
            && self.terminal.unchanged()
            && self.journal.unchanged()
            && self.provisional.unchanged()
            && self
                .retained
                .iter()
                .all(crate::reserved_publication::archive::Retained::unchanged)
    }
    pub fn components(&self) -> Vec<Vec<u8>> {
        let mut bytes = vec![
            self.plan.bytes.clone(),
            self.terminal.bytes.clone(),
            self.journal.bytes.clone(),
            self.inputs.custody.bytes.clone(),
            self.inputs.capsule.bytes.clone(),
        ];
        bytes.extend(self.provisional.components());
        bytes.extend(self.retained.iter().map(|blob| blob.bytes().to_vec()));
        bytes
    }
    pub fn transaction(&self) -> io::Result<Value> {
        let journal = self.journal.json()?;
        let mut value: Value = serde_json::from_str(
            &capture::not_started(&self.inputs.paths.canonical_rel).transaction,
        )
        .map_err(|_| data::invalid("native_capture_rollback_transaction_invalid"))?;
        for key in [
            "old_state",
            "stage_path",
            "rollback_anchor_path",
            "quarantine_path",
            "journal_path",
            "terminal_commit_path",
            "transaction_identity",
            "staged_digest",
            "staged_byte_len",
            "rollback_owner_evidence",
        ] {
            value[key] = journal[key].clone();
        }
        value["state"] = json!("rolled_back");
        value["rollback_complete"] = json!(true);
        value["rollback_anchor_cleanup_complete"] = json!(true);
        Ok(value)
    }
    pub fn require_current_closed(&self) -> io::Result<()> {
        let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
        let mut progress = || check_progress(&AtomicI32::new(0), deadline);
        if !self.unchanged() {
            return Err(data::invalid("native_capture_rollback_closure_changed"));
        }
        self.provisional.check(true)?;
        self.inputs.files(true, &mut || Ok(()), &mut progress)?;
        if self.inputs.payload(&mut progress)?.old_state() != self.payload {
            return Err(data::invalid(
                "native_capture_rollback_retained_payload_changed",
            ));
        }
        Ok(())
    }
}
pub fn validate(active: &Active, cleanup: &Cleanup) -> io::Result<Closed> {
    let root = Directory::private(&active.owner_evidence_root)?;
    let p = Blob::read(&root.path.join(PLAN), fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let value = p.json()?;
    if !undecided(&value["original_journal"]) {
        return Err(data::invalid("native_capture_rollback_decided"));
    }
    let inputs = Inputs::load(active, &value["original_journal"])?;
    let provisional = Provisional::load(
        active,
        &inputs,
        &value["original_journal"],
        Some(&value["provisional_publication"]),
    )?;
    if p.bytes
        != data::encode(&plan(
            active,
            cleanup,
            &inputs,
            &value["original_journal"],
            &value["retained_payload"],
            &provisional,
        )?)
    {
        return Err(data::invalid("native_capture_rollback_plan_invalid"));
    }
    let t = Blob::read(
        &root.path.join(TERMINAL),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    let j = Blob::read(&inputs.paths.journal, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    journal::require_settled(&inputs.paths.journal)?;
    if t.bytes != data::encode(&terminal(&p.path, &p.digest, &value))
        || j.bytes != data::encode(&value["restored_journal"])
        || journal::frontier(&inputs.paths.journal)? != value["restored_journal"]
    {
        return Err(data::invalid("native_capture_rollback_terminal_invalid"));
    }
    for stem in [PLAN, TERMINAL] {
        if [format!(".{stem}.stage"), format!(".{stem}.write")]
            .iter()
            .any(|name| fsio::lexists(&root.path.join(name)))
        {
            return Err(data::invalid(
                "native_capture_rollback_publication_incomplete",
            ));
        }
    }
    let retained = provisional.retained()?;
    let closed = Closed {
        inputs,
        plan: p,
        terminal: t,
        journal: j,
        payload: value["retained_payload"].clone(),
        provisional,
        retained,
    };
    if !root.unchanged() || !closed.unchanged() || !cleanup.unchanged() {
        return Err(data::invalid("native_capture_rollback_validation_changed"));
    }
    Ok(closed)
}
fn check_progress(interrupt: &AtomicI32, deadline: u64) -> io::Result<()> {
    if interrupt.load(Ordering::SeqCst) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "native_capture_rollback_interrupted",
        ));
    }
    if hostproc::monotonic_ms() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "native_capture_rollback_deadline",
        ));
    }
    Ok(())
}

pub fn recover(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<Closed> {
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    check_progress(interrupt, deadline)?;
    let paths = capture_resources::paths(active)?;
    let root = Directory::private(&paths.owner)?;
    let pslot = Fixed::new(&root.path, PLAN)?;
    let tslot = Fixed::new(&root.path, TERMINAL)?;
    let saved = pslot
        .candidate()?
        .map(|bytes| data::unique_json(&bytes))
        .transpose()?;
    let current = journal::frontier(&paths.journal)?;
    let original = saved
        .as_ref()
        .map(|value| value["original_journal"].clone())
        .unwrap_or_else(|| current.clone());
    if !undecided(&original) {
        return Err(data::invalid("native_capture_rollback_decided"));
    }
    let inputs = Inputs::load(active, &original)?;
    if journal::core(&current)? != inputs.core || !undecided(&current) {
        return Err(data::invalid(
            "native_capture_rollback_current_journal_invalid",
        ));
    }
    let mut progress = || check_progress(interrupt, deadline);
    let expected_restored = rolled_back(&inputs, &original);
    let mut fence = || {
        inputs
            .binding
            .fence(active_path, active, interrupt, deadline)?;
        if !root.unchanged()
            || !inputs.unchanged()
            || !cleanup.unchanged()
            || cleanup.active_digest != active.digest
        {
            return Err(data::invalid("native_capture_rollback_owner_changed"));
        }
        no_control(&paths)?;
        let observed = journal::frontier(&paths.journal)?;
        if observed != current && observed != expected_restored {
            return Err(data::invalid(
                "native_capture_rollback_journal_fence_changed",
            ));
        }
        cleanup.require_empty_session()
    };
    fence()?;
    let payload = inputs.payload(&mut progress)?.old_state();
    let provisional = Provisional::load(
        active,
        &inputs,
        &original,
        saved.as_ref().map(|v| &v["provisional_publication"]),
    )?;
    let value = plan(active, cleanup, &inputs, &original, &payload, &provisional)?;
    if saved.as_ref().is_some_and(|saved| *saved != value) {
        return Err(data::invalid("native_capture_rollback_saved_plan_changed"));
    }
    let restored = &value["restored_journal"];
    if current != original && current != *restored {
        return Err(data::invalid("native_capture_rollback_foreign_journal"));
    }
    let expected_terminal = data::encode(&terminal(
        &pslot.path,
        &fsio::sha256_label(&data::encode(&value)),
        &value,
    ));
    let terminal_saved = tslot.candidate()?;
    if let Some(bytes) = &terminal_saved {
        if saved.is_none() || *bytes != expected_terminal || current != *restored {
            return Err(data::invalid(
                "native_capture_rollback_terminal_frontier_invalid",
            ));
        }
        provisional.check(true)?;
    } else {
        // A restored journal under this recovery's own plan was written after
        // the provisional records were preserved. Without a plan it is the
        // live owner's own durable rollback: nothing is preserved yet.
        if current == *restored && saved.is_some() {
            provisional.check(true)?;
        }
        provisional.check(false)?;
        if Fixed::new(&root.path, "recovery-owner-plan.json")?
            .candidate()?
            .is_some()
        {
            return Err(data::invalid(
                "native_capture_rollback_premature_failure_plan",
            ));
        }
    }
    inputs.files(current == *restored, &mut fence, &mut progress)?;
    let p = pslot.publish(&data::encode(&value), &mut fence)?;
    // #239 #257: the initial journal lives in the flight directory, whose own
    // barrier (the first journal publish) comes after the preserve below.
    fsio::fsync_dir(&paths.flight)?;
    let payload_identity = data::Identity::at(&paths.payload)?;
    let mut effect_fence = || {
        fence()?;
        if !p.unchanged() || !payload_identity.unchanged(&paths.payload) || !provisional.unchanged()
        {
            return Err(data::invalid("native_capture_rollback_plan_changed"));
        }
        Ok(())
    };
    if terminal_saved.is_none() {
        provisional.preserve(&mut effect_fence)?;
    }
    provisional.check(true)?;
    let mut rollback_fence = || {
        effect_fence()?;
        provisional.check(true)
    };
    journal::resume(&paths.journal, &inputs.core, &mut rollback_fence)?;
    // Finish the no-replace initial journal frontier before a mutable update.
    let first = Fixed::new(
        &paths.flight,
        paths.journal.file_name().unwrap().to_str().unwrap(),
    )?;
    first.publish(&data::encode(&current), &mut rollback_fence)?;
    rollback::apply_bounded(
        &paths,
        &inputs.old,
        &inputs.captured,
        inputs
            .binding
            .launch
            .resources
            .stdout_stage
            .as_ref()
            .unwrap(),
        &mut rollback_fence,
        &mut progress,
    )?;
    journal::write_guarded(
        &paths.journal,
        Some(&current),
        restored,
        &mut rollback_fence,
    )?;
    if inputs.payload(&mut progress)?.old_state() != payload {
        return Err(data::invalid("native_capture_rollback_payload_changed"));
    }
    provisional.check(true)?;
    tslot.publish(&expected_terminal, &mut rollback_fence)?;
    rollback_fence()?;
    let closed = validate(active, cleanup)?;
    closed.require_current_closed()?;
    Ok(closed)
}
