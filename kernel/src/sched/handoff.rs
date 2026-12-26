use crate::sync::Mutex;

use crate::sched::arch::MAX_CORE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffState {
    Idle,
    Armed,
    Running,
    ReturnPending,
    Completed,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffBudget {
    Syscalls(u8),
    TimerTicks(u8),
}

impl HandoffBudget {
    fn count(self) -> u8 {
        match self {
            HandoffBudget::Syscalls(count) | HandoffBudget::TimerTicks(count) => count,
        }
    }

    fn decrement(self) -> Self {
        match self {
            HandoffBudget::Syscalls(count) => HandoffBudget::Syscalls(count.saturating_sub(1)),
            HandoffBudget::TimerTicks(count) => HandoffBudget::TimerTicks(count.saturating_sub(1)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffReturnPolicy {
    ReturnToSource,
    DoNotReturn,
    ReturnWhenTargetBlocks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoffLease {
    pub generation: u32,
    pub source_pid: u32,
    pub target_pid: u32,
    pub state: HandoffState,
    pub budget: HandoffBudget,
    pub return_policy: HandoffReturnPolicy,
    #[cfg(any(target_arch = "aarch64", test))]
    entry_publication: Option<crate::sched::dispatch_wait_observation_core::EntryPublicationV3>,
    #[cfg(any(target_arch = "aarch64", test))]
    entry_publication_taken: bool,
    #[cfg(any(target_arch = "aarch64", test))]
    queue_return_publication_taken: bool,
}

impl HandoffLease {
    const fn idle() -> Self {
        Self {
            generation: 0,
            source_pid: 0,
            target_pid: 0,
            state: HandoffState::Idle,
            budget: HandoffBudget::Syscalls(0),
            return_policy: HandoffReturnPolicy::ReturnToSource,
            #[cfg(any(target_arch = "aarch64", test))]
            entry_publication: None,
            #[cfg(any(target_arch = "aarch64", test))]
            entry_publication_taken: false,
            #[cfg(any(target_arch = "aarch64", test))]
            queue_return_publication_taken: false,
        }
    }

    fn is_active(self) -> bool {
        matches!(
            self.state,
            HandoffState::Armed | HandoffState::Running | HandoffState::ReturnPending
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoffResumeToken {
    pub pid: u32,
    pub generation: u32,
}

impl HandoffResumeToken {
    const fn idle() -> Self {
        Self {
            pid: 0,
            generation: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffError {
    Busy,
    Retiring,
    InvalidCore,
    InvalidPid,
    InvalidBudget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffAbortReason {
    SwitchFailed,
    BudgetExpired,
    TargetMismatch,
    BlockingSyscall,
    GenerationMismatch,
    SourceDead,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffTrapAction {
    None,
    ContinueTarget { budget_left: u8 },
    ReturnToSource { pid: u32 },
    Disarmed { reason: HandoffAbortReason },
}

static CORE_HANDOFF_SLOTS: Mutex<[HandoffLease; MAX_CORE]> =
    Mutex::new([HandoffLease::idle(); MAX_CORE]);
static CORE_RESUME_TOKEN_SLOTS: Mutex<[HandoffResumeToken; MAX_CORE]> =
    Mutex::new([HandoffResumeToken::idle(); MAX_CORE]);

fn valid_core(core: usize) -> bool {
    core < MAX_CORE
}

fn valid_budget(budget: HandoffBudget) -> bool {
    budget.count() != 0
}

fn budget_expired_action(lease: HandoffLease) -> HandoffTrapAction {
    match lease.return_policy {
        HandoffReturnPolicy::ReturnToSource if lease.source_pid != 0 => {
            HandoffTrapAction::ReturnToSource {
                pid: lease.source_pid,
            }
        }
        _ => HandoffTrapAction::Disarmed {
            reason: HandoffAbortReason::BudgetExpired,
        },
    }
}

pub fn syscall_forces_handoff_return(syscall_nr: usize) -> bool {
    matches!(
        syscall_nr,
        22  // epoll_pwait
            | 72  // pselect6
            | 73  // ppoll
            | 98  // futex
            | 101 // nanosleep / clock_nanosleep on older generic tables
            | 115 // clock_nanosleep on aarch64
            | 441 // epoll_pwait2
    )
}

pub fn arm_handoff(
    core: usize,
    source_pid: u32,
    target_pid: u32,
    budget: HandoffBudget,
    return_policy: HandoffReturnPolicy,
) -> Result<u32, HandoffError> {
    if !valid_core(core) {
        return Err(HandoffError::InvalidCore);
    }
    if source_pid == 0 || target_pid == 0 || source_pid == target_pid {
        return Err(HandoffError::InvalidPid);
    }
    if !valid_budget(budget) {
        return Err(HandoffError::InvalidBudget);
    }
    let _source_introduction = crate::sched::execution_retirement::begin_introduction(source_pid)
        .map_err(|_| HandoffError::Retiring)?;
    let _target_introduction = crate::sched::execution_retirement::begin_introduction(target_pid)
        .map_err(|_| HandoffError::Retiring)?;

    let mut slots = CORE_HANDOFF_SLOTS.lock();
    let current = slots[core];
    if current.is_active() {
        return Err(HandoffError::Busy);
    }
    let generation = current.generation.wrapping_add(1).max(1);
    #[cfg(target_arch = "aarch64")]
    crate::arch::aarch64::timer::cancel_handoff_timer_entry(core);
    let prepared = HandoffLease {
        generation,
        source_pid,
        target_pid,
        state: HandoffState::Armed,
        budget,
        return_policy,
        #[cfg(any(target_arch = "aarch64", test))]
        entry_publication: None,
        #[cfg(any(target_arch = "aarch64", test))]
        entry_publication_taken: false,
        #[cfg(any(target_arch = "aarch64", test))]
        queue_return_publication_taken: false,
    };
    if return_policy == HandoffReturnPolicy::ReturnToSource {
        // Lock order is lease -> resume. Existing readers and clear operations
        // never retain the resume guard while acquiring the lease. Both
        // introduction guards remain live through this infallible publication;
        // no fallible second source admission.
        let mut resume = CORE_RESUME_TOKEN_SLOTS.lock();
        resume[core] = HandoffResumeToken {
            pid: source_pid,
            generation,
        };
        slots[core] = prepared;
    } else {
        // Other policies do not own the outer resume state.
        slots[core] = prepared;
    }

    Ok(generation)
}

pub fn disarm_handoff(core: usize, generation: u32, _reason: HandoffAbortReason) -> bool {
    if !valid_core(core) {
        return false;
    }
    let mut slots = CORE_HANDOFF_SLOTS.lock();
    let current = slots[core];
    if generation != 0 && current.generation != generation {
        return false;
    }
    #[cfg(target_arch = "aarch64")]
    crate::arch::aarch64::timer::cancel_handoff_timer_entry(core);
    slots[core] = HandoffLease {
        generation: current.generation,
        ..HandoffLease::idle()
    };
    true
}

pub fn active_target(core: usize) -> Option<u32> {
    if !valid_core(core) {
        return None;
    }
    let slots = CORE_HANDOFF_SLOTS.lock();
    let lease = slots[core];
    if lease.is_active() && lease.target_pid != 0 {
        Some(lease.target_pid)
    } else {
        None
    }
}

pub fn lease_snapshot(core: usize) -> Option<HandoffLease> {
    if !valid_core(core) {
        return None;
    }
    Some(CORE_HANDOFF_SLOTS.lock()[core])
}

/// Nonblocking diagnostic attachment. The successful arm generation is carried
/// by the selected owner; this stamp never changes scheduling state or budget.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn attach_entry_publication(
    core: usize,
    source_pid: u32,
    target_pid: u32,
    generation: u32,
    sequence: u64,
    word: u64,
    tick: u64,
    resume_elr: u64,
) -> Result<crate::sched::dispatch_wait_observation_core::EntryPublicationV3, ()> {
    use abi::dispatch_wait as dto;
    if !valid_core(core)
        || generation == 0
        || sequence == 0
        || word as u32 != target_pid
        || word >> 32 == 0
    {
        return Err(());
    }
    let Some(mut slots) = CORE_HANDOFF_SLOTS.try_lock() else {
        return Err(());
    };
    let lease = &mut slots[core];
    if !lease.is_active()
        || lease.generation != generation
        || lease.source_pid != source_pid
        || lease.target_pid != target_pid
        || lease.entry_publication.is_some()
    {
        return Err(());
    }
    let (budget_kind, budget_remaining) = match lease.budget {
        HandoffBudget::Syscalls(n) => (dto::ENTRY_BUDGET_SYSCALLS, n),
        HandoffBudget::TimerTicks(n) => (dto::ENTRY_BUDGET_TIMER_TICKS, n),
    };
    if budget_remaining == 0 {
        return Err(());
    }
    let stamp = crate::sched::dispatch_wait_observation_core::EntryPublicationV3 {
        core: core as u32,
        generation,
        source_pid,
        target_pid,
        sequence,
        word,
        tick,
        budget_kind,
        budget_remaining,
        resume_elr,
    };
    lease.entry_publication = Some(stamp);
    Ok(stamp)
}

/// Take the stamp before trying the cache. Even a failed first cache write
/// consumes this attempt; later exceptions cannot become the first one.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn take_entry_publication(
    core: usize,
    pid: u32,
) -> Result<Option<crate::sched::dispatch_wait_observation_core::EntryPublicationV3>, ()> {
    if !valid_core(core) || pid == 0 {
        return Ok(None);
    }
    let Some(mut slots) = CORE_HANDOFF_SLOTS.try_lock() else {
        return Err(());
    };
    let lease = &mut slots[core];
    if !lease.is_active() || lease.target_pid != pid {
        return Ok(None);
    }
    if lease.entry_publication_taken {
        return Ok(None);
    }
    lease.entry_publication_taken = true;
    let stamp = lease.entry_publication;
    if stamp.is_some_and(|p| {
        p.core != core as u32
            || p.target_pid != pid
            || p.generation != lease.generation
            || p.source_pid != lease.source_pid
    }) {
        return Err(());
    }
    Ok(stamp)
}

/// Same actual lease, captured before disarm. Its diagnostic binding remains
/// immutable after first-entry consumption; this separate take cannot wake,
/// renew, return or otherwise grant dispatch authority.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn take_queue_return_publication(
    core: usize,
    pid: u32,
) -> Result<Option<crate::sched::dispatch_wait_observation_core::EntryPublicationV3>, ()> {
    if !valid_core(core) || pid == 0 {
        return Ok(None);
    }
    let Some(mut slots) = CORE_HANDOFF_SLOTS.try_lock() else {
        return Err(());
    };
    let lease = &mut slots[core];
    if !lease.is_active() || lease.target_pid != pid || lease.queue_return_publication_taken {
        return Ok(None);
    }
    lease.queue_return_publication_taken = true;
    let stamp = lease.entry_publication;
    if stamp.is_some_and(|p| {
        p.core != core as u32
            || p.target_pid != pid
            || p.generation != lease.generation
            || p.source_pid != lease.source_pid
    }) {
        return Err(());
    }
    Ok(stamp)
}

pub fn consume_syscall_budget(core: usize, pid: u32, syscall_nr: usize) -> HandoffTrapAction {
    if !valid_core(core) {
        return HandoffTrapAction::None;
    }
    let mut slots = CORE_HANDOFF_SLOTS.lock();
    let mut lease = slots[core];
    if !lease.is_active() {
        return HandoffTrapAction::None;
    }
    if lease.target_pid != pid {
        slots[core] = HandoffLease {
            generation: lease.generation,
            ..HandoffLease::idle()
        };
        return HandoffTrapAction::Disarmed {
            reason: HandoffAbortReason::TargetMismatch,
        };
    }
    if syscall_forces_handoff_return(syscall_nr) {
        slots[core] = HandoffLease {
            generation: lease.generation,
            ..HandoffLease::idle()
        };
        return HandoffTrapAction::Disarmed {
            reason: HandoffAbortReason::BlockingSyscall,
        };
    }
    match lease.budget {
        HandoffBudget::Syscalls(0) => {
            slots[core] = HandoffLease {
                generation: lease.generation,
                ..HandoffLease::idle()
            };
            budget_expired_action(lease)
        }
        HandoffBudget::Syscalls(1) => {
            lease.budget = HandoffBudget::Syscalls(0);
            lease.state = HandoffState::ReturnPending;
            slots[core] = lease;
            let action = budget_expired_action(lease);
            if !matches!(action, HandoffTrapAction::ReturnToSource { .. }) {
                slots[core] = HandoffLease {
                    generation: lease.generation,
                    ..HandoffLease::idle()
                };
            }
            action
        }
        HandoffBudget::Syscalls(_) => {
            lease.budget = lease.budget.decrement();
            lease.state = HandoffState::Running;
            slots[core] = lease;
            HandoffTrapAction::ContinueTarget {
                budget_left: lease.budget.count(),
            }
        }
        HandoffBudget::TimerTicks(_) => HandoffTrapAction::None,
    }
}

pub fn clear_return_pending(core: usize, source_pid: u32, generation: u32) -> bool {
    if !valid_core(core) || source_pid == 0 || generation == 0 {
        return false;
    }
    let mut slots = CORE_HANDOFF_SLOTS.lock();
    let current = slots[core];
    if current.generation != generation
        || current.source_pid != source_pid
        || current.state != HandoffState::ReturnPending
    {
        return false;
    }
    slots[core] = HandoffLease {
        generation: current.generation,
        ..HandoffLease::idle()
    };
    true
}

pub fn resume_token_snapshot(core: usize) -> Option<HandoffResumeToken> {
    if !valid_core(core) {
        return None;
    }
    Some(CORE_RESUME_TOKEN_SLOTS.lock()[core])
}

pub fn resume_token_pid(core: usize) -> u32 {
    resume_token_snapshot(core).map_or(0, |token| token.pid)
}

pub fn clear_resume_token(core: usize, pid: u32) -> Option<HandoffResumeToken> {
    if !valid_core(core) {
        return None;
    }
    let mut slots = CORE_RESUME_TOKEN_SLOTS.lock();
    let current = slots[core];
    if pid != 0 && current.pid != pid {
        return None;
    }
    slots[core] = HandoffResumeToken::idle();
    Some(current)
}

/// Host tests share the per-core slots; each test holds this for its whole body.
#[cfg(test)]
pub(crate) static HANDOFF_TEST_SERIAL: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn reset_core_for_test(core: usize) {
    if valid_core(core) {
        CORE_HANDOFF_SLOTS.lock()[core] = HandoffLease::idle();
        CORE_RESUME_TOKEN_SLOTS.lock()[core] = HandoffResumeToken::idle();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn return_to_source_arm_replaces_old_resume_token_before_target_publication() {
        let _serial = HANDOFF_TEST_SERIAL.lock();
        reset_core_for_test(0);
        CORE_RESUME_TOKEN_SLOTS.lock()[0] = HandoffResumeToken {
            pid: 1,
            generation: 19,
        };
        let generation = arm_handoff(
            0,
            2,
            0x1007,
            HandoffBudget::Syscalls(4),
            HandoffReturnPolicy::ReturnToSource,
        )
        .unwrap();
        let lease = lease_snapshot(0).unwrap();
        assert_eq!(lease.source_pid, 2);
        assert_eq!(
            resume_token_snapshot(0),
            Some(HandoffResumeToken { pid: 2, generation }),
            "new target publication must not use the old outer source token"
        );
        reset_core_for_test(0);
    }

    #[test]
    fn return_to_source_failed_arm_preserves_old_lease_and_token() {
        let _serial = HANDOFF_TEST_SERIAL.lock();
        reset_core_for_test(0);
        CORE_RESUME_TOKEN_SLOTS.lock()[0] = HandoffResumeToken {
            pid: 1,
            generation: 19,
        };
        let before = (lease_snapshot(0), resume_token_snapshot(0));
        for (core, source, target, budget, error) in [
            (
                MAX_CORE,
                2,
                0x1007,
                HandoffBudget::Syscalls(4),
                HandoffError::InvalidCore,
            ),
            (
                0,
                0,
                0x1007,
                HandoffBudget::Syscalls(4),
                HandoffError::InvalidPid,
            ),
            (
                0,
                2,
                2,
                HandoffBudget::Syscalls(4),
                HandoffError::InvalidPid,
            ),
            (
                0,
                2,
                0x1007,
                HandoffBudget::Syscalls(0),
                HandoffError::InvalidBudget,
            ),
        ] {
            assert_eq!(
                arm_handoff(
                    core,
                    source,
                    target,
                    budget,
                    HandoffReturnPolicy::ReturnToSource
                ),
                Err(error)
            );
            assert_eq!((lease_snapshot(0), resume_token_snapshot(0)), before);
        }
        let _ = arm_handoff(
            0,
            1,
            2,
            HandoffBudget::Syscalls(3),
            HandoffReturnPolicy::ReturnToSource,
        )
        .unwrap();
        let before = (lease_snapshot(0), resume_token_snapshot(0));
        assert_eq!(
            arm_handoff(
                0,
                2,
                0x1007,
                HandoffBudget::Syscalls(4),
                HandoffReturnPolicy::ReturnToSource
            ),
            Err(HandoffError::Busy)
        );
        assert_eq!((lease_snapshot(0), resume_token_snapshot(0)), before);
        reset_core_for_test(0);
    }
    #[test]
    fn first_el0_real_lease_callback_consumes_stamp_before_budget_changes() {
        let _serial = HANDOFF_TEST_SERIAL.lock();
        use crate::sched::dispatch_wait_observation_core::{
            DispatchWaitReceiptCacheV1, El0EntryV3,
        };
        reset_core_for_test(0);
        let cache = DispatchWaitReceiptCacheV1::<32>::new();
        let generation = arm_handoff(
            0,
            2,
            0x1007,
            HandoffBudget::Syscalls(3),
            HandoffReturnPolicy::ReturnToSource,
        )
        .unwrap();
        let token = cache.record_exact_target(0x1007, 10).unwrap();
        let stamp = attach_entry_publication(
            0,
            2,
            0x1007,
            generation,
            token.publication_sequence(),
            (1u64 << 32) | 0x1007,
            11,
            0x1000,
        )
        .unwrap();
        token.current_published(Ok(Some(stamp)));
        let entry = El0EntryV3 {
            from_el0: true,
            core: 0,
            pid: 0x1007,
            kind: abi::dispatch_wait::ENTRY_SYNC,
            tick: 12,
            elr: 0x1004,
            esr: 0x54000000,
            far: 0,
        };
        let source = El0EntryV3 { pid: 2, ..entry };
        assert_eq!(
            cache.observe_first_from_lease(source, || take_entry_publication(0, 2)),
            Ok(false)
        );
        assert_eq!(
            cache.observe_first_from_lease(entry, || take_entry_publication(0, 0x1007)),
            Ok(true)
        );
        let before = cache.read(0x1007, || 0x1007).unwrap();
        let _ = consume_syscall_budget(0, 0x1007, 172);
        assert_eq!(
            cache.observe_first_from_lease(El0EntryV3 { tick: 13, ..entry }, || {
                take_entry_publication(0, 0x1007)
            }),
            Ok(false)
        );
        assert_eq!(cache.read(0x1007, || 0x1007).unwrap(), before);
        reset_core_for_test(0);
    }
    use super::*;

    #[test]
    fn handoff_consume_budget_disarms_at_zero() {
        let _serial = HANDOFF_TEST_SERIAL.lock();
        reset_core_for_test(0);

        let generation = arm_handoff(
            0,
            10,
            20,
            HandoffBudget::Syscalls(1),
            HandoffReturnPolicy::DoNotReturn,
        )
        .expect("arm handoff");

        assert_eq!(
            consume_syscall_budget(0, 20, 0),
            HandoffTrapAction::Disarmed {
                reason: HandoffAbortReason::BudgetExpired
            }
        );
        assert_eq!(active_target(0), None);
        assert_eq!(lease_snapshot(0).unwrap().generation, generation);
    }

    #[test]
    fn handoff_disarms_on_blocking_syscall_boundary() {
        let _serial = HANDOFF_TEST_SERIAL.lock();
        reset_core_for_test(0);

        let _ = arm_handoff(
            0,
            10,
            20,
            HandoffBudget::Syscalls(2),
            HandoffReturnPolicy::ReturnToSource,
        )
        .expect("arm handoff");

        assert_eq!(
            consume_syscall_budget(0, 20, 73),
            HandoffTrapAction::Disarmed {
                reason: HandoffAbortReason::BlockingSyscall
            }
        );
        assert_eq!(active_target(0), None);
    }

    #[test]
    fn handoff_disarms_on_target_mismatch() {
        let _serial = HANDOFF_TEST_SERIAL.lock();
        reset_core_for_test(0);

        let _ = arm_handoff(
            0,
            10,
            20,
            HandoffBudget::Syscalls(2),
            HandoffReturnPolicy::ReturnToSource,
        )
        .expect("arm handoff");

        assert_eq!(
            consume_syscall_budget(0, 21, 0),
            HandoffTrapAction::Disarmed {
                reason: HandoffAbortReason::TargetMismatch
            }
        );
        assert_eq!(active_target(0), None);
    }

    #[test]
    fn handoff_switch_failure_abort_clears_lease() {
        let _serial = HANDOFF_TEST_SERIAL.lock();
        reset_core_for_test(0);

        let generation = arm_handoff(
            0,
            10,
            20,
            HandoffBudget::Syscalls(2),
            HandoffReturnPolicy::ReturnToSource,
        )
        .expect("arm handoff");

        assert!(disarm_handoff(
            0,
            generation,
            HandoffAbortReason::SwitchFailed
        ));
        let lease = lease_snapshot(0).expect("lease");
        assert_eq!(lease.source_pid, 0);
        assert_eq!(lease.target_pid, 0);
        assert_eq!(lease.state, HandoffState::Idle);
        assert_eq!(active_target(0), None);
    }

    #[test]
    fn handoff_clear_return_pending_requires_source_and_generation() {
        let _serial = HANDOFF_TEST_SERIAL.lock();
        reset_core_for_test(0);

        let generation = arm_handoff(
            0,
            10,
            20,
            HandoffBudget::Syscalls(1),
            HandoffReturnPolicy::ReturnToSource,
        )
        .expect("arm handoff");
        assert_eq!(
            consume_syscall_budget(0, 20, 0),
            HandoffTrapAction::ReturnToSource { pid: 10 }
        );

        assert!(!clear_return_pending(0, 11, generation));
        assert!(!clear_return_pending(0, 10, generation.wrapping_add(1)));
        assert!(clear_return_pending(0, 10, generation));
        assert_eq!(active_target(0), None);
    }

    #[test]
    fn resume_token_clear_matching_pid_clears_slot() {
        let _serial = HANDOFF_TEST_SERIAL.lock();
        reset_core_for_test(0);
        let generation = arm_handoff(
            0,
            10,
            20,
            HandoffBudget::Syscalls(3),
            HandoffReturnPolicy::ReturnToSource,
        )
        .unwrap();

        assert_eq!(
            clear_resume_token(0, 10),
            Some(HandoffResumeToken {
                pid: 10,
                generation,
            })
        );

        assert_eq!(resume_token_snapshot(0), Some(HandoffResumeToken::idle()));
    }
}
