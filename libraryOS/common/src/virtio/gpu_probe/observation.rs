//! Canonical parent observation data on the existing kind4 response lane.
//! Producer/job custody is verified by the actual transport, never this codec.
use abi::{gpu_arm::Observation as Armed, iommu_probe as kernel};
use sha2::{Digest, Sha256};
const ACTUAL_BYTES: usize = 176;
const AUDIT_BYTES: usize = 2432;
const FAULT_CORE: usize = 160 + ACTUAL_BYTES;
const ISOLATION_CORE: usize = FAULT_CORE + 80;
const FAILURE_CORE: usize = FAULT_CORE + 96;
pub const MAX_BYTES: usize = FAILURE_CORE + AUDIT_BYTES;
const _: () = assert!(core::mem::size_of::<kernel::Observation>() == ACTUAL_BYTES);
const _: () = assert!(core::mem::size_of::<kernel::FaultAuditV2>() == AUDIT_BYTES);
#[derive(Clone, Copy)]
pub struct NegativeAttempt {
    pub pid: u32,
    pub trace: u64,
    pub seq: u64,
    pub nonce: u64,
    pub projection: u64,
    pub guard: u64,
}
impl NegativeAttempt {
    pub fn encode(&self) -> [u8; 64] {
        let mut b = [0; 64];
        b[..4].copy_from_slice(&0x314e_5047u32.to_le_bytes());
        b[4..8].copy_from_slice(&[1, 0, 64, 0]);
        b[8..12].copy_from_slice(&7u32.to_le_bytes());
        b[12..16].copy_from_slice(&self.pid.to_le_bytes());
        for (o, n) in [
            (16, self.trace),
            (24, self.seq),
            (32, self.nonce),
            (40, self.projection),
            (48, self.guard),
        ] {
            b[o..o + 8].copy_from_slice(&n.to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != 64
            || b[..4] != 0x314e_5047u32.to_le_bytes()
            || b[4..8] != [1, 0, 64, 0]
            || b[8..12] != 7u32.to_le_bytes()
            || b[56..].iter().any(|n| *n != 0)
        {
            return None;
        }
        let n = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let v = Self {
            pid: u32::from_le_bytes(b[12..16].try_into().ok()?),
            trace: n(16),
            seq: n(24),
            nonce: n(32),
            projection: n(40),
            guard: n(48),
        };
        (abi::proc::is_dynamic_pid_v1(v.pid)
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(v.trace)
            && v.seq != 0
            && v.nonce != 0
            && v.projection != 0
            && v.guard != 0
            && v.guard % 4096 == 0)
            .then_some(v)
    }
}
#[derive(Clone, Copy)]
pub struct FaultObserved {
    pub armed: Armed,
    pub control_trace: u64,
    pub control_seq: u64,
    pub actual: kernel::Observation,
    pub audit: kernel::FaultAuditV2,
}
impl FaultObserved {
    pub fn canonical(&self) -> bool {
        self.details().canonical()
            && self.audit.window_state == kernel::WINDOW_PREFIX_COMPLETE
            && audit_matches_actual(&self.audit, &self.actual)
    }
    pub fn details(&self) -> FaultDetails {
        FaultDetails {
            armed: self.armed,
            control_trace: self.control_trace,
            control_seq: self.control_seq,
            actual: self.actual,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FaultDetails {
    pub armed: Armed,
    pub control_trace: u64,
    pub control_seq: u64,
    pub actual: kernel::Observation,
}
impl FaultDetails {
    pub fn canonical(&self) -> bool {
        let a = self.actual;
        let e = self.armed;
        let raw = a.raw_fault;
        e.canonical()
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.control_trace)
            && self.control_trace != e.spawn_trace
            && self.control_trace != e.arm_trace
            && self.control_seq > e.arm_seq
            && a.canonical()
            && a.phase == kernel::ARMED
            && a.window_state == kernel::WINDOW_PREFIX_COMPLETE
            && a.expected_count > 0
            && a.prefix_count == a.expected_count
            && a.nonce == e.nonce
            && a.target_pid == e.pid
            && a.endpoint == e.endpoint
            && a.backend_incarnation == e.backend_incarnation
            && a.projection_generation == e.projection_generation
            && a.guard_iova == e.guard_iova
            && a.expected_terminal_ordinal > 0
            && a.expected_terminal_ordinal <= 32
            && a.actual_ordinal == a.expected_terminal_ordinal
            && a.actual_head < 32
            && a.fault_reason == 2
            && a.address_valid == 1
            && a.actual_address == e.guard_iova
            && a.fault_flags & (1 << 8) != 0
            && raw[0] == 2
            && raw[1..4] == [0; 3]
            && u32::from_le_bytes(raw[4..8].try_into().unwrap()) == a.fault_flags
            && u32::from_le_bytes(raw[8..12].try_into().unwrap()) == e.endpoint
            && u64::from_le_bytes(raw[16..24].try_into().unwrap()) == e.guard_iova
            && a.fault_digest == <[u8; 32]>::from(Sha256::digest(raw))
    }
}
#[derive(Clone, Copy)]
pub struct IsolationClosed {
    pub fault: FaultDetails,
    pub control_trace: u64,
    pub control_seq: u64,
    pub before: [u8; 32],
    pub after: [u8; 32],
    pub sealed_audit: kernel::FaultAuditV2,
}
impl IsolationClosed {
    pub fn matches_fault(&self, before: &FaultObserved) -> bool {
        self.canonical()
            && before.canonical()
            && self.fault == before.details()
            && before.audit.same_retained_sequence(&self.sealed_audit)
    }
    pub fn canonical(&self) -> bool {
        self.fault.canonical()
            && self.sealed_audit.window_state == kernel::WINDOW_CLOSED_SEALED
            && audit_matches_actual(&self.sealed_audit, &self.fault.actual)
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.control_trace)
            && ![
                self.fault.armed.spawn_trace,
                self.fault.armed.arm_trace,
                self.fault.control_trace,
            ]
            .contains(&self.control_trace)
            && self.control_seq > self.fault.control_seq
            && self.before != [0; 32]
            && self.before == self.after
    }
}
fn audit_matches_actual(a: &kernel::FaultAuditV2, v: &kernel::Observation) -> bool {
    a.canonical()
        && v.canonical()
        && a.nonce == v.nonce
        && a.backend == v.backend_incarnation
        && a.endpoint == v.endpoint
        && a.target_pid == v.target_pid
        && a.first_ordinal == v.first_ordinal
        && a.expected_count == v.expected_count
        && a.prefix_count == v.prefix_count
        && a.prefix_count == a.expected_count
        && a.observed_present == 1
        && a.observed_ordinal == v.actual_ordinal
        && a.records
            .get(v.actual_ordinal as usize - 1)
            .is_some_and(|last| {
                u32::from(last.head) == v.actual_head
                    && last.raw == v.raw_fault
                    && last.digest == v.fault_digest
            })
        && a.records
            .iter()
            .take(usize::from(a.count))
            .all(|r| r.digest == <[u8; 32]>::from(Sha256::digest(r.raw)))
        && a.records
            .iter()
            .skip(a.first_ordinal as usize - 1)
            .take(a.prefix_count as usize)
            .all(|r| {
                r.raw[0] == 2
                    && r.raw[1..4] == [0; 3]
                    && u32::from_le_bytes(r.raw[4..8].try_into().unwrap()) & (1 << 8) != 0
                    && u32::from_le_bytes(r.raw[8..12].try_into().unwrap()) == v.endpoint
                    && u64::from_le_bytes(r.raw[16..24].try_into().unwrap()) == v.guard_iova
            })
}
#[derive(Clone, Copy)]
pub struct FaultFailure {
    pub armed: Armed,
    pub control_trace: u64,
    pub control_seq: u64,
    pub point: u32,
    pub status: i64,
    pub polls: u16,
    pub observe_called: bool,
    pub observe_status: i64,
    pub actual: kernel::Observation,
    pub deadline: u64,
    pub before_clock: u64,
    pub after_clock: Option<u64>,
    pub audit_called: bool,
    pub audit_status: i64,
    pub audit: Option<kernel::FaultAuditV2>,
}
impl FaultFailure {
    pub fn canonical(&self) -> bool {
        self.armed.canonical()
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.control_trace)
            && self.control_seq > self.armed.arm_seq
            && self.control_trace != self.armed.spawn_trace
            && self.control_trace != self.armed.arm_trace
            && self.point <= 8
            && self.status < 0
            && self.polls <= 32
            && self.deadline != 0
            && (self.observe_called || (self.polls == 0 && self.observe_status == 0))
            && if !self.audit_called {
                self.audit_status == 0 && self.audit.is_none()
            } else if self.audit_status != 0 {
                self.audit_status < 0 && self.audit.is_none()
            } else {
                self.audit.is_some_and(|a| {
                    a.canonical()
                        && self.observe_called
                        && a.nonce == self.armed.nonce
                        && a.backend == self.armed.backend_incarnation
                        && a.target_pid == self.armed.pid
                        && a.endpoint == self.armed.endpoint
                        && a.records[..usize::from(a.count)]
                            .iter()
                            .all(|r| r.digest == <[u8; 32]>::from(Sha256::digest(r.raw)))
                })
            }
    }
}
#[derive(Clone, Copy)]
pub enum GpuObservationV3 {
    Armed(Armed),
    FaultObserved(FaultObserved),
    IsolationClosed(IsolationClosed),
    Failure(FaultFailure),
}
impl GpuObservationV3 {
    pub fn canonical(&self) -> bool {
        match self {
            Self::Armed(v) => v.canonical(),
            Self::FaultObserved(v) => v.canonical(),
            Self::IsolationClosed(v) => v.canonical(),
            Self::Failure(v) => v.canonical(),
        }
    }
    pub fn armed(&self) -> Armed {
        match self {
            Self::Armed(v) => *v,
            Self::FaultObserved(v) => v.armed,
            Self::IsolationClosed(v) => v.fault.armed,
            Self::Failure(v) => v.armed,
        }
    }
    pub fn ordinal(&self) -> u16 {
        match self {
            Self::Armed(_) => 0,
            Self::FaultObserved(_) => 1,
            Self::IsolationClosed(_) => 2,
            Self::Failure(_) => 3,
        }
    }
    pub fn encode(&self) -> ([u8; MAX_BYTES], usize) {
        let mut b = [0; MAX_BYTES];
        let length = match self {
            Self::Armed(_) => 144,
            Self::FaultObserved(_) => FAULT_CORE + AUDIT_BYTES,
            Self::IsolationClosed(_) => ISOLATION_CORE + AUDIT_BYTES,
            Self::Failure(_) => MAX_BYTES,
        };
        b[..4].copy_from_slice(&0x334f_5047u32.to_le_bytes());
        b[4..6].copy_from_slice(&3u16.to_le_bytes());
        b[6..8].copy_from_slice(&(length as u16).to_le_bytes());
        b[8..10].copy_from_slice(&(self.ordinal() + 1).to_le_bytes());
        b[12..16].copy_from_slice(&7u32.to_le_bytes());
        b[16..144].copy_from_slice(&self.armed().encode());
        let details = match self {
            Self::FaultObserved(v) => Some(v.details()),
            Self::IsolationClosed(v) => Some(v.fault),
            _ => None,
        };
        if let Some(v) = details {
            b[144..152].copy_from_slice(&v.control_trace.to_le_bytes());
            b[152..160].copy_from_slice(&v.control_seq.to_le_bytes());
            encode_actual(&v.actual, &mut b[160..FAULT_CORE]);
        }
        if let Self::FaultObserved(v) = self {
            encode_audit(&v.audit, &mut b[FAULT_CORE..length]);
        }
        if let Self::IsolationClosed(v) = self {
            b[FAULT_CORE..FAULT_CORE + 8].copy_from_slice(&v.control_trace.to_le_bytes());
            b[FAULT_CORE + 8..FAULT_CORE + 16].copy_from_slice(&v.control_seq.to_le_bytes());
            b[FAULT_CORE + 16..FAULT_CORE + 48].copy_from_slice(&v.before);
            b[FAULT_CORE + 48..ISOLATION_CORE].copy_from_slice(&v.after);
            encode_audit(&v.sealed_audit, &mut b[ISOLATION_CORE..length]);
        }
        if let Self::Failure(v) = self {
            b[144..152].copy_from_slice(&v.control_trace.to_le_bytes());
            b[152..160].copy_from_slice(&v.control_seq.to_le_bytes());
            if v.observe_called {
                encode_actual(&v.actual, &mut b[160..FAULT_CORE]);
            }
            let f = FAULT_CORE;
            b[f..f + 4].copy_from_slice(&v.point.to_le_bytes());
            b[f + 4..f + 8].copy_from_slice(&u32::from(v.observe_called).to_le_bytes());
            b[f + 8..f + 16].copy_from_slice(&v.status.to_le_bytes());
            b[f + 16..f + 24].copy_from_slice(&v.observe_status.to_le_bytes());
            b[f + 24..f + 26].copy_from_slice(&v.polls.to_le_bytes());
            b[f + 32..f + 40].copy_from_slice(&v.deadline.to_le_bytes());
            b[f + 40..f + 48].copy_from_slice(&v.before_clock.to_le_bytes());
            b[f + 48..f + 56].copy_from_slice(&v.after_clock.unwrap_or(0).to_le_bytes());
            b[f + 56..f + 60].copy_from_slice(&u32::from(v.after_clock.is_some()).to_le_bytes());
            b[f + 60..f + 64].copy_from_slice(&u32::from(v.audit_called).to_le_bytes());
            b[f + 64..f + 72].copy_from_slice(&v.audit_status.to_le_bytes());
            b[f + 72..f + 76].copy_from_slice(&u32::from(v.audit.is_some()).to_le_bytes());
            if let Some(a) = v.audit {
                encode_audit(&a, &mut b[FAILURE_CORE..]);
            }
        }
        (b, length)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if ![
            144,
            FAULT_CORE + AUDIT_BYTES,
            ISOLATION_CORE + AUDIT_BYTES,
            MAX_BYTES,
        ]
        .contains(&b.len())
            || b[..4] != 0x334f_5047u32.to_le_bytes()
            || b[4..6] != 3u16.to_le_bytes()
            || usize::from(u16::from_le_bytes(b[6..8].try_into().ok()?)) != b.len()
            || b[10..12] != [0; 2]
            || b[12..16] != 7u32.to_le_bytes()
        {
            return None;
        }
        let kind = u16::from_le_bytes(b[8..10].try_into().ok()?);
        let armed = Armed::decode(&b[16..144])?;
        let n = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let w = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let value = match kind {
            1 if b.len() == 144 => Self::Armed(armed),
            2 if b.len() == FAULT_CORE + AUDIT_BYTES => Self::FaultObserved(FaultObserved {
                armed,
                control_trace: n(144),
                control_seq: n(152),
                actual: decode_actual(&b[160..FAULT_CORE])?,
                audit: decode_audit(&b[FAULT_CORE..])?,
            }),
            3 if b.len() == ISOLATION_CORE + AUDIT_BYTES => {
                Self::IsolationClosed(IsolationClosed {
                    fault: FaultDetails {
                        armed,
                        control_trace: n(144),
                        control_seq: n(152),
                        actual: decode_actual(&b[160..FAULT_CORE])?,
                    },
                    control_trace: n(FAULT_CORE),
                    control_seq: n(FAULT_CORE + 8),
                    before: b[FAULT_CORE + 16..FAULT_CORE + 48].try_into().ok()?,
                    after: b[FAULT_CORE + 48..ISOLATION_CORE].try_into().ok()?,
                    sealed_audit: decode_audit(&b[ISOLATION_CORE..])?,
                })
            }
            4 if b.len() == MAX_BYTES => {
                let f = FAULT_CORE;
                if [w(f + 4), w(f + 56), w(f + 60), w(f + 72)]
                    .iter()
                    .any(|n| *n > 1)
                    || b[f + 26..f + 32]
                        .iter()
                        .chain(b[f + 76..FAILURE_CORE].iter())
                        .any(|n| *n != 0)
                    || (w(f + 4) == 0
                        && (b[160..FAULT_CORE].iter().any(|n| *n != 0)
                            || n(f + 16) != 0
                            || b[f + 24..f + 26] != [0; 2]))
                    || (w(f + 56) == 0 && n(f + 48) != 0)
                    || (w(f + 72) == 0 && b[FAILURE_CORE..].iter().any(|n| *n != 0))
                {
                    return None;
                }
                Self::Failure(FaultFailure {
                    armed,
                    control_trace: n(144),
                    control_seq: n(152),
                    actual: decode_actual(&b[160..FAULT_CORE])?,
                    point: w(f),
                    observe_called: w(f + 4) == 1,
                    status: n(f + 8) as i64,
                    observe_status: n(f + 16) as i64,
                    polls: u16::from_le_bytes(b[f + 24..f + 26].try_into().ok()?),
                    deadline: n(f + 32),
                    before_clock: n(f + 40),
                    after_clock: if w(f + 56) == 1 {
                        Some(n(f + 48))
                    } else {
                        None
                    },
                    audit_called: w(f + 60) == 1,
                    audit_status: n(f + 64) as i64,
                    audit: if w(f + 72) == 1 {
                        Some(decode_audit(&b[FAILURE_CORE..])?)
                    } else {
                        None
                    },
                })
            }
            _ => return None,
        };
        value.canonical().then_some(value)
    }
}
fn encode_audit(v: &kernel::FaultAuditV2, b: &mut [u8]) {
    b[..2].copy_from_slice(&v.version.to_le_bytes());
    b[2..4].copy_from_slice(&v.size.to_le_bytes());
    for (o, n) in [
        (4, v.flags),
        (24, v.endpoint),
        (28, v.target_pid),
        (32, v.window_state),
        (36, v.observed_present),
        (40, v.rejected_present),
        (44, v.queue_invalidated),
        (56, v.queue_rejected_used),
        (60, v.queue_rejected_head),
        (64, v.queue_rejected_len),
        (68, v.observed_ordinal),
        (72, v.rejected_ordinal),
        (76, v.queue_rejected_digest_present),
        (112, v.first_ordinal),
        (116, v.expected_count),
        (120, v.prefix_count),
        (124, v.reserved),
    ] {
        b[o..o + 4].copy_from_slice(&n.to_le_bytes());
    }
    for (o, n) in [(8, v.nonce), (16, v.backend)] {
        b[o..o + 8].copy_from_slice(&n.to_le_bytes());
    }
    for (o, n) in [
        (48, v.last_used),
        (50, v.count),
        (52, v.capacity),
        (54, v.queue_rejected_present),
    ] {
        b[o..o + 2].copy_from_slice(&n.to_le_bytes());
    }
    b[80..112].copy_from_slice(&v.queue_rejected_digest);
    for (i, r) in v.records.iter().enumerate() {
        let o = 128 + i * 72;
        b[o..o + 8].copy_from_slice(&r.backend.to_le_bytes());
        b[o + 8..o + 10].copy_from_slice(&r.ordinal.to_le_bytes());
        b[o + 10..o + 12].copy_from_slice(&r.head.to_le_bytes());
        b[o + 12..o + 16].copy_from_slice(&r.reserved.to_le_bytes());
        b[o + 16..o + 40].copy_from_slice(&r.raw);
        b[o + 40..o + 72].copy_from_slice(&r.digest);
    }
}
fn decode_audit(b: &[u8]) -> Option<kernel::FaultAuditV2> {
    if b.len() != AUDIT_BYTES {
        return None;
    }
    let u16at = |o| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
    let u32at = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u64at = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let mut v = kernel::FaultAuditV2 {
        version: u16at(0),
        size: u16at(2),
        flags: u32at(4),
        nonce: u64at(8),
        backend: u64at(16),
        endpoint: u32at(24),
        target_pid: u32at(28),
        window_state: u32at(32),
        observed_present: u32at(36),
        rejected_present: u32at(40),
        queue_invalidated: u32at(44),
        last_used: u16at(48),
        count: u16at(50),
        capacity: u16at(52),
        queue_rejected_present: u16at(54),
        queue_rejected_used: u32at(56),
        queue_rejected_head: u32at(60),
        queue_rejected_len: u32at(64),
        observed_ordinal: u32at(68),
        rejected_ordinal: u32at(72),
        queue_rejected_digest_present: u32at(76),
        queue_rejected_digest: b[80..112].try_into().ok()?,
        first_ordinal: u32at(112),
        expected_count: u32at(116),
        prefix_count: u32at(120),
        reserved: u32at(124),
        ..kernel::FaultAuditV2::default()
    };
    for (i, r) in v.records.iter_mut().enumerate() {
        let o = 128 + i * 72;
        *r = kernel::FaultAuditRecordV1 {
            backend: u64at(o),
            ordinal: u16at(o + 8),
            head: u16at(o + 10),
            reserved: u32at(o + 12),
            raw: b[o + 16..o + 40].try_into().ok()?,
            digest: b[o + 40..o + 72].try_into().ok()?,
        };
    }
    v.canonical().then_some(v)
}
fn encode_actual(v: &kernel::Observation, b: &mut [u8]) {
    b[..2].copy_from_slice(&v.version.to_le_bytes());
    b[2..4].copy_from_slice(&v.size.to_le_bytes());
    for (o, n) in [
        (4, v.flags),
        (8, v.phase),
        (12, v.window_state),
        (48, v.endpoint),
        (52, v.target_pid),
        (56, v.expected_terminal_ordinal),
        (60, v.actual_ordinal),
        (64, v.actual_head),
        (68, v.fault_reason),
        (72, v.fault_flags),
        (76, v.address_valid),
        (144, v.first_ordinal),
        (148, v.expected_count),
        (152, v.prefix_count),
        (156, v.last_record_present),
        (160, v.reserved[0]),
        (164, v.reserved[1]),
        (168, v.reserved[2]),
        (172, v.reserved[3]),
    ] {
        b[o..o + 4].copy_from_slice(&n.to_le_bytes());
    }
    for (o, n) in [
        (16, v.nonce),
        (24, v.backend_incarnation),
        (32, v.projection_generation),
        (40, v.guard_iova),
        (80, v.actual_address),
    ] {
        b[o..o + 8].copy_from_slice(&n.to_le_bytes());
    }
    b[88..112].copy_from_slice(&v.raw_fault);
    b[112..144].copy_from_slice(&v.fault_digest);
}
fn decode_actual(b: &[u8]) -> Option<kernel::Observation> {
    if b.len() != ACTUAL_BYTES {
        return None;
    }
    let n = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let w = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    Some(kernel::Observation {
        version: u16::from_le_bytes(b[..2].try_into().ok()?),
        size: u16::from_le_bytes(b[2..4].try_into().ok()?),
        flags: w(4),
        phase: w(8),
        window_state: w(12),
        nonce: n(16),
        backend_incarnation: n(24),
        projection_generation: n(32),
        guard_iova: n(40),
        endpoint: w(48),
        target_pid: w(52),
        expected_terminal_ordinal: w(56),
        actual_ordinal: w(60),
        actual_head: w(64),
        fault_reason: w(68),
        fault_flags: w(72),
        address_valid: w(76),
        actual_address: n(80),
        raw_fault: b[88..112].try_into().ok()?,
        fault_digest: b[112..144].try_into().ok()?,
        first_ordinal: w(144),
        expected_count: w(148),
        prefix_count: w(152),
        last_record_present: w(156),
        reserved: [w(160), w(164), w(168), w(172)],
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Armed, FaultObserved, IsolationClosed, FaultFailure) {
        let armed = Armed {
            pid: 0x1007,
            spawn_trace: (1 << 63) | 7,
            spawn_seq: 7,
            image: [3; 32],
            arm_trace: (1 << 63) | 8,
            arm_seq: 8,
            nonce: 1,
            backend_incarnation: 2,
            projection_generation: 3,
            guard_iova: 0x40001000,
            endpoint: 24,
        };
        let mut actual = kernel::Observation {
            version: kernel::VERSION,
            size: 176,
            flags: 7,
            phase: kernel::ARMED,
            window_state: kernel::WINDOW_PREFIX_COMPLETE,
            nonce: armed.nonce,
            backend_incarnation: armed.backend_incarnation,
            projection_generation: armed.projection_generation,
            guard_iova: armed.guard_iova,
            endpoint: armed.endpoint,
            target_pid: armed.pid,
            first_ordinal: 1,
            expected_count: 2,
            prefix_count: 2,
            last_record_present: 1,
            expected_terminal_ordinal: 2,
            actual_ordinal: 2,
            actual_head: 8,
            fault_reason: 2,
            fault_flags: 1 << 8,
            address_valid: 1,
            actual_address: armed.guard_iova,
            ..kernel::Observation::default()
        };
        actual.raw_fault[0] = 2;
        actual.raw_fault[4..8].copy_from_slice(&actual.fault_flags.to_le_bytes());
        actual.raw_fault[8..12].copy_from_slice(&armed.endpoint.to_le_bytes());
        actual.raw_fault[16..24].copy_from_slice(&armed.guard_iova.to_le_bytes());
        actual.fault_digest = Sha256::digest(actual.raw_fault).into();
        let mut audit = kernel::FaultAuditV2 {
            version: kernel::VERSION,
            size: AUDIT_BYTES as u16,
            flags: 7,
            nonce: armed.nonce,
            backend: armed.backend_incarnation,
            endpoint: armed.endpoint,
            target_pid: armed.pid,
            window_state: kernel::WINDOW_PREFIX_COMPLETE,
            observed_present: 1,
            observed_ordinal: 2,
            count: 2,
            last_used: 2,
            capacity: 32,
            first_ordinal: 1,
            expected_count: 2,
            prefix_count: 2,
            ..kernel::FaultAuditV2::default()
        };
        for (i, r) in audit.records.iter_mut().take(2).enumerate() {
            *r = kernel::FaultAuditRecordV1 {
                backend: armed.backend_incarnation,
                ordinal: i as u16 + 1,
                head: i as u16 + 7,
                raw: actual.raw_fault,
                digest: actual.fault_digest,
                ..kernel::FaultAuditRecordV1::default()
            };
        }
        let fault = FaultObserved {
            armed,
            control_trace: (1 << 63) | 9,
            control_seq: 9,
            actual,
            audit,
        };
        let mut sealed_audit = audit;
        sealed_audit.window_state = kernel::WINDOW_CLOSED_SEALED;
        let isolation = IsolationClosed {
            fault: fault.details(),
            control_trace: (1 << 63) | 10,
            control_seq: 10,
            before: [4; 32],
            after: [4; 32],
            sealed_audit,
        };
        let failure = FaultFailure {
            armed,
            control_trace: (1 << 63) | 9,
            control_seq: 9,
            point: 3,
            status: -5,
            polls: 1,
            observe_called: true,
            observe_status: 0,
            actual,
            deadline: 2000,
            before_clock: 1001,
            after_clock: Some(1002),
            audit_called: true,
            audit_status: 0,
            audit: Some(audit),
        };
        (armed, fault, isolation, failure)
    }
    #[test]
    fn v3_roundtrips_full_prefix_and_closed_audit_without_legacy_decode() {
        let (armed, fault, isolation, failure) = fixture();
        assert!(isolation.matches_fault(&fault));
        for value in [
            GpuObservationV3::Armed(armed),
            GpuObservationV3::FaultObserved(fault),
            GpuObservationV3::IsolationClosed(isolation),
            GpuObservationV3::Failure(failure),
        ] {
            let (bytes, n) = value.encode();
            assert_eq!(
                GpuObservationV3::decode(&bytes[..n]).unwrap().encode(),
                (bytes, n)
            );
            for offset in [0, 4, 6, 8, 10, 12] {
                let mut bad = bytes;
                bad[offset] ^= 1;
                assert!(GpuObservationV3::decode(&bad[..n]).is_none());
            }
            let mut old = bytes;
            old[..4].copy_from_slice(&0x324f_5047u32.to_le_bytes());
            old[4..6].copy_from_slice(&2u16.to_le_bytes());
            assert!(GpuObservationV3::decode(&old[..n]).is_none());
        }
        assert!(GpuObservationV3::decode(&armed.encode()).is_none());
    }
    #[test]
    fn corrupted_first_record_is_rejected_even_when_terminal_raw_is_valid() {
        let (_, fault, _, _) = fixture();
        for case in 0..9 {
            let mut bad = fault;
            match case {
                0 => bad.audit.records[0].raw[0] = 1,
                1 => bad.audit.records[0].head = bad.audit.records[1].head,
                2 => bad.audit.records[0].ordinal = 2,
                3 => bad.audit.records[0].digest[0] ^= 1,
                4 => bad.audit.records[0].raw[8] ^= 1,
                5 => bad.audit.records[0].raw[16] ^= 1,
                6 => bad.audit.records[0].raw[12] = 1,
                7 => bad.audit.expected_count = 3,
                _ => bad.audit.records[2] = bad.audit.records[0],
            }
            if matches!(case, 0 | 4 | 5) {
                bad.audit.records[0].digest = Sha256::digest(bad.audit.records[0].raw).into();
            }
            let (bytes, n) = GpuObservationV3::FaultObserved(bad).encode();
            assert!(
                GpuObservationV3::decode(&bytes[..n]).is_none(),
                "case {case}"
            );
        }
    }
    #[test]
    fn partial_prefix_and_unsealed_audit_cannot_close_isolation() {
        let (_, fault, isolation, _) = fixture();
        let mut partial = fault;
        partial.actual.window_state = kernel::WINDOW_PARTIAL;
        partial.actual.prefix_count = 1;
        partial.actual.actual_ordinal = 1;
        assert!(!partial.canonical());
        let mut open = isolation;
        open.sealed_audit.window_state = kernel::WINDOW_PREFIX_COMPLETE;
        assert!(!open.canonical());
        let mut changed = isolation;
        changed.sealed_audit.records[0].head = 6;
        assert!(changed.canonical());
        assert!(
            !changed.matches_fault(&fault),
            "the original full prefix must remain identical"
        );
        let mut guard = isolation;
        guard.after[0] ^= 1;
        assert!(!guard.canonical());
    }
    #[test]
    fn omitted_or_old_audit_layout_is_rejected() {
        let (_, fault, _, _) = fixture();
        let (bytes, n) = GpuObservationV3::FaultObserved(fault).encode();
        assert_eq!(n, 2768);
        assert!(GpuObservationV3::decode(&bytes[..FAULT_CORE]).is_none());
        let mut bad = bytes;
        bad[FAULT_CORE..FAULT_CORE + 2].copy_from_slice(&1u16.to_le_bytes());
        assert!(GpuObservationV3::decode(&bad[..n]).is_none());
    }
    #[test]
    fn failure_preserves_absence_and_actual_retained_invalidated_batch() {
        let (_, _, _, failure) = fixture();
        let absent = FaultFailure {
            observe_called: false,
            observe_status: 0,
            polls: 0,
            actual: kernel::Observation::default(),
            audit_called: false,
            audit_status: 0,
            audit: None,
            ..failure
        };
        let (bytes, n) = GpuObservationV3::Failure(absent).encode();
        assert_eq!(n, MAX_BYTES);
        assert!(GpuObservationV3::decode(&bytes[..n]).is_some());
        for offset in [160, FAULT_CORE + 16, FAULT_CORE + 24, FAILURE_CORE] {
            let mut bad = bytes;
            bad[offset] = 1;
            assert!(GpuObservationV3::decode(&bad[..n]).is_none());
        }
        let mut audited = failure;
        let mut audit = audited.audit.unwrap();
        audit.window_state = kernel::WINDOW_INVALIDATED;
        audit.rejected_present = 1;
        audit.rejected_ordinal = 2;
        audit.queue_invalidated = 1;
        audited.audit = Some(audit);
        let (bytes, n) = GpuObservationV3::Failure(audited).encode();
        assert!(GpuObservationV3::decode(&bytes[..n]).is_some());
    }
}
