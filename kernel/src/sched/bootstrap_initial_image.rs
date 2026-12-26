//! Policy-free initial-image registration seal.
//!
//! This core owns only a fixed target slot, one exact full-generation PID and
//! the `(root, address_revision)` identity supplied by a caller holding the
//! corresponding Proc execution-address pin. It deliberately does not depend
//! on that production pin type, `ExecutionCreationV1`, a lifecycle registry,
//! Proc visibility, scheduler admission, wakeup, retry, timeout, or a text-log
//! observation. A production adapter must retain the real non-Copy address pin
//! beside these owners and may not make the target visible or runnable merely
//! because this local mechanism reached `COMMITTED_DORMANT`. The only normal
//! terminal release is a consuming runtime-lifecycle handoff after the adapter
//! revalidates exact Proc identity, closed admission and the retained pin.
#![allow(
    dead_code,
    reason = "B2.3A4.1 policy-free initial-image seal; production adapter is a separate slice"
)]

use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::Mutex;

/// Exact Proc-owned address identity copied while the production adapter holds
/// `ProcExecutionAddressIdentityPinV1`.
///
/// This copyable value is comparison data only. It is neither a substitute for
/// the non-Copy pin nor authority to publish Proc state or admit execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BootstrapInitialImageIdentityV1 {
    pub(crate) pid: u32,
    pub(crate) root: u64,
    pub(crate) address_revision: u64,
}

impl BootstrapInitialImageIdentityV1 {
    const fn is_valid(self) -> bool {
        abi::proc::exact_pid_identity_is_valid_v1(self.pid)
            && self.root != 0
            && self.address_revision != 0
    }
}

/// Complete identity of one initial-image sealing attempt.
///
/// `seal_generation` is nonwrapping and prevents stale owners from referring
/// to a later attempt that reuses the same finite PID slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BootstrapInitialImageBindingV1 {
    pub(crate) seal_generation: u64,
    pub(crate) identity: BootstrapInitialImageIdentityV1,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum BootstrapInitialImagePhaseV1 {
    #[default]
    Invalid = 0,
    ReservedInvisible = 1,
    PreparingClosed = 2,
    CommittingClosed = 3,
    CommittedDormant = 4,
    Invalidating = 5,
    Invalidated = 6,
    QuarantinedClosed = 7,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum BootstrapInitialImageInvalidationReasonV1 {
    Invalid = 0,
    ExplicitRevoke = 1,
    AddressIdentityLost = 2,
    ResourcePreparationRejected = 3,
    RegistrationRejected = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum BootstrapInitialImageQuarantineReasonV1 {
    Invalid = 0,
    IdentityDrift = 1,
    ReorderedTransition = 2,
    OwnerCustodyLost = 3,
    PartialTransition = 4,
    UnknownOutcome = 5,
}

/// Copyable terminal record; never execution or scheduling authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BootstrapInitialImageCommittedDormantV1 {
    pub(crate) phase: BootstrapInitialImagePhaseV1,
    pub(crate) binding: BootstrapInitialImageBindingV1,
    pub(crate) runnable_admitted: bool,
    pub(crate) acceptance_eligible: bool,
    pub(crate) release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BootstrapInitialImageInvalidationV1 {
    pub(crate) phase: BootstrapInitialImagePhaseV1,
    pub(crate) binding: BootstrapInitialImageBindingV1,
    pub(crate) reason: BootstrapInitialImageInvalidationReasonV1,
    pub(crate) runnable_admitted: bool,
    pub(crate) acceptance_eligible: bool,
    pub(crate) release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BootstrapInitialImageQuarantineV1 {
    pub(crate) phase: BootstrapInitialImagePhaseV1,
    pub(crate) binding: BootstrapInitialImageBindingV1,
    pub(crate) reason: BootstrapInitialImageQuarantineReasonV1,
    pub(crate) runnable_admitted: bool,
    pub(crate) acceptance_eligible: bool,
    pub(crate) release_proof: bool,
}

impl BootstrapInitialImageQuarantineV1 {
    pub(crate) const fn is_non_acceptance(self) -> bool {
        matches!(self.phase, BootstrapInitialImagePhaseV1::QuarantinedClosed)
            && !self.runnable_admitted
            && !self.acceptance_eligible
            && !self.release_proof
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BootstrapInitialImageSealErrorV1 {
    InvalidIdentity,
    TargetSlotOutOfRange,
    TargetSlotBusy,
    GenerationExhausted,
    IdentityDrift,
    ReorderedTransition,
    Replay,
    StaleGeneration,
    Quarantined,
    InvalidInvalidationReason,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BootstrapInitialImageStateV1 {
    #[default]
    Empty,
    Reserving,
    ReservedInvisible,
    PreparingClosed,
    CommittingClosed,
    CommittedDormant,
    Invalidating,
    Invalidated,
    Clearing,
    QuarantinedClosed,
}

impl BootstrapInitialImageStateV1 {
    const fn is_transitioning(self) -> bool {
        matches!(
            self,
            Self::Reserving
                | Self::ReservedInvisible
                | Self::PreparingClosed
                | Self::CommittingClosed
                | Self::Invalidating
                | Self::Clearing
        )
    }
}

struct BootstrapInitialImageSlotInnerV1 {
    state: BootstrapInitialImageStateV1,
    binding: BootstrapInitialImageBindingV1,
    invalidation_reason: BootstrapInitialImageInvalidationReasonV1,
    quarantine_reason: BootstrapInitialImageQuarantineReasonV1,
}

impl BootstrapInitialImageSlotInnerV1 {
    const EMPTY_IDENTITY: BootstrapInitialImageIdentityV1 = BootstrapInitialImageIdentityV1 {
        pid: 0,
        root: 0,
        address_revision: 0,
    };
    const EMPTY_BINDING: BootstrapInitialImageBindingV1 = BootstrapInitialImageBindingV1 {
        seal_generation: 0,
        identity: Self::EMPTY_IDENTITY,
    };

    const fn new() -> Self {
        Self {
            state: BootstrapInitialImageStateV1::Empty,
            binding: Self::EMPTY_BINDING,
            invalidation_reason: BootstrapInitialImageInvalidationReasonV1::Invalid,
            quarantine_reason: BootstrapInitialImageQuarantineReasonV1::Invalid,
        }
    }

    fn clear_payload(&mut self) {
        self.binding = Self::EMPTY_BINDING;
        self.invalidation_reason = BootstrapInitialImageInvalidationReasonV1::Invalid;
        self.quarantine_reason = BootstrapInitialImageQuarantineReasonV1::Invalid;
    }
}

struct BootstrapInitialImageSlotV1 {
    inner: Mutex<BootstrapInitialImageSlotInnerV1>,
}

impl BootstrapInitialImageSlotV1 {
    const fn new() -> Self {
        Self {
            inner: Mutex::new(BootstrapInitialImageSlotInnerV1::new()),
        }
    }
}

fn quarantine_locked(
    inner: &mut BootstrapInitialImageSlotInnerV1,
    reason: BootstrapInitialImageQuarantineReasonV1,
) {
    inner.quarantine_reason = reason;
    // The typed reason and exact binding are complete before the terminal
    // closed state while the exact target-slot lock remains held. The
    // copyable diagnostic record is derived only from those locked fields.
    inner.state = BootstrapInitialImageStateV1::QuarantinedClosed;
}

const fn committed_dormant_record(
    binding: BootstrapInitialImageBindingV1,
) -> BootstrapInitialImageCommittedDormantV1 {
    BootstrapInitialImageCommittedDormantV1 {
        phase: BootstrapInitialImagePhaseV1::CommittedDormant,
        binding,
        runnable_admitted: false,
        acceptance_eligible: false,
        release_proof: false,
    }
}

const fn invalidation_record(
    binding: BootstrapInitialImageBindingV1,
    reason: BootstrapInitialImageInvalidationReasonV1,
) -> BootstrapInitialImageInvalidationV1 {
    BootstrapInitialImageInvalidationV1 {
        phase: BootstrapInitialImagePhaseV1::Invalidated,
        binding,
        reason,
        runnable_admitted: false,
        acceptance_eligible: false,
        release_proof: false,
    }
}

const fn quarantine_record(
    binding: BootstrapInitialImageBindingV1,
    reason: BootstrapInitialImageQuarantineReasonV1,
) -> BootstrapInitialImageQuarantineV1 {
    BootstrapInitialImageQuarantineV1 {
        phase: BootstrapInitialImagePhaseV1::QuarantinedClosed,
        binding,
        reason,
        runnable_admitted: false,
        acceptance_eligible: false,
        release_proof: false,
    }
}

/// Fixed-capacity initial-image seal inventory.
///
/// No production static is declared here. Construction alone grants no Proc,
/// address-space, lifecycle, or scheduler authority.
pub(crate) struct BootstrapInitialImageSealV1<const SLOTS: usize> {
    slots: [BootstrapInitialImageSlotV1; SLOTS],
    seal_generation: AtomicU64,
}

impl<const SLOTS: usize> BootstrapInitialImageSealV1<SLOTS> {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [const { BootstrapInitialImageSlotV1::new() }; SLOTS],
            seal_generation: AtomicU64::new(0),
        }
    }

    /// Reserve one canonical PID slot while it is still invisible and closed.
    ///
    /// `identity` must be sampled from the exact production address pin that
    /// the adapter continues to own. The copied value cannot replace that pin.
    pub(crate) fn reserve_invisible(
        &self,
        identity: BootstrapInitialImageIdentityV1,
    ) -> Result<BootstrapInitialImageReservedOwnerV1<'_, SLOTS>, BootstrapInitialImageSealErrorV1>
    {
        if !identity.is_valid() {
            return Err(BootstrapInitialImageSealErrorV1::InvalidIdentity);
        }
        let slot_index = abi::proc::pid_slot_v1(identity.pid);
        let target = self
            .slots
            .get(slot_index)
            .ok_or(BootstrapInitialImageSealErrorV1::TargetSlotOutOfRange)?;
        let mut slot = target.inner.lock();
        if slot.state != BootstrapInitialImageStateV1::Empty {
            return Err(BootstrapInitialImageSealErrorV1::TargetSlotBusy);
        }
        slot.state = BootstrapInitialImageStateV1::Reserving;

        let seal_generation = match self.next_generation() {
            Ok(generation) => generation,
            Err(error) => {
                slot.clear_payload();
                slot.state = BootstrapInitialImageStateV1::Empty;
                return Err(error);
            }
        };
        let binding = BootstrapInitialImageBindingV1 {
            seal_generation,
            identity,
        };
        slot.binding = binding;
        slot.state = BootstrapInitialImageStateV1::ReservedInvisible;
        drop(slot);

        Ok(BootstrapInitialImageReservedOwnerV1 {
            seal: self,
            slot_index,
            binding,
            active: true,
        })
    }

    fn next_generation(&self) -> Result<u64, BootstrapInitialImageSealErrorV1> {
        self.seal_generation
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current.checked_add(1).filter(|next| {
                    *next <= abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
                })
            })
            .map(|prior| prior + 1)
            .map_err(|_| BootstrapInitialImageSealErrorV1::GenerationExhausted)
    }

    fn transition_exact(
        &self,
        slot_index: usize,
        retained: BootstrapInitialImageBindingV1,
        supplied: BootstrapInitialImageBindingV1,
        expected: BootstrapInitialImageStateV1,
        next: BootstrapInitialImageStateV1,
    ) -> Result<(), BootstrapInitialImageSealErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if retained.seal_generation == 0
            || inner.binding.seal_generation != retained.seal_generation
        {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        }
        if inner.state == BootstrapInitialImageStateV1::QuarantinedClosed {
            return Err(BootstrapInitialImageSealErrorV1::Quarantined);
        }
        if matches!(
            inner.state,
            BootstrapInitialImageStateV1::CommittedDormant
                | BootstrapInitialImageStateV1::Invalidated
        ) {
            return Err(BootstrapInitialImageSealErrorV1::Replay);
        }
        if supplied != retained || inner.binding != retained || !supplied.identity.is_valid() {
            quarantine_locked(
                &mut inner,
                BootstrapInitialImageQuarantineReasonV1::IdentityDrift,
            );
            return Err(BootstrapInitialImageSealErrorV1::IdentityDrift);
        }
        if inner.state != expected {
            if inner.state.is_transitioning() {
                quarantine_locked(
                    &mut inner,
                    BootstrapInitialImageQuarantineReasonV1::ReorderedTransition,
                );
            }
            return Err(BootstrapInitialImageSealErrorV1::ReorderedTransition);
        }
        inner.state = next;
        Ok(())
    }

    fn invalidate_exact(
        &self,
        slot_index: usize,
        retained: BootstrapInitialImageBindingV1,
        supplied: BootstrapInitialImageBindingV1,
        expected: BootstrapInitialImageStateV1,
        reason: BootstrapInitialImageInvalidationReasonV1,
    ) -> Result<BootstrapInitialImageInvalidationV1, BootstrapInitialImageSealErrorV1> {
        if reason == BootstrapInitialImageInvalidationReasonV1::Invalid {
            self.quarantine_exact_owner(
                slot_index,
                retained,
                expected,
                BootstrapInitialImageQuarantineReasonV1::UnknownOutcome,
            );
            return Err(BootstrapInitialImageSealErrorV1::InvalidInvalidationReason);
        }
        self.transition_exact(
            slot_index,
            retained,
            supplied,
            expected,
            BootstrapInitialImageStateV1::Invalidating,
        )?;
        let mut inner = self.slots[slot_index].inner.lock();
        if inner.state != BootstrapInitialImageStateV1::Invalidating || inner.binding != retained {
            quarantine_locked(
                &mut inner,
                BootstrapInitialImageQuarantineReasonV1::PartialTransition,
            );
            return Err(BootstrapInitialImageSealErrorV1::ReorderedTransition);
        }
        let invalidation = invalidation_record(retained, reason);
        inner.invalidation_reason = reason;
        inner.state = BootstrapInitialImageStateV1::Invalidated;
        Ok(invalidation)
    }

    fn publish_committed_dormant(
        &self,
        slot_index: usize,
        retained: BootstrapInitialImageBindingV1,
        supplied: BootstrapInitialImageBindingV1,
    ) -> Result<BootstrapInitialImageCommittedDormantV1, BootstrapInitialImageSealErrorV1> {
        self.transition_exact(
            slot_index,
            retained,
            supplied,
            BootstrapInitialImageStateV1::CommittingClosed,
            BootstrapInitialImageStateV1::CommittingClosed,
        )?;
        let mut inner = self.slots[slot_index].inner.lock();
        if inner.state != BootstrapInitialImageStateV1::CommittingClosed
            || inner.binding != retained
        {
            quarantine_locked(
                &mut inner,
                BootstrapInitialImageQuarantineReasonV1::PartialTransition,
            );
            return Err(BootstrapInitialImageSealErrorV1::ReorderedTransition);
        }
        let committed = committed_dormant_record(retained);
        inner.state = BootstrapInitialImageStateV1::CommittedDormant;
        Ok(committed)
    }

    fn clear_invalidation_exact(
        &self,
        slot_index: usize,
        retained: BootstrapInitialImageBindingV1,
        retained_invalidation: BootstrapInitialImageInvalidationV1,
    ) -> Result<BootstrapInitialImageInvalidationV1, BootstrapInitialImageSealErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if retained.seal_generation == 0
            || inner.binding.seal_generation != retained.seal_generation
        {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        }
        if inner.state == BootstrapInitialImageStateV1::QuarantinedClosed {
            return Err(BootstrapInitialImageSealErrorV1::Quarantined);
        }
        if inner.state != BootstrapInitialImageStateV1::Invalidated {
            if inner.state.is_transitioning() {
                quarantine_locked(
                    &mut inner,
                    BootstrapInitialImageQuarantineReasonV1::ReorderedTransition,
                );
            }
            return Err(BootstrapInitialImageSealErrorV1::ReorderedTransition);
        }
        if inner.binding != retained
            || inner.invalidation_reason == BootstrapInitialImageInvalidationReasonV1::Invalid
            || invalidation_record(inner.binding, inner.invalidation_reason)
                != retained_invalidation
        {
            quarantine_locked(
                &mut inner,
                BootstrapInitialImageQuarantineReasonV1::IdentityDrift,
            );
            return Err(BootstrapInitialImageSealErrorV1::IdentityDrift);
        }
        inner.state = BootstrapInitialImageStateV1::Clearing;
        let invalidation = invalidation_record(inner.binding, inner.invalidation_reason);
        inner.clear_payload();
        inner.state = BootstrapInitialImageStateV1::Empty;
        Ok(invalidation)
    }

    fn handoff_committed_exact(
        &self,
        slot_index: usize,
        retained: BootstrapInitialImageBindingV1,
        supplied: BootstrapInitialImageBindingV1,
    ) -> Result<BootstrapInitialImageCommittedDormantV1, BootstrapInitialImageSealErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if retained.seal_generation == 0
            || inner.binding.seal_generation != retained.seal_generation
        {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        }
        if inner.state == BootstrapInitialImageStateV1::QuarantinedClosed {
            return Err(BootstrapInitialImageSealErrorV1::Quarantined);
        }
        if inner.state != BootstrapInitialImageStateV1::CommittedDormant {
            if inner.state == BootstrapInitialImageStateV1::Invalidated {
                return Err(BootstrapInitialImageSealErrorV1::Replay);
            }
            if inner.state.is_transitioning() {
                quarantine_locked(
                    &mut inner,
                    BootstrapInitialImageQuarantineReasonV1::ReorderedTransition,
                );
            }
            return Err(BootstrapInitialImageSealErrorV1::ReorderedTransition);
        }
        if supplied != retained || inner.binding != retained || !supplied.identity.is_valid() {
            quarantine_locked(
                &mut inner,
                BootstrapInitialImageQuarantineReasonV1::IdentityDrift,
            );
            return Err(BootstrapInitialImageSealErrorV1::IdentityDrift);
        }

        // The complete non-authoritative record is copied while the exact
        // committed slot remains locked. Runtime lifecycle custody must already
        // be prepared by the adapter; this method itself does not open Proc or
        // scheduler admission and cannot make the image runnable.
        let committed = committed_dormant_record(inner.binding);
        inner.state = BootstrapInitialImageStateV1::Clearing;
        inner.clear_payload();
        inner.state = BootstrapInitialImageStateV1::Empty;
        Ok(committed)
    }

    fn quarantine_exact_owner(
        &self,
        slot_index: usize,
        retained: BootstrapInitialImageBindingV1,
        expected: BootstrapInitialImageStateV1,
        reason: BootstrapInitialImageQuarantineReasonV1,
    ) {
        let Some(slot) = self.slots.get(slot_index) else {
            return;
        };
        let mut inner = slot.inner.lock();
        if inner.binding == retained && inner.state == expected {
            quarantine_locked(&mut inner, reason);
        } else if inner.binding.seal_generation == retained.seal_generation
            && inner.state.is_transitioning()
        {
            quarantine_locked(
                &mut inner,
                BootstrapInitialImageQuarantineReasonV1::PartialTransition,
            );
        }
    }

    fn quarantine_unknown_outcome_exact(
        &self,
        slot_index: usize,
        retained: BootstrapInitialImageBindingV1,
        expected: BootstrapInitialImageStateV1,
    ) -> Result<BootstrapInitialImageQuarantineV1, BootstrapInitialImageSealErrorV1> {
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if retained.seal_generation == 0
            || inner.binding.seal_generation != retained.seal_generation
        {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        }
        if inner.state == BootstrapInitialImageStateV1::QuarantinedClosed {
            return Err(BootstrapInitialImageSealErrorV1::Quarantined);
        }
        if inner.binding != retained {
            quarantine_locked(
                &mut inner,
                BootstrapInitialImageQuarantineReasonV1::IdentityDrift,
            );
            return Err(BootstrapInitialImageSealErrorV1::IdentityDrift);
        }
        if inner.state != expected {
            if inner.state.is_transitioning() {
                quarantine_locked(
                    &mut inner,
                    BootstrapInitialImageQuarantineReasonV1::PartialTransition,
                );
            }
            return Err(BootstrapInitialImageSealErrorV1::ReorderedTransition);
        }
        quarantine_locked(
            &mut inner,
            BootstrapInitialImageQuarantineReasonV1::UnknownOutcome,
        );
        Ok(quarantine_record(inner.binding, inner.quarantine_reason))
    }

    pub(crate) fn quarantined_record(
        &self,
        binding: BootstrapInitialImageBindingV1,
    ) -> Option<BootstrapInitialImageQuarantineV1> {
        let slot_index = abi::proc::pid_slot_v1(binding.identity.pid);
        let slot = self.slots.get(slot_index)?;
        let inner = slot.inner.lock();
        (inner.state == BootstrapInitialImageStateV1::QuarantinedClosed
            && inner.binding == binding
            && inner.quarantine_reason != BootstrapInitialImageQuarantineReasonV1::Invalid)
            .then_some(quarantine_record(inner.binding, inner.quarantine_reason))
    }

    /// Diagnostic/mechanism lookup used only to finish exact teardown after a
    /// bootstrap result delivery failed validation. The returned copy grants
    /// no transition authority; the production adapter must still match the
    /// current creator, Proc journal, and live abort-generation guard.
    pub(crate) fn quarantined_record_for_target(
        &self,
        target_pid: u32,
    ) -> Option<BootstrapInitialImageQuarantineV1> {
        let slot_index = abi::proc::pid_slot_v1(target_pid);
        let slot = self.slots.get(slot_index)?;
        let inner = slot.inner.lock();
        (inner.state == BootstrapInitialImageStateV1::QuarantinedClosed
            && inner.binding.identity.pid == target_pid
            && inner.quarantine_reason != BootstrapInitialImageQuarantineReasonV1::Invalid)
            .then_some(quarantine_record(inner.binding, inner.quarantine_reason))
    }

    /// Clear one exact bootstrap quarantine only after the production adapter
    /// has proved target absence and closed execution admission. The copyable
    /// binding is comparison data; a mismatched or non-quarantined slot remains
    /// closed and is never cleared.
    pub(crate) fn retire_quarantined_after_target_absent(
        &self,
        binding: BootstrapInitialImageBindingV1,
    ) -> Result<BootstrapInitialImageQuarantineV1, BootstrapInitialImageSealErrorV1> {
        let slot_index = abi::proc::pid_slot_v1(binding.identity.pid);
        let Some(slot) = self.slots.get(slot_index) else {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        };
        let mut inner = slot.inner.lock();
        if binding.seal_generation == 0 || inner.binding.seal_generation != binding.seal_generation
        {
            return Err(BootstrapInitialImageSealErrorV1::StaleGeneration);
        }
        if inner.state != BootstrapInitialImageStateV1::QuarantinedClosed {
            return Err(BootstrapInitialImageSealErrorV1::ReorderedTransition);
        }
        if inner.binding != binding
            || inner.quarantine_reason == BootstrapInitialImageQuarantineReasonV1::Invalid
        {
            return Err(BootstrapInitialImageSealErrorV1::IdentityDrift);
        }
        let record = quarantine_record(inner.binding, inner.quarantine_reason);
        inner.state = BootstrapInitialImageStateV1::Clearing;
        inner.clear_payload();
        inner.state = BootstrapInitialImageStateV1::Empty;
        Ok(record)
    }
}

#[must_use = "reserved invisible image must remain closed and be prepared or invalidated"]
pub(crate) struct BootstrapInitialImageReservedOwnerV1<'a, const SLOTS: usize> {
    seal: &'a BootstrapInitialImageSealV1<SLOTS>,
    slot_index: usize,
    binding: BootstrapInitialImageBindingV1,
    active: bool,
}

impl<'a, const SLOTS: usize> BootstrapInitialImageReservedOwnerV1<'a, SLOTS> {
    pub(crate) const fn binding(&self) -> BootstrapInitialImageBindingV1 {
        self.binding
    }

    pub(crate) fn begin_prepare(
        mut self,
        supplied: BootstrapInitialImageBindingV1,
    ) -> Result<BootstrapInitialImagePreparingOwnerV1<'a, SLOTS>, BootstrapInitialImageSealErrorV1>
    {
        let result = self.seal.transition_exact(
            self.slot_index,
            self.binding,
            supplied,
            BootstrapInitialImageStateV1::ReservedInvisible,
            BootstrapInitialImageStateV1::PreparingClosed,
        );
        self.active = false;
        result.map(|()| BootstrapInitialImagePreparingOwnerV1 {
            seal: self.seal,
            slot_index: self.slot_index,
            binding: self.binding,
            active: true,
        })
    }

    pub(crate) fn invalidate(
        mut self,
        supplied: BootstrapInitialImageBindingV1,
        reason: BootstrapInitialImageInvalidationReasonV1,
    ) -> Result<BootstrapInitialImageInvalidatedOwnerV1<'a, SLOTS>, BootstrapInitialImageSealErrorV1>
    {
        let result = self.seal.invalidate_exact(
            self.slot_index,
            self.binding,
            supplied,
            BootstrapInitialImageStateV1::ReservedInvisible,
            reason,
        );
        self.active = false;
        result.map(|invalidation| BootstrapInitialImageInvalidatedOwnerV1 {
            seal: self.seal,
            slot_index: self.slot_index,
            binding: self.binding,
            invalidation,
            active: true,
        })
    }
}

impl<const SLOTS: usize> Drop for BootstrapInitialImageReservedOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.seal.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                BootstrapInitialImageStateV1::ReservedInvisible,
                BootstrapInitialImageQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}

#[must_use = "prepared image resources must stay closed until commit or invalidation"]
pub(crate) struct BootstrapInitialImagePreparingOwnerV1<'a, const SLOTS: usize> {
    seal: &'a BootstrapInitialImageSealV1<SLOTS>,
    slot_index: usize,
    binding: BootstrapInitialImageBindingV1,
    active: bool,
}

impl<'a, const SLOTS: usize> BootstrapInitialImagePreparingOwnerV1<'a, SLOTS> {
    pub(crate) const fn binding(&self) -> BootstrapInitialImageBindingV1 {
        self.binding
    }

    pub(crate) fn begin_commit(
        mut self,
        supplied: BootstrapInitialImageBindingV1,
    ) -> Result<BootstrapInitialImageCommittingOwnerV1<'a, SLOTS>, BootstrapInitialImageSealErrorV1>
    {
        let result = self.seal.transition_exact(
            self.slot_index,
            self.binding,
            supplied,
            BootstrapInitialImageStateV1::PreparingClosed,
            BootstrapInitialImageStateV1::CommittingClosed,
        );
        self.active = false;
        result.map(|()| BootstrapInitialImageCommittingOwnerV1 {
            seal: self.seal,
            slot_index: self.slot_index,
            binding: self.binding,
            active: true,
        })
    }

    pub(crate) fn invalidate(
        mut self,
        supplied: BootstrapInitialImageBindingV1,
        reason: BootstrapInitialImageInvalidationReasonV1,
    ) -> Result<BootstrapInitialImageInvalidatedOwnerV1<'a, SLOTS>, BootstrapInitialImageSealErrorV1>
    {
        let result = self.seal.invalidate_exact(
            self.slot_index,
            self.binding,
            supplied,
            BootstrapInitialImageStateV1::PreparingClosed,
            reason,
        );
        self.active = false;
        result.map(|invalidation| BootstrapInitialImageInvalidatedOwnerV1 {
            seal: self.seal,
            slot_index: self.slot_index,
            binding: self.binding,
            invalidation,
            active: true,
        })
    }

    pub(crate) fn quarantine_unknown_outcome(
        mut self,
    ) -> Result<BootstrapInitialImageQuarantineV1, BootstrapInitialImageSealErrorV1> {
        let result = self.seal.quarantine_unknown_outcome_exact(
            self.slot_index,
            self.binding,
            BootstrapInitialImageStateV1::PreparingClosed,
        );
        self.active = false;
        result
    }
}

impl<const SLOTS: usize> Drop for BootstrapInitialImagePreparingOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.seal.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                BootstrapInitialImageStateV1::PreparingClosed,
                BootstrapInitialImageQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}

#[must_use = "committing image must finalize dormant or invalidate without runnable admission"]
pub(crate) struct BootstrapInitialImageCommittingOwnerV1<'a, const SLOTS: usize> {
    seal: &'a BootstrapInitialImageSealV1<SLOTS>,
    slot_index: usize,
    binding: BootstrapInitialImageBindingV1,
    active: bool,
}

impl<'a, const SLOTS: usize> BootstrapInitialImageCommittingOwnerV1<'a, SLOTS> {
    pub(crate) fn commit_dormant(
        mut self,
        supplied: BootstrapInitialImageBindingV1,
    ) -> Result<
        BootstrapInitialImageCommittedDormantOwnerV1<'a, SLOTS>,
        BootstrapInitialImageSealErrorV1,
    > {
        let result = self
            .seal
            .publish_committed_dormant(self.slot_index, self.binding, supplied);
        self.active = false;
        result.map(|committed| BootstrapInitialImageCommittedDormantOwnerV1 {
            seal: self.seal,
            slot_index: self.slot_index,
            binding: self.binding,
            committed,
            active: true,
        })
    }
}

impl<const SLOTS: usize> Drop for BootstrapInitialImageCommittingOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.seal.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                BootstrapInitialImageStateV1::CommittingClosed,
                BootstrapInitialImageQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}

/// Non-Copy terminal custody. Its record is diagnostic mechanism data only.
/// Dropping this owner before the production adapter transfers lifecycle
/// custody quarantines the target closed instead of silently admitting it.
#[must_use = "committed dormant image must stay owned through lifecycle custody transfer"]
pub(crate) struct BootstrapInitialImageCommittedDormantOwnerV1<'a, const SLOTS: usize> {
    seal: &'a BootstrapInitialImageSealV1<SLOTS>,
    slot_index: usize,
    binding: BootstrapInitialImageBindingV1,
    committed: BootstrapInitialImageCommittedDormantV1,
    active: bool,
}

impl<const SLOTS: usize> BootstrapInitialImageCommittedDormantOwnerV1<'_, SLOTS> {
    /// Transfer the exact dormant record to the already-prepared runtime
    /// lifecycle and release this finite seal slot.
    ///
    /// Before calling, the production adapter must revalidate all three facts:
    /// the exact current Proc `(pid, root, address_revision)`, closed creation
    /// admission for that PID, and the retained
    /// `ProcExecutionAddressIdentityPinV1`. This pure core cannot observe those
    /// production owners and therefore does not pretend the returned copy is a
    /// lifecycle receipt, runnable admission, acceptance evidence, or release
    /// proof. A missing handoff quarantines on `Drop` instead of leaking an
    /// apparently successful ownerless commit.
    pub(crate) fn handoff_to_runtime_lifecycle(
        mut self,
        supplied: BootstrapInitialImageBindingV1,
    ) -> Result<BootstrapInitialImageCommittedDormantV1, BootstrapInitialImageSealErrorV1> {
        let result = self
            .seal
            .handoff_committed_exact(self.slot_index, self.binding, supplied);
        self.active = false;
        result
    }
}

impl<const SLOTS: usize> Drop for BootstrapInitialImageCommittedDormantOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.seal.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                BootstrapInitialImageStateV1::CommittedDormant,
                BootstrapInitialImageQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}

#[must_use = "invalidated initial image must clear exactly or remain quarantined closed"]
pub(crate) struct BootstrapInitialImageInvalidatedOwnerV1<'a, const SLOTS: usize> {
    seal: &'a BootstrapInitialImageSealV1<SLOTS>,
    slot_index: usize,
    binding: BootstrapInitialImageBindingV1,
    invalidation: BootstrapInitialImageInvalidationV1,
    active: bool,
}

impl<const SLOTS: usize> BootstrapInitialImageInvalidatedOwnerV1<'_, SLOTS> {
    pub(crate) fn clear_exact(
        mut self,
    ) -> Result<BootstrapInitialImageInvalidationV1, BootstrapInitialImageSealErrorV1> {
        let result =
            self.seal
                .clear_invalidation_exact(self.slot_index, self.binding, self.invalidation);
        self.active = false;
        result
    }
}

impl<const SLOTS: usize> Drop for BootstrapInitialImageInvalidatedOwnerV1<'_, SLOTS> {
    fn drop(&mut self) {
        if self.active {
            self.seal.quarantine_exact_owner(
                self.slot_index,
                self.binding,
                BootstrapInitialImageStateV1::Invalidated,
                BootstrapInitialImageQuarantineReasonV1::OwnerCustodyLost,
            );
            self.active = false;
        }
    }
}
