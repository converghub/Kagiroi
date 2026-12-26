//! Typed scheduler selection mechanism.
//!
//! Higher-level blocking policy remains outside this module. Hint and runqueue
//! sources converge only after exact, reversible source custody is available.

use crate::sched::dispatch_wait_observation_core::DispatchWaitSourceV1;
use core::sync::atomic::Ordering;

use super::{
    PENDING_WAKE, PullNextDispatchErrorV1, RUN_QUEUE, RUN_QUEUE_OWNER, SELECTED_DISPATCH_LEDGER,
    SelectedDispatchLedgerClaimErrorV1, SelectedDispatchSourceV1, SelectedDispatchV1,
    begin_pid_state_operation, current_core_id, drain_pending_wake_locked, pid_running_elsewhere,
    release_run_queue_owner_exact, run_queue_owner_is_exact, selected_dispatch_fail_stop,
    trace_runq_event,
};

/// Scheduler-supplied candidate verdict. This module deliberately does not
/// interpret any libOS readiness policy.
pub(super) enum DispatchCandidateEligibilityV1 {
    Eligible(Option<super::DispatchWaitTerminalV1>),
    Skip(&'static str),
}

/// Claim an exact target for architecture dispatch. An exact target already
/// present in the current core's hint or run queue is claimed as that source;
/// Direct is only the no-source fallback. The ledger, target introduction and
/// PID-state operation remain live until the context compositor publishes the
/// exact current PID.
pub(crate) fn select_direct_dispatch(
    pid: u32,
) -> Result<SelectedDispatchV1, PullNextDispatchErrorV1> {
    select_exact_target(pid, true)?.ok_or(PullNextDispatchErrorV1::InvalidDirectTarget)
}

#[cfg(kagiroi_linux_personality_active)]
/// A wait preference names a candidate, but supplies no runnable source.
/// In particular, an executing child may be between image publication and
/// its next wake. Leave that transition to its owner and select other work.
pub(crate) fn select_runnable_preferred_target(
    pid: u32,
) -> Result<Option<SelectedDispatchV1>, PullNextDispatchErrorV1> {
    select_exact_target(pid, false)
}

fn select_exact_target(
    pid: u32,
    allow_unqueued: bool,
) -> Result<Option<SelectedDispatchV1>, PullNextDispatchErrorV1> {
    let core_id = current_core_id();
    let expected_current_pid = crate::proc::current_pid_for_core(core_id).unwrap_or(0);
    if pid == 0 || crate::proc::PROC_TABLE.lock().get_opt(pid).is_none() {
        return Err(PullNextDispatchErrorV1::InvalidDirectTarget);
    }
    let mut owner = if let Some(owner) =
        select_exact_hint_dispatch(pid, core_id, expected_current_pid)?
    {
        owner
    } else if let Some(owner) = select_exact_run_queue_dispatch(pid, core_id, expected_current_pid)?
    {
        owner
    } else if allow_unqueued {
        select_source_dispatch(
            pid,
            core_id,
            expected_current_pid,
            SelectedDispatchSourceV1::Direct,
        )?
    } else {
        return Ok(None);
    };
    // This records the exact-target entry, regardless of the owned source.
    // No registered-wait guard is inferred and a dropped observer cannot reject selection.
    owner.wait_terminal = super::DISPATCH_WAIT_RECEIPTS
        .record_exact_target(pid, super::tick_count())
        .ok();
    Ok(Some(owner))
}

fn claim_dispatch_guards(
    pid: u32,
    core_id: usize,
) -> Result<
    (
        crate::sched::execution_retirement::ProductionExecutionIntroductionGuardV1,
        super::PidStateOperationV1,
        super::SelectedDispatchLedgerClaimV1<'static, { super::MAX_CORES }>,
    ),
    PullNextDispatchErrorV1,
> {
    let execution_introduction = crate::sched::execution_retirement::begin_introduction(pid)
        .map_err(|_| PullNextDispatchErrorV1::ExecutionIntroductionClosed)?;
    let pid_state_operation =
        begin_pid_state_operation(pid).ok_or(PullNextDispatchErrorV1::PidStateOperationClosed)?;
    let ledger = match SELECTED_DISPATCH_LEDGER.try_claim(core_id, pid) {
        Ok(ledger) => ledger,
        Err(SelectedDispatchLedgerClaimErrorV1::CoreBusy) => {
            return Err(PullNextDispatchErrorV1::CoreAlreadyOwnsSelection);
        }
        Err(SelectedDispatchLedgerClaimErrorV1::PidBusy) => {
            return Err(PullNextDispatchErrorV1::PidAlreadySelected);
        }
        Err(SelectedDispatchLedgerClaimErrorV1::NonceExhausted) => {
            return Err(PullNextDispatchErrorV1::LedgerNonceExhausted);
        }
        Err(SelectedDispatchLedgerClaimErrorV1::InvalidSelection) => {
            selected_dispatch_fail_stop();
        }
    };
    Ok((execution_introduction, pid_state_operation, ledger))
}

fn select_source_dispatch(
    pid: u32,
    core_id: usize,
    expected_current_pid: u32,
    source: SelectedDispatchSourceV1,
) -> Result<SelectedDispatchV1, PullNextDispatchErrorV1> {
    let (execution_introduction, pid_state_operation, ledger) =
        claim_dispatch_guards(pid, core_id)?;
    let owner = SelectedDispatchV1 {
        pid,
        core_id,
        expected_current_pid,
        ledger,
        execution_introduction,
        pid_state_operation,
        source: Some(source),
        wait_terminal: None,
        entry_handoff_generation: None,
        armed: true,
        _not_send_sync: core::marker::PhantomData,
    };
    // Ledger acquisition closes the selected-dispatch race, then both ambient
    // current state and peer-core exclusion are sampled again under custody.
    if !owner.revalidate_custody() {
        return Err(PullNextDispatchErrorV1::CurrentPidChanged);
    }
    // This constructor is used only for Direct: no hint/runqueue source was
    // taken. Preserve custody failure above; only the peer observation itself
    // makes an optional exact-target preference unavailable.
    if !owner.peer_current_is_clear() {
        return Err(PullNextDispatchErrorV1::DirectTargetRunningElsewhere);
    }
    Ok(owner)
}

/// A scalar-only explicit target used to be woken just before reselection.
/// Keep the selected ledger while publishing/taking that queue source instead.
/// Existing queue/hint sources already have rollback custody and need no wake.
pub(super) fn retain_explicit_runnable_source(
    mut owner: SelectedDispatchV1,
) -> Result<SelectedDispatchV1, PullNextDispatchErrorV1> {
    if !owner.revalidate_custody() || !owner.peer_current_is_clear() {
        return Err(PullNextDispatchErrorV1::CurrentPidChanged);
    }
    if !matches!(owner.source, Some(SelectedDispatchSourceV1::Direct)) {
        return Ok(owner);
    }
    if matches!(
        super::wake_pid_with_outcome(owner.pid),
        crate::sched::timer_wake_core::WakePublicationV1::Rejected(_)
    ) {
        return Err(PullNextDispatchErrorV1::PidStateOperationClosed);
    }
    let mut queue = RUN_QUEUE.lock();
    drain_pending_wake_locked(&mut queue);
    if !take_exact_run_queue_source_locked(&mut queue, owner.pid)? {
        return Err(PullNextDispatchErrorV1::RunnableSourceInconsistent);
    }
    // No fallible operation follows destructive take before ownership changes.
    owner.source = Some(SelectedDispatchSourceV1::RunQueue);
    drop(queue);
    if !owner.revalidate_custody() || !owner.peer_current_is_clear() {
        return Err(PullNextDispatchErrorV1::CurrentPidChanged);
    }
    Ok(owner)
}

fn check_before_exact_source_take(
    ledger: &super::SelectedDispatchLedgerClaimV1<'_, { super::MAX_CORES }>,
    core: usize,
    current: u32,
    target: u32,
) -> Result<(), PullNextDispatchErrorV1> {
    crate::sched::blocked_wait_dispatch_core::admit_exact_source_take(
        ledger.is_exact()
            && current_core_id() == core
            && crate::proc::current_pid_for_core(core).unwrap_or(0) == current,
        || pid_running_elsewhere(target, core),
    )
}

fn select_exact_hint_dispatch(
    pid: u32,
    core_id: usize,
    expected_current_pid: u32,
) -> Result<Option<SelectedDispatchV1>, PullNextDispatchErrorV1> {
    let identity = match crate::sched::hint::peek_next_identity(core_id) {
        Ok(Some(identity)) if identity.pid() == pid => identity,
        Ok(_) => return Ok(None),
        Err(crate::sched::hint::HintMailboxErrorV1::Busy { .. }) => {
            return Err(PullNextDispatchErrorV1::HintMailboxBusy);
        }
        Err(error) => {
            return Err(PullNextDispatchErrorV1::HintIdentityStale(
                error.peek_stop_site(),
            ));
        }
    };
    let (execution_introduction, pid_state_operation, ledger) =
        claim_dispatch_guards(pid, core_id)?;
    check_before_exact_source_take(&ledger, core_id, expected_current_pid, pid)?;
    let hint = match crate::sched::hint::take_next_exact(identity) {
        Ok(hint) => hint,
        Err(crate::sched::hint::HintMailboxErrorV1::Busy { .. }) => {
            return Err(PullNextDispatchErrorV1::HintMailboxBusy);
        }
        Err(error) => {
            return Err(PullNextDispatchErrorV1::HintIdentityStale(
                error.take_stop_site(),
            ));
        }
    };
    let mut queue = RUN_QUEUE.lock();
    drain_pending_wake_locked(&mut queue);
    let has_run_queue_source = take_exact_run_queue_source_locked(&mut queue, pid)?;
    drop(queue);
    let source = if has_run_queue_source {
        SelectedDispatchSourceV1::HintAndRunQueue(hint)
    } else {
        SelectedDispatchSourceV1::Hint(hint)
    };
    let owner = SelectedDispatchV1 {
        pid,
        core_id,
        expected_current_pid,
        ledger,
        execution_introduction,
        pid_state_operation,
        source: Some(source),
        wait_terminal: None,
        entry_handoff_generation: None,
        armed: true,
        _not_send_sync: core::marker::PhantomData,
    };
    if !owner.revalidate_custody() || !owner.peer_current_is_clear() {
        return Err(PullNextDispatchErrorV1::CurrentPidChanged);
    }
    Ok(Some(owner))
}

fn take_exact_run_queue_source_locked(
    queue: &mut alloc::collections::VecDeque<u32>,
    pid: u32,
) -> Result<bool, PullNextDispatchErrorV1> {
    let Some(position) = exact_run_queue_source_position_locked(queue, pid)? else {
        return Ok(false);
    };
    let index = crate::proc::pid_index(pid);
    if queue.remove(position) != Some(pid)
        || !run_queue_owner_is_exact(&RUN_QUEUE_OWNER[index], pid)
        || PENDING_WAKE[index].load(Ordering::Acquire) != 0
    {
        selected_dispatch_fail_stop();
    }
    Ok(true)
}

fn exact_run_queue_source_position_locked(
    queue: &alloc::collections::VecDeque<u32>,
    pid: u32,
) -> Result<Option<usize>, PullNextDispatchErrorV1> {
    let index = crate::proc::pid_index(pid);
    if index >= RUN_QUEUE_OWNER.len() {
        return Err(PullNextDispatchErrorV1::InvalidDirectTarget);
    }
    let owner_is_exact = run_queue_owner_is_exact(&RUN_QUEUE_OWNER[index], pid);
    let mut positions = queue
        .iter()
        .enumerate()
        .filter_map(|(position, queued)| (*queued == pid).then_some(position));
    let position = positions.next();
    let duplicate = positions.next().is_some();
    if position.is_none() && owner_is_exact {
        // Read the publisher before the pending word: its release follows
        // pending publication or owner rollback. The queue guard excludes a drain.
        if super::WAKE_PUBLISHER[index].load(Ordering::Acquire) == pid
            || PENDING_WAKE[index].load(Ordering::Acquire) == pid
        {
            return Err(PullNextDispatchErrorV1::WakePublicationPending);
        }
        if !run_queue_owner_is_exact(&RUN_QUEUE_OWNER[index], pid) {
            return Ok(None);
        }
    }
    super::run_queue_core::classify_exact_run_queue_source(
        position,
        duplicate,
        owner_is_exact,
        PENDING_WAKE[index].load(Ordering::Acquire),
    )
}

fn select_exact_run_queue_dispatch(
    pid: u32,
    core_id: usize,
    expected_current_pid: u32,
) -> Result<Option<SelectedDispatchV1>, PullNextDispatchErrorV1> {
    // A selected peer legitimately holds the owner word after removing the
    // queue entry. Claim the ledger before testing queue/owner consistency.
    let (execution_introduction, pid_state_operation, ledger) =
        claim_dispatch_guards(pid, core_id)?;
    check_before_exact_source_take(&ledger, core_id, expected_current_pid, pid)?;
    let mut queue = RUN_QUEUE.lock();
    drain_pending_wake_locked(&mut queue);
    if exact_run_queue_source_position_locked(&queue, pid)?.is_none() {
        return Ok(None);
    }
    if !take_exact_run_queue_source_locked(&mut queue, pid)? {
        selected_dispatch_fail_stop();
    }
    trace_runq_event(
        "pull-select",
        pid,
        "selected_exact_typed",
        core_id,
        queue.len(),
    );
    // The owner's rollback path reacquires RUN_QUEUE. Release the selector's
    // scan guard before any fallible custody revalidation can drop `owner`.
    drop(queue);
    let owner = SelectedDispatchV1 {
        pid,
        core_id,
        expected_current_pid,
        ledger,
        execution_introduction,
        pid_state_operation,
        source: Some(SelectedDispatchSourceV1::RunQueue),
        wait_terminal: None,
        entry_handoff_generation: None,
        armed: true,
        _not_send_sync: core::marker::PhantomData,
    };
    if !owner.revalidate_custody() || !owner.peer_current_is_clear() {
        return Err(PullNextDispatchErrorV1::CurrentPidChanged);
    }
    Ok(Some(owner))
}

/// The queue owns the source until all three existing guards are acquired.
/// After the destructive take there is no fallible operation: the returned
/// owner crosses the queue-guard scope before inspection or Drop can run.
fn capture_run_queue_front(
    queue: &mut alloc::collections::VecDeque<u32>,
    core_id: usize,
    expected_current_pid: u32,
) -> Result<super::run_queue_core::RunQueueCaptureV1<SelectedDispatchV1>, PullNextDispatchErrorV1> {
    use super::run_queue_core::RunQueueCaptureV1;
    let Some(pid) = queue.front().copied() else {
        return Ok(RunQueueCaptureV1::Empty);
    };
    let index = crate::proc::pid_index(pid);
    if index >= RUN_QUEUE_OWNER.len() || !run_queue_owner_is_exact(&RUN_QUEUE_OWNER[index], pid) {
        let _ = queue.pop_front();
        trace_runq_event("pull-skip", pid, "stale_queue_owner", core_id, queue.len());
        return Ok(RunQueueCaptureV1::Skipped);
    }
    if crate::proc::PROC_TABLE.lock().get_opt(pid).is_none() {
        let _ = queue.pop_front();
        if !release_run_queue_owner_exact(&RUN_QUEUE_OWNER[index], pid) {
            selected_dispatch_fail_stop();
        }
        trace_runq_event("pull-skip", pid, "missing_proc", core_id, queue.len());
        return Ok(RunQueueCaptureV1::Skipped);
    }
    // A resident PID cannot be selected. Leave its exact source owned by
    // the queue, in the same position as a completed defer-to-tail.
    // Keep tracing and exceptional custody states on the full path.
    if !super::SCHED_RUNQ_TRACE_ENABLED
        && super::run_queue_core::current_pid_capture_skip_reason(pid, expected_current_pid, || {
            pid_running_elsewhere(pid, core_id)
        })
        .is_some()
        && PENDING_WAKE[index].load(Ordering::Acquire) == 0
        && SELECTED_DISPATCH_LEDGER.can_defer_resident(core_id)
    {
        queue.rotate_left(1);
        return Ok(RunQueueCaptureV1::Skipped);
    }
    let (execution_introduction, pid_state_operation, ledger) =
        match claim_dispatch_guards(pid, core_id) {
            Ok(guards) => guards,
            Err(error) if error.skip_reason_before_source_take().is_some() => {
                queue.rotate_left(1);
                let reason = error
                    .skip_reason_before_source_take()
                    .unwrap_or_else(|| selected_dispatch_fail_stop());
                trace_runq_event("pull-requeue", pid, reason, core_id, queue.len());
                return Ok(RunQueueCaptureV1::Skipped);
            }
            Err(error) => return Err(error),
        };
    if !super::run_queue_core::take_selected_run_queue_front_exact(
        queue,
        &RUN_QUEUE_OWNER[index],
        &PENDING_WAKE[index],
        pid,
    ) {
        selected_dispatch_fail_stop();
    }
    Ok(RunQueueCaptureV1::Owned(SelectedDispatchV1 {
        pid,
        core_id,
        expected_current_pid,
        ledger,
        execution_introduction,
        pid_state_operation,
        source: Some(SelectedDispatchSourceV1::RunQueue),
        wait_terminal: None,
        entry_handoff_generation: None,
        armed: true,
        _not_send_sync: core::marker::PhantomData,
    }))
}

/// Typed runnable-source selection. It never returns a bare PID after
/// destructive removal. The scheduler passes a generic eligibility predicate;
/// this mechanism owns only exact source, ledger, introduction and PID-state
/// custody.
pub(super) fn pull_next_dispatch_with_eligibility(
    mut eligibility: impl FnMut(u32, DispatchWaitSourceV1) -> DispatchCandidateEligibilityV1,
) -> Result<Option<SelectedDispatchV1>, PullNextDispatchErrorV1> {
    let core_id = current_core_id();
    let expected_current_pid = crate::proc::current_pid_for_core(core_id).unwrap_or(0);
    let hint_identity = match crate::sched::hint::peek_next_identity(core_id) {
        Ok(identity) => identity,
        Err(crate::sched::hint::HintMailboxErrorV1::Busy { .. }) => {
            return Err(PullNextDispatchErrorV1::HintMailboxBusy);
        }
        Err(error) => {
            return Err(PullNextDispatchErrorV1::HintIdentityStale(
                error.peek_stop_site(),
            ));
        }
    };
    let mut inspect = |mut owner: SelectedDispatchV1| {
        // Source/ledger custody precedes completion. A peer's current PID
        // is not excluded by the selected ledger alone.
        owner.check_selection_custody(1)?;
        if !owner.peer_current_is_clear() {
            trace_runq_event("pull-requeue", owner.pid, "running_elsewhere", core_id, 0);
            owner.defer_run_queue_to_tail();
            return Ok(None);
        }
        let pid = owner.pid;
        let wait_terminal = match eligibility(pid, DispatchWaitSourceV1::RunQueue) {
            DispatchCandidateEligibilityV1::Skip(reason) => {
                trace_runq_event("pull-requeue", pid, reason, core_id, 0);
                owner.defer_run_queue_to_tail();
                return Ok(None);
            }
            DispatchCandidateEligibilityV1::Eligible(terminal) => terminal,
        };
        owner.wait_terminal = wait_terminal;
        // can_run rejects blocked PIDs: it must follow the exact wait
        // completion rather than suppressing that completion beforehand.
        let refused = if !crate::sched::config::pid_allowed_on_core(pid, core_id) {
            Some("affinity_denied")
        } else if !crate::sched::reservation::can_run(pid, core_id) {
            Some("reservation_denied")
        } else {
            None
        };
        if let Some(reason) = refused {
            trace_runq_event("pull-requeue", pid, reason, core_id, 0);
            owner.defer_run_queue_to_tail();
            return Ok(None);
        }
        owner.check_selection_custody(2)?;
        if !owner.peer_current_is_clear() {
            trace_runq_event("pull-requeue", owner.pid, "running_elsewhere", core_id, 0);
            owner.defer_run_queue_to_tail();
            return Ok(None);
        }
        trace_runq_event("pull-select", pid, "selected_typed", core_id, 0);
        // A selection settles the claim of a wake publication on this core.
        super::WAIT_WAKE.settle_by_selection(core_id);
        Ok(Some(owner))
    };
    if let Some(hint_identity) = hint_identity {
        let pid = hint_identity.pid();
        if crate::proc::PROC_TABLE.lock().get_opt(pid).is_some() {
            let claimed = match claim_dispatch_guards(pid, core_id) {
                Ok(guards) => Some(guards),
                Err(error) if error.skip_reason_before_source_take().is_some() => None,
                Err(error) => return Err(error),
            };
            if let Some((execution_introduction, pid_state_operation, ledger)) = claimed {
                let check = if !ledger.is_exact() {
                    2
                } else if current_core_id() != core_id {
                    1
                } else if crate::proc::current_pid_for_core(core_id).unwrap_or(0)
                    != expected_current_pid
                {
                    10
                } else {
                    0
                };
                if check != 0 {
                    return Err(PullNextDispatchErrorV1::SelectionCustodyLost {
                        pid,
                        site: 3,
                        check,
                    });
                }
                if !pid_running_elsewhere(pid, core_id) {
                    let hint = match crate::sched::hint::take_next_exact(hint_identity) {
                        Ok(hint) => hint,
                        Err(crate::sched::hint::HintMailboxErrorV1::Busy { .. }) => {
                            return Err(PullNextDispatchErrorV1::HintMailboxBusy);
                        }
                        Err(error) => {
                            return Err(PullNextDispatchErrorV1::HintIdentityStale(
                                error.take_stop_site(),
                            ));
                        }
                    };
                    let owner = super::run_queue_core::transfer_hint_to_queue_with(
                        hint,
                        || super::wake_pid_with_outcome(pid),
                        || {
                            let mut queue = RUN_QUEUE.lock();
                            drain_pending_wake_locked(&mut queue);
                            if !take_exact_run_queue_source_locked(&mut queue, pid)? {
                                return Ok(None);
                            }
                            // Destructive take is followed only by owner construction.
                            let owner = SelectedDispatchV1 {
                                pid,
                                core_id,
                                expected_current_pid,
                                ledger,
                                execution_introduction,
                                pid_state_operation,
                                source: Some(SelectedDispatchSourceV1::RunQueue),
                                wait_terminal: None,
                                entry_handoff_generation: None,
                                armed: true,
                                _not_send_sync: core::marker::PhantomData,
                            };
                            drop(queue);
                            Ok(Some(owner))
                        },
                        |hint| hint.consume(),
                    )?;
                    if let Some(owner) = owner {
                        if let Some(owner) = inspect(owner)? {
                            return Ok(Some(owner));
                        }
                    }
                }
            }
        }
    }
    let selected = super::run_queue_core::scan_owned_run_queue_with(
        || RUN_QUEUE.lock(),
        |queue| drain_pending_wake_locked(queue),
        |queue| capture_run_queue_front(queue, core_id, expected_current_pid),
        inspect,
    )?;
    if selected.is_none() && super::SCHED_RUNQ_TRACE_ENABLED {
        let depth = RUN_QUEUE.lock().len();
        trace_runq_event("pull-empty", 0, "no_typed_candidate", core_id, depth);
    }
    Ok(selected)
}
