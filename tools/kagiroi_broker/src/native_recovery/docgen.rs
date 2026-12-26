//! Recovery of a stopped native docgen owner (`docgen_transaction_recovery`).
//!
//! A launched owner that never published its owner records closes like an
//! ordinary owner after its session cleanup: the signed Cargo capsule is
//! removed, while the canonical outputs, the private stage directory and the
//! publish journal stay untouched. The journal is closed later by the next
//! owner's `docgen_recovery` pass with the bash rollback / finalize rules, so
//! a recovered failure never turns a staged publication into success.
//!
//! An owner that already sealed its own TerminalV2 is only retired, after its
//! pending journal (if any) is finalized with the same edge the owner itself
//! would have taken. A partial owner publication or an owner stopped before
//! its signed launch is preserved with its ActiveV2 and rejected: its lane
//! resources have no signed identity this recovery could rely on.
use super::{Binding, Cleanup, DEADLINE_MS, publication::Fixed};
use crate::{fsio, hostproc, native_launch, protected_data as data, scheduler::Active};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::atomic::AtomicI32,
};

const PLAN: &str = "docgen-resource-recovery-plan.json";
const TERMINAL: &str = "docgen-resource-recovery-terminal.json";
const OWNER_PLAN: &str = "recovery-owner-plan.json";

pub fn eligible(active: &Active) -> bool {
    let seed = &active.value["result_seed"];
    seed["command"] == json!(crate::docgen::COMMAND)
        && active.value["wrapper_capsule"]["required"] == true
        && active.value["capture"]["required"] == false
        && seed["development_cycle_parent_observation"]["required"] == false
        && seed["artifact_writer"]["required"] == false
        && seed["feedback_only_broker_observation"]["required"] == false
}

/// How a stopped docgen owner closes, decided only from durable state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The owner sealed its own result, publication and TerminalV2.
    OwnTerminal,
    /// No owner publication yet, or this recovery's own durable records.
    Unpublished,
}

fn slots(owner: &Path, stem: &str) -> [PathBuf; 3] {
    [
        owner.join(format!("{stem}.json")),
        owner.join(format!(".{stem}.stage.json")),
        owner.join(format!(".{stem}.write.json")),
    ]
}
fn record_slots(owner: &Path, name: &str) -> [PathBuf; 3] {
    [
        owner.join(name),
        owner.join(format!(".{name}.stage")),
        owner.join(format!(".{name}.write")),
    ]
}

/// `Err` preserves the owner: a launch frontier that is not the exact signed
/// record, or a partial owner publication.
pub fn route(active: &Active) -> io::Result<Route> {
    if !eligible(active) {
        return Err(data::invalid("native_docgen_recovery_scope_invalid"));
    }
    let owner = &active.owner_evidence_root;
    if !fsio::lexists(&native_launch::path(owner)) {
        return Err(data::invalid("native_docgen_prelaunch_resources_unsigned"));
    }
    let resumed = [OWNER_PLAN, PLAN, TERMINAL]
        .iter()
        .flat_map(|name| record_slots(owner, name))
        .any(|path| fsio::lexists(&path));
    if resumed {
        return Ok(Route::Unpublished);
    }
    let complete = ["result", "publication", "terminal"].iter().all(|stem| {
        let [path, stage, write] = slots(owner, stem);
        fsio::lexists(&path) && !fsio::lexists(&stage) && !fsio::lexists(&write)
    });
    if complete {
        return Ok(Route::OwnTerminal);
    }
    if super::forward::has_frontier(active) {
        return Err(data::invalid(
            "native_docgen_partial_owner_publication_preserved",
        ));
    }
    Ok(Route::Unpublished)
}

fn flight(active: &Active) -> io::Result<PathBuf> {
    let terminal = Path::new(
        active.value["wrapper_capsule"]["terminal_path"]
            .as_str()
            .ok_or_else(|| data::invalid("native_docgen_capsule_terminal_path_missing"))?,
    );
    let flight = terminal
        .parent()
        .ok_or_else(|| data::invalid("native_docgen_flight_missing"))?
        .to_path_buf();
    let paths = crate::cargo_capsule::Paths::new(
        &active.owner_evidence_root,
        &flight,
        active.epoch,
        &active.nonce,
    );
    let tool = &active.value["wrapper_capsule"]["tool_identity_digest"];
    if active.value["wrapper_capsule"] != paths.active(tool.as_str().unwrap_or(""))
        || flight.file_name().and_then(|name| name.to_str()) != Some(active.action.as_str())
    {
        return Err(data::invalid("native_docgen_resource_paths_changed"));
    }
    Ok(flight)
}

/// The publish journal as recovery observed it. It is retained, never
/// rewritten here; the next owner's journal pass decides it.
fn journal(flight: &Path) -> io::Result<Value> {
    let path = flight.join("docgen-transaction/journal.json");
    if !fsio::lexists(&path) {
        return Ok(json!({"path":path,"state":"absent","digest":"","phase":""}));
    }
    let (bytes, _) = crate::docgen_recovery::read_regular(&path, Some(flight))?;
    let phase = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|value| value["phase"].as_str().map(str::to_string))
        .unwrap_or_default();
    Ok(json!({"path":path,"state":"present","digest":fsio::sha256_label(&bytes),"phase":phase}))
}

fn plan(
    active: &Active,
    cleanup: &Cleanup,
    binding: &Binding,
    initial: &str,
    journal: Value,
) -> io::Result<Value> {
    let flight = flight(active)?;
    if cleanup.active_digest != active.digest
        || !matches!(initial, "file_present" | "empty_directory" | "absent")
        || !data::keys(&journal, &["path", "state", "digest", "phase"])
        || journal["path"]
            != flight
                .join("docgen-transaction/journal.json")
                .to_string_lossy()
                .as_ref()
    {
        return Err(data::invalid(
            "native_docgen_resource_initial_state_invalid",
        ));
    }
    Ok(
        json!({"schema":"kagiroi.build_broker.native_docgen_resource_recovery_plan.v1",
        "contract":"NativeDocgenResourceRecoveryV1","active_digest":active.digest,
        "launch_digest":binding.launch.blob.digest,"process_cleanup":cleanup.reference(),
        "initial_capsule_state":initial,"publication_journal":journal,
        "stage_directory":{"path":flight.join(format!("docgen-stage-{}",active.nonce)),"state":"retained"},
        "canonical_outputs_mutated":false,"journal_recovery":"next_owner_docgen_recovery_pass",
        "effect_class":"local_execution_resource_cleanup","authorization_mode":"validated_stale_owner_custody",
        "rollback_posture":"preserve_outputs_stage_and_publication_journal","role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
    )
}

fn terminal(plan_path: &Path, plan_digest: &str, value: &Value) -> Value {
    json!({"schema":"kagiroi.build_broker.native_docgen_resource_recovery_terminal.v1",
        "contract":"NativeDocgenResourceRecoveryV1","plan":{"path":plan_path,"digest":plan_digest},
        "active_digest":value["active_digest"],"launch_digest":value["launch_digest"],
        "process_cleanup":value["process_cleanup"],"publication_journal":value["publication_journal"],
        "capsule_state":"absent","stage_directory_state":"retained","canonical_outputs_mutated":false,
        "producer_success_claimed":false,"cleanup_complete":true,"complete":true,"role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

pub struct Closed {
    pub terminal: Blob,
    plan: Blob,
    value: Value,
    binding: Binding,
    flight: PathBuf,
}
impl Closed {
    pub fn reference(&self) -> Value {
        json!({"required":true,"terminal_path":self.terminal.path,"terminal_digest":self.terminal.digest})
    }
    pub fn unchanged(&self) -> bool {
        self.terminal.unchanged() && self.plan.unchanged() && self.binding.unchanged()
    }
    pub fn components(&self) -> Vec<Vec<u8>> {
        vec![self.plan.bytes.clone(), self.terminal.bytes.clone()]
    }
    /// Current closure inside the recovering scheduler lock: the capsule is
    /// gone and the journal is still the one recovery observed.
    pub fn require_current_closed(&self) -> io::Result<()> {
        if !self.unchanged()
            || super::capsule::state(&self.binding.launch.resources, "docgen")? != "absent"
            || journal(&self.flight)? != self.value["publication_journal"]
        {
            return Err(data::invalid("native_docgen_resource_cleanup_not_current"));
        }
        Ok(())
    }
}

/// Read-only historical validation of this recovery's records.
pub fn validate(active: &Active, cleanup: &Cleanup) -> io::Result<Closed> {
    let binding = Binding::load(active)?;
    let root = Directory::private(&active.owner_evidence_root)?;
    let p = Blob::read(&root.path.join(PLAN), fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let value = p.json()?;
    let expected = plan(
        active,
        cleanup,
        &binding,
        value["initial_capsule_state"].as_str().unwrap_or(""),
        value["publication_journal"].clone(),
    )?;
    if p.bytes != data::encode(&expected) {
        return Err(data::invalid("native_docgen_resource_plan_invalid"));
    }
    let t = Blob::read(
        &root.path.join(TERMINAL),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    if t.bytes != data::encode(&terminal(&p.path, &p.digest, &value)) {
        return Err(data::invalid("native_docgen_resource_terminal_invalid"));
    }
    for name in [PLAN, TERMINAL] {
        if [format!(".{name}.stage"), format!(".{name}.write")]
            .iter()
            .any(|stage| fsio::lexists(&root.path.join(stage)))
        {
            return Err(data::invalid(
                "native_docgen_resource_publication_incomplete",
            ));
        }
    }
    let closed = Closed {
        terminal: t,
        plan: p,
        value,
        binding,
        flight: flight(active)?,
    };
    if !root.unchanged() || !closed.unchanged() || !cleanup.unchanged() {
        return Err(data::invalid("native_docgen_resource_inputs_changed"));
    }
    Ok(closed)
}

/// Caller holds the scheduler lock and has closed the process session. Only
/// the signed capsule is removed; no output, stage or journal is touched.
pub fn recover_unpublished(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<Closed> {
    let binding = Binding::load(active)?;
    let flight = flight(active)?;
    let root = Directory::private(&active.owner_evidence_root)?;
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    let mut fence = || {
        binding.fence(active_path, active, interrupt, deadline)?;
        if cleanup.active_digest != active.digest || !cleanup.unchanged() || !root.unchanged() {
            return Err(data::invalid(
                "native_docgen_resource_cleanup_binding_changed",
            ));
        }
        cleanup.require_empty_session()
    };
    fence()?;
    let slot = Fixed::new(&root.path, PLAN)?;
    let terminal_slot = Fixed::new(&root.path, TERMINAL)?;
    let saved = slot.candidate()?;
    let value = if let Some(bytes) = &saved {
        let value = data::unique_json(bytes)?;
        let expected = plan(
            active,
            cleanup,
            &binding,
            value["initial_capsule_state"].as_str().unwrap_or(""),
            value["publication_journal"].clone(),
        )?;
        if data::encode(&expected) != *bytes {
            return Err(data::invalid("native_docgen_resource_plan_invalid"));
        }
        expected
    } else {
        plan(
            active,
            cleanup,
            &binding,
            super::capsule::state(&binding.launch.resources, "docgen")?,
            journal(&flight)?,
        )?
    };
    if journal(&flight)? != value["publication_journal"] {
        return Err(data::invalid("native_docgen_resource_journal_changed"));
    }
    let current = super::capsule::state(&binding.launch.resources, "docgen")?;
    let initial = value["initial_capsule_state"].as_str().unwrap();
    if (initial == "absent" && current != "absent")
        || (initial == "empty_directory" && current == "file_present")
    {
        return Err(data::invalid("native_docgen_resource_frontier_regressed"));
    }
    let plan_bytes = data::encode(&value);
    let expected_terminal = data::encode(&terminal(
        &slot.path,
        &fsio::sha256_label(&plan_bytes),
        &value,
    ));
    if let Some(bytes) = terminal_slot.candidate()? {
        if saved.is_none() || bytes != expected_terminal || current != "absent" {
            return Err(data::invalid(
                "native_docgen_resource_terminal_frontier_invalid",
            ));
        }
    } else {
        for stem in ["result", "publication", "terminal"] {
            if Fixed::owner(&root.path, stem)?.candidate()?.is_some() {
                return Err(data::invalid(
                    "native_docgen_resource_unplanned_owner_publication",
                ));
            }
        }
    }
    let p = slot.publish(&plan_bytes, &mut fence)?;
    let mut effect_fence = || {
        fence()?;
        if !p.unchanged() || journal(&flight)? != value["publication_journal"] {
            return Err(data::invalid("native_docgen_resource_plan_changed"));
        }
        Ok(())
    };
    super::capsule::remove(
        &binding.launch.resources,
        &root.path,
        "docgen",
        &mut effect_fence,
    )?;
    terminal_slot.publish(&expected_terminal, &mut effect_fence)?;
    let closed = validate(active, cleanup)?;
    closed.require_current_closed()?;
    effect_fence()?;
    Ok(closed)
}
