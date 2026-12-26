//! Finish the exact original successful terminal; a candidate or publication
//! decision without that terminal is never sufficient to enter this path.
use super::{Cleanup, Original, retirement};
use crate::{
    devcycle, fsio, hostproc, native_recovery, native_recovery::publication::Fixed,
    native_supervision, protected_data as data, reserved_publication as reserved,
    scheduler::Active,
};
use data::Blob;
use serde_json::{Value, json};
use std::{io, path::Path, sync::atomic::AtomicI32};

pub(super) const PLAN: &str = "snapshot-forward-plan.json";
const TERMINAL: &str = "snapshot-forward-terminal.json";

pub(super) fn saved_original(active: &Active) -> io::Result<Option<Value>> {
    // These are explicit protocol states. A bad forward plan is never
    // replaced by a successful parse of another record.
    for name in [PLAN, retirement::PLAN] {
        if let Some(bytes) = Fixed::new(&active.owner_evidence_root, name)?.candidate()? {
            let value = data::unique_json(&bytes)?;
            if value["active_digest"] != active.digest {
                return Err(data::invalid("native_snapshot_saved_plan_active_mismatch"));
            }
            return Ok(Some(value));
        }
    }
    Ok(None)
}

pub struct Closed {
    original: Original,
    plan: Blob,
    receipt: Blob,
    terminal: Blob,
    writer: devcycle::writer::retirement::Retired,
    journals: Blob,
    history: Option<devcycle::history::Publication>,
    deadline: u64,
}
impl Closed {
    pub fn require_current_closed(&self) -> io::Result<()> {
        let budget = || {
            if hostproc::monotonic_ms() > self.deadline {
                Err(data::invalid("native_snapshot_forward_deadline_exceeded"))
            } else {
                Ok(())
            }
        };
        self.original.resources_unchanged(&mut || budget())?;
        self.writer.require_current_closed()?;
        if let Some(history) = &self.history {
            history.require_current_closed()?;
        }
        if !self.plan.unchanged()
            || !self.receipt.unchanged()
            || !self.terminal.unchanged()
            || !self.journals.unchanged()
            || !retirement::journals_absent(&self.original.owner.path)?
        {
            return Err(data::invalid(
                "native_snapshot_forward_finalization_changed",
            ));
        }
        self.original
            .binding
            .launch
            .resources
            .owner_publications
            .as_ref()
            .unwrap()
            .verify_closed(&self.original.owner.path, true)?;
        budget()
    }
}

pub(super) fn recover(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    original: Original,
    saved: Option<&Value>,
    interrupt: &AtomicI32,
    deadline: u64,
) -> io::Result<Closed> {
    let archives = saved.and_then(|v| v.get("original_publication"));
    let (publications, complete) = original.publications(archives)?;
    if !complete || original.tree_path != original.paths[1] || original.decision.is_none() {
        return Err(data::invalid("native_snapshot_forward_terminal_missing"));
    }
    let owner = &active.owner_evidence_root;
    let terminal_digest = fsio::sha256_label(&original.normal["terminal"]);
    let intent = original.intent.saved();
    let decision = original.decision.as_ref().unwrap().saved();
    let plan_value = json!({"schema":"kagiroi.build_broker.snapshot_forward_plan.v1","contract":"NativeSnapshotForwardPlanV1",
        "active_digest":active.digest,"owner_terminal":{"path":active.terminal_path,"digest":terminal_digest},
        "original_intent":intent,"original_decision":decision,"original_publication":publications,
        "native_cleanup":{"path":cleanup.terminal.path,"digest":cleanup.terminal.digest},
        "decision":"finish_original_terminal","role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    if let Some(bytes) = Fixed::new(owner, PLAN)?.candidate()? {
        if bytes != data::encode(&plan_value) {
            return Err(data::invalid("native_snapshot_forward_plan_changed"));
        }
    }
    if let Some(bytes) = Fixed::new(owner, retirement::PLAN)?.candidate()? {
        let expected = retirement::journal_plan(
            &active.digest,
            &active.terminal_path,
            &terminal_digest,
            &intent,
            &decision,
        );
        if bytes != data::encode(&expected) {
            return Err(data::invalid(
                "native_snapshot_forward_retirement_plan_changed",
            ));
        }
    }
    let claim = original
        .binding
        .launch
        .resources
        .development_writer
        .as_ref()
        .unwrap();
    let base_fence = || {
        original
            .binding
            .fence(active_path, active, interrupt, deadline)?;
        if !cleanup.unchanged() || cleanup.active_digest != active.digest {
            return Err(data::invalid("native_snapshot_forward_custody_changed"));
        }
        cleanup.require_empty_session()?;
        original.resources_unchanged(&mut || native_recovery::check_budget(interrupt, deadline))?;
        devcycle::writer::retirement::verify_frontier(
            owner,
            &active.digest,
            &terminal_digest,
            claim,
        )
    };
    base_fence()?;
    let mut original_fence = || {
        base_fence()?;
        if !original.intent.unchanged() || !original.decision.as_ref().unwrap().unchanged() {
            return Err(data::invalid(
                "native_snapshot_forward_original_journals_changed",
            ));
        }
        Ok(())
    };
    let plan = Fixed::new(owner, PLAN)?.publish(&data::encode(&plan_value), &mut original_fence)?;
    let mut publication_fence = || {
        original_fence()?;
        if !plan.unchanged() {
            return Err(data::invalid("native_snapshot_forward_plan_rebound"));
        }
        Ok(())
    };
    original.intent.normalize(&mut publication_fence)?;
    original
        .decision
        .as_ref()
        .unwrap()
        .normalize(&mut publication_fence)?;
    let bindings = original
        .binding
        .launch
        .resources
        .owner_publications
        .as_ref()
        .unwrap();
    for stem in reserved::OWNER_STEMS {
        let slots = reserved::owner_slots(owner, stem)?;
        let file = reserved::Reserved::open(&bindings.files[stem], &slots, reserved::OWNER_MASKS)?;
        file.publish_owner(owner, stem, &original.normal[stem], &mut publication_fence)?;
    }
    bindings.verify_closed(owner, true)?;
    let terminal = Blob::read(&active.terminal_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    if terminal.digest != terminal_digest {
        return Err(data::invalid("native_snapshot_forward_terminal_changed"));
    }
    let workspace = Path::new(active.value["owner_repo_root"].as_str().unwrap());
    let flights = active_path.parent().unwrap().join("flights");
    // The stopped owner's exact terminal is finished under the policy its
    // ActiveV2-frozen prebound recorded, never the checkout's current one.
    let prebound_digest = native_supervision::frozen_prebound(active)?;
    let history = devcycle::history::finalize(
        workspace,
        &flights,
        &terminal.path,
        devcycle::history::PolicyBinding::StoppedOwner {
            terminal_digest: &terminal_digest,
            prebound_digest,
        },
        &mut publication_fence,
    )?;
    let writer =
        devcycle::writer::retirement::retire(active_path, active, &terminal, claim, &mut || {
            publication_fence()?;
            if let Some(history) = &history {
                history.require_current_closed()?;
            }
            Ok(())
        })?;
    let mut final_fence = || {
        base_fence()?;
        writer.require_current_closed()?;
        if let Some(history) = &history {
            history.require_current_closed()?;
        }
        if !plan.unchanged() || !terminal.unchanged() {
            return Err(data::invalid(
                "native_snapshot_forward_retirement_inputs_changed",
            ));
        }
        Ok(())
    };
    let journals = retirement::retire_journals(
        owner,
        &active.digest,
        &terminal,
        &intent,
        &decision,
        &mut final_fence,
    )?;
    let value = json!({"schema":"kagiroi.build_broker.snapshot_forward_terminal.v1","contract":"NativeSnapshotForwardV1",
        "active_digest":active.digest,"plan":{"path":plan.path,"digest":plan.digest},"owner_terminal":plan_value["owner_terminal"],
        "history":history.as_ref().map(|h| json!({"path":h.terminal.path,"digest":h.terminal.digest})),
        "writer_retirement":writer.reference(),"journal_retirement":{"path":journals.path,"digest":journals.digest},
        "state":"original_terminal_finished","active_retirement_required":true,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    let receipt = Fixed::new(owner, TERMINAL)?.publish(&data::encode(&value), &mut final_fence)?;
    let closed = Closed {
        original,
        plan,
        receipt,
        terminal,
        writer,
        journals,
        history,
        deadline,
    };
    closed.require_current_closed()?;
    Ok(closed)
}
