//! Normal positive fault-window data. No diagnostic owner or activation authority.
use super::virtio_fault::FaultQueueState;
use abi::{iommu::IommuError, proof::Digest256};
use core::num::NonZeroU64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct ActivationFaultScopeV2 {
    pub incarnation: NonZeroU64,
    pub nonce: NonZeroU64,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_generation: NonZeroU64,
    pub guard_address: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) enum ActivationFaultPhaseV2 {
    Pending,
    Armed,
    Sealed,
    Cancelled,
    Invalidated,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct ActivationFaultSnapshotV2 {
    pub scope: ActivationFaultScopeV2,
    pub phase: ActivationFaultPhaseV2,
    pub first_used: u16,
    pub last_used: u16,
    pub record_count: u16,
    pub guard_before: Digest256,
    pub guard_after: Option<Digest256>,
}
pub(in crate::iommu) struct ActivationFaultWindowV2 {
    snapshot: ActivationFaultSnapshotV2,
}
/// Moved once from a healthy final actual queue/guard read after known stop.
/// These bytes remain data until the complete separate activation transaction.
pub(in crate::iommu) struct SealedActivationNoFaultV2 {
    snapshot: ActivationFaultSnapshotV2,
}
impl SealedActivationNoFaultV2 {
    pub(in crate::iommu) fn snapshot(&self) -> ActivationFaultSnapshotV2 {
        self.snapshot
    }
}
impl ActivationFaultWindowV2 {
    pub(in crate::iommu) fn capture(
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
        guard: Digest256,
    ) -> Result<Self, IommuError> {
        let (incarnation, invalidated) = q.raw_health_frontier();
        if scope.incarnation != incarnation
            || scope.endpoint_resource >> 28 != u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
            || scope.guard_address == 0
            || scope.guard_address % 4096 != 0
            || invalidated
            || q.rejected.is_some()
            || !q.records.is_empty()
            || q.last_used != 0
        {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(Self {
            snapshot: ActivationFaultSnapshotV2 {
                scope,
                phase: ActivationFaultPhaseV2::Pending,
                first_used: q.last_used,
                last_used: q.last_used,
                record_count: 0,
                guard_before: guard,
                guard_after: None,
            },
        })
    }
    pub(in crate::iommu) fn snapshot(&self) -> ActivationFaultSnapshotV2 {
        self.snapshot
    }
    fn correlate(
        &mut self,
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
    ) -> Result<(), IommuError> {
        self.snapshot.last_used = q.last_used;
        self.snapshot.record_count = q.records.len() as u16;
        let (incarnation, invalidated) = q.raw_health_frontier();
        if self.snapshot.scope != scope
            || incarnation != scope.incarnation
            || invalidated
            || q.rejected.is_some()
            || !q.records.is_empty()
            || q.last_used != self.snapshot.first_used
            || matches!(
                self.snapshot.phase,
                ActivationFaultPhaseV2::Invalidated
                    | ActivationFaultPhaseV2::Sealed
                    | ActivationFaultPhaseV2::Cancelled
            )
        {
            self.snapshot.phase = ActivationFaultPhaseV2::Invalidated;
            return Err(IommuError::TransportInvalidated);
        }
        Ok(())
    }
    pub(in crate::iommu) fn arm(
        &mut self,
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
    ) -> Result<(), IommuError> {
        if self.snapshot.phase != ActivationFaultPhaseV2::Pending {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        self.correlate(scope, q)?;
        self.snapshot.phase = ActivationFaultPhaseV2::Armed;
        Ok(())
    }
    pub(in crate::iommu) fn observe(
        &mut self,
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
    ) -> Result<ActivationFaultSnapshotV2, IommuError> {
        self.correlate(scope, q)?;
        Ok(self.snapshot)
    }
    pub(in crate::iommu) fn invalidate(&mut self) {
        self.snapshot.phase = ActivationFaultPhaseV2::Invalidated;
    }
    pub(in crate::iommu) fn seal(
        &mut self,
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
        after: Digest256,
    ) -> Result<SealedActivationNoFaultV2, IommuError> {
        if self.snapshot.phase != ActivationFaultPhaseV2::Armed {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        self.correlate(scope, q)?;
        self.snapshot.guard_after = Some(after);
        if after != self.snapshot.guard_before {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        self.snapshot.phase = ActivationFaultPhaseV2::Sealed;
        Ok(SealedActivationNoFaultV2 {
            snapshot: self.snapshot,
        })
    }
    pub(in crate::iommu) fn cancel_unarmed(
        &mut self,
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
    ) -> Result<(), IommuError> {
        if self.snapshot.phase != ActivationFaultPhaseV2::Pending {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        self.correlate(scope, q)?;
        self.snapshot.phase = ActivationFaultPhaseV2::Cancelled;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope() -> ActivationFaultScopeV2 {
        ActivationFaultScopeV2 {
            incarnation: NonZeroU64::new(7).unwrap(),
            nonce: NonZeroU64::new(17).unwrap(),
            endpoint: 24,
            endpoint_resource: 0xf0000100,
            endpoint_generation: NonZeroU64::new(10).unwrap(),
            guard_address: 0x100000,
        }
    }
    fn digest(n: u8) -> Digest256 {
        Digest256::from_bytes([n; 32])
    }
    #[test]
    fn normal_pending_arm_seal_is_one_use_and_preserves_exact_scope_guard_and_cursor() {
        let s = scope();
        let q = FaultQueueState::new(s.incarnation);
        let mut w = ActivationFaultWindowV2::capture(s, &q, digest(1)).unwrap();
        assert_eq!(w.snapshot().phase, ActivationFaultPhaseV2::Pending);
        w.arm(s, &q).unwrap();
        assert_eq!(
            w.observe(s, &q).unwrap().phase,
            ActivationFaultPhaseV2::Armed
        );
        let sealed = w.seal(s, &q, digest(1)).unwrap();
        let a = sealed.snapshot();
        assert_eq!(a.phase, ActivationFaultPhaseV2::Sealed);
        assert_eq!(a.scope, s);
        assert_eq!(a.first_used, 0);
        assert_eq!(a.last_used, 0);
        assert_eq!(a.guard_after, Some(digest(1)));
        assert!(w.arm(s, &q).is_err());
        assert!(w.seal(s, &q, digest(1)).is_err());
    }
    #[test]
    fn old_fault_rejection_or_nonzero_cursor_cannot_construct_a_clean_window() {
        let s = scope();
        let mut q = FaultQueueState::new(s.incarnation);
        q.last_used = 1;
        assert!(ActivationFaultWindowV2::capture(s, &q, digest(1)).is_err());
        let mut q = FaultQueueState::new(s.incarnation);
        q.reject(1, 99, 24, None);
        assert!(ActivationFaultWindowV2::capture(s, &q, digest(1)).is_err());
        let mut q = FaultQueueState::new(s.incarnation);
        let mut raw = [0; 24];
        raw[0] = 2;
        raw[8..12].copy_from_slice(&24u32.to_le_bytes());
        q.consume(1, 0, 24, raw).unwrap();
        assert!(ActivationFaultWindowV2::capture(s, &q, digest(1)).is_err());
        assert_eq!(q.records.len(), 1);
    }
    #[test]
    fn any_actual_fault_cursor_guard_or_scope_drift_stays_invalid_without_clearing_records() {
        let s = scope();
        for case in 0..5 {
            let mut q = FaultQueueState::new(s.incarnation);
            let mut w = ActivationFaultWindowV2::capture(s, &q, digest(1)).unwrap();
            w.arm(s, &q).unwrap();
            let mut selected = s;
            let mut after = digest(1);
            match case {
                0 => {
                    let mut raw = [0; 24];
                    raw[0] = 2;
                    q.consume(1, 0, 24, raw).unwrap();
                }
                1 => q.last_used = 1,
                2 => after = digest(2),
                3 => selected.nonce = NonZeroU64::new(18).unwrap(),
                _ => q.invalidate_after_observed_batch(),
            }
            assert!(w.seal(selected, &q, after).is_err());
            assert_eq!(w.snapshot().phase, ActivationFaultPhaseV2::Invalidated);
            assert!(w.observe(s, &q).is_err());
            if case == 0 {
                assert_eq!(q.records.len(), 1);
            }
        }
    }
    #[test]
    fn unarmed_cancel_is_distinct_from_a_positive_seal_and_cannot_follow_arm() {
        let s = scope();
        let q = FaultQueueState::new(s.incarnation);
        let mut w = ActivationFaultWindowV2::capture(s, &q, digest(1)).unwrap();
        w.cancel_unarmed(s, &q).unwrap();
        assert_eq!(w.snapshot().phase, ActivationFaultPhaseV2::Cancelled);
        assert!(w.seal(s, &q, digest(1)).is_err());
        let mut w = ActivationFaultWindowV2::capture(s, &q, digest(1)).unwrap();
        w.arm(s, &q).unwrap();
        assert!(w.cancel_unarmed(s, &q).is_err());
    }
}
