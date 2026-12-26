//! Architecture-neutral Virtio-IOMMU wire completion and command-lane checks.
//! The platform adapter still owns actual MMIO, DMA barriers and queue pages;
//! these checks alone never activate a domain or mint mapping authority.

#[cfg(test)]
use crate::iommu::backend::IommuCommandRequestV2;
use crate::iommu::{
    backend::{
        IommuActivationInvalidationV2, IommuCommandEffectV2, IommuCommandResultV2,
        IommuQueueRequestV2,
    },
    state::IommuMappingIdentityV2,
};
use abi::iommu::{IommuError, PAGE_SIZE};
use abi::proof::Digest256;
use core::num::NonZeroU64;

const VIRTIO_IOMMU_S_OK: u8 = 0;
const VIRTIO_IOMMU_S_NOENT: u8 = 6;
const VIRTIO_IOMMU_S_RANGE: u8 = 5;
const VIRTIO_IOMMU_S_INVAL: u8 = 4;
const VIRTIO_IOMMU_S_NOMEM: u8 = 8;
pub(in crate::iommu) const VIRTIO_IOMMU_S_UNWRITTEN: u8 = 0xff;

#[repr(C)]
pub(in crate::iommu) struct VirtioIommuReqTail {
    pub(in crate::iommu) status: u8,
    pub(in crate::iommu) reserved: [u8; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct VirtioConfigBoundsV2 {
    pub(in crate::iommu) input_range: Option<(u64, u64)>,
    pub(in crate::iommu) domain_range: Option<(u32, u32)>,
}

impl VirtioConfigBoundsV2 {
    pub(in crate::iommu) fn validate_mapping(
        self,
        mapping: &IommuMappingIdentityV2,
    ) -> Result<(), IommuError> {
        let byte_len = mapping
            .page_count()
            .checked_mul(PAGE_SIZE)
            .ok_or(IommuError::Misaligned)?;
        let inclusive_end = mapping
            .iova()
            .checked_add(byte_len)
            .and_then(|end| end.checked_sub(1))
            .ok_or(IommuError::Misaligned)?;
        if let Some((start, end)) = self.input_range
            && (mapping.iova() < start || inclusive_end > end)
        {
            return Err(IommuError::Misaligned);
        }
        if let Some((start, end)) = self.domain_range
            && !(start..=end).contains(&mapping.domain_id())
        {
            return Err(IommuError::DomainAuthorityMismatch);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) enum QueueLaneStateV2 {
    Ready {
        backend_incarnation: NonZeroU64,
        next_sequence: Option<NonZeroU64>,
        last_request_digest: Option<Digest256>,
    },
    Invalidated(IommuActivationInvalidationV2),
}

impl QueueLaneStateV2 {
    /// A completed command lane must still match two ordered physical used
    /// frontier reads before an activation receipt can be published.
    pub(in crate::iommu) fn verify_retired_frontier(
        &mut self,
        retained: u16,
        first: u16,
        last: u16,
    ) -> Result<(), IommuError> {
        if matches!(self, Self::Invalidated(_)) {
            return Err(IommuError::TransportInvalidated);
        }
        if first != retained || last != retained {
            self.invalidate(IommuActivationInvalidationV2::CompletionIdentityMismatch);
            return Err(IommuError::CommandSequenceMismatch);
        }
        Ok(())
    }
    pub(in crate::iommu) fn admit(
        self,
        request: impl IommuQueueRequestV2,
    ) -> Result<(), IommuActivationInvalidationV2> {
        match self {
            Self::Invalidated(reason) => Err(reason),
            Self::Ready {
                backend_incarnation,
                next_sequence,
                last_request_digest,
            } => {
                request
                    .validate_command_digest()
                    .map_err(|_| IommuActivationInvalidationV2::RequestDigestMismatch)?;
                if request.command_identity().backend_incarnation != backend_incarnation {
                    return Err(IommuActivationInvalidationV2::BackendIncarnationMismatch);
                }
                if Some(request.command_identity().sequence) != next_sequence {
                    return Err(IommuActivationInvalidationV2::CommandSequenceMismatch);
                }
                if last_request_digest == Some(request.command_identity().request_digest) {
                    return Err(IommuActivationInvalidationV2::CommandSequenceMismatch);
                }
                Ok(())
            }
        }
    }

    fn complete(&mut self, request: impl IommuQueueRequestV2) {
        let next_sequence = request
            .command_identity()
            .sequence
            .get()
            .checked_add(1)
            .and_then(NonZeroU64::new);
        *self = Self::Ready {
            backend_incarnation: request.command_identity().backend_incarnation,
            next_sequence,
            last_request_digest: Some(request.command_identity().request_digest),
        };
    }

    /// Close one admitted identity exactly once. Healthy mutation-zero
    /// rejections consume the sequence just like committed commands;
    /// invalid outcomes permanently invalidate the incarnation.
    #[must_use = "the backend result must carry the lane's final activation health"]
    pub(in crate::iommu) fn finish_admitted(
        &mut self,
        request: impl IommuQueueRequestV2,
        health: crate::iommu::backend::IommuActivationHealthV2,
    ) -> crate::iommu::backend::IommuActivationHealthV2 {
        // Admission alone cannot authorize a delayed/duplicate completion.
        // Keep a poisoned incarnation closed and never rewind its sequence.
        if let Err(reason) = self.admit(request) {
            self.invalidate(reason);
        } else {
            match health {
                crate::iommu::backend::IommuActivationHealthV2::Healthy => {
                    self.complete(request);
                }
                crate::iommu::backend::IommuActivationHealthV2::Invalidated(reason) => {
                    self.invalidate(reason);
                }
            }
        }
        match *self {
            Self::Ready { .. } => crate::iommu::backend::IommuActivationHealthV2::Healthy,
            Self::Invalidated(reason) => {
                crate::iommu::backend::IommuActivationHealthV2::Invalidated(reason)
            }
        }
    }

    pub(in crate::iommu) fn invalidate(&mut self, reason: IommuActivationInvalidationV2) {
        if !matches!(self, Self::Invalidated(_)) {
            *self = Self::Invalidated(reason);
        }
    }
}

/// Bind final lane health without erasing the hardware effect or rewriting
/// the observed command identity. Even a lost lane after a committed MAP
/// must reach DMA quarantine, never mutation-zero rollback.
pub(in crate::iommu) fn finish_backend_command_v2(
    lane: Option<&mut QueueLaneStateV2>,
    request: impl IommuQueueRequestV2,
    mut result: IommuCommandResultV2,
) -> IommuCommandResultV2 {
    use crate::iommu::backend::IommuActivationHealthV2;
    if let Err(reason) = result.validate_exact_request(request) {
        result.activation_health = IommuActivationHealthV2::Invalidated(reason);
    }
    if let Some(lane) = lane {
        result.activation_health = lane.finish_admitted(request, result.activation_health);
    } else if result.activation_health == IommuActivationHealthV2::Healthy {
        result.activation_health = IommuActivationHealthV2::Invalidated(
            IommuActivationInvalidationV2::TransportConfigurationInvalid,
        );
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct ClassifiedCompletionV2 {
    pub(in crate::iommu) effect: IommuCommandEffectV2,
    pub(in crate::iommu) activation_health: crate::iommu::backend::IommuActivationHealthV2,
}

impl ClassifiedCompletionV2 {
    pub(in crate::iommu) const fn healthy(effect: IommuCommandEffectV2) -> Self {
        Self {
            effect,
            activation_health: crate::iommu::backend::IommuActivationHealthV2::Healthy,
        }
    }

    pub(in crate::iommu) const fn invalidated(
        effect: IommuCommandEffectV2,
        reason: IommuActivationInvalidationV2,
    ) -> Self {
        Self {
            effect,
            activation_health: crate::iommu::backend::IommuActivationHealthV2::Invalidated(reason),
        }
    }
}

pub(in crate::iommu) fn classify_completed_request_v2(
    expected_head_id: u16,
    used_id: u32,
    used_len: u32,
    status: u8,
    _reserved_must_ignore: [u8; 3],
) -> ClassifiedCompletionV2 {
    if used_id != u32::from(expected_head_id) {
        return ClassifiedCompletionV2::invalidated(
            IommuCommandEffectV2::OutcomeUnknown(IommuError::CommandSequenceMismatch),
            IommuActivationInvalidationV2::CompletionIdentityMismatch,
        );
    }
    if used_len == 0
        || used_len > core::mem::size_of::<VirtioIommuReqTail>() as u32
        || status == VIRTIO_IOMMU_S_UNWRITTEN
    {
        return ClassifiedCompletionV2::invalidated(
            IommuCommandEffectV2::OutcomeUnknown(IommuError::TransportInvalidated),
            IommuActivationInvalidationV2::CommandOutcomeUnknown,
        );
    }
    // This is the normal authority-bearing command lane, not a typed
    // negative-probe lane. A device rejection after Kernel prevalidation
    // proves the requested effect absent, but also proves that the device
    // domain/configuration/capacity authority diverged from the activation
    // receipt. Keep the effect exact and invalidate authority separately.
    match status {
        VIRTIO_IOMMU_S_OK => ClassifiedCompletionV2::healthy(IommuCommandEffectV2::Committed),
        VIRTIO_IOMMU_S_NOENT => ClassifiedCompletionV2::invalidated(
            IommuCommandEffectV2::RejectedNoRequestedEffect(IommuError::DomainAuthorityMismatch),
            IommuActivationInvalidationV2::DeviceDomainAuthorityDiverged,
        ),
        VIRTIO_IOMMU_S_RANGE => ClassifiedCompletionV2::invalidated(
            IommuCommandEffectV2::RejectedNoRequestedEffect(IommuError::Overlap),
            IommuActivationInvalidationV2::DeviceConfigurationDiverged,
        ),
        VIRTIO_IOMMU_S_INVAL => ClassifiedCompletionV2::invalidated(
            IommuCommandEffectV2::RejectedNoRequestedEffect(IommuError::Misaligned),
            IommuActivationInvalidationV2::DeviceConfigurationDiverged,
        ),
        VIRTIO_IOMMU_S_NOMEM => ClassifiedCompletionV2::invalidated(
            IommuCommandEffectV2::RejectedNoRequestedEffect(IommuError::BackendUnavailable),
            IommuActivationInvalidationV2::DeviceCapacityLost,
        ),
        _ => ClassifiedCompletionV2::invalidated(
            IommuCommandEffectV2::OutcomeUnknown(IommuError::TransportInvalidated),
            IommuActivationInvalidationV2::CommandOutcomeUnknown,
        ),
    }
}

pub(in crate::iommu) fn command_slot_identity_v2(
    sequence: NonZeroU64,
    slot_count: u16,
) -> Result<(u16, u16), IommuActivationInvalidationV2> {
    let zero_based = sequence.get() - 1;
    if zero_based >= u64::from(slot_count) {
        return Err(IommuActivationInvalidationV2::CommandSlotExhausted);
    }
    let index = u16::try_from(zero_based)
        .map_err(|_| IommuActivationInvalidationV2::CommandSlotExhausted)?;
    let head_id = index
        .checked_mul(2)
        .ok_or(IommuActivationInvalidationV2::CommandSlotExhausted)?;
    Ok((index, head_id))
}

#[cfg(test)]
mod tests {
    #[test]
    fn retired_frontier_rejects_late_duplicate_or_changed_completion_and_stays_invalid() {
        use super::*;
        for (first, last) in [(9, 10), (10, 9), (11, 11), (9, 11)] {
            let mut lane = QueueLaneStateV2::Ready {
                backend_incarnation: NonZeroU64::MIN,
                next_sequence: NonZeroU64::new(11),
                last_request_digest: Some(abi::proof::Digest256::from_bytes([1; 32])),
            };
            assert!(lane.verify_retired_frontier(9, first, last).is_err());
            assert!(lane.verify_retired_frontier(9, 9, 9).is_err());
            assert!(matches!(lane, QueueLaneStateV2::Invalidated(_)));
        }
        let mut lane = QueueLaneStateV2::Ready {
            backend_incarnation: NonZeroU64::MIN,
            next_sequence: NonZeroU64::new(11),
            last_request_digest: None,
        };
        assert!(lane.verify_retired_frontier(9, 9, 9).is_ok());
    }

    use super::*;
    use crate::iommu::backend::IommuActivationHealthV2 as Health;
    use crate::iommu::{backend::IommuCommandOperationV2, state::IommuDomainIdentityV2};
    use abi::iommu::IommuPerm;

    fn op(domain: u32, domain_generation: u64, iova: u64, pfn: u64) -> IommuMappingIdentityV2 {
        IommuMappingIdentityV2::new(
            IommuDomainIdentityV2::for_test(domain, domain_generation),
            NonZeroU64::new(pfn + 1).unwrap(),
            iova,
            pfn,
            1,
            IommuPerm::R | IommuPerm::W | IommuPerm::DMA,
        )
    }

    fn request(sequence: u64) -> IommuCommandRequestV2 {
        IommuCommandRequestV2::new(
            NonZeroU64::new(9).unwrap(),
            NonZeroU64::new(sequence).unwrap(),
            IommuCommandOperationV2::Map,
            op(7, 3, PAGE_SIZE, 11),
        )
    }

    #[test]
    fn duplicate_reorder_wrong_incarnation_and_digest_invalidate_before_mutation() {
        let first = request(1);
        let mut lane = QueueLaneStateV2::Ready {
            backend_incarnation: first.identity.backend_incarnation,
            next_sequence: Some(NonZeroU64::MIN),
            last_request_digest: None,
        };
        assert_eq!(lane.admit(first), Ok(()));
        assert_eq!(
            lane.finish_admitted(first, Health::Healthy),
            Health::Healthy
        );
        let descriptor_writes = core::cell::Cell::new(0usize);
        if lane.admit(first).is_ok() {
            descriptor_writes.set(descriptor_writes.get() + 1);
        }
        assert_eq!(
            lane.admit(first),
            Err(IommuActivationInvalidationV2::CommandSequenceMismatch),
        );
        let skipped = request(3);
        assert_eq!(
            lane.admit(skipped),
            Err(IommuActivationInvalidationV2::CommandSequenceMismatch),
        );
        // A different incarnation must carry its own valid digest; mutating
        // only the identity would instead test digest tampering.
        let candidate = request(2);
        let wrong_incarnation = IommuCommandRequestV2::new(
            NonZeroU64::new(10).unwrap(),
            candidate.identity.sequence,
            candidate.operation,
            candidate.mapping,
        );
        assert_eq!(
            lane.admit(wrong_incarnation),
            Err(IommuActivationInvalidationV2::BackendIncarnationMismatch),
        );
        let mut wrong_digest = request(2);
        wrong_digest.identity.request_digest = Digest256::zero();
        assert_eq!(
            lane.admit(wrong_digest),
            Err(IommuActivationInvalidationV2::RequestDigestMismatch),
        );
        assert_eq!(descriptor_writes.get(), 0);
    }

    #[test]
    fn final_health_preserves_device_effect_on_missing_or_invalid_lane() {
        let first = request(1);
        for effect in [
            IommuCommandEffectV2::Committed,
            IommuCommandEffectV2::OutcomeUnknown(IommuError::TransportInvalidated),
            IommuCommandEffectV2::RejectedNoRequestedEffect(IommuError::Overlap),
        ] {
            let result = IommuCommandResultV2::classified(first.identity, effect, Health::Healthy);
            let missing = finish_backend_command_v2(None, first, result);
            assert_eq!(missing.effect, effect);
            assert_eq!(missing.identity, Some(first.identity));
            let reason = if matches!(effect, IommuCommandEffectV2::OutcomeUnknown(_)) {
                IommuActivationInvalidationV2::CommandOutcomeUnknown
            } else {
                IommuActivationInvalidationV2::TransportConfigurationInvalid
            };
            assert_eq!(missing.activation_health, Health::Invalidated(reason));
            let reason = IommuActivationInvalidationV2::CommandOutcomeUnknown;
            let mut lane = QueueLaneStateV2::Invalidated(reason);
            let invalid = finish_backend_command_v2(Some(&mut lane), first, result);
            assert_eq!(invalid.effect, effect);
            assert_eq!(invalid.identity, Some(first.identity));
            assert_eq!(invalid.activation_health, Health::Invalidated(reason));
        }
    }

    #[test]
    fn foreign_completion_identity_is_not_rewritten_or_published_as_healthy() {
        let first = request(1);
        let foreign = request(2);
        let mut lane = QueueLaneStateV2::Ready {
            backend_incarnation: first.identity.backend_incarnation,
            next_sequence: Some(NonZeroU64::MIN),
            last_request_digest: None,
        };
        let result = IommuCommandResultV2::classified(
            foreign.identity,
            IommuCommandEffectV2::Committed,
            Health::Healthy,
        );
        let result = finish_backend_command_v2(Some(&mut lane), first, result);
        assert_eq!(result.identity, Some(foreign.identity));
        assert_eq!(result.effect, IommuCommandEffectV2::Committed);
        assert_eq!(
            result.activation_health,
            Health::Invalidated(IommuActivationInvalidationV2::CommandSequenceMismatch)
        );
        assert!(lane.admit(foreign).is_err());
    }

    #[test]
    fn unknown_effect_cannot_finish_a_live_lane_as_healthy() {
        let first = request(1);
        let mut lane = QueueLaneStateV2::Ready {
            backend_incarnation: first.identity.backend_incarnation,
            next_sequence: Some(NonZeroU64::MIN),
            last_request_digest: None,
        };
        let result = IommuCommandResultV2::classified(
            first.identity,
            IommuCommandEffectV2::OutcomeUnknown(IommuError::BackendUnavailable),
            Health::Healthy,
        );
        let actual = finish_backend_command_v2(Some(&mut lane), first, result);
        assert_eq!(actual.identity, result.identity);
        assert_eq!(actual.effect, result.effect);
        assert_eq!(
            actual.activation_health,
            Health::Invalidated(IommuActivationInvalidationV2::CommandOutcomeUnknown)
        );
        assert!(lane.admit(request(2)).is_err());
    }

    #[test]
    fn command_slots_are_sequence_bound_nonreusable_and_exhaust_fail_closed() {
        assert_eq!(
            command_slot_identity_v2(NonZeroU64::new(1).unwrap(), 32),
            Ok((0, 0))
        );
        assert_eq!(
            command_slot_identity_v2(NonZeroU64::new(2).unwrap(), 32),
            Ok((1, 2))
        );
        assert_eq!(
            command_slot_identity_v2(NonZeroU64::new(32).unwrap(), 32),
            Ok((31, 62))
        );
        assert_eq!(
            command_slot_identity_v2(NonZeroU64::new(33).unwrap(), 32),
            Err(IommuActivationInvalidationV2::CommandSlotExhausted)
        );
    }

    #[test]
    fn negotiated_config_bounds_are_inclusive_and_overflow_safe() {
        let bounds = VirtioConfigBoundsV2 {
            input_range: Some((PAGE_SIZE, PAGE_SIZE * 2 - 1)),
            domain_range: Some((7, 7)),
        };
        assert_eq!(bounds.validate_mapping(&op(7, 1, PAGE_SIZE, 1)), Ok(()));
        assert_eq!(
            bounds.validate_mapping(&op(8, 1, PAGE_SIZE, 1)),
            Err(IommuError::DomainAuthorityMismatch)
        );
        assert_eq!(
            bounds.validate_mapping(&op(7, 1, PAGE_SIZE * 2, 1)),
            Err(IommuError::Misaligned)
        );
        let base_overflow = op(7, 1, u64::MAX - (PAGE_SIZE - 1), 1);
        let overflow = IommuMappingIdentityV2::new(
            base_overflow.domain(),
            base_overflow.mapping_generation(),
            base_overflow.iova(),
            base_overflow.pfn(),
            2,
            base_overflow.perm(),
        );
        assert_eq!(
            bounds.validate_mapping(&overflow),
            Err(IommuError::Misaligned)
        );
    }

    #[test]
    fn completion_requires_nonreusable_slot_and_spec_compliant_status_write() {
        let tail_len = core::mem::size_of::<VirtioIommuReqTail>() as u32;
        assert_eq!(
            classify_completed_request_v2(2, 2, 1, VIRTIO_IOMMU_S_OK, [0xff; 3]),
            ClassifiedCompletionV2::healthy(IommuCommandEffectV2::Committed)
        );
        assert_eq!(
            classify_completed_request_v2(2, 2, 1, VIRTIO_IOMMU_S_RANGE, [0x7a; 3]),
            ClassifiedCompletionV2::invalidated(
                IommuCommandEffectV2::RejectedNoRequestedEffect(IommuError::Overlap),
                IommuActivationInvalidationV2::DeviceConfigurationDiverged,
            )
        );
        for outcome in [
            classify_completed_request_v2(2, 2, 0, VIRTIO_IOMMU_S_OK, [0; 3]),
            classify_completed_request_v2(2, 2, tail_len + 1, VIRTIO_IOMMU_S_OK, [0; 3]),
            classify_completed_request_v2(2, 2, tail_len, VIRTIO_IOMMU_S_UNWRITTEN, [0; 3]),
            classify_completed_request_v2(2, 2, tail_len, 0xfe, [0; 3]),
        ] {
            assert_eq!(
                outcome.activation_health,
                crate::iommu::backend::IommuActivationHealthV2::Invalidated(
                    IommuActivationInvalidationV2::CommandOutcomeUnknown,
                )
            );
        }
        assert_eq!(
            classify_completed_request_v2(2, 0, tail_len, VIRTIO_IOMMU_S_OK, [0; 3]),
            ClassifiedCompletionV2::invalidated(
                IommuCommandEffectV2::OutcomeUnknown(IommuError::CommandSequenceMismatch),
                IommuActivationInvalidationV2::CompletionIdentityMismatch,
            ),
            "a delayed completion for an older head slot cannot satisfy the current command",
        );
    }
}
