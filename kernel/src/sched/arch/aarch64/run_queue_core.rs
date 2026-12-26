//! Exact runqueue mutations shared by the AArch64 adapter and host tests.
//! Callers retain the queue lock and execution/selection custody. These
//! observations do not mint process, resident, or execution authority.

use alloc::collections::VecDeque;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

// New PID operations and a phase writer compete on one word. The writer
// holds the reserved value only for the owner check and the phase CAS.
pub(super) const PID_PHASE_WRITER: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PidPhaseCloseError {
    WrongOwner(u32),
    PhaseUnavailable(u32),
    InFlight(u32),
}

pub(super) fn pid_operation_count(raw: u32) -> u32 {
    if raw == PID_PHASE_WRITER { 1 } else { raw }
}

pub(super) fn close_idle_pid_phase(
    owner: &AtomicU32,
    phase: &AtomicU32,
    operations: &AtomicU32,
    pid: u32,
    active: u32,
    closed: u32,
) -> Result<(), PidPhaseCloseError> {
    let observed = owner.load(Ordering::Acquire);
    if pid == 0 || observed != pid {
        return Err(PidPhaseCloseError::WrongOwner(observed));
    }
    let current = phase.load(Ordering::Acquire);
    if current != active {
        return Err(PidPhaseCloseError::PhaseUnavailable(current));
    }
    if let Err(count) =
        operations.compare_exchange(0, PID_PHASE_WRITER, Ordering::AcqRel, Ordering::Acquire)
    {
        return Err(PidPhaseCloseError::InFlight(pid_operation_count(count)));
    }
    let observed = owner.load(Ordering::Acquire);
    let result = if observed != pid {
        Err(PidPhaseCloseError::WrongOwner(observed))
    } else {
        phase
            .compare_exchange(active, closed, Ordering::SeqCst, Ordering::Acquire)
            .map(|_| ())
            .map_err(PidPhaseCloseError::PhaseUnavailable)
    };
    // A later reader acquiring this zero must observe the closed phase.
    operations.store(0, Ordering::Release);
    result
}

#[cfg(test)]
#[test]
fn an_admitted_pid_operation_never_observes_an_unsuccessful_close() {
    let owner = AtomicU32::new(4103);
    let phase = AtomicU32::new(1);
    let operations = AtomicU32::new(1);
    for closed in [3, 4] {
        let close = |pid| close_idle_pid_phase(&owner, &phase, &operations, pid, 1, closed);
        assert_eq!(close(4103), Err(PidPhaseCloseError::InFlight(1)));
        assert_eq!(phase.load(Ordering::Acquire), 1);
        assert_eq!(operations.load(Ordering::Acquire), 1);
        operations.store(PID_PHASE_WRITER, Ordering::Release);
        assert_eq!(close(4103), Err(PidPhaseCloseError::InFlight(1)));
        assert_eq!(operations.load(Ordering::Acquire), PID_PHASE_WRITER);
        operations.store(0, Ordering::Release);
        assert_eq!(close(8200), Err(PidPhaseCloseError::WrongOwner(4103)));
        assert_eq!(close(4103), Ok(()));
        assert_eq!(operations.load(Ordering::Acquire), 0);
        assert_eq!(
            close(4103),
            Err(PidPhaseCloseError::PhaseUnavailable(closed))
        );
        phase.store(1, Ordering::Release);
        operations.store(1, Ordering::Release);
    }
}

/// Publication hints for 64-slot groups. The generation-tagged pending words
/// and the exact wake owner remain authoritative under the runqueue guard.
pub(super) struct PendingWakeGroups(AtomicU64);

impl PendingWakeGroups {
    pub(super) const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    pub(super) const fn group(index: usize) -> u64 {
        1u64 << (index / 64)
    }

    pub(super) fn mark(&self, groups: u64) -> bool {
        if groups == 0 {
            return false;
        }
        self.0.fetch_or(groups, Ordering::Release);
        true
    }

    /// One runqueue consumer visits pending groups in ascending PID-slot order.
    /// The callback returns true when this range still contains a pending PID.
    pub(super) fn visit(&self, mut pending: impl FnMut(core::ops::Range<usize>) -> bool) {
        let mut published = self.0.swap(0, Ordering::AcqRel);
        let mut retained = 0;
        while published != 0 {
            let word = published.trailing_zeros() as usize;
            let start = word * 64;
            published &= published - 1;
            if pending(start..start + 64) {
                retained |= Self::group(start);
            }
        }
        self.mark(retained);
    }
}

/// Classify one PID's exact run-queue source under the queue lock, before any
/// destructive take. An owner word without a queue entry is a source in
/// flight (a wake that claimed it before publication, or a peer selected
/// dispatch holding the taken source until commit/restore): it is contention,
/// never an invariant break. Duplicates, an entry without its exact owner, or
/// an entry that also has a pending wake remain inconsistent.
pub(super) fn classify_exact_run_queue_source(
    position: Option<usize>,
    duplicate: bool,
    owner_is_exact: bool,
    pending_wake: u32,
) -> Result<Option<usize>, crate::sched::blocked_wait_dispatch_core::PullNextDispatchErrorV1> {
    use crate::sched::blocked_wait_dispatch_core::PullNextDispatchErrorV1 as E;
    match (position, duplicate, owner_is_exact) {
        (_, true, _) | (Some(_), false, false) => Err(E::RunnableSourceInconsistent),
        (Some(_), false, true) if pending_wake != 0 => Err(E::RunnableSourceInconsistent),
        (Some(position), false, true) => Ok(Some(position)),
        (None, false, true) => Err(E::RunnableSourceInFlight),
        (None, false, false) => Ok(None),
    }
}

/// A queued PID that is already current on this core or a peer is not a
/// dispatch candidate. The selector keeps its exact queue source (rotation)
/// and claims no introduction custody for it, so a running PID's own exit
/// retirement never observes a peer's transient selection of that PID.
pub(super) fn current_pid_capture_skip_reason(
    pid: u32,
    this_core_current_pid: u32,
    running_elsewhere: impl FnOnce() -> bool,
) -> Option<&'static str> {
    if pid == this_core_current_pid {
        Some("current_before_custody")
    } else if running_elsewhere() {
        Some("running_elsewhere_before_custody")
    } else {
        None
    }
}

/// Transfer a short exact hint take only after the real queue source was
/// captured into a move-only owner. Typed wake alone never mints that owner.
/// Rejected/failed capture drops the original hint without running completion.
pub(super) fn transfer_hint_to_queue_with<Hint, Owner, Error>(
    hint: Hint,
    publish: impl FnOnce() -> crate::sched::timer_wake_core::WakePublicationV1,
    capture: impl FnOnce() -> Result<Option<Owner>, Error>,
    consume: impl FnOnce(Hint),
) -> Result<Option<Owner>, Error> {
    use crate::sched::timer_wake_core::WakePublicationV1 as W;
    if matches!(publish(), W::Rejected(_)) {
        drop(hint);
        return Ok(None);
    }
    let owner = match capture() {
        Ok(Some(owner)) => owner,
        Ok(None) => {
            drop(hint);
            return Ok(None);
        }
        Err(error) => {
            drop(hint);
            return Err(error);
        }
    };
    consume(hint);
    Ok(Some(owner))
}

/// Only a held queue mutex, never image, PID, admission or IRQ authority.
/// Bootstrap acquires this before INITIAL_IMAGE_CUSTODY, matching the existing
/// publication suffix's Queue -> Registry order. The contention callback is
/// empty in production; native tests use it only after a real failed try-lock.
#[must_use]
pub(crate) struct InitialRunQueueLockV1<'a> {
    queue: crate::sync::MutexGuard<'a, VecDeque<u32>>,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}
impl<'a> InitialRunQueueLockV1<'a> {
    pub(crate) fn acquire_with(
        queue: &'a crate::sync::Mutex<VecDeque<u32>>,
        on_contention: impl FnOnce(),
    ) -> Self {
        let guard = match queue.try_lock() {
            Some(guard) => guard,
            None => {
                on_contention();
                queue.lock()
            }
        };
        Self {
            queue: guard,
            _not_send_sync: core::marker::PhantomData,
        }
    }
    pub(crate) fn into_guard(self) -> crate::sync::MutexGuard<'a, VecDeque<u32>> {
        self.queue
    }
}

/// Exact generic adapter refusal. The errno is a mapped branch label, not an
/// errno obtained from a second syscall or proof that a PID never ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialRunQueuePrepareErrorV1 {
    InvalidAdmission,
    IrqUnavailable,
    PidUnavailable,
    SelectionUnavailable,
    SourcePresent,
    ObservationUnavailable,
    CapacityUnavailable,
}
/// Local-only refusal data captured by the branch that returns the original
/// error. This is comparison data, never a lock owner or retry permission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InitialRunQueuePrepareDetailV1 {
    pub(crate) subreason: Option<u32>,
    pub(crate) rejected_core: Option<u32>,
    pub(crate) phase: Option<u32>,
}
impl InitialRunQueuePrepareErrorV1 {
    pub(crate) const fn diagnostic_errno(self) -> isize {
        match self {
            Self::InvalidAdmission => abi::errno::EACCES,
            Self::IrqUnavailable => abi::errno::EINTR,
            Self::PidUnavailable => abi::errno::ESRCH,
            Self::SelectionUnavailable => abi::errno::EBUSY,
            Self::SourcePresent => abi::errno::EEXIST,
            Self::ObservationUnavailable => abi::errno::EIO,
            Self::CapacityUnavailable => abi::errno::ENOMEM,
        }
    }
}

/// The supplied guard is the real queue lock in production. This core only
/// validates its contents; it cannot acquire scheduler or process authority.
#[must_use]
pub(super) struct RetainedRunQueueEntryV1<Guard> {
    _queue: Guard,
    next_pid: u32,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

impl<Guard> RetainedRunQueueEntryV1<Guard> {
    /// The outgoing row is deliberately preserved. Once current publication
    /// names the exact successor, another core may safely select that row.
    pub(super) fn release_after_current_publication(self, current_pid: u32) -> Result<(), Self> {
        if current_pid != self.next_pid {
            return Err(self);
        }
        Ok(())
    }
}

pub(super) fn retain_existing_run_queue_entry_exact<Guard>(
    queue: Guard,
    owner: &AtomicU32,
    pending: &AtomicU32,
    pid: u32,
    next_pid: u32,
    current_pid: u32,
) -> Option<RetainedRunQueueEntryV1<Guard>>
where
    Guard: Deref<Target = VecDeque<u32>>,
{
    if !abi::proc::exact_pid_identity_is_valid_v1(pid)
        || !abi::proc::exact_pid_identity_is_valid_v1(next_pid)
        || pid == next_pid
        || current_pid != pid
        || !run_queue_owner_is_exact(owner, pid)
        || pending.load(Ordering::Acquire) != 0
    {
        return None;
    }
    let mut same_slot = queue
        .iter()
        .filter(|queued| abi::proc::pid_slot_v1(**queued) == abi::proc::pid_slot_v1(pid));
    if same_slot.next().copied() != Some(pid) || same_slot.next().is_some() {
        return None;
    }
    Some(RetainedRunQueueEntryV1 {
        _queue: queue,
        next_pid,
        _not_send_sync: core::marker::PhantomData,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InitialRunQueueErrorV1 {
    StalePid,
    ExistingSource,
    CapacityUnavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct InitialRunQueuePublicationV1 {
    pub(super) pid: u32,
    pub(super) queue_depth: usize,
}

pub(super) fn initial_run_source_uses_slot(pid: u32, observed: u32) -> bool {
    observed != 0 && abi::proc::pid_slot_v1(pid) == abi::proc::pid_slot_v1(observed)
}

/// The exact wake producer remains visible until it has published its queue
/// entry or pending wake, or unwound its failed claim. This is no runnable source.
pub(super) struct WakePublisher<'a>(&'a AtomicU32);
impl<'a> WakePublisher<'a> {
    pub(super) fn claim(cell: &'a AtomicU32, pid: u32) -> Option<Self> {
        if pid == 0 {
            return None;
        }
        cell.compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(Self(cell))
    }
}
impl Drop for WakePublisher<'_> {
    fn drop(&mut self) {
        self.0.store(0, Ordering::Release);
    }
}

#[cfg(test)]
#[test]
fn only_the_exact_wake_publisher_guards_the_unpublished_source_window() {
    let publisher = AtomicU32::new(0);
    let owner = AtomicU32::new(0);
    let pending = AtomicU32::new(0);
    let pid = 4102;
    let held = WakePublisher::claim(&publisher, pid).unwrap();
    assert!(WakePublisher::claim(&publisher, pid).is_none());
    assert_eq!(publisher.load(Ordering::Acquire), pid);
    assert!(!published_wake_source_is_exact(None, &owner, &pending, pid));
    owner.store(pid, Ordering::Release);
    assert!(!published_wake_source_is_exact(None, &owner, &pending, pid));
    pending.store(pid, Ordering::Release);
    drop(held);
    assert_eq!(publisher.load(Ordering::Acquire), 0);
    assert!(published_wake_source_is_exact(None, &owner, &pending, pid));
    assert!(!published_wake_source_is_exact(
        None,
        &owner,
        &pending,
        pid + 4096
    ));
}

pub(super) fn run_queue_owner_is_exact(owner: &AtomicU32, pid: u32) -> bool {
    owner
        .compare_exchange(pid, pid, Ordering::Acquire, Ordering::Acquire)
        .is_ok()
}

/// The owner word alone can name an unpublished or selected source. The caller
/// holds exact introduction/PID-state custody; a supplied queue is lock-held.
pub(super) fn published_wake_source_is_exact(
    queue: Option<&VecDeque<u32>>,
    owner: &AtomicU32,
    pending: &AtomicU32,
    pid: u32,
) -> bool {
    pid != 0
        && run_queue_owner_is_exact(owner, pid)
        && (pending.load(Ordering::Acquire) == pid
            || queue.is_some_and(|queue| queue.contains(&pid)))
}

/// Returns the first `(member, core)` whose current PID on a core other than
/// `sealing_core` is a terminal-seal member. Such a core still executes that
/// exact generation, so retirement must remain mutation-zero until it leaves.
/// The sealing core is skipped only because its current member is the caller
/// that retires itself. This is an observation, not dispatch authority.
pub(super) fn first_member_executing_on_peer_core(
    members: &[u32],
    sealing_core: usize,
    cores: usize,
    current_pid_for_core: impl Fn(usize) -> Option<u32>,
) -> Option<(u32, usize)> {
    (0..cores)
        .filter(|core| *core != sealing_core)
        .find_map(|core| {
            current_pid_for_core(core)
                .filter(|pid| *pid != 0 && members.contains(pid))
                .map(|pid| (pid, core))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_timer_predecessor_revalidates_generation_and_survives_aborted_switch() {
        let current = 0x1007;
        let next = 0x1008;
        let reused = 0x2007;
        let owner = AtomicU32::new(current);
        let pending = AtomicU32::new(0);
        let queue = VecDeque::from([current]);
        let seal =
            retain_existing_run_queue_entry_exact(&queue, &owner, &pending, current, next, current)
                .expect("actual outgoing row");
        let rollback = seal
            .release_after_current_publication(next + 0x1000)
            .err()
            .expect("foreign successor cannot publish");
        drop(rollback);
        assert_eq!(queue.front(), Some(&current));
        assert_eq!(owner.load(Ordering::Acquire), current);
        owner.store(reused, Ordering::Release);
        assert!(
            retain_existing_run_queue_entry_exact(&queue, &owner, &pending, current, next, current)
                .is_none()
        );
        owner.store(current, Ordering::Release);
        pending.store(current, Ordering::Release);
        assert!(
            retain_existing_run_queue_entry_exact(&queue, &owner, &pending, current, next, current)
                .is_none()
        );
        pending.store(0, Ordering::Release);
        let seal =
            retain_existing_run_queue_entry_exact(&queue, &owner, &pending, current, next, current)
                .expect("same row after rollback");
        assert!(seal.release_after_current_publication(next).is_ok());
    }

    #[test]
    fn terminal_seal_member_current_on_a_peer_core_is_executing_elsewhere() {
        const SEALING: usize = 1;
        let members = [4103, 4116, 4117];
        let current = |slots: [Option<u32>; 4]| move |core: usize| slots[core];
        // The retained live stop: core 2 still runs 4116 while another core
        // retires that thread group.
        assert_eq!(
            first_member_executing_on_peer_core(
                &members,
                SEALING,
                4,
                current([None, Some(4103), Some(4116), Some(8200)]),
            ),
            Some((4116, 2))
        );
        // A self-retiring caller on the sealing core is not a peer.
        assert_eq!(
            first_member_executing_on_peer_core(
                &members,
                SEALING,
                4,
                current([Some(5), Some(4116), None, Some(8200)]),
            ),
            None
        );
        // Another full-generation PID in the same slot is not a member.
        let reused_slot = 4116 + (1 << abi::proc::PID_INDEX_BITS_V1);
        assert_eq!(
            first_member_executing_on_peer_core(
                &members,
                SEALING,
                4,
                current([Some(reused_slot), Some(4103), None, None]),
            ),
            None
        );
        // The first peer in core order is reported, including core 0.
        assert_eq!(
            first_member_executing_on_peer_core(
                &members,
                SEALING,
                4,
                current([Some(4117), None, Some(4116), None]),
            ),
            Some((4117, 0))
        );
        // A core outside the exact core count is never consulted.
        assert_eq!(
            first_member_executing_on_peer_core(
                &members,
                SEALING,
                3,
                current([None, None, None, Some(4116)]),
            ),
            None
        );
        // Zero is an empty current slot, never a member identity.
        assert_eq!(
            first_member_executing_on_peer_core(&[0], SEALING, 4, current([Some(0); 4])),
            None
        );
    }

    #[test]
    fn bootstrap_queue_mutex_contention_does_not_hold_registry_or_return_unknown() {
        use std::sync::{Arc, mpsc};
        use std::time::Duration;
        let queue = Arc::new(crate::sync::Mutex::new(VecDeque::new()));
        let registry = Arc::new(crate::sync::Mutex::new(()));
        let old_publisher = queue.lock();
        let (arrived, waiting) = mpsc::channel();
        let q = Arc::clone(&queue);
        let r = Arc::clone(&registry);
        let next = std::thread::spawn(move || {
            let queue = InitialRunQueueLockV1::acquire_with(&q, || arrived.send(()).unwrap());
            // Private image/IRQ owners are outside this native fixture. This
            // runs the real raw-lock constructor and models Registry only.
            let registry = r.try_lock().expect("queue acquired before registry");
            let mut queue = queue.into_guard();
            assert!(q.try_lock().is_none());
            queue.push_back(3);
            drop(registry);
            drop(queue);
            1
        });
        waiting
            .recv_timeout(Duration::from_secs(5))
            .expect("real queue contention");
        // The previous publisher can finish marker.clear_exact while the new
        // constructor waits: no Queue <-> Registry cycle, no COMMIT retry.
        assert!(registry.try_lock().is_some());
        drop(old_publisher);
        assert_eq!(next.join().unwrap(), 1);
        assert_eq!(*queue.lock(), VecDeque::from([3]));
    }

    #[test]
    fn wake_handoff_requires_actual_source_and_exact_full_pid() {
        let owner = AtomicU32::new(4102);
        let pending = AtomicU32::new(0);
        let mut queue = VecDeque::new();
        assert!(!published_wake_source_is_exact(
            Some(&queue),
            &owner,
            &pending,
            4102
        ));
        pending.store(4102, Ordering::Release);
        assert!(published_wake_source_is_exact(None, &owner, &pending, 4102));
        assert!(!published_wake_source_is_exact(
            None, &owner, &pending, 8198
        ));
        pending.store(0, Ordering::Release);
        queue.push_back(4102);
        assert!(published_wake_source_is_exact(
            Some(&queue),
            &owner,
            &pending,
            4102
        ));
        owner.store(8198, Ordering::Release);
        assert!(!published_wake_source_is_exact(
            Some(&queue),
            &owner,
            &pending,
            4102
        ));
    }

    #[test]
    fn selected_queue_source_restores_exactly_once_after_abandoned_selection() {
        let owner = AtomicU32::new(4102);
        let pending = AtomicU32::new(0);
        let mut queue = VecDeque::from([4102, 4103]);
        assert!(take_selected_run_queue_front_exact(
            &mut queue, &owner, &pending, 4102
        ));
        // Execute the same primitive called by SelectedDispatchV1::restore_inner
        // on Drop; host fixtures do not mint architecture dispatch custody.
        assert!(restore_selected_run_queue_entry_exact(
            &mut queue, &owner, 4102
        ));
        assert_eq!(queue, VecDeque::from([4102, 4103]));
        assert!(!restore_selected_run_queue_entry_exact(
            &mut queue, &owner, 4102
        ));
        owner.store(8198, Ordering::Release);
        assert!(!restore_selected_run_queue_entry_exact(
            &mut queue, &owner, 4102
        ));
    }
}

/// Initial publication never evicts an existing generation's owner. Capacity
/// must already be reserved: after the owner CAS, push_back cannot allocate.
pub(super) fn publish_initial_run_queue_exact(
    queue: &mut VecDeque<u32>,
    owner: &AtomicU32,
    pending: &AtomicU32,
    pid: u32,
    active_pid: Option<u32>,
) -> Result<InitialRunQueuePublicationV1, InitialRunQueueErrorV1> {
    if !abi::proc::exact_pid_identity_is_valid_v1(pid) || active_pid != Some(pid) {
        return Err(InitialRunQueueErrorV1::StalePid);
    }
    if pending.load(Ordering::Acquire) != 0
        || queue
            .iter()
            .any(|queued| abi::proc::pid_slot_v1(*queued) == abi::proc::pid_slot_v1(pid))
    {
        return Err(InitialRunQueueErrorV1::ExistingSource);
    }
    if queue.len() == queue.capacity() {
        return Err(InitialRunQueueErrorV1::CapacityUnavailable);
    }
    owner
        .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| InitialRunQueueErrorV1::ExistingSource)?;
    queue.push_back(pid);
    Ok(InitialRunQueuePublicationV1 {
        pid,
        queue_depth: queue.len(),
    })
}

/// A Direct selection must recheck after claiming the selection ledger: an
/// initial publisher may have filled the queue since the earlier empty scan.
pub(super) fn direct_run_queue_source_is_clear(owner: &AtomicU32, pending: &AtomicU32) -> bool {
    owner.load(Ordering::Acquire) == 0 && pending.load(Ordering::Acquire) == 0
}

pub(super) fn take_selected_run_queue_front_exact(
    queue: &mut VecDeque<u32>,
    owner: &AtomicU32,
    pending: &AtomicU32,
    pid: u32,
) -> bool {
    if pid == 0
        || queue.front().copied() != Some(pid)
        || !run_queue_owner_is_exact(owner, pid)
        || pending.load(Ordering::Acquire) != 0
    {
        return false;
    }
    queue.pop_front() == Some(pid)
}

pub(super) fn restore_selected_run_queue_entry_exact(
    queue: &mut VecDeque<u32>,
    owner: &AtomicU32,
    pid: u32,
) -> bool {
    if pid == 0 || !run_queue_owner_is_exact(owner, pid) || queue.contains(&pid) {
        return false;
    }
    queue.push_front(pid);
    true
}

pub(super) fn defer_selected_run_queue_entry_exact(
    queue: &mut VecDeque<u32>,
    owner: &AtomicU32,
    pid: u32,
) -> bool {
    if pid == 0 || !run_queue_owner_is_exact(owner, pid) || queue.contains(&pid) {
        return false;
    }
    queue.push_back(pid);
    true
}

/// Where a wake publication enters the single run queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WakePlacementV1 {
    /// Ahead of the entries that still wait for their turn.
    Front,
    /// The ordinary turn at the tail.
    Back,
}

/// Bounded precedence for a process that left the core by waiting.
///
/// `executed` is the process's executed time and `fair_turn` its value when
/// the process last entered the queue at the tail. A woken process enters at
/// the front while it has executed less than `budget` since that turn; then it
/// takes an ordinary turn, which starts a new budget. A process that is still
/// a core's current one (a preempted or yielding process) always takes the
/// ordinary turn. Every process therefore passes a waiting one by at most
/// `budget` of executed time per turn of its own, so the tail is never starved.
/// A zero budget keeps the plain FIFO order.
pub(super) fn wake_placement(
    executed: u64,
    fair_turn: &AtomicU64,
    budget: u64,
    resident: bool,
) -> WakePlacementV1 {
    // A reused slot restarts its executed time below the stored turn; the
    // difference then exceeds any budget and the first wake resets the turn.
    let since_turn = executed.wrapping_sub(fair_turn.load(Ordering::Relaxed));
    if !resident && since_turn < budget {
        return WakePlacementV1::Front;
    }
    fair_turn.store(executed, Ordering::Relaxed);
    WakePlacementV1::Back
}

/// Queue mutation for one wake publication whose owner word is already exact.
/// The caller holds the queue lock; capacity follows the existing publication.
pub(super) fn publish_woken_run_queue_entry(
    queue: &mut VecDeque<u32>,
    pid: u32,
    placement: WakePlacementV1,
) {
    match placement {
        WakePlacementV1::Front => queue.push_front(pid),
        WakePlacementV1::Back => queue.push_back(pid),
    }
}

#[cfg(test)]
mod wake_placement_tests {
    use super::*;

    const BUDGET: u64 = 1_000;

    #[test]
    fn a_woken_process_precedes_the_queue_only_within_its_budget() {
        let turn = AtomicU64::new(0);
        let mut queue: VecDeque<u32> = [4102, 4103].into_iter().collect();
        // Short runs after waits: each wake enters ahead of the waiting tail.
        for executed in [0, 400, 999] {
            let placement = wake_placement(executed, &turn, BUDGET, false);
            assert_eq!(placement, WakePlacementV1::Front);
            publish_woken_run_queue_entry(&mut queue, 4200, placement);
            assert_eq!(queue.pop_front(), Some(4200));
            assert_eq!(turn.load(Ordering::Relaxed), 0);
        }
        // The budget is spent: one ordinary turn behind every waiting entry.
        let placement = wake_placement(1_000, &turn, BUDGET, false);
        assert_eq!(placement, WakePlacementV1::Back);
        publish_woken_run_queue_entry(&mut queue, 4200, placement);
        assert!(queue.iter().copied().eq([4102, 4103, 4200]));
        // That turn starts the next budget from the executed time it began at.
        assert_eq!(turn.load(Ordering::Relaxed), 1_000);
        assert_eq!(
            wake_placement(1_999, &turn, BUDGET, false),
            WakePlacementV1::Front
        );
        assert_eq!(
            wake_placement(2_000, &turn, BUDGET, false),
            WakePlacementV1::Back
        );
    }

    #[test]
    fn a_preempted_or_yielding_current_process_takes_the_ordinary_turn() {
        let turn = AtomicU64::new(0);
        assert_eq!(
            wake_placement(10, &turn, BUDGET, true),
            WakePlacementV1::Back
        );
        assert_eq!(turn.load(Ordering::Relaxed), 10);
        // The ordinary turn it takes restores its precedence for later wakes.
        assert_eq!(
            wake_placement(500, &turn, BUDGET, false),
            WakePlacementV1::Front
        );
    }
}

/// Capture runs with the real queue guard. Once Owned is returned, the guard
/// ends before any inspection/completion or owner rollback is allowed to run.
pub(super) enum RunQueueCaptureV1<Owner> {
    Empty,
    Skipped,
    Owned(Owner),
}

/// Shared lock/ownership sequencing, not a scheduler policy or dispatch grant.
/// `capture` must leave an errored source in the queue; its only destructive
/// success returns the move-only source owner. `inspect` consumes or restores
/// that owner outside the queue lock. New publications cannot extend this
/// invocation's starting candidate budget.
pub(super) fn scan_owned_run_queue_with<Guard, Owner, Error>(
    mut lock: impl FnMut() -> Guard,
    prepare: impl FnOnce(&mut VecDeque<u32>),
    mut capture: impl FnMut(&mut VecDeque<u32>) -> Result<RunQueueCaptureV1<Owner>, Error>,
    mut inspect: impl FnMut(Owner) -> Result<Option<Owner>, Error>,
) -> Result<Option<Owner>, Error>
where
    Guard: DerefMut<Target = VecDeque<u32>>,
{
    let mut queue = lock();
    prepare(&mut queue);
    let budget = queue.len();
    for remaining in (1..=budget).rev() {
        let captured = capture(&mut queue)?;
        drop(queue);
        match captured {
            RunQueueCaptureV1::Empty => break,
            RunQueueCaptureV1::Skipped => {}
            RunQueueCaptureV1::Owned(owner) => {
                if let Some(owner) = inspect(owner)? {
                    return Ok(Some(owner));
                }
            }
        }
        if remaining == 1 {
            break;
        }
        queue = lock();
    }
    Ok(None)
}

#[cfg(test)]
mod exact_source_classification_tests {
    use super::classify_exact_run_queue_source as classify;
    use crate::sched::blocked_wait_dispatch_core::PullNextDispatchErrorV1 as E;

    #[test]
    fn owner_without_queue_entry_is_in_flight_contention_not_inconsistency() {
        // A wake claimed the owner before publication, or a peer selected
        // dispatch holds the taken source: selection must not fail-stop.
        for pending in [0, 4] {
            assert_eq!(
                classify(None, false, true, pending),
                Err(E::RunnableSourceInFlight)
            );
        }
        assert!(E::RunnableSourceInFlight.is_registered_wait_contention());
        assert_eq!(classify(None, false, false, 0), Ok(None));
        assert_eq!(classify(Some(2), false, true, 0), Ok(Some(2)));
    }

    #[test]
    fn current_pid_is_rotated_before_any_custody_claim() {
        use super::current_pid_capture_skip_reason as skip;
        assert_eq!(
            skip(8199, 8199, || panic!("own current needs no peer query")),
            Some("current_before_custody")
        );
        assert_eq!(
            skip(8199, 4102, || true),
            Some("running_elsewhere_before_custody")
        );
        assert_eq!(skip(8199, 4102, || false), None);
    }

    #[test]
    fn real_run_queue_inconsistency_stays_terminal() {
        for (position, duplicate, owner, pending) in [
            (Some(0), true, true, 0),
            (None, true, false, 0),
            (Some(1), false, false, 0),
            (Some(1), false, true, 4),
        ] {
            let error = classify(position, duplicate, owner, pending).unwrap_err();
            assert_eq!(error, E::RunnableSourceInconsistent);
            assert!(!error.is_registered_wait_contention());
        }
    }
}

#[cfg(test)]
mod selected_scan_tests {
    use super::*;
    use crate::sync::Mutex;
    use core::cell::{Cell, RefCell};

    #[test]
    fn selected_scan_pid_busy_keeps_exact_source_and_visits_the_next_candidate() {
        use crate::sched::blocked_wait_dispatch_core::PullNextDispatchErrorV1 as E;
        let fixture = Fixture::new(&[4102, 4103]);
        let completed = RefCell::new(alloc::vec::Vec::new());
        let visits = Cell::new(0);
        let locks = Cell::new(0);
        let selected = scan_owned_run_queue_with(
            || {
                locks.set(locks.get() + 1);
                fixture.queue.lock()
            },
            |_| {},
            |queue| {
                visits.set(visits.get() + 1);
                if queue.front() == Some(&4102) {
                    // Actual shared classification, before any destructive take.
                    assert!(
                        E::PidAlreadySelected
                            .skip_reason_before_source_take()
                            .is_some()
                    );
                    queue.rotate_left(1);
                    return Ok(RunQueueCaptureV1::Skipped);
                }
                fixture
                    .capture(queue)
                    .map_err(|_| E::RunnableSourceInconsistent)
            },
            |owner| {
                assert!(fixture.queue.try_lock().is_some());
                completed.borrow_mut().push(owner.pid);
                Ok(Some(owner))
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(visits.get(), 2);
        assert_eq!(locks.get(), 2);
        assert_eq!(*completed.borrow(), alloc::vec![4103]);
        assert_eq!(*fixture.queue.lock(), VecDeque::from([4102]));
        assert!(run_queue_owner_is_exact(fixture.word(4102), 4102));
        drop(selected);
        assert_eq!(*fixture.queue.lock(), VecDeque::from([4103, 4102]));
    }

    // Executes the same queue sequencing and exact source primitives. The
    // private PID/introduction/ledger guards and real MMU are not fabricated.
    struct Fixture {
        queue: Mutex<VecDeque<u32>>,
        owner: [AtomicU32; 3],
        pending: AtomicU32,
        drops: RefCell<alloc::vec::Vec<(u32, bool)>>,
    }
    impl Fixture {
        fn new(pids: &[u32]) -> Self {
            Self {
                queue: Mutex::new(pids.iter().copied().collect()),
                owner: core::array::from_fn(|i| AtomicU32::new(4102 + i as u32)),
                pending: AtomicU32::new(0),
                drops: RefCell::new(alloc::vec::Vec::new()),
            }
        }
        fn word(&self, pid: u32) -> &AtomicU32 {
            &self.owner[(pid - 4102) as usize]
        }
        fn capture(&self, queue: &mut VecDeque<u32>) -> Result<RunQueueCaptureV1<Source<'_>>, ()> {
            let Some(pid) = queue.front().copied() else {
                return Ok(RunQueueCaptureV1::Empty);
            };
            assert!(take_selected_run_queue_front_exact(
                queue,
                self.word(pid),
                &self.pending,
                pid
            ));
            Ok(RunQueueCaptureV1::Owned(Source {
                fixture: self,
                pid,
                tail: false,
            }))
        }
    }
    struct Source<'a> {
        fixture: &'a Fixture,
        pid: u32,
        tail: bool,
    }
    impl Source<'_> {
        fn defer(mut self) {
            self.tail = true;
        }
    }
    impl Drop for Source<'_> {
        fn drop(&mut self) {
            let mut queue = self
                .fixture
                .queue
                .try_lock()
                .expect("owner Drop is queue-unlocked");
            let word = self.fixture.word(self.pid);
            assert!(if self.tail {
                defer_selected_run_queue_entry_exact(&mut queue, word, self.pid)
            } else {
                restore_selected_run_queue_entry_exact(&mut queue, word, self.pid)
            });
            self.fixture.drops.borrow_mut().push((self.pid, self.tail));
        }
    }
    #[test]
    fn hint_transfer_rejection_or_failed_exact_capture_restores_a_without_consumption() {
        use crate::sched::timer_wake_core::{WakePublicationV1 as W, WakeRejectReasonV1 as R};
        for mode in 0..3 {
            let hints = crate::hint_core::HintMailboxV1::<1>::new();
            let a = hints.publish(0, 4102).unwrap();
            let captured = Cell::new(0);
            let consumed = Cell::new(0);
            let result = transfer_hint_to_queue_with(
                hints.take_exact(a).unwrap(),
                || {
                    if mode == 0 {
                        W::Rejected(R::RunQueueOwnerBusy)
                    } else {
                        W::Queued
                    }
                },
                || {
                    captured.set(1);
                    if mode == 2 {
                        Err(7)
                    } else {
                        Ok::<Option<()>, _>(None)
                    }
                },
                |h| {
                    consumed.set(1);
                    h.consume();
                },
            );
            assert_eq!(result, if mode == 2 { Err(7) } else { Ok(None) });
            assert_eq!(captured.get(), u32::from(mode != 0));
            assert_eq!(consumed.get(), 0);
            assert_eq!(hints.peek(0).unwrap(), Some(a));
        }
    }
    #[test]
    fn deferred_hint_wake_requires_real_pending_drain_and_exact_queue_take() {
        use crate::sched::timer_wake_core::WakePublicationV1 as W;
        let fixture = Fixture::new(&[]);
        fixture.pending.store(4102, Ordering::Release);
        let hints = crate::hint_core::HintMailboxV1::<1>::new();
        let a = hints.publish(0, 4102).unwrap();
        let owner = transfer_hint_to_queue_with(
            hints.take_exact(a).unwrap(),
            || W::Deferred,
            || {
                let mut queue = fixture.queue.lock();
                assert!(published_wake_source_is_exact(
                    None,
                    fixture.word(4102),
                    &fixture.pending,
                    4102
                ));
                queue.push_back(fixture.pending.swap(0, Ordering::AcqRel));
                let RunQueueCaptureV1::Owned(owner) = fixture.capture(&mut queue)? else {
                    return Ok(None);
                };
                drop(queue);
                Ok::<_, ()>(Some(owner))
            },
            |h| {
                h.consume();
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(hints.peek(0).unwrap(), None);
        drop(owner);
        assert_eq!(*fixture.queue.lock(), VecDeque::from([4102]));
    }

    #[test]
    fn selected_scan_skip_restores_tail_and_new_publications_do_not_extend_budget() {
        let fixture = Fixture::new(&[4102, 4103]);
        let visited = RefCell::new(alloc::vec::Vec::new());
        let result = scan_owned_run_queue_with(
            || fixture.queue.lock(),
            |_| {},
            |queue| fixture.capture(queue),
            |owner| {
                visited.borrow_mut().push(owner.pid);
                if owner.pid == 4102 {
                    fixture.queue.try_lock().unwrap().push_back(4104);
                }
                owner.defer();
                Ok(None)
            },
        )
        .unwrap();
        assert!(result.is_none());
        assert_eq!(*visited.borrow(), alloc::vec![4102, 4103]);
        assert_eq!(*fixture.queue.lock(), VecDeque::from([4104, 4102, 4103]));
        assert_eq!(
            *fixture.drops.borrow(),
            alloc::vec![(4102, true), (4103, true)]
        );
    }

    #[test]
    fn selected_scan_custody_failure_rolls_back_without_completion_or_lock_recursion() {
        let fixture = Fixture::new(&[4102, 4103]);
        let completion = Cell::new(0);
        let result: Result<Option<Source<'_>>, ()> = scan_owned_run_queue_with(
            || fixture.queue.lock(),
            |_| {},
            |queue| fixture.capture(queue),
            |owner| {
                // Models a failed pre-completion peer/custody observation.
                let peer_is_clear = false;
                if !peer_is_clear {
                    return Err(());
                }
                completion.set(completion.get() + 1);
                Ok(Some(owner))
            },
        );
        assert!(result.is_err());
        assert_eq!(completion.get(), 0);
        assert_eq!(*fixture.queue.lock(), VecDeque::from([4102, 4103]));
        assert_eq!(*fixture.drops.borrow(), alloc::vec![(4102, false)]);
    }

    #[test]
    fn selected_tail_restore_rejects_old_generation_and_duplicate_source() {
        let mut queue = VecDeque::from([4103]);
        let owner = AtomicU32::new(8198);
        assert!(!defer_selected_run_queue_entry_exact(
            &mut queue, &owner, 4102
        ));
        assert_eq!(queue, VecDeque::from([4103]));
        owner.store(4102, Ordering::Release);
        assert!(defer_selected_run_queue_entry_exact(
            &mut queue, &owner, 4102
        ));
        assert!(!defer_selected_run_queue_entry_exact(
            &mut queue, &owner, 4102
        ));
    }
}

#[cfg(test)]
mod initial_pair_dispatch {
    use super::*;
    use alloc::{vec, vec::Vec};

    const PEER: u32 = (7 << abi::proc::PID_INDEX_BITS_V1) | 6;
    const OLD_PEER: u32 = (6 << abi::proc::PID_INDEX_BITS_V1) | 6;

    #[test]
    fn initial_publication_source_scan_allows_other_targets_but_rejects_slot_aliases() {
        assert!(!initial_run_source_uses_slot(PEER, 0));
        assert!(initial_run_source_uses_slot(PEER, PEER));
        assert!(initial_run_source_uses_slot(
            PEER,
            PEER + (1 << abi::proc::PID_INDEX_BITS_V1)
        ));
        assert!(!initial_run_source_uses_slot(PEER, PEER + 1));
    }

    #[test]
    fn initial_publication_is_selected_and_abort_restores_exactly_once() {
        let mut queue = VecDeque::with_capacity(4);
        let owner = AtomicU32::new(0);
        let pending = AtomicU32::new(0);
        assert!(direct_run_queue_source_is_clear(&owner, &pending));
        let event = publish_initial_run_queue_exact(&mut queue, &owner, &pending, PEER, Some(PEER))
            .unwrap();
        assert_eq!(
            event,
            InitialRunQueuePublicationV1 {
                pid: PEER,
                queue_depth: 1
            }
        );
        assert_eq!(pending.load(Ordering::Acquire), 0);
        assert!(!direct_run_queue_source_is_clear(&owner, &pending));
        assert!(take_selected_run_queue_front_exact(
            &mut queue, &owner, &pending, PEER
        ));
        assert!(queue.is_empty());
        // Selection owns the exact source even while no queue element remains.
        assert!(!direct_run_queue_source_is_clear(&owner, &pending));
        assert_eq!(
            publish_initial_run_queue_exact(&mut queue, &owner, &pending, PEER, Some(PEER)),
            Err(InitialRunQueueErrorV1::ExistingSource)
        );
        assert!(restore_selected_run_queue_entry_exact(
            &mut queue, &owner, PEER
        ));
        assert!(!restore_selected_run_queue_entry_exact(
            &mut queue, &owner, PEER
        ));
        assert!(take_selected_run_queue_front_exact(
            &mut queue, &owner, &pending, PEER
        ));
        assert_eq!(owner.load(Ordering::Acquire), PEER);
    }

    #[test]
    fn stale_or_unpublished_identity_does_not_create_a_source() {
        for (pid, active) in [
            (PEER, None),
            (PEER, Some(OLD_PEER)),
            (0, Some(0)),
            (1 << 31, Some(1 << 31)),
        ] {
            let mut queue = VecDeque::with_capacity(1);
            let owner = AtomicU32::new(0);
            let pending = AtomicU32::new(0);
            assert_eq!(
                publish_initial_run_queue_exact(&mut queue, &owner, &pending, pid, active),
                Err(InitialRunQueueErrorV1::StalePid)
            );
            assert!(queue.is_empty());
            assert_eq!(owner.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn dirty_owner_pending_and_generation_alias_queue_are_preserved() {
        for (owner_pid, pending_pid, queued) in [
            (PEER, 0, None),
            (OLD_PEER, 0, None),
            (0, PEER, None),
            (0, OLD_PEER, None),
            (0, 0, Some(PEER)),
            (0, 0, Some(OLD_PEER)),
        ] {
            let mut queue = VecDeque::with_capacity(4);
            queue.extend(queued);
            let before = queue.clone();
            let owner = AtomicU32::new(owner_pid);
            let pending = AtomicU32::new(pending_pid);
            assert_eq!(
                publish_initial_run_queue_exact(&mut queue, &owner, &pending, PEER, Some(PEER)),
                Err(InitialRunQueueErrorV1::ExistingSource)
            );
            assert_eq!(queue, before);
            assert_eq!(owner.load(Ordering::Acquire), owner_pid);
            assert_eq!(pending.load(Ordering::Acquire), pending_pid);
        }
    }

    #[test]
    fn missing_reserved_capacity_is_rejected_before_owner_cas() {
        let mut queue = VecDeque::new();
        let owner = AtomicU32::new(0);
        let pending = AtomicU32::new(0);
        assert_eq!(
            publish_initial_run_queue_exact(&mut queue, &owner, &pending, PEER, Some(PEER)),
            Err(InitialRunQueueErrorV1::CapacityUnavailable)
        );
        assert!(queue.is_empty());
        assert_eq!(owner.load(Ordering::Acquire), 0);
    }

    #[test]
    fn stale_selection_and_abort_cannot_remove_or_recreate_new_generation() {
        let mut queue = VecDeque::with_capacity(2);
        let owner = AtomicU32::new(0);
        let pending = AtomicU32::new(0);
        publish_initial_run_queue_exact(&mut queue, &owner, &pending, PEER, Some(PEER)).unwrap();
        assert!(!take_selected_run_queue_front_exact(
            &mut queue, &owner, &pending, OLD_PEER
        ));
        assert!(!restore_selected_run_queue_entry_exact(
            &mut queue, &owner, OLD_PEER
        ));
        pending.store(PEER, Ordering::Release);
        assert!(!take_selected_run_queue_front_exact(
            &mut queue, &owner, &pending, PEER
        ));
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), vec![PEER]);
        assert_eq!(owner.load(Ordering::Acquire), PEER);
    }

    #[test]
    fn exact_front_with_foreign_owner_is_not_removed() {
        let mut queue = VecDeque::with_capacity(1);
        let owner = AtomicU32::new(0);
        let pending = AtomicU32::new(0);
        publish_initial_run_queue_exact(&mut queue, &owner, &pending, PEER, Some(PEER)).unwrap();
        owner.store(OLD_PEER, Ordering::Release);
        assert!(!take_selected_run_queue_front_exact(
            &mut queue, &owner, &pending, PEER
        ));
        assert_eq!(queue.front(), Some(&PEER));
        assert_eq!(owner.load(Ordering::Acquire), OLD_PEER);
        assert_eq!(pending.load(Ordering::Acquire), 0);
    }

    #[test]
    fn direct_selection_rejects_pending_without_an_owner() {
        let owner = AtomicU32::new(0);
        for pid in [PEER, OLD_PEER] {
            assert!(!direct_run_queue_source_is_clear(
                &owner,
                &AtomicU32::new(pid)
            ));
        }
    }

    // These tests execute the same retained-entry core as the privileged adapter.
    // They validate queue custody, not the AArch64 context/TTBR instructions.
    #[test]
    fn queued_resume_retains_real_guard_until_exact_current_publication() {
        let queue = spin::Mutex::new(VecDeque::from([3, PEER, 2]));
        let owner = AtomicU32::new(PEER);
        let pending = AtomicU32::new(0);
        let seal =
            retain_existing_run_queue_entry_exact(queue.lock(), &owner, &pending, PEER, 1, PEER)
                .expect("exact existing runnable source");
        assert!(queue.try_lock().is_none());
        let seal = match seal.release_after_current_publication(PEER) {
            Err(seal) => seal,
            Ok(()) => panic!("old current must retain queue custody"),
        };
        assert!(queue.try_lock().is_none());
        assert!(seal.release_after_current_publication(1).is_ok());
        assert_eq!(*queue.try_lock().unwrap(), VecDeque::from([3, PEER, 2]));
        assert_eq!(owner.load(Ordering::Acquire), PEER);
        assert_eq!(pending.load(Ordering::Acquire), 0);
    }

    #[test]
    fn queued_resume_invalid_sources_do_not_mutate_queue_owner_or_pending() {
        for (label, rows, owned, pending_pid, pid, next, current) in [
            ("absent", vec![], PEER, 0, PEER, 1, PEER),
            ("duplicate", vec![PEER, PEER], PEER, 0, PEER, 1, PEER),
            ("stale row", vec![OLD_PEER], PEER, 0, PEER, 1, PEER),
            (
                "mixed generations",
                vec![PEER, OLD_PEER],
                PEER,
                0,
                PEER,
                1,
                PEER,
            ),
            ("owner absent", vec![PEER], 0, 0, PEER, 1, PEER),
            ("stale owner", vec![PEER], OLD_PEER, 0, PEER, 1, PEER),
            ("deferred", vec![PEER], PEER, PEER, PEER, 1, PEER),
            ("foreign pending", vec![PEER], PEER, OLD_PEER, PEER, 1, PEER),
            ("current moved", vec![PEER], PEER, 0, PEER, 1, 2),
            ("stale current", vec![PEER], PEER, 0, PEER, 1, OLD_PEER),
            ("zero current", vec![PEER], PEER, 0, 0, 1, 0),
            ("zero target", vec![PEER], PEER, 0, PEER, 0, PEER),
            ("same target", vec![PEER], PEER, 0, PEER, PEER, PEER),
        ] {
            let original = VecDeque::from(rows);
            let queue = spin::Mutex::new(original.clone());
            let owner = AtomicU32::new(owned);
            let pending = AtomicU32::new(pending_pid);
            assert!(
                retain_existing_run_queue_entry_exact(
                    queue.lock(),
                    &owner,
                    &pending,
                    pid,
                    next,
                    current,
                )
                .is_none(),
                "{label}"
            );
            assert_eq!(*queue.try_lock().unwrap(), original, "{label}");
            assert_eq!(owner.load(Ordering::Acquire), owned, "{label}");
            assert_eq!(pending.load(Ordering::Acquire), pending_pid, "{label}");
        }
    }

    #[test]
    fn pending_wake_groups_preserve_fifo_after_rollback_and_concurrent_publication() {
        let groups = PendingWakeGroups::new();
        let mut visited = Vec::new();
        groups.visit(|_| panic!("empty queue"));
        groups.mark(PendingWakeGroups::group(4095) | PendingWakeGroups::group(1));
        groups.mark(PendingWakeGroups::group(2));
        groups.visit(|range| {
            visited.push(range.clone());
            if range.start == 0 {
                // A publisher may republish the just-captured group while it is inspected.
                groups.mark(PendingWakeGroups::group(0) | PendingWakeGroups::group(2048));
            }
            range.contains(&4095)
        });
        assert_eq!(visited, [0..64, 4032..4096]);
        visited.clear();
        groups.visit(|range| {
            visited.push(range);
            false
        });
        assert_eq!(visited, [0..64, 2048..2112, 4032..4096]);
        groups.visit(|_| panic!("all consumed"));
    }
}
