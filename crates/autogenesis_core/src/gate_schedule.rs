//! The dispatch schedule of a gate plan's invalidated gates and the check of
//! the outcomes a run recorded (#239 P10 a2). No I/O, process or clock access.
//!
//! The runner (xtask `gate_plan`) executes exactly the schedule returned here
//! and checks, before it returns its results, that it recorded one outcome
//! (a measurement or a not-run record) per gate in plan order. This stage has
//! one shape only: every gate is its own barrier, in plan order, which is the
//! existing serial runner. Pools of gates run at the same time are a later
//! stage (P10 b); until then any parallelism other than 1 is refused here,
//! never run serially in its place.
use serde_json::Value;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;

/// Refused parallelism: only 1 is implemented.
pub const GATE_PARALLELISM_UNSUPPORTED: &str = "GATE_PARALLELISM_UNSUPPORTED";
/// The planned gate ids repeat or one is empty.
pub const GATE_PLAN_ID_DUPLICATE_OR_EMPTY: &str = "REQUIRED_GATE_DUPLICATE_OR_EMPTY";
/// An outcome names a gate the plan does not list.
pub const GATE_RESULT_UNKNOWN_ID: &str = "GATE_RESULT_UNKNOWN_ID";
/// A gate has a second outcome.
pub const GATE_RESULT_DUPLICATE_ID: &str = "GATE_RESULT_DUPLICATE_ID";
/// An outcome was recorded before the outcome of an earlier planned gate.
pub const GATE_RESULT_OUT_OF_PLAN_ORDER: &str = "GATE_RESULT_OUT_OF_PLAN_ORDER";
/// A run that must account for every gate left one without an outcome.
pub const GATE_RESULT_MISSING_ID: &str = "GATE_RESULT_MISSING_ID";
/// A stored outcome record has no gate id (absent, not a string, or empty).
pub const GATE_RESULT_ID_MISSING: &str = "GATE_RESULT_ID_MISSING";
/// A stored outcome record names another gate than the one it is stored for.
pub const GATE_RESULT_ID_MISMATCH: &str = "GATE_RESULT_ID_MISMATCH";

/// One dispatch step of a gate run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateScheduleStep {
    /// The gate at this plan position runs alone. It is decided after every
    /// earlier gate's outcome is recorded, and its own outcome is recorded
    /// before the next gate is decided.
    Barrier(usize),
}

/// The schedule of `gate_count` invalidated gates for `max_parallel`
/// concurrent gates. With 1 every gate is a barrier in plan order.
pub fn gate_execution_schedule(
    gate_count: usize,
    max_parallel: NonZeroUsize,
) -> Result<Vec<GateScheduleStep>, &'static str> {
    if max_parallel.get() != 1 {
        return Err(GATE_PARALLELISM_UNSUPPORTED);
    }
    Ok((0..gate_count).map(GateScheduleStep::Barrier).collect())
}

/// Checks the gate ids of the outcomes a run recorded, in the order it
/// recorded them, against the planned gate ids: they must be exactly the
/// first planned gates, each once, in plan order. A run that `complete`s
/// (the collecting policy, which records a not-run outcome for every gate it
/// does not start) must account for every planned gate; a run that stops at
/// its first failure leaves the later gates without an outcome, as before.
pub fn gate_outcomes_in_plan_order<'a>(
    planned: &[&'a str],
    recorded: impl IntoIterator<Item = &'a str>,
    complete: bool,
) -> Result<(), &'static str> {
    let mut position = BTreeMap::new();
    for (index, id) in planned.iter().enumerate() {
        if id.is_empty() || position.insert(*id, index).is_some() {
            return Err(GATE_PLAN_ID_DUPLICATE_OR_EMPTY);
        }
    }
    let mut next = 0usize;
    for id in recorded {
        match position.get(id) {
            None => return Err(GATE_RESULT_UNKNOWN_ID),
            Some(index) if *index < next => return Err(GATE_RESULT_DUPLICATE_ID),
            Some(index) if *index > next => return Err(GATE_RESULT_OUT_OF_PLAN_ORDER),
            Some(_) => next += 1,
        }
    }
    if complete && next != planned.len() {
        return Err(GATE_RESULT_MISSING_ID);
    }
    Ok(())
}

/// The gate id a stored outcome record (a measurement or a not-run record)
/// names in its own `gate_id`. The ids a run checks against the plan are read
/// with this from what it stored, never from what it meant to store.
pub fn outcome_record_gate_id(record: &Value) -> Result<&str, &'static str> {
    match record.get("gate_id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => Ok(id),
        _ => Err(GATE_RESULT_ID_MISSING),
    }
}

/// Checks, before a record is stored for the planned gate `gate_id`, that the
/// record names exactly that gate.
pub fn check_outcome_record(record: &Value, gate_id: &str) -> Result<(), &'static str> {
    if outcome_record_gate_id(record)? == gate_id {
        Ok(())
    } else {
        Err(GATE_RESULT_ID_MISMATCH)
    }
}

#[cfg(test)]
#[path = "gate_schedule_tests.rs"]
mod tests;
