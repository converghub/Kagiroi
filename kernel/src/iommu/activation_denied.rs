//! Independent normal denied-DMA observation. No diagnostic owner or activation constructor.
use super::{
    activation_fault::ActivationFaultScopeV2,
    virtio_fault::{FAULT_SLOTS, FaultObservation, FaultQueueState},
};
use abi::{iommu::IommuError, proof::Digest256};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) enum Phase {
    Pending,
    Armed,
    Sealed,
    Cancelled,
    Invalidated,
}
pub(in crate::iommu) struct DeniedWindow {
    scope: ActivationFaultScopeV2,
    phase: Phase,
    before: Digest256,
    after: Option<Digest256>,
    records: heapless::Vec<FaultObservation, { FAULT_SLOTS as usize }>,
    last_used: u16,
    queue_invalidated: bool,
    rejected_used: Option<u16>,
}
pub(in crate::iommu) struct SealedDenied {
    window: DeniedWindow,
}
impl SealedDenied {
    pub(in crate::iommu) fn scope(&self) -> ActivationFaultScopeV2 {
        self.window.scope
    }
    pub(in crate::iommu) fn audit(
        &self,
        device: abi::iommu_activation::DeviceObservation,
    ) -> abi::iommu_activation::DeniedAudit {
        self.window.audit(device)
    }
}
impl DeniedWindow {
    pub(in crate::iommu) fn capture(
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
        before: Digest256,
    ) -> Result<Self, IommuError> {
        let (incarnation, invalidated) = q.raw_health_frontier();
        if incarnation != scope.incarnation
            || invalidated
            || q.rejected.is_some()
            || q.last_used != 0
            || !q.records.is_empty()
            || scope.guard_address == 0
            || scope.guard_address % 4096 != 0
            || scope.endpoint_resource >> 28 != u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
            || before.is_zero()
        {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(Self {
            scope,
            phase: Phase::Pending,
            before,
            after: None,
            records: heapless::Vec::new(),
            last_used: 0,
            queue_invalidated: false,
            rejected_used: None,
        })
    }
    pub(in crate::iommu) fn invalidate(&mut self) {
        self.phase = Phase::Invalidated;
    }
    pub(in crate::iommu) fn arm(
        &mut self,
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
    ) -> Result<(), IommuError> {
        if self.phase != Phase::Pending
            || scope != self.scope
            || q.last_used != 0
            || !q.records.is_empty()
        {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        self.observe_queue(q)?;
        self.phase = Phase::Armed;
        Ok(())
    }
    pub(in crate::iommu) fn observe_queue(
        &mut self,
        q: &FaultQueueState,
    ) -> Result<(), IommuError> {
        let (incarnation, invalidated) = q.raw_health_frontier();
        let prefix = q.records.get(..self.records.len()) == Some(self.records.as_slice());
        let old_count = self.records.len();
        self.records = q.records.clone();
        self.last_used = q.last_used;
        self.queue_invalidated = invalidated;
        self.rejected_used = q.rejected.map(|record| record.0);
        if incarnation != self.scope.incarnation
            || invalidated
            || q.rejected.is_some()
            || !matches!(self.phase, Phase::Pending | Phase::Armed)
            || usize::from(q.last_used) != q.records.len()
            || q.records.len() < old_count
            || !prefix
            || (self.phase == Phase::Pending && !q.records.is_empty())
        {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        let Some(end) = self.scope.guard_address.checked_add(4096) else {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        };
        for record in &q.records {
            if record.incarnation != self.scope.incarnation
                || record.fault.reason != 2
                || record.fault.endpoint != self.scope.endpoint
                || record
                    .fault
                    .address
                    .is_none_or(|address| address < self.scope.guard_address || address >= end)
                || record.head >= FAULT_SLOTS
                || record.ordinal == 0
            {
                self.invalidate();
                return Err(IommuError::TransportInvalidated);
            }
        }
        self.records = q.records.clone();
        Ok(())
    }
    pub(in crate::iommu) fn observe(
        &mut self,
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
    ) -> Result<(), IommuError> {
        if scope != self.scope {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        self.observe_queue(q)
    }
    pub(in crate::iommu) fn guard_matches(&self, digest: Digest256) -> bool {
        self.before == digest
    }
    pub(in crate::iommu) fn seal(
        mut self,
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
        after: Digest256,
    ) -> Result<SealedDenied, Self> {
        self.after = Some(after);
        if self.phase != Phase::Armed
            || self.observe(scope, q).is_err()
            || self.records.is_empty()
            || self.before != after
        {
            self.invalidate();
            return Err(self);
        }
        self.phase = Phase::Sealed;
        Ok(SealedDenied { window: self })
    }
    pub(in crate::iommu) fn cancel_unarmed(
        &mut self,
        scope: ActivationFaultScopeV2,
        q: &FaultQueueState,
    ) -> Result<(), IommuError> {
        if self.phase != Phase::Pending || self.observe(scope, q).is_err() {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        self.phase = Phase::Cancelled;
        Ok(())
    }
    pub(in crate::iommu) fn audit(
        &self,
        device: abi::iommu_activation::DeviceObservation,
    ) -> abi::iommu_activation::DeniedAudit {
        let mut out = abi::iommu_activation::DeniedAudit {
            phase: match self.phase {
                Phase::Pending => 1,
                Phase::Armed => 2,
                Phase::Sealed => 4,
                Phase::Cancelled => 3,
                Phase::Invalidated => 5,
            },
            nonce: self.scope.nonce.get(),
            backend: self.scope.incarnation.get(),
            endpoint: self.scope.endpoint,
            endpoint_resource: self.scope.endpoint_resource,
            endpoint_generation: self.scope.endpoint_generation.get(),
            guard_iova: self.scope.guard_address,
            guard_resource: device.guard_resource,
            target_pid: device.target_pid,
            target_incarnation: device.target_address_incarnation,
            mapping_generation: device.mapping_generation,
            last_used: self.last_used,
            count: self.records.len() as u16,
            queue_invalidated: self.queue_invalidated,
            rejected_used: self.rejected_used,
            guard_before: *self.before.as_bytes(),
            guard_after: self.after.map(|digest| *digest.as_bytes()),
            ..abi::iommu_activation::DeniedAudit::default()
        };
        for (i, record) in self.records.iter().enumerate() {
            out.records[i] = abi::iommu_probe::FaultAuditRecordV1 {
                backend: record.incarnation.get(),
                ordinal: record.ordinal,
                head: record.head,
                reserved: 0,
                raw: record.raw,
                digest: *record.digest.as_bytes(),
            };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::num::NonZeroU64;
    fn scope() -> ActivationFaultScopeV2 {
        ActivationFaultScopeV2 {
            incarnation: NonZeroU64::new(7).unwrap(),
            nonce: NonZeroU64::new(17).unwrap(),
            endpoint: 32,
            endpoint_resource: 0xf0000101,
            endpoint_generation: NonZeroU64::new(11).unwrap(),
            guard_address: 0x100000,
        }
    }
    fn device() -> abi::iommu_activation::DeviceObservation {
        abi::iommu_activation::DeviceObservation {
            phase: abi::iommu_activation::DEVICE_STOPPED,
            nonce: 17,
            endpoint: 32,
            endpoint_resource: 0xf0000101,
            endpoint_generation: 11,
            mapping_generation: 30,
            guard_resource: 0x100,
            target_pid: 5,
            target_address_incarnation: 8,
            frame_count: 5,
            backend_incarnation: 7,
        }
    }
    fn digest(n: u8) -> Digest256 {
        Digest256::from_bytes([n; 32])
    }
    fn raw(endpoint: u32, address: u64) -> [u8; 24] {
        let mut b = [0; 24];
        b[0] = 2;
        b[4..8].copy_from_slice(&0x101u32.to_le_bytes());
        b[8..12].copy_from_slice(&endpoint.to_le_bytes());
        b[16..24].copy_from_slice(&address.to_le_bytes());
        b
    }
    #[test]
    fn coalesced_two_and_capacity_bound_records_seal_only_after_unchanged_guard() {
        for count in [2, 32] {
            let s = scope();
            let mut queue = FaultQueueState::new(s.incarnation);
            let mut window = DeniedWindow::capture(s, &queue, digest(1)).unwrap();
            assert!(window.guard_matches(digest(1)));
            window.arm(s, &queue).unwrap();
            for index in 0..count {
                queue
                    .consume(index + 1, u32::from(index), 24, raw(32, s.guard_address))
                    .unwrap();
            }
            window.observe(s, &queue).unwrap();
            let sealed = window.seal(s, &queue, digest(1)).ok().unwrap();
            assert_eq!(sealed.scope(), s);
            let audit = sealed.audit(device());
            assert_eq!(audit.count, count);
            assert_eq!(audit.last_used, count);
            assert_eq!(audit.guard_after, Some(audit.guard_before));
            assert!(audit.valid());
            assert_eq!(
                abi::iommu_activation::DeniedAudit::decode(&audit.encode()),
                Some(audit)
            );
            assert_eq!(queue.records.len(), usize::from(count));
        }
    }
    #[test]
    fn zero_old_foreign_faults_and_guard_change_remain_incomplete_or_invalid_without_clear() {
        let s = scope();
        let mut queue = FaultQueueState::new(s.incarnation);
        let mut empty = DeniedWindow::capture(s, &queue, digest(1)).unwrap();
        empty.arm(s, &queue).unwrap();
        assert!(empty.seal(s, &queue, digest(1)).is_err());
        queue.consume(1, 0, 24, raw(32, s.guard_address)).unwrap();
        assert!(DeniedWindow::capture(s, &queue, digest(1)).is_err());
        assert_eq!(queue.records.len(), 1);
        for case in 0..5 {
            let mut queue = FaultQueueState::new(s.incarnation);
            let mut window = DeniedWindow::capture(s, &queue, digest(1)).unwrap();
            window.arm(s, &queue).unwrap();
            let mut bytes = raw(
                if case == 0 { 24 } else { 32 },
                if case == 1 {
                    s.guard_address + 4096
                } else {
                    s.guard_address
                },
            );
            if case == 2 {
                bytes[0] = 1;
            }
            if case == 3 {
                bytes[4..8].fill(0);
            }
            queue.consume(1, 0, 24, bytes).unwrap();
            if case < 4 {
                assert!(window.observe(s, &queue).is_err());
                assert_eq!(window.audit(device()).count, 1);
            } else {
                assert!(window.seal(s, &queue, digest(2)).is_err());
            }
            assert_eq!(queue.records.len(), 1);
        }
    }
    #[test]
    fn pending_cancellation_wrong_scope_and_queue_loss_never_restart_a_window() {
        let s = scope();
        let mut queue = FaultQueueState::new(s.incarnation);
        let mut window = DeniedWindow::capture(s, &queue, digest(1)).unwrap();
        window.cancel_unarmed(s, &queue).unwrap();
        assert!(window.arm(s, &queue).is_err());
        let mut window = DeniedWindow::capture(s, &queue, digest(1)).unwrap();
        window.arm(s, &queue).unwrap();
        let mut changed = s;
        changed.nonce = NonZeroU64::new(18).unwrap();
        assert!(window.observe(changed, &queue).is_err());
        let mut window = DeniedWindow::capture(s, &queue, digest(1)).unwrap();
        window.arm(s, &queue).unwrap();
        queue.reject(33, 99, 24, None);
        assert!(window.observe(s, &queue).is_err());
        let audit = window.audit(device());
        assert!(audit.queue_invalidated);
        assert_eq!(audit.rejected_used, Some(33));
        assert_eq!(audit.phase, 5);
        assert!(abi::iommu_activation::DeniedAudit::decode(&audit.encode()).is_some());
    }
}
