//! Device-written fault buffers. These observations confer no activation authority.
use abi::iommu::IommuError;
use abi::proof::Digest256;
use core::num::NonZeroU64;
use sha2::{Digest, Sha256};

pub(in crate::iommu) const FAULT_BYTES: usize = 24;
pub(in crate::iommu) const FAULT_SLOTS: u16 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct FaultLayout {
    pub desc: usize,
    pub avail: usize,
    pub used: usize,
    pub payload: usize,
    pub total: usize,
}
pub(in crate::iommu) fn layout_after(request_end: usize, limit: usize) -> Option<FaultLayout> {
    let desc = request_end.checked_add(4095)? & !4095;
    let avail = desc.checked_add(usize::from(FAULT_SLOTS) * 16)?;
    let used = avail.checked_add(6 + usize::from(FAULT_SLOTS) * 2 + 3)? & !3;
    let payload = used.checked_add(6 + usize::from(FAULT_SLOTS) * 8 + 7)? & !7;
    let total = payload.checked_add(usize::from(FAULT_SLOTS) * FAULT_BYTES)?;
    (total <= limit).then_some(FaultLayout {
        desc,
        avail,
        used,
        payload,
        total,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct Fault {
    pub reason: u8,
    pub flags: u32,
    pub endpoint: u32,
    pub address: Option<u64>,
}
impl Fault {
    fn decode(bytes: [u8; FAULT_BYTES]) -> Result<Self, IommuError> {
        if bytes[0] > 2 {
            return Err(IommuError::TransportInvalidated);
        }
        let flags = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        // Virtio receivers ignore reserved fields. Preserve actual flags/digest;
        // lack of address validity must never invent a fault address.
        let address =
            (flags & (1 << 8) != 0).then(|| u64::from_le_bytes(bytes[16..24].try_into().unwrap()));
        Ok(Self {
            reason: bytes[0],
            flags,
            endpoint: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            address,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct FaultObservation {
    pub incarnation: NonZeroU64,
    pub ordinal: u16,
    pub head: u16,
    pub digest: Digest256,
    pub fault: Fault,
    pub raw: [u8; FAULT_BYTES],
}

/// Observation correlation only. The resource layer must authenticate the
/// Root/binding/mappings/guard and install the physical fence before using it.
/// Numeric fields do not authorize BME or activate ordinary DMA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct DiagnosticFaultExpectationV2 {
    pub incarnation: NonZeroU64,
    pub ordinal: u16,
    pub count: u16,
    pub endpoint: u32,
    pub address: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiagnosticFaultPhaseV2 {
    Armed,
    Observed,
    Sealed,
    Invalidated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct DiagnosticFaultSnapshotV2 {
    pub expected: DiagnosticFaultExpectationV2,
    pub state: u32,
    pub prefix_count: u32,
    pub last: Option<FaultObservation>,
}

/// Moved once through the actual hardware and Frame retirement suffix. Its
/// immutable bytes are never reconstructed from a subsequently polled queue.
pub(in crate::iommu) struct SealedDiagnosticFaultAuditV2 {
    expected: DiagnosticFaultExpectationV2,
    audit: abi::iommu_probe::FaultAuditV2,
    snapshot: DiagnosticFaultSnapshotV2,
}
impl SealedDiagnosticFaultAuditV2 {
    pub(in crate::iommu) fn expected(&self) -> DiagnosticFaultExpectationV2 {
        self.expected
    }
    pub(in crate::iommu) fn audit(&self) -> abi::iommu_probe::FaultAuditV2 {
        self.audit
    }
    pub(in crate::iommu) fn snapshot(&self) -> DiagnosticFaultSnapshotV2 {
        self.snapshot
    }
}

pub(in crate::iommu) struct DiagnosticFaultWindowV2 {
    expected: DiagnosticFaultExpectationV2,
    phase: DiagnosticFaultPhaseV2,
    prefix: heapless::Vec<FaultObservation, { FAULT_SLOTS as usize }>,
    rejected: Option<FaultObservation>,
}
impl DiagnosticFaultWindowV2 {
    pub(in crate::iommu) fn prefix_complete(&self) -> bool {
        matches!(
            self.phase,
            DiagnosticFaultPhaseV2::Armed | DiagnosticFaultPhaseV2::Observed
        ) && self.rejected.is_none()
            && self.prefix.len() == usize::from(self.expected.count)
    }
    pub(in crate::iommu) fn audit_retained(
        &self,
        queue: &FaultQueueState,
    ) -> abi::iommu_probe::FaultAuditV2 {
        use abi::iommu_probe as wire;
        let state = self.snapshot().state;
        let mut out = wire::FaultAuditV2 {
            version: wire::VERSION,
            size: core::mem::size_of::<wire::FaultAuditV2>() as u16,
            flags: wire::DIAGNOSTIC_FLAGS,
            backend: self.expected.incarnation.get(),
            endpoint: self.expected.endpoint,
            window_state: state,
            first_ordinal: u32::from(self.expected.ordinal),
            expected_count: u32::from(self.expected.count),
            prefix_count: self.prefix.len() as u32,
            observed_present: u32::from(!self.prefix.is_empty()),
            rejected_present: u32::from(self.rejected.is_some()),
            observed_ordinal: self.prefix.last().map_or(0, |v| u32::from(v.ordinal)),
            rejected_ordinal: self.rejected.map_or(0, |v| u32::from(v.ordinal)),
            queue_invalidated: u32::from(queue.invalidated),
            last_used: queue.last_used,
            count: queue.records.len() as u16,
            capacity: FAULT_SLOTS,
            ..wire::FaultAuditV2::default()
        };
        if let Some((used, head, len, digest)) = queue.rejected {
            out.queue_rejected_present = 1;
            out.queue_rejected_used = u32::from(used);
            out.queue_rejected_head = head;
            out.queue_rejected_len = len;
            out.queue_rejected_digest_present = u32::from(digest.is_some());
            out.queue_rejected_digest = digest.map_or([0; 32], |d| *d.as_bytes());
        }
        for (i, r) in queue.records.iter().enumerate() {
            out.records[i] = wire::FaultAuditRecordV1 {
                backend: r.incarnation.get(),
                ordinal: r.ordinal,
                head: r.head,
                reserved: 0,
                raw: r.raw,
                digest: *r.digest.as_bytes(),
            };
        }
        out
    }
    pub(in crate::iommu) fn snapshot(&self) -> DiagnosticFaultSnapshotV2 {
        let state = match self.phase {
            DiagnosticFaultPhaseV2::Armed if self.prefix.is_empty() => {
                abi::iommu_probe::WINDOW_EMPTY
            }
            DiagnosticFaultPhaseV2::Armed => abi::iommu_probe::WINDOW_PARTIAL,
            DiagnosticFaultPhaseV2::Observed => abi::iommu_probe::WINDOW_PREFIX_COMPLETE,
            DiagnosticFaultPhaseV2::Sealed => abi::iommu_probe::WINDOW_CLOSED_SEALED,
            DiagnosticFaultPhaseV2::Invalidated => abi::iommu_probe::WINDOW_INVALIDATED,
        };
        DiagnosticFaultSnapshotV2 {
            expected: self.expected,
            state,
            prefix_count: self.prefix.len() as u32,
            last: self.prefix.last().copied().or(self.rejected),
        }
    }
    pub(in crate::iommu) fn pending_matches(&self, expected: DiagnosticFaultExpectationV2) -> bool {
        self.phase == DiagnosticFaultPhaseV2::Armed
            && self.expected == expected
            && self.prefix.is_empty()
            && self.rejected.is_none()
    }
    pub(in crate::iommu) fn new(
        expected: DiagnosticFaultExpectationV2,
    ) -> Result<Self, IommuError> {
        if expected.ordinal == 0
            || expected
                .ordinal
                .checked_add(expected.count)
                .is_none_or(|end| end > FAULT_SLOTS)
        {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(Self {
            expected,
            phase: DiagnosticFaultPhaseV2::Armed,
            prefix: heapless::Vec::new(),
            rejected: None,
        })
    }
    pub(in crate::iommu) fn observe(
        &mut self,
        observation: FaultObservation,
    ) -> Result<(), IommuError> {
        let exact = self.phase == DiagnosticFaultPhaseV2::Armed
            && observation.head < FAULT_SLOTS
            && Fault::decode(observation.raw) == Ok(observation.fault)
            && observation.digest == Digest256::from_bytes(Sha256::digest(observation.raw).into())
            && observation.incarnation == self.expected.incarnation
            && self.prefix.len() < usize::from(self.expected.count)
            && observation.ordinal == self.expected.ordinal + self.prefix.len() as u16
            && self.prefix.iter().all(|v| v.head != observation.head)
            && observation.fault.endpoint == self.expected.endpoint
            && observation.fault.address == Some(self.expected.address)
            && observation.raw[1..4]==[0;3]
            // An attached domain with a missing mapping is reason 2. READ/WRITE flags may be absent;
            // preserve the device's flags/raw bytes, never infer reported access.
            && observation.fault.reason == 2;
        if !exact {
            if self.rejected.is_none() {
                self.rejected = Some(observation);
            }
            self.phase = DiagnosticFaultPhaseV2::Invalidated;
            return Err(IommuError::TransportInvalidated);
        }
        if self.prefix.push(observation).is_err() {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        if self.prefix.len() == usize::from(self.expected.count) {
            self.phase = DiagnosticFaultPhaseV2::Observed;
        }
        Ok(())
    }
    pub(in crate::iommu) fn invalidate(&mut self) {
        self.phase = DiagnosticFaultPhaseV2::Invalidated;
    }
    /// The resource owner calls this only after the authenticated endpoint stop
    /// and all UNMAPs, while the IOMMU queue and Frame fence remain alive.
    pub(in crate::iommu) fn seal(
        &mut self,
        queue: &FaultQueueState,
    ) -> Result<SealedDiagnosticFaultAuditV2, IommuError> {
        let first = usize::from(self.expected.ordinal - 1);
        let complete = self.prefix_complete()
            && !queue.invalidated
            && queue.rejected.is_none()
            && queue.incarnation == self.expected.incarnation
            && usize::from(queue.last_used) == queue.records.len()
            && queue.records.len() == first + self.prefix.len()
            && queue.records.get(first..) == Some(self.prefix.as_slice());
        if !complete {
            self.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        self.phase = DiagnosticFaultPhaseV2::Sealed;
        Ok(SealedDiagnosticFaultAuditV2 {
            expected: self.expected,
            audit: self.audit_retained(queue),
            snapshot: self.snapshot(),
        })
    }

    #[cfg(test)]
    pub(in crate::iommu) fn observation(&self) -> Result<&FaultObservation, IommuError> {
        if self.phase != DiagnosticFaultPhaseV2::Observed {
            return Err(IommuError::TransportInvalidated);
        }
        self.prefix.last().ok_or(IommuError::TransportInvalidated)
    }
}
pub(in crate::iommu) struct FaultQueueState {
    incarnation: NonZeroU64,
    consumed: [bool; FAULT_SLOTS as usize],
    pub last_used: u16,
    pub records: heapless::Vec<FaultObservation, { FAULT_SLOTS as usize }>,
    invalidated: bool,
    pub rejected: Option<(u16, u32, u32, Option<Digest256>)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) enum DiagnosticFaultRejectionV1 {
    QueueInvalid,
    UnexpectedFault,
}
impl FaultQueueState {
    pub(in crate::iommu) fn raw_health_frontier(&self) -> (NonZeroU64, bool) {
        (self.incarnation, self.invalidated)
    }
    pub fn new(incarnation: NonZeroU64) -> Self {
        Self {
            incarnation,
            consumed: [false; FAULT_SLOTS as usize],
            last_used: 0,
            records: heapless::Vec::new(),
            invalidated: false,
            rejected: None,
        }
    }
    /// Bind observation correlation to this actual event queue frontier. This
    /// creates no device/fence authority; the production installer requires its
    /// independent real resource owner borrow.
    pub(in crate::iommu) fn next_diagnostic_expectation(
        &self,
        backend: NonZeroU64,
        endpoint: u32,
        address: u64,
        count: u16,
    ) -> Result<DiagnosticFaultExpectationV2, IommuError> {
        let ordinal = self
            .last_used
            .checked_add(1)
            .filter(|o| *o <= FAULT_SLOTS)
            .ok_or(IommuError::TransportInvalidated)?;
        if self.invalidated
            || self.rejected.is_some()
            || self.incarnation != backend
            || self.records.len() != usize::from(self.last_used)
            || address % 4096 != 0
            || ordinal
                .checked_add(count)
                .is_none_or(|end| end > FAULT_SLOTS)
        {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(DiagnosticFaultExpectationV2 {
            incarnation: self.incarnation,
            ordinal,
            count,
            endpoint,
            address,
        })
    }
    /// Preserve the normal fault queue validation first. Only an installed
    /// exact diagnostic window changes the disposition of a valid raw event.
    pub(in crate::iommu) fn consume_for_diagnostic_window(
        &mut self,
        mut window: Option<&mut DiagnosticFaultWindowV2>,
        used_index: u16,
        head: u32,
        len: u32,
        bytes: [u8; FAULT_BYTES],
    ) -> Result<(), DiagnosticFaultRejectionV1> {
        if self.consume(used_index, head, len, bytes).is_err() {
            if let Some(window) = window.as_deref_mut() {
                window.invalidate();
            }
            return Err(DiagnosticFaultRejectionV1::QueueInvalid);
        }
        let observation = *self
            .records
            .last()
            .ok_or(DiagnosticFaultRejectionV1::QueueInvalid)?;
        let result = window
            .ok_or(IommuError::TransportInvalidated)
            .and_then(|window| window.observe(observation));
        if result.is_err() {
            // Preserve all actual entries of this bounded batch before the
            // transport invalidates it. Unexpected data differs from bad DMA.
            if self.rejected.is_none() {
                self.rejected = Some((used_index, head, len, Some(observation.digest)));
            }
        }
        result.map_err(|_| DiagnosticFaultRejectionV1::UnexpectedFault)
    }
    pub(in crate::iommu) fn invalidate_after_observed_batch(&mut self) {
        self.invalidated = true;
    }
    pub fn consume(
        &mut self,
        used_index: u16,
        head: u32,
        len: u32,
        bytes: [u8; FAULT_BYTES],
    ) -> Result<(), IommuError> {
        let result = self.consume_exact(used_index, head, len, bytes);
        if result.is_err() {
            self.reject(
                used_index,
                head,
                len,
                Some(Digest256::from_bytes(Sha256::digest(bytes).into())),
            );
        }
        result
    }
    pub fn reject(&mut self, used_index: u16, head: u32, len: u32, digest: Option<Digest256>) {
        if self.rejected.is_none() {
            self.rejected = Some((used_index, head, len, digest));
        }
        self.invalidated = true;
    }
    fn consume_exact(
        &mut self,
        used_index: u16,
        head: u32,
        len: u32,
        bytes: [u8; FAULT_BYTES],
    ) -> Result<(), IommuError> {
        if self.invalidated
            || used_index
                != self
                    .last_used
                    .checked_add(1)
                    .ok_or(IommuError::TransportInvalidated)?
            || head >= u32::from(FAULT_SLOTS)
            || len != FAULT_BYTES as u32
            || self.consumed[head as usize]
            || self.records.is_full()
        {
            return Err(IommuError::TransportInvalidated);
        }
        let fault = Fault::decode(bytes)?;
        let digest = Digest256::from_bytes(Sha256::digest(bytes).into());
        self.records
            .push(FaultObservation {
                incarnation: self.incarnation,
                ordinal: used_index,
                head: head as u16,
                digest,
                fault,
                raw: bytes,
            })
            .map_err(|_| IommuError::TransportInvalidated)?;
        self.consumed[head as usize] = true;
        self.last_used = used_index;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn payload() -> [u8; FAULT_BYTES] {
        let mut b = [0xa5; FAULT_BYTES];
        b[0] = 2;
        b[4..8].copy_from_slice(&0x101u32.to_le_bytes());
        b[8..12].copy_from_slice(&24u32.to_le_bytes());
        b[16..24].copy_from_slice(&0x12345000u64.to_le_bytes());
        b
    }
    #[test]
    fn layout_is_bounded_and_disjoint_from_request_ring() {
        for end in [1, 4096, 8191, 84 * 1024] {
            let l = layout_after(end, 128 * 1024).unwrap();
            assert!(l.desc >= end);
            assert_eq!(l.desc % 4096, 0);
            assert_eq!(l.used % 4, 0);
            assert_eq!(l.payload % 8, 0);
            assert!(l.total <= 128 * 1024);
        }
        assert!(layout_after(128 * 1024, 128 * 1024).is_none());
        assert!(layout_after(usize::MAX, usize::MAX).is_none());
    }
    #[test]
    fn malformed_gap_duplicate_and_unwritten_faults_close_forever() {
        for (index, head, len, b) in [
            (2, 0, 24, payload()),
            (1, 32, 24, payload()),
            (1, 0, 23, payload()),
            (1, 0, 25, payload()),
            (1, 0, 24, [255; 24]),
        ] {
            let mut q = FaultQueueState::new(NonZeroU64::MIN);
            assert!(q.consume(index, head, len, b).is_err());
            assert!(q.consume(1, 0, 24, payload()).is_err());
            assert!(q.records.is_empty());
        }
        let mut q = FaultQueueState::new(NonZeroU64::MIN);
        q.consume(1, 3, 24, payload()).unwrap();
        assert!(q.consume(2, 3, 24, payload()).is_err());
        assert_eq!(q.records.len(), 1);
    }
    fn observed_mapping_fault() -> FaultObservation {
        let mut bytes = payload();
        bytes[0] = 2;
        bytes[1..4].fill(0);
        bytes[4..8].copy_from_slice(&0x100u32.to_le_bytes());
        let mut queue = FaultQueueState::new(NonZeroU64::new(9).unwrap());
        queue.consume(1, 7, 24, bytes).unwrap();
        queue.records[0]
    }
    fn expectation() -> DiagnosticFaultExpectationV2 {
        DiagnosticFaultExpectationV2 {
            incarnation: NonZeroU64::new(9).unwrap(),
            ordinal: 1,
            count: 1,
            endpoint: 24,
            address: 0x12345000,
        }
    }
    #[test]
    fn diagnostic_window_scope_drift_and_loss_never_relax_normal_fault_handling() {
        for case in 0..6 {
            let original = observed_mapping_fault();
            let mut wrong = original;
            match case {
                0 => wrong.incarnation = NonZeroU64::new(10).unwrap(),
                1 => wrong.ordinal = 2,
                2 => wrong.fault.endpoint += 1,
                3 => wrong.fault.address = Some(0x12345001),
                4 => wrong.fault.address = None,
                _ => wrong.fault.reason = 1,
            }
            let mut window = DiagnosticFaultWindowV2::new(expectation()).unwrap();
            assert!(window.observe(wrong).is_err());
            assert!(window.observe(original).is_err(), "scope failure is sticky");
            assert!(window.observation().is_err());
            assert_eq!(window.rejected, Some(wrong));
        }
        for ordinal in [0, FAULT_SLOTS + 1] {
            let mut expected = expectation();
            expected.ordinal = ordinal;
            assert!(DiagnosticFaultWindowV2::new(expected).is_err());
        }
        let mut mismatched_raw = observed_mapping_fault();
        mismatched_raw.raw[8] ^= 1;
        mismatched_raw.digest = Digest256::from_bytes(Sha256::digest(mismatched_raw.raw).into());
        let mut wrong_digest = observed_mapping_fault();
        wrong_digest.digest = Digest256::zero();
        for forged in [mismatched_raw, wrong_digest] {
            let mut window = DiagnosticFaultWindowV2::new(expectation()).unwrap();
            assert!(
                window.observe(forged).is_err(),
                "labels cannot replace device-written bytes"
            );
            assert!(window.observation().is_err());
        }
    }
    #[test]
    fn actual_queue_frontier_binds_window_and_preserves_normal_fault_rejection() {
        let backend = NonZeroU64::new(9).unwrap();
        let mut q = FaultQueueState::new(backend);
        assert!(
            q.next_diagnostic_expectation(NonZeroU64::MIN, 24, 0x12345000, 1)
                .is_err()
        );
        assert!(
            q.next_diagnostic_expectation(backend, 24, 0x12345001, 1)
                .is_err()
        );
        let expected = q
            .next_diagnostic_expectation(backend, 24, 0x12345000, 1)
            .unwrap();
        assert_eq!(expected, expectation());
        let mut window = DiagnosticFaultWindowV2::new(expected).unwrap();
        let raw = observed_mapping_fault().raw;
        q.consume_for_diagnostic_window(Some(&mut window), 1, 7, 24, raw)
            .unwrap();
        assert_eq!(window.observation().unwrap().raw, raw);
        assert_eq!(q.records.len(), 1);
        assert_eq!(q.last_used, 1);
        // Malformed second completion must poison a previously valid window,
        // retaining both the first observation and queue rejection evidence.
        assert!(
            q.consume_for_diagnostic_window(Some(&mut window), 2, 8, 23, raw)
                .is_err()
        );
        assert!(window.observation().is_err());
        assert!(
            q.next_diagnostic_expectation(backend, 24, 0x12345000, 1)
                .is_err()
        );
        assert!(!window.prefix.is_empty() && q.rejected.is_some());
        let mut ordinary = FaultQueueState::new(backend);
        assert!(
            ordinary
                .consume_for_diagnostic_window(None, 1, 7, 24, raw)
                .is_err()
        );
        assert_eq!(
            ordinary.records.len(),
            1,
            "valid raw fault stays evidence without a window"
        );
        assert!(
            ordinary
                .next_diagnostic_expectation(backend, 24, 0x12345000, 1)
                .is_err()
        );
    }
    #[test]
    fn full_two_record_prefix_is_required_and_terminal_snapshot_is_immutable() {
        let expected = DiagnosticFaultExpectationV2 {
            count: 2,
            ..expectation()
        };
        let mut queue = FaultQueueState::new(expected.incarnation);
        let mut window = DiagnosticFaultWindowV2::new(expected).unwrap();
        let raw = observed_mapping_fault().raw;
        queue
            .consume_for_diagnostic_window(Some(&mut window), 1, 7, 24, raw)
            .unwrap();
        assert_eq!(window.snapshot().state, abi::iommu_probe::WINDOW_PARTIAL);
        assert!(!window.prefix_complete());
        queue
            .consume_for_diagnostic_window(Some(&mut window), 2, 8, 24, raw)
            .unwrap();
        assert_eq!(
            window.snapshot().state,
            abi::iommu_probe::WINDOW_PREFIX_COMPLETE
        );
        let sealed = window.seal(&queue).unwrap();
        let captured = sealed.audit();
        assert_eq!(
            (
                captured.count,
                captured.prefix_count,
                captured.observed_ordinal
            ),
            (2, 2, 2)
        );
        queue.consume(3, 9, 24, raw).unwrap();
        assert_eq!(
            sealed.audit(),
            captured,
            "later live state cannot rewrite sealed bytes"
        );
    }
    #[test]
    fn late_third_fault_and_changed_final_prefix_cannot_seal() {
        let expected = DiagnosticFaultExpectationV2 {
            count: 2,
            ..expectation()
        };
        let raw = observed_mapping_fault().raw;
        for late in [false, true] {
            let mut queue = FaultQueueState::new(expected.incarnation);
            let mut window = DiagnosticFaultWindowV2::new(expected).unwrap();
            for (ordinal, head) in [(1, 7), (2, 8)] {
                queue
                    .consume_for_diagnostic_window(Some(&mut window), ordinal, head, 24, raw)
                    .unwrap();
            }
            if late {
                assert!(
                    queue
                        .consume_for_diagnostic_window(Some(&mut window), 3, 9, 24, raw)
                        .is_err()
                );
            } else {
                queue.records[0].raw[12] = 1;
            }
            assert!(window.seal(&queue).is_err());
            assert_eq!(
                window.snapshot().state,
                abi::iommu_probe::WINDOW_INVALIDATED
            );
        }
    }
    #[test]
    fn unexpected_fault_batch_retains_every_valid_raw_event_before_invalidation() {
        let backend = NonZeroU64::new(9).unwrap();
        let raw = observed_mapping_fault().raw;
        for has_window in [false, true] {
            let mut queue = FaultQueueState::new(backend);
            let mut window = DiagnosticFaultWindowV2::new(expectation()).unwrap();
            for ordinal in 1..=3 {
                let result = queue.consume_for_diagnostic_window(
                    has_window.then_some(&mut window),
                    ordinal,
                    u32::from(ordinal + 3),
                    24,
                    raw,
                );
                if has_window && ordinal == 1 {
                    assert_eq!(result, Ok(()));
                } else {
                    assert_eq!(result, Err(DiagnosticFaultRejectionV1::UnexpectedFault));
                }
            }
            assert_eq!(queue.records.len(), 3);
            assert_eq!(queue.last_used, 3);
            queue.invalidate_after_observed_batch();
            assert!(queue.consume(4, 8, 24, raw).is_err());
            assert!(
                queue
                    .next_diagnostic_expectation(backend, 24, 0x12345000, 1)
                    .is_err()
            );
            if has_window {
                assert!(window.observation().is_err());
            }
        }
    }
}
