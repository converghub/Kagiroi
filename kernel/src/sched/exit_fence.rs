//! Exact retirement fencing for an admitted set of executing subjects.

/// Upper bound of one reserved retirement set. The caller may release
/// larger sets one member at a time.
const SET_REVOCATION_CAPACITY: usize = 64;

enum SetRevocation {
    Owned(
        crate::sched::execution_retirement::ProductionExecutionSetRetirementReservationV1<
            SET_REVOCATION_CAPACITY,
        >,
    ),
    Unavailable,
    RevokedByPeer,
}

/// Revokes every member's execution binding at once (one published fence
/// epoch, cross-core kick) and waits, holding no lock, until no other core
/// executes a member and no introduction of one is in flight. Members on
/// other cores leave at their own next kernel boundary; only the calling
/// member, exempt, still runs. One epoch is published at a time, so another
/// group's exit is waited for; a caller already revoked by a concurrent exit
/// of its own group leaves that exit to its owner.
fn reserve_exact_set(members: &[u32]) -> SetRevocation {
    use crate::sched::execution_retirement as retirement;
    use crate::sched::execution_retirement_core::{
        ExactPidSetV1, ExecutionRemoteQuiescenceV2, ExecutionSetRetirementDrainV1,
        RetiringAddressIdentityV2,
    };
    let Some(caller) = crate::proc::current_pid() else {
        return SetRevocation::Unavailable;
    };
    if !members.contains(&caller) {
        return SetRevocation::Unavailable;
    }
    let Ok(set) = ExactPidSetV1::<SET_REVOCATION_CAPACITY>::from_sorted(members) else {
        return SetRevocation::Unavailable;
    };
    let Some((root, root_generation)) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(caller)
    else {
        return SetRevocation::Unavailable;
    };
    // The per-member release below owns the address teardown; a shared-root
    // survivor outside the group may keep the root installed.
    let address = RetiringAddressIdentityV2::new(root, root_generation, false);
    let mut preceding = None;
    let reservation = loop {
        if retirement::published_retirement_member_exact(caller) {
            return SetRevocation::RevokedByPeer;
        }
        if !preceding.is_some_and(retirement::retirement_epoch_active) {
            match retirement::reserve(set, address) {
                Ok(reservation) => break reservation,
                Err(retirement::ProductionExecutionRetirementErrorV1::Core(
                    crate::sched::execution_retirement_core::ExecutionRetirementErrorV1::ActiveRetirementEpoch { epoch },
                )) => preceding = Some(epoch),
                Err(retirement::ProductionExecutionRetirementErrorV1::AdapterStateConflict
                    | retirement::ProductionExecutionRetirementErrorV1::Ack(_))
                    if retirement::retirement_epoch_published() => preceding = None,
                Err(_) => return SetRevocation::Unavailable,
            }
        }
        crate::arch::aarch64::usermode::context::wait_for_interrupt_preserving_exception_return();
    };
    loop {
        let drained = matches!(
            reservation.drain_status(),
            Ok(ExecutionSetRetirementDrainV1::Ready)
        );
        let quiescent = matches!(
            reservation.remote_quiescence_status(),
            Ok(ExecutionRemoteQuiescenceV2::Ready)
        );
        if drained && quiescent {
            return SetRevocation::Owned(reservation);
        }
        crate::arch::aarch64::usermode::context::wait_for_interrupt_preserving_exception_return();
    }
}

/// Run terminal work after an exact set's execution is quiescent. The caller
/// supplies the policy-selected targets and, for a remote singleton, its
/// authenticated clone-peer binding.
pub(crate) fn with_exact_set(
    pid: u32,
    members: &[u32],
    peer_retirement: impl FnOnce() -> Option<alloc::sync::Arc<crate::proc::ClonePeerRetirementV1>>,
    release: impl FnOnce(bool) -> bool,
) -> bool {
    if crate::proc::current_pid() != Some(pid)
        && members == [pid]
        && let Some(peer) = peer_retirement()
    {
        return crate::sched::execution_retirement::with_quiescent_clone_peer(&peer, || {
            release(true)
        })
        .unwrap_or(false);
    }
    let revocation = match reserve_exact_set(members) {
        SetRevocation::Owned(reservation) => Some(reservation),
        SetRevocation::Unavailable => None,
        SetRevocation::RevokedByPeer => {
            return false;
        }
    };
    let retired = release(revocation.is_some());
    // Every member is released (or the release stopped early, resuming the
    // survivors); reopen admission so the freed PID slots can be reused.
    if let Some(mut reservation) = revocation {
        if reservation.abort().is_err() {
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
    }
    retired
}

/// Refresh membership after revoking the set, before the first release.
pub(crate) fn with_group(
    pid: u32,
    peer_retirement: impl Fn() -> Option<alloc::sync::Arc<crate::proc::ClonePeerRetirementV1>>,
    admitted: impl Fn(u32, u32, usize),
    release_member: impl Fn(u32) -> bool,
) -> bool {
    use crate::proc::thread_membership as membership;
    // Only the fence owner selects the live roster and its last reclaimer.
    // Neither the observer nor per-thread cleanup can substitute another set.
    let release = |members: &[u32]| {
        let group = membership::leader_or_enroll(pid);
        let reclaimer = if group != 0 && members.contains(&group) {
            group
        } else {
            members[0]
        };
        admitted(group, reclaimer, members.len());
        members
            .iter()
            .copied()
            .filter(|&member| member != reclaimer)
            .all(&release_member)
            && release_member(reclaimer)
    };
    let mut members = membership::roster(pid);
    if members.is_empty() {
        members.push(pid);
    }
    members.sort_unstable();
    members.dedup();
    loop {
        let mut new_fence = None;
        let retired = with_exact_set(
            pid,
            &members,
            || peer_retirement(),
            |owned| {
                // Preserve the existing per-member release when no set reservation
                // exists (for example a group larger than the reservation capacity).
                if !owned {
                    return release(&members);
                }
                // A sibling can finish its own exit while the caller waits for
                // this exact fence. Do not tear down its departed full PID again.
                let mut live = membership::roster(pid);
                live.sort_unstable();
                live.dedup();
                use crate::proc::retained_exit::{FencedExitGroup, classify_fenced_exit_group};
                match classify_fenced_exit_group(pid, &members, &live) {
                    FencedExitGroup::Covered => release(&live),
                    FencedExitGroup::NewMember => {
                        // Drop this fence before trying to admit the new generation.
                        new_fence = Some(live);
                        false
                    }
                    FencedExitGroup::CallerAbsent => false,
                }
            },
        );
        let Some(replan) = new_fence else {
            return retired;
        };
        members = replan;
    }
}

#[inline]
fn eligible_peer(candidate: u32, current_pid: u32, core: usize) -> bool {
    if candidate == 0
        || candidate == current_pid
        || crate::proc::PROC_TABLE.lock().get_opt(candidate).is_none()
        || !crate::sched::config::pid_allowed_on_core(candidate, core)
        || !crate::sched::reservation::can_run(candidate, core)
    {
        return false;
    }
    for peer_core in 0..crate::sched::arch::MAX_CORE {
        if peer_core != core && crate::proc::current_pid_for_core(peer_core) == Some(candidate) {
            return false;
        }
    }
    true
}

#[inline]
fn publish_peer(current_pid: u32) {
    use core::sync::atomic::{AtomicU32, Ordering};
    static GROUP_CURSOR: AtomicU32 = AtomicU32::new(0);
    let core = crate::sched::arch::current_core_id();
    let mut candidates = crate::proc::thread_membership::roster(current_pid);
    candidates.sort_unstable();
    candidates.dedup();
    candidates.retain(|candidate| eligible_peer(*candidate, current_pid, core));
    if candidates.is_empty() {
        return;
    }
    let start = (GROUP_CURSOR.fetch_add(1, Ordering::Relaxed) as usize) % candidates.len();
    for step in 0..candidates.len() {
        let candidate = candidates[(start + step) % candidates.len()];
        if crate::sched::waitset::is_blocked(candidate)
            && !crate::sched::waitset::prepare_resume(candidate)
        {
            continue;
        }
        // The selection below consumes just one published candidate.
        crate::sched::wake_pid(candidate);
        return;
    }
}

/// Block the current execution while a group peer can still release it.
pub(crate) fn park_waiting_for_peer(
    pid: u32,
    tf: &mut crate::arch::aarch64::TrapFrame,
    block_reason: u32,
    store: impl FnOnce(crate::sched::waitset::WaitsetDispatchRegistrationV1),
    ready: impl FnOnce() -> bool,
) {
    use crate::arch::aarch64::usermode::context::{self, BlockedWaitDispatchOutcomeV1 as Outcome};
    use crate::sched::waitset;
    const BIT: u64 = abi::waitset::WAITSET_EXECUTION_LIFECYCLE;
    let _ = waitset::pop_ready(pid, BIT);
    let Ok(ticket) = waitset::register_blocked_wait_dispatch(pid, BIT, None, block_reason) else {
        context::wait_for_interrupt_preserving_exception_return();
        return;
    };
    store(ticket);
    // The last exit may have published before registration. Its count, not
    // the notification, decides whether it is time to reap the leader.
    if ready() {
        return;
    }
    publish_peer(pid);
    match context::switch_to_next_dispatch_from_blocked_wait(tf, &ticket) {
        Ok(Outcome::Switched) => {}
        Ok(Outcome::Empty) => {
            // No successor is available on this core. Clear the outgoing
            // address owner while preserving the real reactivation event.
            context::park_core_for_revoked_current(crate::sched::arch::current_core_id(), pid, tf);
        }
        Ok(Outcome::AlreadyReady) | Err(_) => {
            context::wait_for_interrupt_preserving_exception_return()
        }
    }
}

/// After the policy's terminal effect, select a safe successor or keep the
/// exact exception frame parked until this task can retire.
pub(crate) fn continue_retirement(
    pid: u32,
    tf: &mut crate::arch::aarch64::TrapFrame,
    retired: bool,
    mut eligible: impl FnMut(u32) -> bool,
) {
    use crate::arch::aarch64::usermode::context;
    if retired {
        context::switch_after_current_retirement(tf);
        return;
    }
    if crate::proc::PROC_TABLE.lock().get_opt(pid).is_none() {
        // A peer already retired this exact PID. Its owner published the status.
        context::switch_after_current_retirement(tf);
        return;
    }
    if crate::proc::current_pid() != Some(pid) {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    publish_peer(pid);
    if let Ok(Some(owner)) =
        crate::sched::arch::pull_next_dispatch_matching(|other| other != pid && eligible(other))
    {
        crate::sched::wake_pid(pid);
        if context::switch_selected_dispatch_from_run_queue(owner, tf).is_ok() {
            return;
        }
    }
    // Keep the same EL1 exception frame and address owner while waiting for a
    // sibling or a contended retirement. A published retirement epoch takes
    // its normal cross-core park in the architectural loop on the next pass.
    context::wait_for_interrupt_preserving_exception_return();
}
