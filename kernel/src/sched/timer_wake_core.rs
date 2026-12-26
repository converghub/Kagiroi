//! Exact registered timer wake custody. Readiness is not runnable-source
//! publication. An unpublished wake remains owed across reversible rejection.
//! The caller supplies its real configuration writer and lifetime pin; policy
//! and execution admission stay in the architecture adapter.

#[cfg(any(test, target_arch = "aarch64"))]
use super::execution_retirement_core::ExecutionRetirementErrorV1;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WakeRejectReasonV1 {
    InvalidPid,
    #[cfg(any(test, target_arch = "aarch64"))]
    Introduction(ExecutionRetirementErrorV1),
    #[cfg(any(test, target_arch = "aarch64"))]
    PidStateUnavailable,
    #[cfg(any(test, target_arch = "aarch64"))]
    StaleGeneration,
    #[cfg(any(test, target_arch = "aarch64"))]
    RunQueueOwnerBusy,
    #[cfg(any(test, target_arch = "aarch64"))]
    ActivationUnavailable,
    RegistrationCancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WakePublicationV1 {
    Queued,
    #[cfg(any(test, target_arch = "aarch64"))]
    ExistingSource,
    #[cfg(any(test, target_arch = "aarch64"))]
    Deferred,
    Rejected(WakeRejectReasonV1),
}

impl WakePublicationV1 {
    /// Diagnostic encoding only; this never grants runnable source custody.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn diagnostic_fields(self) -> (u8, u8, u8, u32) {
        use ExecutionRetirementErrorV1 as E;
        use abi::dispatch_wait as d;
        let rejection = match self {
            Self::Queued => return (d::QUEUE_OUTCOME_QUEUED, 0, 0, 0),
            Self::ExistingSource => return (d::QUEUE_OUTCOME_EXISTING_SOURCE, 0, 0, 0),
            Self::Deferred => return (d::QUEUE_OUTCOME_DEFERRED, 0, 0, 0),
            Self::Rejected(reason) => reason,
        };
        let (reason, introduction, detail) = match rejection {
            WakeRejectReasonV1::InvalidPid => (d::QUEUE_REJECT_INVALID_PID, 0, 0),
            WakeRejectReasonV1::PidStateUnavailable => {
                (d::QUEUE_REJECT_PID_STATE_UNAVAILABLE, 0, 0)
            }
            WakeRejectReasonV1::StaleGeneration => (d::QUEUE_REJECT_STALE_GENERATION, 0, 0),
            WakeRejectReasonV1::RunQueueOwnerBusy => (d::QUEUE_REJECT_RUN_QUEUE_OWNER_BUSY, 0, 0),
            WakeRejectReasonV1::ActivationUnavailable => {
                (d::QUEUE_REJECT_ACTIVATION_UNAVAILABLE, 0, 0)
            }
            WakeRejectReasonV1::RegistrationCancelled => {
                (d::QUEUE_REJECT_REGISTRATION_CANCELLED, 0, 0)
            }
            WakeRejectReasonV1::Introduction(error) => {
                let (kind, detail) = match error {
                    E::EmptySet => (d::QUEUE_INTRO_EMPTY_SET, 0),
                    E::CapacityExceeded => (d::QUEUE_INTRO_CAPACITY_EXCEEDED, 0),
                    E::InvalidPid => (d::QUEUE_INTRO_INVALID_PID, 0),
                    E::UnsortedOrDuplicatePid => (d::QUEUE_INTRO_UNSORTED_OR_DUPLICATE_PID, 0),
                    E::DuplicateSlot => (d::QUEUE_INTRO_DUPLICATE_SLOT, 0),
                    E::SlotOutOfRange => (d::QUEUE_INTRO_SLOT_OUT_OF_RANGE, 0),
                    E::EpochExhausted => (d::QUEUE_INTRO_EPOCH_EXHAUSTED, 0),
                    E::CounterExhausted => (d::QUEUE_INTRO_COUNTER_EXHAUSTED, 0),
                    E::CreationPhaseNotCommitted { observed_phase } => (
                        d::QUEUE_INTRO_CREATION_PHASE_NOT_COMMITTED,
                        u32::from(observed_phase),
                    ),
                    E::CreationAdmissionConflict => (d::QUEUE_INTRO_CREATION_ADMISSION_CONFLICT, 0),
                    E::CreationAdmissionMismatch => (d::QUEUE_INTRO_CREATION_ADMISSION_MISMATCH, 0),
                    E::CreationIntroductionsActive { active_count } => {
                        (d::QUEUE_INTRO_CREATION_INTRODUCTIONS_ACTIVE, active_count)
                    }
                    E::FenceConflict | E::ActiveRetirementEpoch { .. } => {
                        (d::QUEUE_INTRO_FENCE_CONFLICT, 0)
                    }
                    E::WrongEpoch => (d::QUEUE_INTRO_WRONG_EPOCH, 0),
                    E::Replay => (d::QUEUE_INTRO_REPLAY, 0),
                };
                (d::QUEUE_REJECT_INTRODUCTION, kind, detail)
            }
        };
        (d::QUEUE_OUTCOME_REJECTED, reason, introduction, detail)
    }

    fn source_handed_off(self) -> bool {
        !matches!(self, Self::Rejected(_))
    }
}

pub(crate) struct TimerWaitFieldsV1<'a> {
    pub blocked: &'a AtomicBool,
    pub mask: &'a AtomicU64,
    pub deadline: &'a AtomicU64,
    pub ready: &'a AtomicU64,
}

/// All registration changes require the caller's configuration writer. A
/// publication pin serializes publishers while the writer is released before
/// scheduler entry. Completion and new registration remain available under
/// their real writers; old results cannot mutate their later generation.
/// The caller's active-operation pin excludes terminal
/// cancellation and full-PID slot reuse until publication returns.
pub(crate) struct TimerWakeSlotV1 {
    owner: AtomicU32,
    generation: AtomicU64,
    debt: AtomicU64,
    publisher: AtomicU64,
}

impl TimerWakeSlotV1 {
    #[cfg(all(test, feature = "host-registered-wait-contract"))]
    pub(crate) fn registration_identity_for_test(&self) -> (u32, u64) {
        (
            self.owner.load(Ordering::Acquire),
            self.generation.load(Ordering::Acquire),
        )
    }
    pub(crate) const fn new() -> Self {
        Self {
            owner: AtomicU32::new(0),
            generation: AtomicU64::new(0),
            debt: AtomicU64::new(0),
            publisher: AtomicU64::new(0),
        }
    }

    /// A non-owning work hint. The waitset adapter reads this inside the same
    /// operation pin/configuration sequence as the deadline. A zero debt is
    /// never sufficient by itself to admit dispatch or cancel a registration.
    #[cfg(any(
        all(not(test), target_arch = "aarch64"),
        all(test, feature = "host-registered-wait-contract")
    ))]
    pub(crate) fn pending_debt_hint(&self) -> bool {
        self.debt.load(Ordering::Acquire) != 0
    }

    pub(crate) fn publication_active(&self) -> bool {
        self.publisher.load(Ordering::Acquire) != 0
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn registration_is_exact(&self, pid: u32, generation: u64) -> bool {
        pid != 0
            && generation != 0
            && self.owner.load(Ordering::Acquire) == pid
            && self.generation.load(Ordering::Acquire) == generation
    }

    /// Observation under the caller's real configuration writer. This neither
    /// registers a timer nor extends its deadline; the full PID and generation
    /// must still be revalidated by the next writer before any effect.
    #[cfg(any(
        all(not(test), target_arch = "aarch64"),
        all(test, feature = "host-registered-wait-contract")
    ))]
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn current_registration_exact(&self, pid: u32) -> Option<u64> {
        let generation = self.generation.load(Ordering::Acquire);
        self.registration_is_exact(pid, generation)
            .then_some(generation)
    }

    /// Called under the real configuration writer. Exhaustion leaves the old
    /// registration/readiness untouched; generations never wrap on PID reuse.
    /// The ready word belongs to this same waitset under that writer.
    pub(crate) fn register(&self, pid: u32, ready: &AtomicU64) -> Result<u64, ()> {
        if pid == 0 {
            return Err(());
        }
        let next = self
            .generation
            .load(Ordering::Acquire)
            .checked_add(1)
            .ok_or(())?;
        self.debt.store(0, Ordering::Release);
        self.owner.store(pid, Ordering::Release);
        self.generation.store(next, Ordering::Release);
        // Timer readiness belongs to the retired registration. Other event
        // classes can still have undelivered readiness and retain their bits.
        // Timer publication uses this same configuration writer; its old
        // in-flight result can change only exact-generation debt afterward.
        ready.fetch_and(!abi::waitset::WAITSET_TIMER0, Ordering::AcqRel);
        Ok(next)
    }

    /// Known wait completion/new configuration/terminal cancellation only;
    /// caller owns the writer or drained terminal slot, never a timeout claim.
    pub(crate) fn cancel(&self) {
        self.debt.store(0, Ordering::Release);
        self.owner.store(0, Ordering::Release);
    }

    fn prepare<Pin>(
        &self,
        pid: u32,
        due: bool,
        pin: Pin,
    ) -> Option<TimerWakePublicationPinV1<'_, Pin>> {
        let generation = self.generation.load(Ordering::Acquire);
        if pid == 0 || generation == 0 || self.owner.load(Ordering::Acquire) != pid {
            return None;
        }
        if due {
            self.debt.store(generation, Ordering::Release);
        }
        if self.publication_active()
            || self.debt.load(Ordering::Acquire) != generation
            || self
                .publisher
                .compare_exchange(0, generation, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return None;
        }
        Some(TimerWakePublicationPinV1 {
            slot: self,
            pid,
            generation,
            _pin: pin,
        })
    }
}

struct TimerWakePublicationPinV1<'a, Pin> {
    slot: &'a TimerWakeSlotV1,
    pid: u32,
    generation: u64,
    _pin: Pin,
}

impl<Pin> TimerWakePublicationPinV1<'_, Pin> {
    fn publish(self, publish: impl FnOnce(u32) -> WakePublicationV1) -> WakePublicationV1 {
        if !self.slot.registration_is_exact(self.pid, self.generation)
            || self.slot.debt.load(Ordering::Acquire) != self.generation
        {
            return WakePublicationV1::Rejected(WakeRejectReasonV1::RegistrationCancelled);
        }
        let outcome = publish(self.pid);
        if outcome.source_handed_off() {
            // Completion or a new registration may run while the actual wake
            // is in flight. Its old result cannot clear the new wait's debt.
            if self.slot.registration_is_exact(self.pid, self.generation) {
                match self.slot.debt.compare_exchange(
                    self.generation,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) | Err(0) => {}
                    Err(_) => {} // A later registration owns this word.
                }
            }
        }
        outcome
    }
}

impl<Pin> Drop for TimerWakePublicationPinV1<'_, Pin> {
    fn drop(&mut self) {
        assert!(
            self.slot
                .publisher
                .compare_exchange(self.generation, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        );
        // The caller's lifetime pin is dropped only after the publisher gate.
    }
}

pub(crate) fn drive_timer_wake<Writer, Pin, Error>(
    now: u64,
    pid: u32,
    slot: &TimerWakeSlotV1,
    fields: TimerWaitFieldsV1<'_>,
    acquire: impl FnOnce() -> Result<Writer, Error>,
    retain: impl FnOnce() -> Result<Pin, Error>,
    observe_under_writer: impl FnOnce(bool, bool),
    publish: impl FnOnce(u32) -> WakePublicationV1,
) -> Result<Option<WakePublicationV1>, Error> {
    let writer = acquire()?;
    let deadline = fields.deadline.load(Ordering::Acquire);
    let due = fields.blocked.load(Ordering::Acquire)
        && deadline != 0
        && now >= deadline
        && fields.mask.load(Ordering::Acquire) != 0;
    let debt = slot.debt.load(Ordering::Acquire) != 0;
    observe_under_writer(due, debt);
    if !due && !debt {
        return Ok(None);
    }
    // Acquire the real lifetime pin before publishing debt or releasing writer.
    let lifetime = retain()?;
    let Some(publication) = slot.prepare(pid, due, lifetime) else {
        return Ok(None);
    };
    if due {
        fields.deadline.store(0, Ordering::Release);
        fields
            .ready
            .fetch_or(abi::waitset::WAITSET_TIMER0, Ordering::AcqRel);
    }
    drop(writer);
    Ok(Some(publication.publish(publish)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct Fixture {
        slot: TimerWakeSlotV1,
        blocked: AtomicBool,
        mask: AtomicU64,
        deadline: AtomicU64,
        ready: AtomicU64,
    }

    impl Fixture {
        fn new(pid: u32) -> Self {
            let f = Self {
                slot: TimerWakeSlotV1::new(),
                blocked: AtomicBool::new(true),
                mask: AtomicU64::new(abi::waitset::WAITSET_TIMER0),
                deadline: AtomicU64::new(10),
                ready: AtomicU64::new(0),
            };
            f.slot.register(pid, &f.ready).unwrap();
            f
        }

        fn tick(
            &self,
            pid: u32,
            publish: impl FnOnce(u32) -> WakePublicationV1,
        ) -> Option<WakePublicationV1> {
            drive_timer_wake(
                10,
                pid,
                &self.slot,
                TimerWaitFieldsV1 {
                    blocked: &self.blocked,
                    mask: &self.mask,
                    deadline: &self.deadline,
                    ready: &self.ready,
                },
                || Ok::<_, ()>(()),
                || Ok::<_, ()>(()),
                |_, _| {},
                publish,
            )
            .unwrap()
        }
    }

    #[test]
    fn every_unpublished_rejection_retains_debt_and_duplicate_ticks_merge() {
        for reason in [
            WakeRejectReasonV1::InvalidPid,
            WakeRejectReasonV1::RegistrationCancelled,
            WakeRejectReasonV1::PidStateUnavailable,
            WakeRejectReasonV1::StaleGeneration,
            WakeRejectReasonV1::RunQueueOwnerBusy,
            WakeRejectReasonV1::ActivationUnavailable,
            WakeRejectReasonV1::Introduction(super::ExecutionRetirementErrorV1::FenceConflict),
        ] {
            let f = Fixture::new(4102);
            for _ in 0..3 {
                assert_eq!(
                    f.tick(4102, |_| WakePublicationV1::Rejected(reason)),
                    Some(WakePublicationV1::Rejected(reason))
                );
                assert_eq!(f.slot.debt.load(Ordering::Acquire), 1);
                assert!(!f.slot.publication_active());
            }
            assert_eq!(
                f.tick(4102, |_| WakePublicationV1::Queued),
                Some(WakePublicationV1::Queued)
            );
            assert_eq!(f.tick(4102, |_| panic!("duplicate publication")), None);
        }
    }

    #[test]
    fn terminal_cancellation_and_pid_reuse_cannot_inherit_old_debt() {
        let old = 4102;
        let new = old + (1 << abi::proc::PID_INDEX_BITS_V1);
        let f = Fixture::new(old);
        f.tick(old, |_| {
            WakePublicationV1::Rejected(WakeRejectReasonV1::PidStateUnavailable)
        });
        f.slot.cancel(); // Actual terminal adapter calls this only after pins drain.
        assert_eq!(f.tick(old, |_| panic!("terminal cancelled wake")), None);
        let generation = f.slot.register(new, &f.ready).unwrap();
        assert_eq!(generation, 2);
        assert!(!f.slot.registration_is_exact(old, 1));
        assert!(!f.slot.registration_is_exact(new, 1));
        assert_eq!(f.tick(new, |_| panic!("new PID inherited debt")), None);
        f.deadline.store(10, Ordering::Release);
        assert_eq!(f.tick(old, |_| panic!("stale PID published")), None);
        assert_eq!(f.deadline.load(Ordering::Acquire), 10);
    }

    #[test]
    fn registration_exhaustion_preserves_the_previous_registration_and_debt() {
        let f = Fixture::new(4102);
        f.slot.generation.store(u64::MAX, Ordering::Release);
        f.slot.debt.store(u64::MAX, Ordering::Release);
        assert_eq!(f.slot.register(8198, &f.ready), Err(()));
        assert!(f.slot.registration_is_exact(4102, u64::MAX));
        assert_eq!(f.slot.debt.load(Ordering::Acquire), u64::MAX);
    }

    #[test]
    fn publication_releases_writer_keeps_lifetime_pin_and_preserves_new_registration() {
        struct Writer<'a>(&'a Cell<bool>);
        impl Drop for Writer<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        struct Pin<'a>(&'a Cell<bool>);
        impl Drop for Pin<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let f = Fixture::new(4102);
        let writer = Cell::new(false);
        let pinned = Cell::new(false);
        drive_timer_wake(
            10,
            4102,
            &f.slot,
            TimerWaitFieldsV1 {
                blocked: &f.blocked,
                mask: &f.mask,
                deadline: &f.deadline,
                ready: &f.ready,
            },
            || {
                writer.set(true);
                Ok::<_, ()>(Writer(&writer))
            },
            || {
                assert!(writer.get());
                pinned.set(true);
                Ok::<_, ()>(Pin(&pinned))
            },
            |due, debt| {
                assert!(writer.get());
                assert!(!pinned.get());
                assert!(due);
                assert!(!debt);
            },
            |_| {
                assert!(!writer.get());
                assert!(pinned.get());
                assert!(f.slot.publication_active());
                assert_eq!(f.slot.register(4102, &f.ready), Ok(2));
                WakePublicationV1::Deferred
            },
        )
        .unwrap();
        assert!(!writer.get());
        assert!(!pinned.get());
        assert!(!f.slot.publication_active());
        assert_eq!(f.slot.register(4102, &f.ready), Ok(3));
    }

    #[test]
    fn old_publication_result_cannot_clear_or_make_ready_a_new_wait() {
        let f = Fixture::new(4102);
        f.tick(4102, |_| {
            f.slot.cancel();
            f.ready.store(0, Ordering::Release);
            assert_eq!(f.slot.register(4102, &f.ready), Ok(2));
            f.deadline.store(10, Ordering::Release);
            assert_eq!(
                f.tick(4102, |_| panic!("two simultaneous publishers")),
                None
            );
            // The next registration's due debt remains owned by generation 2.
            assert_eq!(f.slot.debt.load(Ordering::Acquire), 2);
            assert_eq!(f.ready.load(Ordering::Acquire), 0);
            WakePublicationV1::Queued
        });
        assert_eq!(f.slot.debt.load(Ordering::Acquire), 2);
        assert_eq!(f.ready.load(Ordering::Acquire), 0);
        assert_eq!(f.deadline.load(Ordering::Acquire), 10);
        assert_eq!(
            f.tick(4102, |_| WakePublicationV1::ExistingSource),
            Some(WakePublicationV1::ExistingSource)
        );
        assert_eq!(f.slot.debt.load(Ordering::Acquire), 0);
        assert_eq!(
            f.ready.load(Ordering::Acquire),
            abi::waitset::WAITSET_TIMER0
        );
    }

    #[test]
    fn rejected_lifetime_pin_preserves_unexpired_registration_without_publication() {
        let f = Fixture::new(4102);
        assert_eq!(
            drive_timer_wake(
                10,
                4102,
                &f.slot,
                TimerWaitFieldsV1 {
                    blocked: &f.blocked,
                    mask: &f.mask,
                    deadline: &f.deadline,
                    ready: &f.ready,
                },
                || Ok::<_, ()>(()),
                || Err::<(), _>(()),
                |_, _| {},
                |_| panic!("rejected pin published")
            ),
            Err(())
        );
        assert_eq!(f.deadline.load(Ordering::Acquire), 10);
        assert_eq!(f.ready.load(Ordering::Acquire), 0);
        assert_eq!(f.slot.debt.load(Ordering::Acquire), 0);
    }
}
