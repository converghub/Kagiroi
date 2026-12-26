//! Production timer-expiry ownership for one actually published handoff.
//! This does not program a timer, grant a slice, or read diagnostic receipts.
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

const EMPTY: u8 = 0;
const PREPARING: u8 = 1;
const PENDING_RETURN: u8 = 2;
const STARTING: u8 = 3;
const SERVICE_STARTED: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HandoffTimerEntryIdentityV1 {
    pub dispatch_word: u64,
    pub source_pid: u32,
    pub target_pid: u32,
    pub generation: u32,
}

/// One slot per physical core. The selected-dispatch owner publishes this
/// only after current PID publication. The masked final return suffix starts
/// it once; ordinary syscall returns cannot refresh it. The first EL0 timer
/// consumes it even when its expiry belongs to the current target.
pub(crate) struct HandoffTimerEntryV1 {
    phase: AtomicU8,
    dispatch_word: AtomicU64,
    source_pid: AtomicU32,
    target_pid: AtomicU32,
    generation: AtomicU32,
    service_start: AtomicU64,
}

impl HandoffTimerEntryV1 {
    pub(crate) const fn new() -> Self {
        Self {
            phase: AtomicU8::new(EMPTY),
            dispatch_word: AtomicU64::new(0),
            source_pid: AtomicU32::new(0),
            target_pid: AtomicU32::new(0),
            generation: AtomicU32::new(0),
            service_start: AtomicU64::new(0),
        }
    }

    pub(crate) fn cancel(&self) {
        self.phase.store(EMPTY, Ordering::Release);
    }

    pub(crate) fn publish(&self, id: HandoffTimerEntryIdentityV1) -> Result<(), ()> {
        if id.dispatch_word as u32 != id.target_pid
            || id.dispatch_word >> 32 == 0
            || id.source_pid == 0
            || id.target_pid == 0
            || id.source_pid == id.target_pid
            || id.generation == 0
        {
            return Err(());
        }
        self.phase
            .compare_exchange(EMPTY, PREPARING, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| ())?;
        self.dispatch_word
            .store(id.dispatch_word, Ordering::Relaxed);
        self.source_pid.store(id.source_pid, Ordering::Relaxed);
        self.target_pid.store(id.target_pid, Ordering::Relaxed);
        self.generation.store(id.generation, Ordering::Relaxed);
        self.phase.store(PENDING_RETURN, Ordering::Release);
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn start_at_return(&self, actual_pid: u32, read_counter: impl FnOnce() -> u64) {
        if self.phase.load(Ordering::Acquire) != PENDING_RETURN {
            return;
        }
        if actual_pid == 0 || self.target_pid.load(Ordering::Relaxed) != actual_pid {
            self.cancel();
            return;
        }
        if self
            .phase
            .compare_exchange(
                PENDING_RETURN,
                STARTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return;
        }
        // No lock, callback, or counter query follows this sample.
        self.service_start.store(read_counter(), Ordering::Relaxed);
        self.phase.store(SERVICE_STARTED, Ordering::Release);
    }

    pub(crate) fn consume_timer(
        &self,
        actual_source: u32,
        actual_target: u32,
        actual_generation: u32,
        lease_has_budget: bool,
        timer_control: u64,
        timer_deadline: u64,
        timer_counter: u64,
    ) -> bool {
        if self.phase.swap(EMPTY, Ordering::AcqRel) != SERVICE_STARTED {
            return false;
        }
        let start = self.service_start.load(Ordering::Relaxed);
        lease_has_budget
            && actual_source != 0 && actual_target != 0 && actual_generation != 0
            && self.dispatch_word.load(Ordering::Relaxed) != 0
            && self.source_pid.load(Ordering::Relaxed) == actual_source
            && self.target_pid.load(Ordering::Relaxed) == actual_target
            && self.generation.load(Ordering::Relaxed) == actual_generation
            // ENABLE=1, IMASK=0, ISTATUS=1, in the selected timer's bank.
            && timer_control & 7 == 5
            && start <= timer_counter && timer_deadline <= start
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TimerSwitchWindowV1 {
    pub from_el0: bool,
    pub current_pid_missing: bool,
    pub linux_user_slice_expired: bool,
    pub handoff_target_present: bool,
    pub handoff_resume_present: bool,
}

impl TimerSwitchWindowV1 {
    pub(crate) const fn requested(self, expiry_before_handoff_service: bool) -> bool {
        self.from_el0
            && (self.current_pid_missing
                || self.linux_user_slice_expired
                || (!expiry_before_handoff_service
                    && (self.handoff_target_present || self.handoff_resume_present)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(generation: u32) -> HandoffTimerEntryIdentityV1 {
        HandoffTimerEntryIdentityV1 {
            dispatch_word: 0x1401_0000_1007,
            source_pid: 2,
            target_pid: 4103,
            generation,
        }
    }
    fn window() -> TimerSwitchWindowV1 {
        TimerSwitchWindowV1 {
            from_el0: true,
            current_pid_missing: false,
            linux_user_slice_expired: false,
            handoff_target_present: true,
            handoff_resume_present: true,
        }
    }
    fn first_expiry(entry: &HandoffTimerEntryV1, deadline: u64) -> bool {
        entry.consume_timer(2, 4103, 7, true, 5, deadline, 1500)
    }

    #[test]
    fn old_expiry_is_serviced_without_consuming_new_handoff_and_second_irq_preempts() {
        let entry = HandoffTimerEntryV1::new();
        entry.publish(identity(7)).unwrap();
        entry.start_at_return(4103, || 1100);
        let old = first_expiry(&entry, 1000);
        assert!(old);
        assert!(
            !window().requested(old),
            "all handoff decision inputs must use the same production classification"
        );
        assert!(
            window().requested(first_expiry(&entry, 1000)),
            "one shot even if an old timer ID is repeated"
        );
    }
    #[test]
    fn independent_linux_slice_and_missing_current_still_preempt() {
        for input in [
            TimerSwitchWindowV1 {
                linux_user_slice_expired: true,
                ..window()
            },
            TimerSwitchWindowV1 {
                current_pid_missing: true,
                ..window()
            },
        ] {
            assert!(input.requested(true));
        }
        assert!(
            !TimerSwitchWindowV1 {
                from_el0: false,
                ..window()
            }
            .requested(false)
        );
    }
    #[test]
    fn actual_service_expiry_is_not_old_and_normal_returns_cannot_refresh_start() {
        let entry = HandoffTimerEntryV1::new();
        entry.publish(identity(7)).unwrap();
        entry.start_at_return(4103, || 900);
        entry.start_at_return(4103, || {
            panic!("normal syscall return queried/reset the counter")
        });
        assert!(window().requested(first_expiry(&entry, 1000)));
    }
    #[test]
    fn foreign_pid_generation_source_budget_and_control_are_not_exempt() {
        for (source, target, generation, budget, control) in [
            (1, 4103, 7, true, 5),
            (2, 4104, 7, true, 5),
            (2, 4103, 8, true, 5),
            (2, 4103, 7, false, 5),
            (2, 4103, 7, true, 0),
            (2, 4103, 7, true, 7),
            (2, 4103, 7, true, 1),
        ] {
            let entry = HandoffTimerEntryV1::new();
            entry.publish(identity(7)).unwrap();
            entry.start_at_return(4103, || 1100);
            assert!(!entry.consume_timer(source, target, generation, budget, control, 1000, 1500));
            assert!(
                !first_expiry(&entry, 1000),
                "invalid first IRQ must not leave a later exemption"
            );
        }
    }
    #[test]
    fn failed_switch_or_foreign_return_cannot_leave_entry_ownership() {
        let entry = HandoffTimerEntryV1::new();
        entry.publish(identity(7)).unwrap();
        entry.cancel();
        entry.start_at_return(4103, || panic!("cancelled switch sampled counter"));
        assert!(!first_expiry(&entry, 1000));
        entry.publish(identity(8)).unwrap();
        entry.start_at_return(4104, || panic!("foreign return sampled counter"));
        assert!(!entry.consume_timer(2, 4103, 8, true, 5, 1000, 1500));
    }
    #[test]
    fn not_entered_or_backward_counter_never_grants_exemption_and_zero_start_is_observed() {
        let entry = HandoffTimerEntryV1::new();
        entry.publish(identity(7)).unwrap();
        assert!(!first_expiry(&entry, 1000));
        entry.publish(identity(7)).unwrap();
        entry.start_at_return(4103, || 1600);
        assert!(!first_expiry(&entry, 1000));
        entry.publish(identity(7)).unwrap();
        entry.start_at_return(4103, || 0);
        assert!(entry.consume_timer(2, 4103, 7, true, 5, 0, 1));
    }
    #[test]
    fn selected_dispatch_word_must_bind_full_target_pid_and_nonzero_dispatch_generation() {
        let entry = HandoffTimerEntryV1::new();
        for word in [0, 4103, 0x1401_0000_1008] {
            assert!(
                entry
                    .publish(HandoffTimerEntryIdentityV1 {
                        dispatch_word: word,
                        ..identity(7)
                    })
                    .is_err()
            );
        }
        entry.publish(identity(7)).unwrap();
        entry.start_at_return(4103, || 1100);
        assert!(first_expiry(&entry, 1000));
    }
}
