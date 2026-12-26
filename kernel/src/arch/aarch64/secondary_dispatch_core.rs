//! Generic secondary launch admission and one-shot parked-core custody.
//! No PID, address-space or runnable-source authority is created here.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub(crate) const LAUNCH_IDLE: u32 = 0;
pub(crate) const LAUNCHING: u32 = 1;
pub(crate) const READY: u32 = 2;
pub(crate) const ACCEPTED: u32 = 3;
pub(crate) const CANCELLED: u32 = 4;
const ADMITTING: u32 = 5;

pub(crate) struct SecondaryLaunch {
    state: AtomicU32,
}
impl SecondaryLaunch {
    pub(crate) const fn new() -> Self {
        Self {
            state: AtomicU32::new(LAUNCH_IDLE),
        }
    }
    pub(crate) fn state(&self) -> u32 {
        self.state.load(Ordering::Acquire)
    }
    pub(crate) fn begin_once(&self) -> bool {
        self.state
            .compare_exchange(LAUNCH_IDLE, LAUNCHING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    pub(crate) fn publish_ready(&self) -> bool {
        self.state
            .compare_exchange(LAUNCHING, READY, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    /// BSP-only: acquiring ADMITTING excludes cancellation before the actual
    /// online writer. Secondary CPUs never execute `publish_online`.
    pub(crate) fn admit_ready_with<E>(
        &self,
        publish_online: impl FnOnce() -> Result<(), E>,
    ) -> Result<bool, E> {
        if self
            .state
            .compare_exchange(READY, ADMITTING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(false);
        }
        match publish_online() {
            Ok(()) => {
                self.state.store(ACCEPTED, Ordering::Release);
                Ok(true)
            }
            Err(error) => {
                self.state.store(CANCELLED, Ordering::Release);
                Err(error)
            }
        }
    }
    /// A secondary can advance LAUNCHING to READY once. Two exact attempts
    /// therefore close the deadline race without waiting on another owner.
    /// ADMITTING is owned by the same BSP which calls this method; it cannot
    /// be cancelled by a peer while its online publication is in progress.
    pub(crate) fn cancel_unaccepted(&self) -> bool {
        for _ in 0..2 {
            let before = self.state();
            if before == CANCELLED {
                return true;
            }
            if !matches!(before, LAUNCHING | READY) {
                return false;
            }
            if self
                .state
                .compare_exchange(before, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return true;
            }
        }
        self.state() == CANCELLED
    }
}

const UNPARKED: u32 = 0;
const PARKED: u32 = 1;
const SELECTING: u32 = 2;
const CONSUMED: u32 = 3;

pub(crate) struct ParkedSecondary {
    state: AtomicU32,
    root: AtomicU64,
}
impl ParkedSecondary {
    pub(crate) const fn new() -> Self {
        Self {
            state: AtomicU32::new(UNPARKED),
            root: AtomicU64::new(0),
        }
    }
    /// Called by the actual secondary immediately before its non-returning
    /// idle loop, with IRQs masked and no live initialization owner remaining.
    pub(crate) fn arm_once(&self, raw_ttbr: u64) -> bool {
        if raw_ttbr == 0 || self.state() != UNPARKED {
            return false;
        }
        self.root.store(raw_ttbr, Ordering::Relaxed);
        self.state
            .compare_exchange(UNPARKED, PARKED, Ordering::Release, Ordering::Acquire)
            .is_ok()
    }
    fn state(&self) -> u32 {
        self.state.load(Ordering::Acquire)
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_claim(
        &self,
        core: usize,
        actual_core: usize,
        raw_ttbr: u64,
        current_pid: u32,
        origin_spsr: u64,
        idle_origin: bool,
        scheduler_ready: bool,
        launch_accepted: bool,
    ) -> Option<ParkedDispatch<'_>> {
        if core == 0
            || core != actual_core
            || current_pid != 0
            || origin_spsr & 0xf != 5
            || !idle_origin
            || !scheduler_ready
            || !launch_accepted
            || raw_ttbr == 0
            || self.root.load(Ordering::Acquire) != raw_ttbr
        {
            return None;
        }
        self.state
            .compare_exchange(PARKED, SELECTING, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(ParkedDispatch {
            parked: self,
            committed: false,
            _not_send_sync: core::marker::PhantomData,
        })
    }
}
#[must_use]
pub(crate) struct ParkedDispatch<'a> {
    parked: &'a ParkedSecondary,
    committed: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}
impl ParkedDispatch<'_> {
    pub(crate) fn commit_after_actual_dispatch(mut self) {
        assert_eq!(
            self.parked.state.compare_exchange(
                SELECTING,
                CONSUMED,
                Ordering::AcqRel,
                Ordering::Acquire
            ),
            Ok(SELECTING)
        );
        self.committed = true;
    }
}
impl Drop for ParkedDispatch<'_> {
    fn drop(&mut self) {
        if !self.committed {
            assert_eq!(
                self.parked.state.compare_exchange(
                    SELECTING,
                    PARKED,
                    Ordering::AcqRel,
                    Ordering::Acquire
                ),
                Ok(SELECTING)
            );
        }
    }
}

const RETIREMENT_UNPARKED: u32 = 0;
const RETIREMENT_PARKED: u32 = 1;
const RETIREMENT_SELECTING: u32 = 2;

/// Re-armable parked custody for a core whose current was revoked by a
/// published retirement epoch. It is armed only after current is cleared and
/// the permanent parked root is installed, and claimed only from the EL1 idle
/// loop. A committed dispatch returns it to unparked, so the same core can
/// park again for a later epoch. No PID or runnable-source authority.
pub(crate) struct RetirementParkedCore {
    state: AtomicU32,
    root: AtomicU64,
}
impl RetirementParkedCore {
    pub(crate) const fn new() -> Self {
        Self {
            state: AtomicU32::new(RETIREMENT_UNPARKED),
            root: AtomicU64::new(0),
        }
    }
    pub(crate) fn arm(&self, raw_ttbr: u64) -> bool {
        if raw_ttbr == 0 || self.state.load(Ordering::Acquire) != RETIREMENT_UNPARKED {
            return false;
        }
        self.root.store(raw_ttbr, Ordering::Relaxed);
        self.state
            .compare_exchange(
                RETIREMENT_UNPARKED,
                RETIREMENT_PARKED,
                Ordering::Release,
                Ordering::Acquire,
            )
            .is_ok()
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_claim(
        &self,
        core: usize,
        actual_core: usize,
        raw_ttbr: u64,
        current_pid: u32,
        origin_spsr: u64,
        idle_origin: bool,
        scheduler_ready: bool,
    ) -> Option<RetirementParkedDispatch<'_>> {
        if core != actual_core
            || current_pid != 0
            || origin_spsr & 0xf != 5
            || !idle_origin
            || !scheduler_ready
            || raw_ttbr == 0
            || self.root.load(Ordering::Acquire) != raw_ttbr
        {
            return None;
        }
        self.state
            .compare_exchange(
                RETIREMENT_PARKED,
                RETIREMENT_SELECTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .ok()?;
        Some(RetirementParkedDispatch {
            parked: self,
            committed: false,
            _not_send_sync: core::marker::PhantomData,
        })
    }
}
#[must_use]
pub(crate) struct RetirementParkedDispatch<'a> {
    parked: &'a RetirementParkedCore,
    committed: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}
impl RetirementParkedDispatch<'_> {
    pub(crate) fn commit_after_actual_dispatch(mut self) {
        self.parked.root.store(0, Ordering::Relaxed);
        assert_eq!(
            self.parked.state.compare_exchange(
                RETIREMENT_SELECTING,
                RETIREMENT_UNPARKED,
                Ordering::AcqRel,
                Ordering::Acquire
            ),
            Ok(RETIREMENT_SELECTING)
        );
        self.committed = true;
    }
}
impl Drop for RetirementParkedDispatch<'_> {
    fn drop(&mut self) {
        if !self.committed {
            assert_eq!(
                self.parked.state.compare_exchange(
                    RETIREMENT_SELECTING,
                    RETIREMENT_PARKED,
                    Ordering::AcqRel,
                    Ordering::Acquire
                ),
                Ok(RETIREMENT_SELECTING)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn bsp_is_only_online_writer_and_cancel_excludes_publication() {
        let slot = SecondaryLaunch::new();
        assert!(slot.begin_once());
        assert!(slot.publish_ready());
        let writes = Cell::new(0);
        assert_eq!(
            slot.admit_ready_with(|| {
                assert_eq!(slot.state(), ADMITTING);
                assert!(!slot.cancel_unaccepted());
                writes.set(writes.get() + 1);
                Ok::<_, ()>(())
            }),
            Ok(true)
        );
        assert_eq!(slot.state(), ACCEPTED);
        assert!(!slot.cancel_unaccepted());
        assert_eq!(
            slot.admit_ready_with(|| {
                writes.set(100);
                Ok::<_, ()>(())
            }),
            Ok(false)
        );
        assert_eq!(writes.get(), 1);
    }
    #[test]
    fn deadline_closes_ready_arriving_after_last_launch_observation() {
        let slot = SecondaryLaunch::new();
        assert!(slot.begin_once());
        assert_eq!(slot.state(), LAUNCHING); // Last observation inside the window.
        assert!(slot.publish_ready()); // Publication races the expiry decision.
        assert!(slot.cancel_unaccepted());
        assert_eq!(slot.state(), CANCELLED);
        assert!(!slot.publish_ready());
        assert_eq!(
            slot.admit_ready_with(|| panic!("late topology write")),
            Ok::<_, ()>(false)
        );
        assert!(!slot.begin_once());
    }
    #[test]
    fn late_secondary_and_failed_online_writer_cannot_republish() {
        let slot = SecondaryLaunch::new();
        assert!(slot.begin_once());
        assert!(slot.cancel_unaccepted());
        assert!(!slot.publish_ready());
        let second = SecondaryLaunch::new();
        assert!(second.begin_once());
        assert!(second.publish_ready());
        assert_eq!(second.admit_ready_with(|| Err(7)), Err(7));
        assert_eq!(second.state(), CANCELLED);
        assert_eq!(
            second.admit_ready_with(|| panic!("repeat effect")),
            Ok::<_, ()>(false)
        );
    }
    fn claim(parked: &ParkedSecondary) -> Option<ParkedDispatch<'_>> {
        parked.try_claim(1, 1, 0x4000, 0, 5, true, true, true)
    }
    #[test]
    fn parked_owner_rolls_back_and_success_is_one_shot() {
        let parked = ParkedSecondary::new();
        assert!(parked.arm_once(0x4000));
        let owner = claim(&parked).unwrap();
        assert!(claim(&parked).is_none());
        drop(owner);
        let owner = claim(&parked).unwrap();
        owner.commit_after_actual_dispatch();
        assert!(claim(&parked).is_none());
        assert!(!parked.arm_once(0x4000));
    }
    fn claim_retired(
        parked: &RetirementParkedCore,
        core: usize,
    ) -> Option<RetirementParkedDispatch<'_>> {
        parked.try_claim(core, core, 0x4000, 0, 5, true, true)
    }
    #[test]
    fn retirement_park_is_rearmable_on_every_core_and_rolls_back_unconsumed() {
        let parked = RetirementParkedCore::new();
        assert!(claim_retired(&parked, 0).is_none());
        assert!(parked.arm(0x4000));
        assert!(!parked.arm(0x4000));
        let owner = claim_retired(&parked, 0).unwrap();
        assert!(claim_retired(&parked, 0).is_none());
        assert!(!parked.arm(0x4000));
        drop(owner);
        let owner = claim_retired(&parked, 0).unwrap();
        owner.commit_after_actual_dispatch();
        assert!(claim_retired(&parked, 0).is_none());
        // A later epoch parks the same core again.
        assert!(parked.arm(0x4000));
        claim_retired(&parked, 0)
            .unwrap()
            .commit_after_actual_dispatch();
    }
    #[test]
    fn retirement_park_never_claims_from_foreign_core_root_current_mode_or_origin() {
        let parked = RetirementParkedCore::new();
        assert!(!parked.arm(0));
        assert!(parked.arm(0x4000));
        for (core, actual, root, pid, spsr, idle, ready) in [
            (1, 2, 0x4000, 0, 5, true, true),
            (1, 1, 0x8000, 0, 5, true, true),
            (1, 1, 0, 0, 5, true, true),
            (1, 1, 0x4000, 7, 5, true, true),
            (1, 1, 0x4000, 0, 0, true, true),
            (1, 1, 0x4000, 0, 4, true, true),
            (1, 1, 0x4000, 0, 5, false, true),
            (1, 1, 0x4000, 0, 5, true, false),
        ] {
            assert!(
                parked
                    .try_claim(core, actual, root, pid, spsr, idle, ready)
                    .is_none()
            );
        }
        assert!(claim_retired(&parked, 1).is_some());
    }
    #[test]
    fn initializing_foreign_el1_el0_core_root_and_current_never_claim_idle() {
        let parked = ParkedSecondary::new();
        assert!(claim(&parked).is_none());
        assert!(parked.arm_once(0x4000));
        for (core, actual, root, pid, spsr, idle, ready, accepted) in [
            (0, 0, 0x4000, 0, 5, true, true, true),
            (1, 2, 0x4000, 0, 5, true, true, true),
            (1, 1, 0x8000, 0, 5, true, true, true),
            (1, 1, 0x4000, 7, 5, true, true, true),
            (1, 1, 0x4000, 0, 0, true, true, true),
            (1, 1, 0x4000, 0, 4, true, true, true),
            (1, 1, 0x4000, 0, 5, false, true, true),
            (1, 1, 0x4000, 0, 5, true, false, true),
            (1, 1, 0x4000, 0, 5, true, true, false),
        ] {
            assert!(
                parked
                    .try_claim(core, actual, root, pid, spsr, idle, ready, accepted)
                    .is_none()
            );
        }
        assert!(claim(&parked).is_some());
    }
}
