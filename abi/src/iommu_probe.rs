//! Diagnostic-only, exact-resource probe control. Scalars correlate observations;
//! they never construct IOMMU/Frame/host admission or ordinary DMA authority.
use crate::capability::CapToken;
pub const VERSION: u16 = 2;
pub const PREPARE: u32 = 1;
pub const ARM: u32 = 2;
pub const OBSERVE: u32 = 3;
pub const CLOSE: u32 = 4;
/// Read only the already retained fault batch; never drain or change disposition.
pub const AUDIT: u32 = 5;
pub const DIAGNOSTIC_FLAGS: u32 = 7;
pub const PREPARING: u32 = 1;
pub const FENCED: u32 = 2;
pub const ARMING: u32 = 3;
pub const ARMED: u32 = 4;
pub const CLOSING: u32 = 5;
pub const CLOSED: u32 = 6;
pub const WINDOW_EMPTY: u32 = 1;
pub const WINDOW_PARTIAL: u32 = 2;
pub const WINDOW_PREFIX_COMPLETE: u32 = 3;
pub const WINDOW_CLOSED_SEALED: u32 = 4;
pub const WINDOW_INVALIDATED: u32 = 5;
pub const MAX_EXPECTED_FAULTS: u32 = 31;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Request {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub operation: u32,
    /// Explicit NoFault(0) or ExactFaults(n). Never selects a default policy.
    pub expected_faults: u32,
    pub root: CapToken,
    pub binding: CapToken,
    pub endpoint: CapToken,
    pub guard: CapToken,
    pub target: CapToken,
    pub expected_nonce: u64,
}
impl Request {
    pub fn canonical(&self) -> bool {
        let guard_rights = crate::capability::Rights::R.bits()
            | crate::capability::Rights::W.bits()
            | crate::capability::Rights::M.bits()
            | crate::capability::Rights::D.bits();
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.expected_faults <= MAX_EXPECTED_FAULTS
            && matches!(self.operation, PREPARE | ARM | OBSERVE | CLOSE | AUDIT)
            && match self.operation {
                PREPARE => self.expected_nonce == 0,
                ARM | CLOSE | AUDIT => self.expected_nonce != 0,
                _ => true,
            }
            && [self.root, self.binding, self.endpoint].iter().all(|cap| {
                cap.res_id >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
                    && cap.res_id & 0x0fff_ffff != 0
                    && cap.rights == crate::iommu_control::RIGHTS
                    && cap.mac != 0
            })
            && self.root != self.binding
            && self.root != self.endpoint
            && self.binding != self.endpoint
            && self.guard.res_id >> 28 == 0
            && self.guard.res_id != 0
            && self.guard.rights & guard_rights == guard_rights
            && self.guard.mac != 0
            && self.target.res_id >> 28 == u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE)
            && crate::proc::is_dynamic_pid_v1(self.target.res_id & 0x0fff_ffff)
            && self.target.rights & (1 << 3) != 0
            && self.target.mac != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Observation {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub phase: u32,
    pub window_state: u32,
    pub nonce: u64,
    pub backend_incarnation: u64,
    pub projection_generation: u64,
    pub guard_iova: u64,
    pub endpoint: u32,
    pub target_pid: u32,
    pub expected_terminal_ordinal: u32,
    pub actual_ordinal: u32,
    pub actual_head: u32,
    pub fault_reason: u32,
    pub fault_flags: u32,
    pub address_valid: u32,
    pub actual_address: u64,
    pub raw_fault: [u8; 24],
    pub fault_digest: [u8; 32],
    pub first_ordinal: u32,
    pub expected_count: u32,
    pub prefix_count: u32,
    pub last_record_present: u32,
    pub reserved: [u32; 4],
}
impl Observation {
    pub fn canonical(&self) -> bool {
        let terminal = if self.expected_count == 0 {
            Some(0)
        } else {
            self.first_ordinal.checked_add(self.expected_count - 1)
        };
        let empty_record = self.actual_ordinal == 0
            && self.actual_head == 0
            && self.fault_reason == 0
            && self.fault_flags == 0
            && self.address_valid == 0
            && self.actual_address == 0
            && self.raw_fault == [0; 24]
            && self.fault_digest == [0; 32];
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == DIAGNOSTIC_FLAGS
            && self.nonce != 0
            && matches!(
                self.phase,
                PREPARING | FENCED | ARMING | ARMED | CLOSING | CLOSED
            )
            && matches!(
                self.window_state,
                WINDOW_EMPTY
                    | WINDOW_PARTIAL
                    | WINDOW_PREFIX_COMPLETE
                    | WINDOW_CLOSED_SEALED
                    | WINDOW_INVALIDATED
            )
            && self.address_valid <= 1
            && self.expected_count <= MAX_EXPECTED_FAULTS
            && self.first_ordinal != 0
            && self
                .first_ordinal
                .checked_add(self.expected_count)
                .is_some_and(|n| n <= 32)
            && terminal == Some(self.expected_terminal_ordinal)
            && self.prefix_count <= self.expected_count
            && self.last_record_present <= 1
            && if self.last_record_present == 0 {
                empty_record
            } else {
                self.actual_ordinal != 0
                    && self.actual_ordinal <= 32
                    && self.actual_head < 32
                    && self.fault_digest != [0; 32]
            }
            && match self.window_state {
                WINDOW_EMPTY => self.prefix_count == 0 && self.last_record_present == 0,
                WINDOW_PARTIAL => {
                    self.prefix_count > 0
                        && self.prefix_count < self.expected_count
                        && self.last_record_present == 1
                        && self.actual_ordinal == self.first_ordinal + self.prefix_count - 1
                }
                WINDOW_PREFIX_COMPLETE => {
                    self.expected_count > 0
                        && self.prefix_count == self.expected_count
                        && self.last_record_present == 1
                        && self.actual_ordinal == self.expected_terminal_ordinal
                }
                WINDOW_CLOSED_SEALED => {
                    self.phase == CLOSED
                        && self.prefix_count == self.expected_count
                        && self.last_record_present == u32::from(self.expected_count > 0)
                        && (self.expected_count == 0
                            || self.actual_ordinal == self.expected_terminal_ordinal)
                }
                WINDOW_INVALIDATED => true,
                _ => false,
            }
            && (self.phase != CLOSED || self.window_state == WINDOW_CLOSED_SEALED)
            && self.reserved == [0; 4]
            && crate::proc::is_dynamic_pid_v1(self.target_pid)
    }
}
const _: () = assert!(core::mem::size_of::<Request>() == 104);
const _: () = assert!(core::mem::size_of::<Observation>() == 176);

pub const AUDIT_RECORDS: usize = 32;
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct FaultAuditRecordV1 {
    pub backend: u64,
    pub ordinal: u16,
    pub head: u16,
    pub reserved: u32,
    pub raw: [u8; 24],
    pub digest: [u8; 32],
}
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultAuditV2 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub nonce: u64,
    pub backend: u64,
    pub endpoint: u32,
    pub target_pid: u32,
    pub window_state: u32,
    pub observed_present: u32,
    pub rejected_present: u32,
    pub queue_invalidated: u32,
    pub last_used: u16,
    pub count: u16,
    pub capacity: u16,
    pub queue_rejected_present: u16,
    pub queue_rejected_used: u32,
    pub queue_rejected_head: u32,
    pub queue_rejected_len: u32,
    pub observed_ordinal: u32,
    pub rejected_ordinal: u32,
    pub queue_rejected_digest_present: u32,
    pub queue_rejected_digest: [u8; 32],
    pub first_ordinal: u32,
    pub expected_count: u32,
    pub prefix_count: u32,
    pub reserved: u32,
    pub records: [FaultAuditRecordV1; AUDIT_RECORDS],
}
impl Default for FaultAuditV2 {
    fn default() -> Self {
        Self {
            version: 0,
            size: 0,
            flags: 0,
            nonce: 0,
            backend: 0,
            endpoint: 0,
            target_pid: 0,
            window_state: 0,
            observed_present: 0,
            rejected_present: 0,
            queue_invalidated: 0,
            last_used: 0,
            count: 0,
            capacity: 0,
            queue_rejected_present: 0,
            queue_rejected_used: 0,
            queue_rejected_head: 0,
            queue_rejected_len: 0,
            observed_ordinal: 0,
            rejected_ordinal: 0,
            queue_rejected_digest_present: 0,
            queue_rejected_digest: [0; 32],
            first_ordinal: 0,
            expected_count: 0,
            prefix_count: 0,
            reserved: 0,
            records: [FaultAuditRecordV1::default(); AUDIT_RECORDS],
        }
    }
}
impl FaultAuditV2 {
    /// Compare all retained bytes and frozen identities across endpoint stop.
    /// Only the explicit window disposition may change to ClosedSealed.
    pub fn same_retained_sequence(&self, other: &Self) -> bool {
        let mut normalized = *other;
        normalized.window_state = self.window_state;
        matches!(self.window_state, WINDOW_EMPTY | WINDOW_PREFIX_COMPLETE)
            && other.window_state == WINDOW_CLOSED_SEALED
            && self.prefix_count == self.expected_count
            && self.canonical()
            && other.canonical()
            && *self == normalized
    }
    pub fn canonical(&self) -> bool {
        if self.version != VERSION
            || usize::from(self.size) != core::mem::size_of::<Self>()
            || self.flags != DIAGNOSTIC_FLAGS
            || self.nonce == 0
            || self.backend == 0
            || !crate::proc::is_dynamic_pid_v1(self.target_pid)
            || !matches!(
                self.window_state,
                WINDOW_EMPTY
                    | WINDOW_PARTIAL
                    | WINDOW_PREFIX_COMPLETE
                    | WINDOW_CLOSED_SEALED
                    | WINDOW_INVALIDATED
            )
            || self.first_ordinal == 0
            || self.expected_count > MAX_EXPECTED_FAULTS
            || self
                .first_ordinal
                .checked_add(self.expected_count)
                .is_none_or(|n| n > 32)
            || self.prefix_count > self.expected_count
            || self.reserved != 0
            || self.observed_present > 1
            || self.rejected_present > 1
            || self.queue_invalidated > 1
            || self.queue_rejected_present > 1
            || self.capacity != AUDIT_RECORDS as u16
            || self.count > self.capacity
            || self.last_used != self.count
            || self.queue_rejected_digest_present > 1
            || (self.queue_rejected_digest_present == 0 && self.queue_rejected_digest != [0; 32])
            || (self.queue_rejected_digest_present == 1
                && (self.queue_rejected_present == 0 || self.queue_rejected_digest == [0; 32]))
            || (self.observed_present == 0 && self.observed_ordinal != 0)
            || (self.rejected_present == 0 && self.rejected_ordinal != 0)
            || (self.queue_rejected_present == 0
                && (self.queue_rejected_used != 0
                    || self.queue_rejected_head != 0
                    || self.queue_rejected_len != 0
                    || self.queue_rejected_digest != [0; 32]))
        {
            return false;
        }
        if self.window_state != WINDOW_INVALIDATED {
            if self.queue_invalidated != 0
                || self.queue_rejected_present != 0
                || self.rejected_present != 0
                || u32::from(self.count) != self.first_ordinal - 1 + self.prefix_count
                || self.observed_present != u32::from(self.prefix_count > 0)
                || self.observed_ordinal
                    != if self.prefix_count == 0 {
                        0
                    } else {
                        self.first_ordinal + self.prefix_count - 1
                    }
            {
                return false;
            }
            let shape = match self.window_state {
                WINDOW_EMPTY => self.prefix_count == 0,
                WINDOW_PARTIAL => self.prefix_count > 0 && self.prefix_count < self.expected_count,
                WINDOW_PREFIX_COMPLETE => {
                    self.expected_count > 0 && self.prefix_count == self.expected_count
                }
                WINDOW_CLOSED_SEALED => self.prefix_count == self.expected_count,
                _ => false,
            };
            if !shape {
                return false;
            }
        }
        let mut heads = 0u32;
        for (i, r) in self.records.iter().enumerate() {
            if i >= usize::from(self.count) {
                if *r != FaultAuditRecordV1::default() {
                    return false;
                }
            } else {
                if r.backend != self.backend
                    || usize::from(r.ordinal) != i + 1
                    || usize::from(r.head) >= AUDIT_RECORDS
                    || r.reserved != 0
                    || heads & (1 << r.head) != 0
                    || r.digest == [0; 32]
                {
                    return false;
                }
                heads |= 1 << r.head;
            }
        }
        for (present, ordinal) in [
            (self.observed_present, self.observed_ordinal),
            (self.rejected_present, self.rejected_ordinal),
        ] {
            if present == 1 && (ordinal == 0 || ordinal > u32::from(self.count)) {
                return false;
            }
        }
        true
    }
}
const _: () = assert!(core::mem::size_of::<FaultAuditRecordV1>() == 72);
const _: () = assert!(core::mem::size_of::<FaultAuditV2>() == 2432);

#[cfg(test)]
mod tests {
    use super::*;
    fn request(operation: u32) -> Request {
        let cap = |kind: u32, id: u32, rights: u32| CapToken {
            res_id: (kind << 28) | id,
            rights,
            mac: 1,
        };
        Request {
            version: VERSION,
            size: 104,
            operation,
            root: cap(15, 1, crate::iommu_control::RIGHTS),
            binding: cap(15, 2, crate::iommu_control::RIGHTS),
            endpoint: cap(15, 3, crate::iommu_control::RIGHTS),
            guard: cap(0, 4, crate::syscall::UnmappedRamModeV1::Shared.rights()),
            target: cap(u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE), 0x1701, 8),
            expected_nonce: if operation == PREPARE { 0 } else { 1 },
            ..Request::default()
        }
    }
    #[test]
    fn v2_request_rejects_v1_and_requires_a_reserved_overflow_slot() {
        for count in [0, 1, 2, 31] {
            let mut r = request(PREPARE);
            r.expected_faults = count;
            assert!(r.canonical());
        }
        for count in [32, 33, u32::MAX] {
            let mut r = request(PREPARE);
            r.expected_faults = count;
            assert!(!r.canonical());
        }
        let mut old = request(PREPARE);
        old.version = 1;
        assert!(!old.canonical());
    }
    #[test]
    fn diagnostic_shape_does_not_authenticate_caps_or_promote_scalar_nonce() {
        for op in [PREPARE, ARM, OBSERVE, CLOSE, AUDIT] {
            assert!(request(op).canonical());
        }
        for op in [ARM, CLOSE, AUDIT] {
            let mut r = request(op);
            r.expected_nonce = 0;
            assert!(!r.canonical());
        }
        let mut r = request(PREPARE);
        r.expected_nonce = 1;
        assert!(!r.canonical());
        let mut r = request(ARM);
        r.flags = 1;
        assert!(!r.canonical());
        let mut r = request(ARM);
        r.expected_faults = 32;
        assert!(!r.canonical());
        let mut r = request(ARM);
        r.endpoint = r.binding;
        assert!(!r.canonical());
        let mut r = request(ARM);
        r.guard.rights &= !crate::capability::Rights::D.bits();
        assert!(!r.canonical());
        let mut r = request(ARM);
        r.target.rights = 1;
        assert!(!r.canonical());
        let mut r = request(ARM);
        r.target.res_id = (u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE) << 28) | 0x701;
        assert!(
            !r.canonical(),
            "dynamic slot without generation is never a target identity"
        );
    }

    #[test]
    fn guard_wire_matches_existing_kernel_ram_rights_without_transfer_authority() {
        use crate::capability::Rights;
        let required = (Rights::R | Rights::W | Rights::M | Rights::D).bits();
        for bits in 0..=255 {
            let mut r = request(PREPARE);
            r.guard.rights = bits;
            assert_eq!(
                r.canonical(),
                bits & required == required,
                "rights {bits:#x}"
            );
        }
        let mut r = request(PREPARE);
        r.guard.rights = crate::syscall::UnmappedRamModeV1::Shared.rights();
        assert_eq!(r.guard.rights & Rights::T.bits(), 0);
        assert!(r.canonical());
        r.guard.rights = 0x1b;
        assert!(!r.canonical(), "R/W/M/T cannot replace D");
    }
}
