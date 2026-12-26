//! The owner terminal and original writer retirement precede consumption of
//! the old snapshot journals. Their complete bytes remain in a durable plan.
use super::{ABORT_PLAN, Binding, Cleanup, DEADLINE_MS, Journal, TreeMode};
use crate::{
    devcycle, fsio, hostproc,
    native_recovery::{self, owner, publication::Fixed},
    native_resources::DeviceRule,
    protected_data as data,
    scheduler::Active,
};
use data::Blob;
use serde_json::{Value, json};
use std::{io, path::Path, sync::atomic::AtomicI32};

pub(super) const PLAN: &str = "snapshot-journal-retirement-plan.json";
const TERMINAL: &str = "snapshot-journal-retirement-terminal.json";

pub(crate) struct HistoryIntent {
    pub value: Value,
    pub durable: Option<Blob>,
    current: Option<Blob>,
}
impl HistoryIntent {
    pub fn unchanged(&self) -> bool {
        self.durable.as_ref().is_none_or(Blob::unchanged)
            && self.current.as_ref().is_none_or(Blob::unchanged)
    }
}

/// Read an active journal or its explicit, terminal-bound retirement plan.
/// Parser failure never selects the other state. Current bytes are checked
/// during this read, but may be legitimately consumed after history closes.
pub(crate) fn history_intent(
    root: &Path,
    terminal: &Blob,
    devices: DeviceRule,
) -> io::Result<HistoryIntent> {
    let retirement = Fixed::new(root, PLAN)?;
    let plan_mask = retirement.topology()?.0;
    if plan_mask == 4 {
        let plan = Blob::read(&retirement.path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        let value = plan.json()?;
        let intent = Journal::load_under(
            root,
            "snapshot-publication-intent",
            Some(&value["original_intent"]),
            devices,
        )?
        .ok_or_else(|| data::invalid("snapshot_history_retired_intent_missing"))?;
        let decision = Journal::load_under(
            root,
            "publication-decision",
            Some(&value["original_decision"]),
            devices,
        )?
        .ok_or_else(|| data::invalid("snapshot_history_retired_decision_missing"))?;
        let active_digest = value["active_digest"]
            .as_str()
            .filter(|s| data::digest(&json!(s)))
            .ok_or_else(|| data::invalid("snapshot_history_retirement_active_invalid"))?;
        if value
            != journal_plan(
                active_digest,
                &terminal.path,
                &terminal.digest,
                &intent.saved(),
                &decision.saved(),
            )
            || !intent.unchanged()
            || !decision.unchanged()
            || !plan.unchanged()
        {
            return Err(data::invalid("snapshot_history_retirement_plan_invalid"));
        }
        let intent_value = data::unique_json(&intent.bytes)?;
        if intent_value["active"]["digest"] != active_digest {
            return Err(data::invalid("snapshot_history_retirement_intent_mismatch"));
        }
        Ok(HistoryIntent {
            value: intent_value,
            durable: Some(plan),
            current: None,
        })
    } else {
        let current = Fixed::owner(root, "snapshot-publication-intent")?;
        if current.topology()?.0 != 4 {
            return Err(data::invalid(
                "snapshot_history_intent_not_final_or_retired",
            ));
        }
        let blob = Blob::read(&current.path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        let value = blob.json()?;
        if !blob.unchanged() {
            return Err(data::invalid("snapshot_history_intent_changed"));
        }
        Ok(HistoryIntent {
            value,
            durable: None,
            current: Some(blob),
        })
    }
}

pub struct FinalizedAbort {
    terminal: Blob,
    writer: devcycle::writer::retirement::Retired,
    journals: Blob,
}
impl FinalizedAbort {
    pub fn reference(&self) -> Value {
        json!({"owner_terminal":{"path":self.terminal.path,"digest":self.terminal.digest},"writer_retirement":self.writer.reference(),
            "journal_retirement":{"path":self.journals.path,"digest":self.journals.digest},"active_retirement_required":true,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }
    pub fn require_current_closed(&self) -> io::Result<()> {
        self.writer.require_current_closed()?;
        if !self.terminal.unchanged()
            || !self.journals.unchanged()
            || !journals_absent(self.terminal.path.parent().unwrap())?
        {
            return Err(data::invalid("native_snapshot_finalization_changed"));
        }
        Ok(())
    }
}

pub(crate) fn retire_current_journals(
    root: &Path,
    active_digest: &str,
    terminal: &Blob,
    intent: &Blob,
    decision: &Blob,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<Blob> {
    fence()?;
    let original_intent = Journal::load(root, "snapshot-publication-intent", None)?
        .ok_or_else(|| data::invalid("native_snapshot_retirement_intent_missing"))?;
    let original_decision = Journal::load(root, "publication-decision", None)?
        .ok_or_else(|| data::invalid("native_snapshot_retirement_decision_missing"))?;
    if original_intent.bytes != intent.bytes
        || original_decision.bytes != decision.bytes
        || !intent.unchanged()
        || !decision.unchanged()
        || !original_intent.unchanged()
        || !original_decision.unchanged()
    {
        return Err(data::invalid(
            "native_snapshot_retirement_originals_changed",
        ));
    }
    retire_journals(
        root,
        active_digest,
        terminal,
        &original_intent.saved(),
        &original_decision.saved(),
        fence,
    )
}

pub(super) fn journal_plan(
    active_digest: &str,
    terminal_path: &Path,
    terminal_digest: &str,
    intent: &Value,
    decision: &Value,
) -> Value {
    json!({"schema":"kagiroi.build_broker.snapshot_journal_retirement_plan.v1","contract":"SnapshotJournalRetirementPlanV1",
        "active_digest":active_digest,"owner_terminal":{"path":terminal_path,"digest":terminal_digest},
        "original_intent":intent,"original_decision":decision,"intent":"retire_exact_original_journals",
        "effect_class":"local_snapshot_journal_retirement","role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

pub(crate) fn retire_journals(
    root: &Path,
    active_digest: &str,
    terminal: &Blob,
    intent: &Value,
    decision: &Value,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<Blob> {
    fence()?;
    Journal::load(root, "snapshot-publication-intent", Some(intent))?
        .ok_or_else(|| data::invalid("native_snapshot_retirement_intent_missing"))?;
    Journal::load(root, "publication-decision", Some(decision))?;
    let slot = Fixed::new(root, PLAN)?;
    let value = journal_plan(
        active_digest,
        &terminal.path,
        &terminal.digest,
        intent,
        decision,
    );
    let bytes = data::encode(&value);
    let saved = slot.candidate()?;
    if saved.as_ref().is_some_and(|b| *b != bytes) {
        return Err(data::invalid(
            "native_snapshot_journal_retirement_plan_changed",
        ));
    }
    let final_slot = Fixed::new(root, TERMINAL)?;
    let final_value = json!({"schema":"kagiroi.build_broker.snapshot_journal_retirement_terminal.v1","contract":"SnapshotJournalRetirementV1",
        "active_digest":active_digest,"plan":{"path":slot.path,"digest":fsio::sha256_label(&bytes)},"owner_terminal":value["owner_terminal"],
        "state":"original_journals_retired","role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    let final_bytes = data::encode(&final_value);
    if let Some(closed) = final_slot.candidate()? {
        if saved.is_none() || closed != final_bytes || !journals_absent(root)? {
            return Err(data::invalid(
                "native_snapshot_journal_retirement_resurrected_or_changed",
            ));
        }
    }
    let plan = slot.publish(&bytes, fence)?;
    let mut guarded = || {
        fence()?;
        if !plan.unchanged() || !terminal.unchanged() {
            return Err(data::invalid(
                "native_snapshot_journal_retirement_fence_changed",
            ));
        }
        Ok(())
    };
    if !decision.is_null() {
        Journal::retire(root, "publication-decision", decision, &mut guarded)?;
    }
    Journal::retire(root, "snapshot-publication-intent", intent, &mut guarded)?;
    if !journals_absent(root)? {
        return Err(data::invalid(
            "native_snapshot_journal_retirement_incomplete",
        ));
    }
    let closed = final_slot.publish(&final_bytes, &mut guarded)?;
    guarded()?;
    if !journals_absent(root)? || !closed.unchanged() {
        return Err(data::invalid(
            "native_snapshot_journal_retirement_changed_after_terminal",
        ));
    }
    Ok(closed)
}
pub(super) fn journals_absent(root: &Path) -> io::Result<bool> {
    Ok(
        Fixed::owner(root, "publication-decision")?.topology()?.0 == 0
            && Fixed::owner(root, "snapshot-publication-intent")?
                .topology()?
                .0
                == 0,
    )
}

/// Caller holds the scheduler lock. A verified failure terminal is mandatory;
/// this function never turns the resource-phase receipt into owner success.
pub fn finalize_abort(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<FinalizedAbort> {
    let binding = Binding::load(active)?;
    let deadline = hostproc::monotonic_ms() + DEADLINE_MS;
    // One complete hashed read of the tree for this phase. Every fence below
    // re-evaluates the same owner validation and compares every current byte
    // of the tree with this read instead of hashing it again.
    let chain = owner::validate_with(active, None, TreeMode::Establish)?;
    let witness = chain
        .snapshot_witness(active)
        .ok_or_else(|| data::invalid("native_snapshot_finalization_witness_missing"))?;
    let terminal = chain.terminal.clone();
    let claim = binding
        .launch
        .resources
        .development_writer
        .as_ref()
        .ok_or_else(|| data::invalid("native_snapshot_finalization_writer_missing"))?;
    let plan = Blob::read(
        &active.owner_evidence_root.join(ABORT_PLAN),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    let value = plan.json()?;
    let mut fence = || {
        binding.fence(active_path, active, interrupt, deadline)?;
        // The fresh validation below re-reads every receipt; the entry chain
        // additionally binds the exact objects it read at this phase's entry.
        if !cleanup.unchanged()
            || cleanup.active_digest != active.digest
            || !terminal.unchanged()
            || !plan.unchanged()
            || !chain.snapshot_inputs_unchanged()
        {
            return Err(data::invalid("native_snapshot_finalization_inputs_changed"));
        }
        cleanup.require_empty_session()?;
        owner::validate_with(active, Some(&terminal.digest), TreeMode::Reuse(&witness))?;
        native_recovery::check_budget(interrupt, deadline)
    };
    fence()?;
    let writer =
        devcycle::writer::retirement::retire(active_path, active, &terminal, claim, &mut fence)?;
    let mut retired_writer_fence = || {
        fence()?;
        writer.require_current_closed()
    };
    let journals = retire_journals(
        &active.owner_evidence_root,
        &active.digest,
        &terminal,
        &value["original_intent"],
        &value["original_decision"],
        &mut retired_writer_fence,
    )?;
    retired_writer_fence()?;
    owner::validate_with(active, Some(&terminal.digest), TreeMode::Reuse(&witness))?;
    let finalized = FinalizedAbort {
        terminal,
        writer,
        journals,
    };
    finalized.require_current_closed()?;
    Ok(finalized)
}
