//! Versioned, architecture-neutral scheduler hint mailbox.
//!
//! This module is a resource-multiplexing mechanism only.  It owns no
//! scheduling policy, retry loop, timeout, or acceptance decision.  A full
//! generation PID is published behind a non-wrapping nonce and can leave the
//! mailbox only through an exact linear owner.

use core::marker::PhantomData;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const PHASE_BITS: u32 = 3;
const PHASE_MASK: u64 = (1 << PHASE_BITS) - 1;
#[cfg(any(test, target_arch = "x86_64"))]
const NONCE_MAX: u64 = u64::MAX >> PHASE_BITS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HintPhaseV1 {
    Empty = 0,
    Publishing = 1,
    Available = 2,
    Taken = 3,
    RetirementSealed = 4,
}

impl HintPhaseV1 {
    fn from_control(control: u64) -> Result<Self, HintMailboxErrorV1> {
        match (control & PHASE_MASK) as u8 {
            0 => Ok(Self::Empty),
            1 => Ok(Self::Publishing),
            2 => Ok(Self::Available),
            3 => Ok(Self::Taken),
            4 => Ok(Self::RetirementSealed),
            _ => Err(HintMailboxErrorV1::InvalidControl),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintMailboxErrorV1 {
    CoreOutOfRange {
        core_id: usize,
    },
    InvalidPid,
    EmptyMemberSet,
    UnsortedOrDuplicateMember,
    #[cfg(any(test, target_arch = "x86_64"))]
    NonceExhausted {
        core_id: usize,
    },
    Busy {
        core_id: usize,
        phase: HintPhaseV1,
    },
    StaleIdentity,
    InvalidControl,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl HintMailboxErrorV1 {
    /// Low bits of the Context/DirectDispatch selection diagnostic. The
    /// exact-take path sets bit 4. Neither observation carries authority.
    pub(crate) const fn peek_stop_site(self) -> u32 {
        match self {
            Self::CoreOutOfRange { .. } => 1,
            Self::InvalidPid => 2,
            Self::EmptyMemberSet => 3,
            Self::UnsortedOrDuplicateMember => 4,
            #[cfg(any(test, target_arch = "x86_64"))]
            Self::NonceExhausted { .. } => 5,
            Self::Busy { .. } => 6,
            Self::StaleIdentity => 7,
            Self::InvalidControl => 8,
        }
    }

    pub(crate) const fn take_stop_site(self) -> u32 {
        0x10 | self.peek_stop_site()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HintIdentityV1 {
    core_id: usize,
    pid: u32,
    nonce: u64,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "typed dispatch and retirement composition consume exact hint identity next"
    )
)]
impl HintIdentityV1 {
    pub const fn core_id(self) -> usize {
        self.core_id
    }

    pub const fn pid(self) -> u32 {
        self.pid
    }

    #[cfg(test)]
    pub const fn nonce(self) -> u64 {
        self.nonce
    }
}

#[derive(Debug)]
struct HintSlotV1 {
    pid: AtomicU32,
    control: AtomicU64,
}

pub struct HintMailboxV1<const CORES: usize> {
    slots: [HintSlotV1; CORES],
}

impl<const CORES: usize> HintMailboxV1<CORES> {
    pub const fn new() -> Self {
        Self {
            slots: [const { HintSlotV1::new() }; CORES],
        }
    }

    #[cfg(any(test, target_arch = "x86_64"))]
    /// Publish or replace one available hint.
    ///
    /// A new publication is the only operation that advances the nonce.
    /// Taken, retirement-sealed, and in-progress slots are never overwritten.
    pub fn publish(&self, core_id: usize, pid: u32) -> Result<HintIdentityV1, HintMailboxErrorV1> {
        if pid == 0 {
            return Err(HintMailboxErrorV1::InvalidPid);
        }
        let slot = self.slot(core_id)?;
        let observed = slot.control.load(Ordering::Acquire);
        let phase = HintPhaseV1::from_control(observed)?;
        if !matches!(phase, HintPhaseV1::Empty | HintPhaseV1::Available) {
            return Err(HintMailboxErrorV1::Busy { core_id, phase });
        }
        let nonce = control_nonce(observed)
            .checked_add(1)
            .filter(|nonce| *nonce <= NONCE_MAX)
            .ok_or(HintMailboxErrorV1::NonceExhausted { core_id })?;
        let publishing = control_word(nonce, HintPhaseV1::Publishing);
        slot.control
            .compare_exchange(observed, publishing, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| HintMailboxErrorV1::StaleIdentity)?;
        slot.pid.store(pid, Ordering::Release);
        if slot
            .control
            .compare_exchange(
                publishing,
                control_word(nonce, HintPhaseV1::Available),
                Ordering::Release,
                Ordering::Acquire,
            )
            .is_err()
        {
            hint_mailbox_fail_stop();
        }
        Ok(HintIdentityV1 {
            core_id,
            pid,
            nonce,
        })
    }

    /// Observe a stable available publication without taking custody.
    pub fn peek(&self, core_id: usize) -> Result<Option<HintIdentityV1>, HintMailboxErrorV1> {
        let slot = self.slot(core_id)?;
        let before = slot.control.load(Ordering::Acquire);
        let phase = HintPhaseV1::from_control(before)?;
        match phase {
            HintPhaseV1::Empty => Ok(None),
            HintPhaseV1::Available => {
                let pid = slot.pid.load(Ordering::Acquire);
                let after = slot.control.load(Ordering::Acquire);
                let identity = HintIdentityV1 {
                    core_id,
                    pid,
                    nonce: control_nonce(before),
                };
                if before != after || pid == 0 || identity.nonce == 0 {
                    if slot.confirmed_empty(identity.nonce, after) {
                        return Ok(None);
                    }
                    return Err(slot.unavailable(identity, after));
                }
                Ok(Some(identity))
            }
            HintPhaseV1::Publishing | HintPhaseV1::Taken | HintPhaseV1::RetirementSealed => {
                Err(HintMailboxErrorV1::Busy { core_id, phase })
            }
        }
    }

    /// Observe whether a stable source names a caller-supplied target set.
    /// Unlike selection's `peek`, a foreign Taken/RetirementSealed source is
    /// irrelevant. Publishing and changing/invalid identities remain unknown.
    /// This read-only observation grants no selection or absence authority;
    /// the caller must separately fence new target introductions/publications.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub fn has_source_matching(
        &self,
        core_id: usize,
        matches_target: impl FnOnce(u32) -> bool,
    ) -> Result<bool, HintMailboxErrorV1> {
        self.has_source_matching_with(core_id, matches_target, || {})
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    fn has_source_matching_with(
        &self,
        core_id: usize,
        matches_target: impl FnOnce(u32) -> bool,
        after_pid: impl FnOnce(),
    ) -> Result<bool, HintMailboxErrorV1> {
        let slot = self.slot(core_id)?;
        let before = slot.control.load(Ordering::Acquire);
        let phase = HintPhaseV1::from_control(before)?;
        if phase == HintPhaseV1::Empty {
            return Ok(false);
        }
        if phase == HintPhaseV1::Publishing {
            return Err(HintMailboxErrorV1::Busy { core_id, phase });
        }
        if control_nonce(before) == 0 {
            return Err(HintMailboxErrorV1::InvalidControl);
        }
        let pid = slot.pid.load(Ordering::Acquire);
        after_pid();
        let after = slot.control.load(Ordering::Acquire);
        if before != after || pid == 0 {
            return Err(HintMailboxErrorV1::StaleIdentity);
        }
        Ok(matches_target(pid))
    }

    /// Take the exact publication observed by `peek`.
    pub fn take_exact(
        &self,
        identity: HintIdentityV1,
    ) -> Result<HintTakeV1<'_, CORES>, HintMailboxErrorV1> {
        if identity.pid == 0 || identity.nonce == 0 {
            return Err(HintMailboxErrorV1::StaleIdentity);
        }
        let slot = self.slot(identity.core_id)?;
        if slot.pid.load(Ordering::Acquire) != identity.pid {
            return Err(HintMailboxErrorV1::StaleIdentity);
        }
        let available = control_word(identity.nonce, HintPhaseV1::Available);
        let taken = control_word(identity.nonce, HintPhaseV1::Taken);
        slot.control
            .compare_exchange(available, taken, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|observed| slot.unavailable(identity, observed))?;
        if slot.pid.load(Ordering::Acquire) != identity.pid {
            hint_mailbox_fail_stop();
        }
        Ok(HintTakeV1 {
            mailbox: self,
            identity,
            armed: true,
            _not_send_sync: PhantomData,
        })
    }

    #[cfg(any(test, target_arch = "x86_64"))]
    pub fn take_current(
        &self,
        core_id: usize,
    ) -> Result<Option<HintTakeV1<'_, CORES>>, HintMailboxErrorV1> {
        let Some(identity) = self.peek(core_id)? else {
            return Ok(None);
        };
        self.take_exact(identity).map(Some)
    }

    #[cfg(any(test, target_arch = "x86_64"))]
    /// Clear one core through the same exact take/consume state machine.
    pub fn clear_core(&self, core_id: usize) -> Result<(), HintMailboxErrorV1> {
        let Some(take) = self.take_current(core_id)? else {
            return Ok(());
        };
        let _ = take.consume();
        Ok(())
    }

    /// Reversibly seal every available hint that names an exact retiring PID.
    ///
    /// The caller must separately own the execution-introduction fence for the
    /// supplied set.  This mechanism deliberately does not mint that policy or
    /// infer quiescence from a scan.
    pub fn seal_retiring_members(
        &self,
        members: &[u32],
    ) -> Result<HintRetirementSealV1<'_, CORES>, HintMailboxErrorV1> {
        validate_members(members)?;
        let mut sealed_controls = [0u64; CORES];
        let mut sealed_pids = [0u32; CORES];
        let mut core_id = 0;
        while core_id < CORES {
            let slot = &self.slots[core_id];
            let before = slot.control.load(Ordering::Acquire);
            let phase = match HintPhaseV1::from_control(before) {
                Ok(phase) => phase,
                Err(error) => {
                    rollback_sealed_prefix(self, &sealed_controls, core_id);
                    return Err(error);
                }
            };
            if phase == HintPhaseV1::Publishing {
                rollback_sealed_prefix(self, &sealed_controls, core_id);
                return Err(HintMailboxErrorV1::Busy { core_id, phase });
            }
            if phase == HintPhaseV1::Empty {
                core_id += 1;
                continue;
            }
            let pid = slot.pid.load(Ordering::Acquire);
            let after = slot.control.load(Ordering::Acquire);
            if before != after || pid == 0 {
                rollback_sealed_prefix(self, &sealed_controls, core_id);
                return Err(HintMailboxErrorV1::StaleIdentity);
            }
            if !members.contains(&pid) {
                core_id += 1;
                continue;
            }
            if phase != HintPhaseV1::Available {
                rollback_sealed_prefix(self, &sealed_controls, core_id);
                return Err(HintMailboxErrorV1::Busy { core_id, phase });
            }
            let sealed = control_word(control_nonce(before), HintPhaseV1::RetirementSealed);
            if slot
                .control
                .compare_exchange(before, sealed, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                rollback_sealed_prefix(self, &sealed_controls, core_id);
                return Err(HintMailboxErrorV1::StaleIdentity);
            }
            sealed_controls[core_id] = sealed;
            sealed_pids[core_id] = pid;
            core_id += 1;
        }
        Ok(HintRetirementSealV1 {
            mailbox: self,
            sealed_controls,
            sealed_pids,
            armed: true,
            _not_send_sync: PhantomData,
        })
    }

    fn slot(&self, core_id: usize) -> Result<&HintSlotV1, HintMailboxErrorV1> {
        self.slots
            .get(core_id)
            .ok_or(HintMailboxErrorV1::CoreOutOfRange { core_id })
    }

    #[cfg(test)]
    fn force_control(&self, core_id: usize, nonce: u64, phase: HintPhaseV1, pid: u32) {
        let slot = &self.slots[core_id];
        slot.pid.store(pid, Ordering::Release);
        slot.control
            .store(control_word(nonce, phase), Ordering::Release);
    }
}

impl HintSlotV1 {
    const fn new() -> Self {
        Self {
            pid: AtomicU32::new(0),
            control: AtomicU64::new(control_word(0, HintPhaseV1::Empty)),
        }
    }

    /// A peek has issued no identity yet. Observe the empty slot only if
    /// the same publication finished and its cleared payload is stable.
    fn confirmed_empty(&self, nonce: u64, observed: u64) -> bool {
        nonce != 0
            && observed == control_word(nonce, HintPhaseV1::Empty)
            && self.pid.load(Ordering::Acquire) == 0
            && self.control.load(Ordering::Acquire) == observed
    }

    /// An exact publication can still exist while its owner holds it. Check
    /// the PID between matching control reads before reporting that case.
    fn unavailable(&self, identity: HintIdentityV1, observed: u64) -> HintMailboxErrorV1 {
        if identity.pid != 0
            && identity.nonce != 0
            && control_nonce(observed) == identity.nonce
            && let Ok(phase @ (HintPhaseV1::Taken | HintPhaseV1::RetirementSealed)) =
                HintPhaseV1::from_control(observed)
            && self.pid.load(Ordering::Acquire) == identity.pid
            && self.control.load(Ordering::Acquire) == observed
        {
            return HintMailboxErrorV1::Busy {
                core_id: identity.core_id,
                phase,
            };
        }
        HintMailboxErrorV1::StaleIdentity
    }
}

impl<const CORES: usize> Default for HintMailboxV1<CORES> {
    fn default() -> Self {
        Self::new()
    }
}

#[must_use = "hint custody must be consumed or exactly restored"]
pub struct HintTakeV1<'a, const CORES: usize> {
    mailbox: &'a HintMailboxV1<CORES>,
    identity: HintIdentityV1,
    armed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "typed selected-dispatch revalidation is the next migration slice"
    )
)]
impl<const CORES: usize> HintTakeV1<'_, CORES> {
    pub const fn identity(&self) -> HintIdentityV1 {
        self.identity
    }

    pub fn revalidate(&self) -> bool {
        self.armed
            && self.mailbox.slots[self.identity.core_id]
                .control
                .load(Ordering::Acquire)
                == control_word(self.identity.nonce, HintPhaseV1::Taken)
            && self.mailbox.slots[self.identity.core_id]
                .pid
                .load(Ordering::Acquire)
                == self.identity.pid
    }

    /// Consume the exact hint.  Once the `Taken -> Publishing` CAS succeeds,
    /// the remaining payload clear and Empty publication are infallible.
    pub fn consume(mut self) -> HintConsumedV1 {
        let slot = &self.mailbox.slots[self.identity.core_id];
        if slot.pid.load(Ordering::Acquire) != self.identity.pid {
            hint_mailbox_fail_stop();
        }
        let taken = control_word(self.identity.nonce, HintPhaseV1::Taken);
        let publishing = control_word(self.identity.nonce, HintPhaseV1::Publishing);
        if slot
            .control
            .compare_exchange(taken, publishing, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            hint_mailbox_fail_stop();
        }
        self.armed = false;
        slot.pid.store(0, Ordering::Release);
        if slot
            .control
            .compare_exchange(
                publishing,
                control_word(self.identity.nonce, HintPhaseV1::Empty),
                Ordering::Release,
                Ordering::Acquire,
            )
            .is_err()
        {
            hint_mailbox_fail_stop();
        }
        HintConsumedV1 {
            identity: self.identity,
        }
    }

    fn restore_exact(&mut self) {
        if !self.armed {
            return;
        }
        let slot = &self.mailbox.slots[self.identity.core_id];
        if slot.pid.load(Ordering::Acquire) != self.identity.pid
            || slot
                .control
                .compare_exchange(
                    control_word(self.identity.nonce, HintPhaseV1::Taken),
                    control_word(self.identity.nonce, HintPhaseV1::Available),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            hint_mailbox_fail_stop();
        }
        self.armed = false;
    }
}

impl<const CORES: usize> Drop for HintTakeV1<'_, CORES> {
    fn drop(&mut self) {
        self.restore_exact();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HintConsumedV1 {
    identity: HintIdentityV1,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "typed dequeue receipt is staged before scalar caller removal"
    )
)]
#[must_use = "retirement seal must be committed or exactly restored"]
pub struct HintRetirementSealV1<'a, const CORES: usize> {
    mailbox: &'a HintMailboxV1<CORES>,
    sealed_controls: [u64; CORES],
    sealed_pids: [u32; CORES],
    armed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "TerminalCommitArmed consumes retirement seal inspection and abort"
    )
)]
impl<const CORES: usize> HintRetirementSealV1<'_, CORES> {
    pub fn revalidate(&self) -> bool {
        if !self.armed {
            return false;
        }
        let mut core_id = 0;
        while core_id < CORES {
            let control = self.sealed_controls[core_id];
            if control != 0
                && (self.mailbox.slots[core_id].control.load(Ordering::Acquire) != control
                    || self.mailbox.slots[core_id].pid.load(Ordering::Acquire)
                        != self.sealed_pids[core_id])
            {
                return false;
            }
            core_id += 1;
        }
        true
    }

    #[cfg(test)]
    pub fn sealed_core_mask(&self) -> u64 {
        let mut mask = 0u64;
        let mut core_id = 0;
        while core_id < CORES.min(64) {
            if self.sealed_controls[core_id] != 0 {
                mask |= 1 << core_id;
            }
            core_id += 1;
        }
        mask
    }

    pub fn abort(mut self) {
        self.abort_inner();
    }

    /// Clear every sealed publication after all fallible validation is done.
    pub fn commit_infallible(mut self) {
        if !self.revalidate() {
            hint_mailbox_fail_stop();
        }
        let mut core_id = 0;
        while core_id < CORES {
            let sealed = self.sealed_controls[core_id];
            if sealed != 0 {
                let nonce = control_nonce(sealed);
                let publishing = control_word(nonce, HintPhaseV1::Publishing);
                let slot = &self.mailbox.slots[core_id];
                if slot
                    .control
                    .compare_exchange(sealed, publishing, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    hint_mailbox_fail_stop();
                }
                slot.pid.store(0, Ordering::Release);
                if slot
                    .control
                    .compare_exchange(
                        publishing,
                        control_word(nonce, HintPhaseV1::Empty),
                        Ordering::Release,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    hint_mailbox_fail_stop();
                }
            }
            core_id += 1;
        }
        self.armed = false;
    }

    fn abort_inner(&mut self) {
        if !self.armed {
            return;
        }
        rollback_sealed_prefix(self.mailbox, &self.sealed_controls, CORES);
        self.armed = false;
    }
}

impl<const CORES: usize> Drop for HintRetirementSealV1<'_, CORES> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

fn rollback_sealed_prefix<const CORES: usize>(
    mailbox: &HintMailboxV1<CORES>,
    sealed_controls: &[u64; CORES],
    end: usize,
) {
    let mut cursor = end;
    while cursor != 0 {
        cursor -= 1;
        let sealed = sealed_controls[cursor];
        if sealed == 0 {
            continue;
        }
        let nonce = control_nonce(sealed);
        if mailbox.slots[cursor]
            .control
            .compare_exchange(
                sealed,
                control_word(nonce, HintPhaseV1::Available),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            hint_mailbox_fail_stop();
        }
    }
}

fn validate_members(members: &[u32]) -> Result<(), HintMailboxErrorV1> {
    if members.is_empty() {
        return Err(HintMailboxErrorV1::EmptyMemberSet);
    }
    let mut index = 0;
    while index < members.len() {
        if members[index] == 0 {
            return Err(HintMailboxErrorV1::InvalidPid);
        }
        if index != 0 && members[index - 1] >= members[index] {
            return Err(HintMailboxErrorV1::UnsortedOrDuplicateMember);
        }
        index += 1;
    }
    Ok(())
}

const fn control_word(nonce: u64, phase: HintPhaseV1) -> u64 {
    (nonce << PHASE_BITS) | phase as u64
}

const fn control_nonce(control: u64) -> u64 {
    control >> PHASE_BITS
}

#[cold]
#[inline(never)]
#[track_caller]
fn hint_mailbox_fail_stop() -> ! {
    #[cfg(test)]
    panic!("versioned hint custody invariant violated");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SchedStopReason::HintMailbox,
        &[],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const PID_A: u32 = (7 << 12) | 41;
    const PID_B: u32 = (8 << 12) | 42;

    #[test]
    fn unavailable_hint_reports_only_the_matching_held_publication_as_busy() {
        let identity = HintIdentityV1 {
            core_id: 0,
            pid: PID_A,
            nonce: 11,
        };
        for phase in [HintPhaseV1::Taken, HintPhaseV1::RetirementSealed] {
            let control = control_word(identity.nonce, phase);
            let slot = HintSlotV1 {
                pid: AtomicU32::new(identity.pid),
                control: AtomicU64::new(control),
            };
            assert_eq!(
                slot.unavailable(identity, control),
                HintMailboxErrorV1::Busy { core_id: 0, phase }
            );
            let stale = HintMailboxErrorV1::StaleIdentity;
            let other_pid = HintIdentityV1 {
                pid: PID_B,
                ..identity
            };
            let other_nonce = HintIdentityV1 {
                nonce: 12,
                ..identity
            };
            assert_eq!(slot.unavailable(other_pid, control), stale);
            assert_eq!(slot.unavailable(other_nonce, control), stale);
            assert_eq!(slot.unavailable(identity, control_word(12, phase)), stale);
        }
    }

    #[test]
    fn empty_snapshot_requires_a_stable_cleared_publication_at_the_same_nonce() {
        let empty = control_word(11, HintPhaseV1::Empty);
        let slot = HintSlotV1 {
            pid: AtomicU32::new(0),
            control: AtomicU64::new(empty),
        };
        assert!(slot.confirmed_empty(11, empty));
        assert!(!slot.confirmed_empty(0, empty));
        assert!(!slot.confirmed_empty(10, empty));
        assert!(!slot.confirmed_empty(12, control_word(12, HintPhaseV1::Empty)));
        slot.pid.store(PID_A, Ordering::Relaxed);
        assert!(!slot.confirmed_empty(11, empty));
    }

    #[test]
    fn target_source_observation_distinguishes_foreign_owned_and_same_slot_sources() {
        let mailbox = HintMailboxV1::<2>::new();
        let same_slot =
            |observed| abi::proc::pid_slot_v1(observed) == abi::proc::pid_slot_v1(PID_A);
        assert_eq!(mailbox.has_source_matching(0, same_slot), Ok(false));
        let foreign = mailbox.publish(0, PID_B).unwrap();
        let taken = mailbox.take_exact(foreign).unwrap();
        assert_eq!(mailbox.has_source_matching(0, same_slot), Ok(false));
        assert!(matches!(
            mailbox.peek(0),
            Err(HintMailboxErrorV1::Busy {
                phase: HintPhaseV1::Taken,
                ..
            })
        ));
        drop(taken);
        let sealed = mailbox.seal_retiring_members(&[PID_B]).unwrap();
        assert_eq!(mailbox.has_source_matching(0, same_slot), Ok(false));
        assert!(sealed.revalidate());
        drop(sealed);

        let stale_generation = (6 << 12) | 41;
        let stale = mailbox.publish(1, stale_generation).unwrap();
        assert_eq!(mailbox.has_source_matching(1, same_slot), Ok(true));
        let taken = mailbox.take_exact(stale).unwrap();
        assert_eq!(mailbox.has_source_matching(1, same_slot), Ok(true));
        drop(taken);
        let sealed = mailbox.seal_retiring_members(&[stale_generation]).unwrap();
        assert_eq!(mailbox.has_source_matching(1, same_slot), Ok(true));
        drop(sealed);
        assert_eq!(mailbox.peek(0), Ok(Some(foreign)));
        assert_eq!(mailbox.peek(1), Ok(Some(stale)));
    }

    #[test]
    fn target_source_observation_rejects_unknown_without_calling_predicate() {
        let mailbox = HintMailboxV1::<1>::new();
        let reject_predicate = |_| panic!("unknown observation must not be classified as foreign");
        mailbox.force_control(0, 1, HintPhaseV1::Publishing, PID_B);
        assert_eq!(
            mailbox.has_source_matching(0, reject_predicate),
            Err(HintMailboxErrorV1::Busy {
                core_id: 0,
                phase: HintPhaseV1::Publishing
            })
        );
        mailbox.force_control(0, 2, HintPhaseV1::Available, 0);
        assert_eq!(
            mailbox.has_source_matching(0, reject_predicate),
            Err(HintMailboxErrorV1::StaleIdentity)
        );
        mailbox.force_control(0, 0, HintPhaseV1::Taken, PID_B);
        assert_eq!(
            mailbox.has_source_matching(0, reject_predicate),
            Err(HintMailboxErrorV1::InvalidControl)
        );
        mailbox.slots[0]
            .control
            .store((3 << PHASE_BITS) | 7, Ordering::Release);
        assert_eq!(
            mailbox.has_source_matching(0, reject_predicate),
            Err(HintMailboxErrorV1::InvalidControl)
        );
        assert_eq!(
            mailbox.has_source_matching(1, reject_predicate),
            Err(HintMailboxErrorV1::CoreOutOfRange { core_id: 1 })
        );
    }

    #[test]
    fn target_source_observation_rejects_control_change_from_real_republication() {
        let mailbox = HintMailboxV1::<1>::new();
        mailbox.publish(0, PID_A).unwrap();
        let result = mailbox.has_source_matching_with(
            0,
            |_| panic!("stale predicate"),
            || {
                mailbox.publish(0, PID_B).unwrap();
            },
        );
        assert_eq!(result, Err(HintMailboxErrorV1::StaleIdentity));
        assert_eq!(mailbox.peek(0).unwrap().unwrap().pid(), PID_B);
    }

    #[test]
    fn publish_peek_take_drop_restores_exact_identity() {
        let mailbox = HintMailboxV1::<4>::new();
        let identity = mailbox.publish(2, PID_A).expect("publish");
        assert_eq!(mailbox.peek(2), Ok(Some(identity)));
        {
            let take = mailbox.take_exact(identity).expect("take");
            assert!(take.revalidate());
            assert_eq!(
                mailbox.peek(2),
                Err(HintMailboxErrorV1::Busy {
                    core_id: 2,
                    phase: HintPhaseV1::Taken,
                })
            );
        }
        assert_eq!(mailbox.peek(2), Ok(Some(identity)));
    }

    #[test]
    fn replacing_available_hint_invalidates_stale_identity() {
        let mailbox = HintMailboxV1::<1>::new();
        let stale = mailbox.publish(0, PID_A).expect("first");
        let current = mailbox.publish(0, PID_B).expect("second");
        assert_ne!(stale.nonce(), current.nonce());
        assert_eq!(
            mailbox.take_exact(stale).err(),
            Some(HintMailboxErrorV1::StaleIdentity)
        );
        assert_eq!(mailbox.peek(0), Ok(Some(current)));
    }

    #[test]
    fn taken_and_retirement_sealed_slots_reject_publish() {
        let mailbox = HintMailboxV1::<2>::new();
        let identity = mailbox.publish(0, PID_A).expect("publish");
        let take = mailbox.take_exact(identity).expect("take");
        assert_eq!(
            mailbox.publish(0, PID_B),
            Err(HintMailboxErrorV1::Busy {
                core_id: 0,
                phase: HintPhaseV1::Taken,
            })
        );
        drop(take);

        let seal = mailbox
            .seal_retiring_members(&[PID_A])
            .expect("retirement seal");
        assert_eq!(seal.sealed_core_mask(), 1);
        assert_eq!(
            mailbox.publish(0, PID_B),
            Err(HintMailboxErrorV1::Busy {
                core_id: 0,
                phase: HintPhaseV1::RetirementSealed,
            })
        );
        drop(seal);
        assert_eq!(mailbox.peek(0), Ok(Some(identity)));
    }

    #[test]
    fn retirement_seal_rolls_back_prefix_on_busy_member() {
        let mailbox = HintMailboxV1::<3>::new();
        let first = mailbox.publish(0, PID_A).expect("first");
        let second = mailbox.publish(1, PID_B).expect("second");
        let taken = mailbox.take_exact(second).expect("take second");
        assert_eq!(
            mailbox.seal_retiring_members(&[PID_A, PID_B]).err(),
            Some(HintMailboxErrorV1::Busy {
                core_id: 1,
                phase: HintPhaseV1::Taken,
            })
        );
        assert_eq!(mailbox.peek(0), Ok(Some(first)));
        drop(taken);
    }

    #[test]
    fn retirement_seal_abort_and_commit_are_exact() {
        let mailbox = HintMailboxV1::<4>::new();
        let a0 = mailbox.publish(0, PID_A).expect("a0");
        let b1 = mailbox.publish(1, PID_B).expect("b1");
        let a2 = mailbox.publish(2, PID_A).expect("a2");
        let seal = mailbox.seal_retiring_members(&[PID_A]).expect("seal a");
        assert_eq!(seal.sealed_core_mask(), 0b0101);
        assert!(seal.revalidate());
        seal.abort();
        assert_eq!(mailbox.peek(0), Ok(Some(a0)));
        assert_eq!(mailbox.peek(1), Ok(Some(b1)));
        assert_eq!(mailbox.peek(2), Ok(Some(a2)));

        mailbox
            .seal_retiring_members(&[PID_A])
            .expect("reseal a")
            .commit_infallible();
        assert_eq!(mailbox.peek(0), Ok(None));
        assert_eq!(mailbox.peek(1), Ok(Some(b1)));
        assert_eq!(mailbox.peek(2), Ok(None));
    }

    #[test]
    fn invalid_core_pid_and_member_sets_fail_closed() {
        let mailbox = HintMailboxV1::<2>::new();
        assert_eq!(
            mailbox.publish(2, PID_A),
            Err(HintMailboxErrorV1::CoreOutOfRange { core_id: 2 })
        );
        assert_eq!(mailbox.publish(0, 0), Err(HintMailboxErrorV1::InvalidPid));
        assert_eq!(
            mailbox.seal_retiring_members(&[]).err(),
            Some(HintMailboxErrorV1::EmptyMemberSet)
        );
        assert_eq!(
            mailbox.seal_retiring_members(&[PID_B, PID_A]).err(),
            Some(HintMailboxErrorV1::UnsortedOrDuplicateMember)
        );
        assert_eq!(
            mailbox.seal_retiring_members(&[PID_A, PID_A]).err(),
            Some(HintMailboxErrorV1::UnsortedOrDuplicateMember)
        );
    }

    #[test]
    fn nonce_exhaustion_never_wraps_and_last_publication_can_be_consumed() {
        let mailbox = HintMailboxV1::<1>::new();
        mailbox.force_control(0, NONCE_MAX - 1, HintPhaseV1::Empty, 0);
        let last = mailbox.publish(0, PID_A).expect("last nonce");
        assert_eq!(last.nonce(), NONCE_MAX);
        mailbox.take_exact(last).expect("take last").consume();
        assert_eq!(mailbox.peek(0), Ok(None));
        assert_eq!(
            mailbox.publish(0, PID_B),
            Err(HintMailboxErrorV1::NonceExhausted { core_id: 0 })
        );
    }

    #[test]
    fn publishing_phase_is_conservatively_busy() {
        let mailbox = HintMailboxV1::<1>::new();
        mailbox.force_control(0, 9, HintPhaseV1::Publishing, PID_A);
        assert_eq!(
            mailbox.peek(0),
            Err(HintMailboxErrorV1::Busy {
                core_id: 0,
                phase: HintPhaseV1::Publishing,
            })
        );
        assert_eq!(
            mailbox.seal_retiring_members(&[PID_A]).err(),
            Some(HintMailboxErrorV1::Busy {
                core_id: 0,
                phase: HintPhaseV1::Publishing,
            })
        );
    }
}
