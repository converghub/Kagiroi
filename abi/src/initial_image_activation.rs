//! Capability-bound one-shot initial runnable-source publication.
//! Queue publication is not dispatch, CPU service, or a budget guarantee.
use crate::capability::CapToken;

pub const VERSION: u16 = 1;
pub const MIN_ABI_MINOR: u16 = 0x0036;
pub const REQUEST_BYTES: usize = 72;
pub const RECEIPT_BYTES: usize = 80;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RequestV1 {
    pub version: u16,
    pub bytes: u16,
    pub reserved0: u32,
    pub root: CapToken,
    pub target_pid: u32,
    pub reserved1: u32,
    pub transaction_generation: u64,
    pub mirror_generation: u64,
    pub target_root: u64,
    pub address_space_incarnation: u64,
    pub address_revision: u64,
}
impl RequestV1 {
    pub fn valid(&self) -> bool {
        self.version == VERSION
            && self.bytes as usize == REQUEST_BYTES
            && self.reserved0 == 0
            && self.reserved1 == 0
            && crate::proc::is_dynamic_pid_v1(self.target_pid)
            && self.root.res_id
                == crate::capability::ResId::make(
                    crate::proc::ENV_ROOT_RESOURCE_TYPE,
                    self.target_pid,
                )
                .0
            && self.root.rights & crate::capability::Rights::S.bits() != 0
            && self.root.mac != 0
            && self.transaction_generation != 0
            && self.mirror_generation != 0
            && self.target_root != 0
            && self.address_space_incarnation != 0
            && self.address_revision != 0
    }
}
impl core::fmt::Debug for RequestV1 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("InitialImageActivationRequestV1")
            .field("target_pid", &self.target_pid)
            .field("transaction_generation", &self.transaction_generation)
            .field("mirror_generation", &self.mirror_generation)
            .finish_non_exhaustive() // never expose the capability MAC
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiptV1 {
    pub version: u16,
    pub bytes: u16,
    /// 1: actual queue published, 2: rejected before claim, 3: closed unknown.
    pub status: u32,
    pub target_pid: u32,
    /// Zero for published; actual negative errno for a rejected/unknown result.
    pub error: i32,
    pub transaction_generation: u64,
    pub mirror_generation: u64,
    pub core: u32,
    pub queue_depth: u32,
    pub target_root: u64,
    pub address_space_incarnation: u64,
    pub address_revision: u64,
    pub resource_incarnation: u64,
    pub reserved0: u64,
}
impl ReceiptV1 {
    pub fn encode(&self) -> Option<[u8; RECEIPT_BYTES]> {
        self.valid().then(|| {
            let mut bytes = [0; RECEIPT_BYTES];
            bytes[..2].copy_from_slice(&self.version.to_le_bytes());
            bytes[2..4].copy_from_slice(&self.bytes.to_le_bytes());
            put32(&mut bytes, 4, self.status);
            put32(&mut bytes, 8, self.target_pid);
            put32(&mut bytes, 12, self.error as u32);
            put64(&mut bytes, 16, self.transaction_generation);
            put64(&mut bytes, 24, self.mirror_generation);
            put32(&mut bytes, 32, self.core);
            put32(&mut bytes, 36, self.queue_depth);
            put64(&mut bytes, 40, self.target_root);
            put64(&mut bytes, 48, self.address_space_incarnation);
            put64(&mut bytes, 56, self.address_revision);
            put64(&mut bytes, 64, self.resource_incarnation);
            bytes
        })
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != RECEIPT_BYTES {
            return None;
        }
        let value = Self {
            version: u16::from_le_bytes(bytes[..2].try_into().ok()?),
            bytes: u16::from_le_bytes(bytes[2..4].try_into().ok()?),
            status: get32(bytes, 4),
            target_pid: get32(bytes, 8),
            error: get32(bytes, 12) as i32,
            transaction_generation: get64(bytes, 16),
            mirror_generation: get64(bytes, 24),
            core: get32(bytes, 32),
            queue_depth: get32(bytes, 36),
            target_root: get64(bytes, 40),
            address_space_incarnation: get64(bytes, 48),
            address_revision: get64(bytes, 56),
            resource_incarnation: get64(bytes, 64),
            reserved0: get64(bytes, 72),
        };
        value.valid().then_some(value)
    }
    pub fn valid(&self) -> bool {
        self.version == VERSION
            && self.bytes as usize == RECEIPT_BYTES
            && crate::proc::is_dynamic_pid_v1(self.target_pid)
            && self.transaction_generation != 0
            && self.mirror_generation != 0
            && self.reserved0 == 0
            && match self.status {
                1 => {
                    self.error == 0
                        && self.core < 4
                        && self.queue_depth != 0
                        && self.target_root != 0
                        && self.address_space_incarnation != 0
                        && self.address_revision != 0
                        && self.resource_incarnation != 0
                }
                2 | 3 => {
                    self.error < 0
                        && self.core == 0
                        && self.queue_depth == 0
                        && self.target_root == 0
                        && self.address_space_incarnation == 0
                        && self.address_revision == 0
                        && self.resource_incarnation == 0
                }
                _ => false,
            }
    }
    pub fn matches_request(&self, r: &RequestV1) -> bool {
        self.valid()
            && r.valid()
            && self.target_pid == r.target_pid
            && self.transaction_generation == r.transaction_generation
            && self.mirror_generation == r.mirror_generation
            && (self.status != 1
                || (self.target_root == r.target_root
                    && self.address_space_incarnation == r.address_space_incarnation
                    && self.address_revision == r.address_revision))
    }
}

pub const FAILURE_OBSERVATION_BYTES: usize = 144;
pub const FAILURE_RAW_UNATTEMPTED: i64 = i64::MIN;

/// Exact kind5 payload decoder. The original failed response and its tail
/// travel atomically; no ordinary response or unrelated trace is adopted.
pub fn decode_failure_response(
    bytes: &[u8],
    header_trace: u64,
) -> Option<(crate::spawn::SpawnResponseV2, FailureObservationV1)> {
    let prefix = core::mem::size_of::<crate::spawn::SpawnResponseV2>();
    if bytes.len() != prefix + FAILURE_OBSERVATION_BYTES {
        return None;
    }
    let response = crate::spawn::SpawnResponseV2 {
        status: get32(bytes, 0),
        reason: get32(bytes, 4),
        pid: get32(bytes, 8),
        cap_count: get32(bytes, 12),
        req_seq: get64(bytes, 16),
    };
    let observed = FailureObservationV1::decode(&bytes[prefix..])?;
    (response.status == crate::spawn::SPAWN_RESP_STATUS_ERROR
        && response.reason == crate::spawn::SPAWN_REASON_INTERNAL
        && response.pid == 0
        && response.cap_count == 0
        && response.req_seq == observed.request_seq
        && observed.request_trace == header_trace & crate::spawn::SPAWN_TRACE_ID_VALUE_MASK)
        .then_some((response, observed))
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureOutcomeV1 {
    InvalidRequest = 1,
    UnsupportedAbi = 2,
    MetadataUnavailable = 3,
    AttemptedWithoutReceipt = 4,
    AttemptedWithReceipt = 5,
}
impl FailureOutcomeV1 {
    pub const fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::InvalidRequest),
            2 => Some(Self::UnsupportedAbi),
            3 => Some(Self::MetadataUnavailable),
            4 => Some(Self::AttemptedWithoutReceipt),
            5 => Some(Self::AttemptedWithReceipt),
            _ => None,
        }
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailurePhaseV1 {
    ActivationIncomplete = 1,
    ActiveLedgerRejected = 2,
}

/// Orchestrator projection of its actual single activation outcome. The trace
/// is bound from the retained response owner before wire encoding. No capability
/// MAC/token is included; this diagnostic grants no execution authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailureObservationV1 {
    pub outcome: FailureOutcomeV1,
    pub request_seq: u64,
    pub request_trace: u64,
    pub target_pid: u32,
    pub phase: FailurePhaseV1,
    pub transaction_generation: u64,
    pub mirror_generation: u64,
    /// Metadata syscall result for MetadataUnavailable; target result for
    /// Attempted*, and FAILURE_RAW_UNATTEMPTED for the other two states.
    pub raw_result: i64,
    /// 0 absent, 1 InvalidArgument, 2 PermissionDenied, 3 NotFound,
    /// 4 WouldBlock, 5 IOError. Existing libOS Error kind, not a raw errno.
    pub active_error_kind: u32,
    pub receipt: Option<ReceiptV1>,
}
impl FailureObservationV1 {
    pub const BYTES: usize = FAILURE_OBSERVATION_BYTES;
    pub fn target_attempted(&self) -> bool {
        matches!(
            self.outcome,
            FailureOutcomeV1::AttemptedWithoutReceipt | FailureOutcomeV1::AttemptedWithReceipt
        )
    }
    pub fn valid(&self) -> bool {
        if self.request_seq == 0
            || self.request_trace == 0
            || self.request_trace & !crate::spawn::SPAWN_TRACE_ID_VALUE_MASK != 0
            || !crate::proc::is_dynamic_pid_v1(self.target_pid)
            || self.transaction_generation == 0
            || self.mirror_generation == 0
        {
            return false;
        }
        let outcome_valid = match self.outcome {
            FailureOutcomeV1::InvalidRequest | FailureOutcomeV1::UnsupportedAbi => {
                self.raw_result == FAILURE_RAW_UNATTEMPTED && self.receipt.is_none()
            }
            FailureOutcomeV1::MetadataUnavailable | FailureOutcomeV1::AttemptedWithoutReceipt => {
                self.receipt.is_none()
            }
            FailureOutcomeV1::AttemptedWithReceipt => {
                self.raw_result == RECEIPT_BYTES as i64
                    && self.receipt.is_some_and(|r| {
                        r.valid()
                            && r.target_pid == self.target_pid
                            && r.transaction_generation == self.transaction_generation
                            && r.mirror_generation == self.mirror_generation
                    })
            }
        };
        outcome_valid
            && match self.phase {
                FailurePhaseV1::ActivationIncomplete => {
                    self.active_error_kind == 0
                        && self.receipt.is_none_or(|r| r.status == 2 || r.status == 3)
                }
                FailurePhaseV1::ActiveLedgerRejected => {
                    (1..=5).contains(&self.active_error_kind)
                        && self.receipt.is_some_and(|r| r.status == 1)
                }
            }
    }
    pub fn encode(&self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut bytes = [0; Self::BYTES];
        bytes[..2].copy_from_slice(&VERSION.to_le_bytes());
        bytes[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        put32(&mut bytes, 4, self.outcome as u32);
        put64(&mut bytes, 8, self.request_seq);
        put64(&mut bytes, 16, self.request_trace);
        put32(&mut bytes, 24, self.target_pid);
        put32(&mut bytes, 28, self.phase as u32);
        put64(&mut bytes, 32, self.transaction_generation);
        put64(&mut bytes, 40, self.mirror_generation);
        put64(&mut bytes, 48, self.raw_result as u64);
        put32(&mut bytes, 56, self.active_error_kind);
        if let Some(receipt) = self.receipt {
            bytes[64..].copy_from_slice(&receipt.encode()?);
        }
        Some(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES
            || u16::from_le_bytes(bytes[..2].try_into().ok()?) != VERSION
            || u16::from_le_bytes(bytes[2..4].try_into().ok()?) as usize != Self::BYTES
            || get32(bytes, 60) != 0
        {
            return None;
        }
        let outcome = FailureOutcomeV1::from_raw(get32(bytes, 4))?;
        let receipt = if outcome == FailureOutcomeV1::AttemptedWithReceipt {
            Some(ReceiptV1::decode(&bytes[64..])?)
        } else {
            if bytes[64..].iter().any(|b| *b != 0) {
                return None;
            }
            None
        };
        let value = Self {
            outcome,
            request_seq: get64(bytes, 8),
            request_trace: get64(bytes, 16),
            target_pid: get32(bytes, 24),
            phase: match get32(bytes, 28) {
                1 => FailurePhaseV1::ActivationIncomplete,
                2 => FailurePhaseV1::ActiveLedgerRejected,
                _ => return None,
            },
            transaction_generation: get64(bytes, 32),
            mirror_generation: get64(bytes, 40),
            raw_result: get64(bytes, 48) as i64,
            active_error_kind: get32(bytes, 56),
            receipt,
        };
        value.valid().then_some(value)
    }
}
fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn put64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}
fn get32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("exact wire length"))
}
fn get64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("exact wire length"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn failure() -> FailureObservationV1 {
        FailureObservationV1 {
            outcome: FailureOutcomeV1::AttemptedWithReceipt,
            request_seq: 9,
            request_trace: 16,
            target_pid: 4103,
            phase: FailurePhaseV1::ActivationIncomplete,
            transaction_generation: 2,
            mirror_generation: 3,
            raw_result: RECEIPT_BYTES as i64,
            active_error_kind: 0,
            receipt: Some(ReceiptV1 {
                version: VERSION,
                bytes: RECEIPT_BYTES as u16,
                status: 3,
                target_pid: 4103,
                error: -crate::errno::EEXIST as i32,
                transaction_generation: 2,
                mirror_generation: 3,
                core: 0,
                queue_depth: 0,
                target_root: 0,
                address_space_incarnation: 0,
                address_revision: 0,
                resource_incarnation: 0,
                reserved0: 0,
            }),
        }
    }
    #[test]
    fn failure_observation_retains_actual_result_and_exact_binding() {
        let original = failure();
        assert_eq!(core::mem::size_of::<crate::spawn::SpawnResponseV2>(), 24);
        assert_eq!(FailureObservationV1::BYTES, 144);
        let encoded = original.encode().expect("known failed publication");
        assert_eq!(FailureObservationV1::decode(&encoded), Some(original));
        assert!(original.target_attempted());
        for defect in 0..8 {
            let mut bad = original;
            match defect {
                0 => bad.target_pid += 1,
                1 => bad.transaction_generation += 1,
                2 => bad.mirror_generation += 1,
                3 => bad.request_trace = 0,
                4 => bad.request_seq = 0,
                5 => bad.raw_result = 0,
                6 => bad.active_error_kind = 2,
                _ => {
                    bad.phase = FailurePhaseV1::ActiveLedgerRejected;
                    bad.active_error_kind = 2;
                }
            }
            assert!(!bad.valid(), "independent binding defect {defect}");
        }
        let mut reserved = encoded;
        reserved[60] = 1;
        assert!(FailureObservationV1::decode(&reserved).is_none());
        assert!(FailureObservationV1::decode(&encoded[..143]).is_none());
    }
    #[test]
    fn atomic_failure_payload_rejects_wrong_prefix_tail_trace_and_length() {
        let observed = failure();
        let mut payload = [0; 24 + FailureObservationV1::BYTES];
        put32(&mut payload, 0, crate::spawn::SPAWN_RESP_STATUS_ERROR);
        put32(&mut payload, 4, crate::spawn::SPAWN_REASON_INTERNAL);
        put64(&mut payload, 16, observed.request_seq);
        payload[24..].copy_from_slice(&observed.encode().unwrap());
        assert_eq!(
            decode_failure_response(&payload, observed.request_trace)
                .unwrap()
                .1,
            observed
        );
        for at in [0, 4, 8, 12, 16, 24, 24 + 60] {
            let mut bad = payload;
            bad[at] ^= 1;
            assert!(
                decode_failure_response(&bad, observed.request_trace).is_none(),
                "independent bad offset {at}"
            );
        }
        assert!(decode_failure_response(&payload, observed.request_trace + 1).is_none());
        assert!(decode_failure_response(&payload[..167], observed.request_trace).is_none());
    }
    #[test]
    fn shape_uses_actual_sizes_and_no_mapping_only_or_forged_completion() {
        assert_eq!(core::mem::size_of::<RequestV1>(), REQUEST_BYTES);
        assert_eq!(core::mem::size_of::<ReceiptV1>(), RECEIPT_BYTES);
        let r = RequestV1 {
            version: VERSION,
            bytes: REQUEST_BYTES as u16,
            reserved0: 0,
            root: CapToken {
                res_id: crate::capability::ResId::make(crate::proc::ENV_ROOT_RESOURCE_TYPE, 4103).0,
                rights: crate::capability::Rights::S.bits(),
                mac: 1,
            },
            target_pid: 4103,
            reserved1: 0,
            transaction_generation: 1,
            mirror_generation: 2,
            target_root: 0x1000,
            address_space_incarnation: 3,
            address_revision: 4,
        };
        assert!(r.valid());
        let mut bad = r;
        bad.root.rights = crate::capability::Rights::M.bits();
        assert!(!bad.valid());
        bad = r;
        bad.target_pid = 4104;
        assert!(!bad.valid());
        let mut p = ReceiptV1 {
            version: VERSION,
            bytes: RECEIPT_BYTES as u16,
            status: 1,
            target_pid: r.target_pid,
            error: 0,
            transaction_generation: 1,
            mirror_generation: 2,
            core: 0,
            queue_depth: 1,
            target_root: 0x1000,
            address_space_incarnation: 3,
            address_revision: 4,
            resource_incarnation: 7,
            reserved0: 0,
        };
        assert!(p.matches_request(&r));
        p.address_revision += 1;
        assert!(!p.matches_request(&r));
        p.status = 3;
        p.error = -crate::errno::EIO as i32;
        assert!(!p.valid()); // unknown cannot retain fabricated observed fields
        p.core = 0;
        p.queue_depth = 0;
        p.target_root = 0;
        p.address_space_incarnation = 0;
        p.address_revision = 0;
        p.resource_incarnation = 0;
        assert!(p.matches_request(&r));
    }
}
