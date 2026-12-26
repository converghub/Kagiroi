//! Fixed parent-side diagnostic, never retirement authority. Current progress
//! is a point observation; retained rows describe completed local service calls.
//! Missing/contended/writing data is unobserved, not proof of non-execution.
use core::{
    cell::Cell,
    sync::atomic::{AtomicU64, Ordering, fence},
};

pub const SYMBOL: &str = "KAGIROI_INPUT_PARENT_SERVICE_DIAGNOSTIC_V2";
pub const BYTES: usize = 640;
pub const ALIGN: usize = 64;
pub const HEADER_BYTES: usize = 128;
pub const RECORD_BYTES: usize = 256;
pub const VERSION: u64 = 2;
pub const MAGIC: u64 = u64::from_le_bytes(*b"KIPSD002");
const MAX_CALL: u64 = u64::MAX >> 8;
pub const OWNER: u64 = 1;
pub const ROOT: u64 = 2;
pub const LEASE: u64 = 4;
pub const SEQUENCE: u64 = 8;
pub const PROTOCOL: u64 = 16;
pub const WINDOW: u64 = 32;
pub const RAW: u64 = 64;
pub const STOP: u64 = 128;
pub const STOP_CANDIDATE: u64 = 1;
pub const STOP_VALIDATED: u64 = 2;
pub const STOP_ACK_MATCHED: u64 = 4;
pub const STOP_ACK_CONSUMED: u64 = 8;
pub const FINAL_OBSERVED: u64 = 16;
pub const FINAL_PUBLISHED: u64 = 32;
pub const STOP_FRONTIER: u64 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
    Entry = 1,
    Witness,
    Receiver,
    DeviceGuards,
    DeviceFence,
    Baselines,
    PositiveWindow,
    OwnerAbsent,
    Owner,
    Protocol,
    StopSequence,
    StopRoot,
    StopIncarnation,
    StopRecord,
    StopDecode,
    StopChallenge,
    StopBinding,
    StopAck,
    StopConsumed,
    Poll,
    EventObserve,
    ExactRoot,
    Withdraw,
    Projection,
    StopQueues,
    CancelDevices,
    RetireMmio,
    RetireRam,
    Activation,
    Controller,
    EventSignal,
    FinalRecord,
    FinalDecode,
    FinalAck,
    FinalConsumed,
    FinalPublish,
}
impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::Witness => "witness",
            Self::Receiver => "receiver",
            Self::DeviceGuards => "device_guards",
            Self::DeviceFence => "device_fence",
            Self::Baselines => "baselines",
            Self::PositiveWindow => "positive_window",
            Self::OwnerAbsent => "owner_absent",
            Self::Owner => "owner",
            Self::Protocol => "protocol",
            Self::StopSequence => "stop_sequence",
            Self::StopRoot => "stop_root",
            Self::StopIncarnation => "stop_incarnation",
            Self::StopRecord => "stop_record",
            Self::StopDecode => "stop_decode",
            Self::StopChallenge => "stop_challenge",
            Self::StopBinding => "stop_binding",
            Self::StopAck => "stop_ack",
            Self::StopConsumed => "stop_consumed",
            Self::Poll => "poll",
            Self::EventObserve => "event_observe",
            Self::ExactRoot => "exact_root",
            Self::Withdraw => "withdraw",
            Self::Projection => "projection",
            Self::StopQueues => "stop_queues",
            Self::CancelDevices => "cancel_devices",
            Self::RetireMmio => "retire_mmio",
            Self::RetireRam => "retire_ram",
            Self::Activation => "activation",
            Self::Controller => "controller",
            Self::EventSignal => "event_signal",
            Self::FinalRecord => "final_record",
            Self::FinalDecode => "final_decode",
            Self::FinalAck => "final_ack",
            Self::FinalConsumed => "final_consumed",
            Self::FinalPublish => "final_publish",
        }
    }
    fn decode(v: u64) -> Option<Self> {
        const ALL: [Stage; 36] = [
            Stage::Entry,
            Stage::Witness,
            Stage::Receiver,
            Stage::DeviceGuards,
            Stage::DeviceFence,
            Stage::Baselines,
            Stage::PositiveWindow,
            Stage::OwnerAbsent,
            Stage::Owner,
            Stage::Protocol,
            Stage::StopSequence,
            Stage::StopRoot,
            Stage::StopIncarnation,
            Stage::StopRecord,
            Stage::StopDecode,
            Stage::StopChallenge,
            Stage::StopBinding,
            Stage::StopAck,
            Stage::StopConsumed,
            Stage::Poll,
            Stage::EventObserve,
            Stage::ExactRoot,
            Stage::Withdraw,
            Stage::Projection,
            Stage::StopQueues,
            Stage::CancelDevices,
            Stage::RetireMmio,
            Stage::RetireRam,
            Stage::Activation,
            Stage::Controller,
            Stage::EventSignal,
            Stage::FinalRecord,
            Stage::FinalDecode,
            Stage::FinalAck,
            Stage::FinalConsumed,
            Stage::FinalPublish,
        ];
        v.checked_sub(1).and_then(|i| ALL.get(i as usize)).copied()
    }
}
/// Stable codes; unrelated to the Rust discriminants or projected syscall errno.
pub fn error_code(e: crate::Error) -> u64 {
    match e {
        crate::Error::InvalidArgument => 1,
        crate::Error::PermissionDenied => 2,
        crate::Error::NotFound => 3,
        crate::Error::WouldBlock => 4,
        crate::Error::IOError => 5,
    }
}
pub fn error_name(code: u64) -> Option<&'static str> {
    match code {
        0 => None,
        1 => Some("invalid_argument"),
        2 => Some("permission_denied"),
        3 => Some("not_found"),
        4 => Some("would_block"),
        5 => Some("io_error"),
        6 => Some("unit_error"),
        _ => None,
    }
}
const PROJECTION_FAILURE: u64 = 256;
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionFailureKind {
    InvalidScope = 1,
    Replay = 2,
    NotReady = 3,
    Unknown = 4,
    DescriptorMismatch = 5,
}
impl ProjectionFailureKind {
    pub fn decode(v: u64) -> Option<Self> {
        Some(match v {
            1 => Self::InvalidScope,
            2 => Self::Replay,
            3 => Self::NotReady,
            4 => Self::Unknown,
            5 => Self::DescriptorMismatch,
            _ => return None,
        })
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::InvalidScope => "invalid_scope",
            Self::Replay => "replay",
            Self::NotReady => "not_ready",
            Self::Unknown => "unknown",
            Self::DescriptorMismatch => "descriptor_mismatch",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CounterWindow {
    pub before: u64,
    pub after: u64,
    pub frequency: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionCall {
    pub slot: u8,
    pub operation: u64,
    pub input: u64,
    pub iommu_root: u32,
    pub endpoint: u32,
    pub target_root: u32,
    pub generation: u64,
    pub status: i64,
    pub window: Option<CounterWindow>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionFailure {
    pub kind: ProjectionFailureKind,
    pub status: Option<i64>,
    pub call: Option<ProjectionCall>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    words: [u64; 32],
}
impl Record {
    pub fn words(&self) -> &[u64; 32] {
        &self.words
    }
    pub fn call(&self) -> u64 {
        self.words[0]
    }
    pub fn stage(&self) -> Stage {
        Stage::decode(self.words[1]).expect("validated diagnostic stage")
    }
    pub fn result(&self) -> u64 {
        self.words[2]
    }
    pub fn error(&self) -> u64 {
        self.words[3]
    }
    pub fn present(&self, bit: u64) -> bool {
        self.words[4] & bit != 0
    }
    fn terminal_owner_scope(&self) -> bool {
        self.words[4] & (OWNER | LEASE) == (OWNER | LEASE) && self.words[22] & STOP_FRONTIER != 0
    }
    pub fn projection_failure(&self) -> Option<ProjectionFailure> {
        if !self.present(PROJECTION_FAILURE) {
            return None;
        }
        let w = &self.words;
        let kind = ProjectionFailureKind::decode(w[24] & 255)?;
        let call = if w[24] & (1 << 24) != 0 {
            Some(ProjectionCall {
                slot: (((w[24] >> 8) & 255) - 1) as u8,
                operation: (w[24] >> 16) & 255,
                input: w[25],
                iommu_root: w[26] as u32,
                endpoint: (w[26] >> 32) as u32,
                target_root: w[27] as u32,
                generation: w[28],
                status: w[13] as i64,
                window: (w[24] & (1 << 25) != 0).then_some(CounterWindow {
                    before: w[29],
                    after: w[30],
                    frequency: w[31],
                }),
            })
        } else {
            None
        };
        Some(ProjectionFailure {
            kind,
            status: self.present(RAW).then_some(w[13] as i64),
            call,
        })
    }
    fn valid(&self) -> bool {
        let w = &self.words;
        if w[0] == 0
            || w[0] > MAX_CALL
            || Stage::decode(w[1]).is_none()
            || !(1..=4).contains(&w[2])
            || w[3] > 6
            || ((w[2] == 3) != (1..=5).contains(&w[3]))
            || ((w[2] == 4) != (w[3] == 6))
            || w[4] & !511 != 0
            || w[22] & !127 != 0
            || w[23] != 0
        {
            return false;
        }
        for (bit, range) in [
            (OWNER, 5..8),
            (ROOT, 8..9),
            (LEASE, 9..10),
            (SEQUENCE, 10..11),
            (PROTOCOL, 11..12),
            (WINDOW, 12..13),
            (RAW, 13..14),
            (OWNER, 14..18),
            (STOP, 18..22),
        ] {
            if !self.present(bit) && w[range].iter().any(|v| *v != 0) {
                return false;
            }
        }
        if self.present(OWNER)
            && (w[5] == 0
                || w[5] > u32::MAX as u64
                || w[6] == 0
                || w[6] > u32::MAX as u64
                || w[7] > u32::MAX as u64
                || w[14..18].iter().all(|v| *v == 0))
        {
            return false;
        }
        if self.present(ROOT) && (w[8] == 0 || w[8] > u32::MAX as u64) {
            return false;
        }
        if self.present(LEASE) && w[9] == 0 {
            return false;
        }
        if self.present(PROTOCOL) && !(1..=12).contains(&w[11]) {
            return false;
        }
        if self.present(WINDOW) && !(1..=8).contains(&w[12]) {
            return false;
        }
        if self.present(STOP) != (w[22] & STOP_CANDIDATE != 0) {
            return false;
        }
        if self.present(STOP) && (!self.terminal_owner_scope() || w[18..22].iter().all(|v| *v == 0))
        {
            return false;
        }
        if w[22] & STOP_FRONTIER != 0 && !self.terminal_owner_scope() {
            return false;
        }
        if w[22] & STOP_CANDIDATE != 0 && w[22] & STOP_FRONTIER == 0 {
            return false;
        }
        if w[22] & STOP_VALIDATED != 0 && w[22] & STOP_CANDIDATE == 0 {
            return false;
        }
        if w[22] & STOP_ACK_MATCHED != 0 && w[22] & STOP_VALIDATED == 0 {
            return false;
        }
        if w[22] & STOP_ACK_CONSUMED != 0 && w[22] & STOP_ACK_MATCHED == 0 {
            return false;
        }
        if w[22] & FINAL_OBSERVED != 0 && w[22] & STOP_ACK_CONSUMED == 0 {
            return false;
        }
        if w[22] & FINAL_PUBLISHED != 0 && w[22] & FINAL_OBSERVED == 0 {
            return false;
        }
        if !self.present(PROJECTION_FAILURE) {
            if w[24..].iter().any(|v| *v != 0) {
                return false;
            }
        } else {
            if self.stage() != Stage::Projection
                || self.result() != 3
                || self.error() != 5
                || w[24] & !0x03ff_ffff != 0
            {
                return false;
            }
            let Some(kind) = ProjectionFailureKind::decode(w[24] & 255) else {
                return false;
            };
            let has_call = w[24] & (1 << 24) != 0;
            if has_call && kind != ProjectionFailureKind::Unknown {
                return false;
            }
            if kind == ProjectionFailureKind::Unknown {
                if !self.present(RAW) || w[13] == 0 {
                    return false;
                }
            } else if self.present(RAW) {
                return false;
            }
            if has_call {
                if !self.present(RAW)
                    || w[13] == 0
                    || !(1..=3).contains(&((w[24] >> 8) & 255))
                    || (w[24] >> 16) & 255 != abi::endpoint_mmio::UNPROJECT as u64
                    || w[25] == 0
                    || w[26] as u32 == 0
                    || (w[26] >> 32) == 0
                    || w[27] == 0
                    || w[27] > u32::MAX as u64
                    || w[28] == 0
                {
                    return false;
                }
            } else if w[24] & !255 != 0 || w[25..].iter().any(|v| *v != 0) {
                return false;
            }
            if w[24] & (1 << 25) != 0 {
                if w[31] == 0 || w[30] < w[29] {
                    return false;
                }
            } else if w[29..].iter().any(|v| *v != 0) {
                return false;
            }
        }
        true
    }
}
/// Every word is atomic: concurrent/torn diagnostic readers never create UB.
#[repr(C, align(64))]
pub struct Memory {
    words: [AtomicU64; 80],
}
const _: () =
    assert!(core::mem::size_of::<Memory>() == BYTES && core::mem::align_of::<Memory>() == ALIGN);
impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}
impl Memory {
    pub const fn new() -> Self {
        let mut w = [const { AtomicU64::new(0) }; 80];
        w[1] = AtomicU64::new(MAGIC);
        w[2] = AtomicU64::new(VERSION);
        w[3] = AtomicU64::new(BYTES as u64);
        w[4] = AtomicU64::new(RECORD_BYTES as u64);
        Self { words: w }
    }
    // A single CAS only. A failed update can undercount; even loss can undercount
    // under contention. No spin, heap allocation, callback, or hidden retry.
    fn increment(&self, index: usize, max: u64) -> Option<u64> {
        let v = self.words[index].load(Ordering::Relaxed);
        let next = v.checked_add(1).filter(|n| *n <= max)?;
        self.words[index]
            .compare_exchange(v, next, Ordering::Relaxed, Ordering::Relaxed)
            .ok()
            .map(|_| next)
    }
    fn lost(&self) {
        let _ = self.increment(9, u64::MAX);
    }
    pub fn attempt(&self) -> Attempt<'_> {
        let call = self.increment(5, MAX_CALL).unwrap_or_else(|| {
            self.lost();
            if self.words[5].load(Ordering::Relaxed) == MAX_CALL {
                let _ = self.increment(10, u64::MAX);
            }
            0
        });
        let mut record = Record { words: [0; 32] };
        record.words[0] = call;
        record.words[1] = Stage::Entry as u64;
        let a = Attempt {
            memory: self,
            record: Cell::new(record),
        };
        a.stage(Stage::Entry);
        a
    }
    fn retain(&self, record: Record) {
        if !record.valid() {
            self.lost();
            return;
        }
        let revision = self.words[0].load(Ordering::Acquire);
        let Some(next) = revision.checked_add(2) else {
            let _ = self.increment(10, u64::MAX);
            return;
        };
        if revision & 1 != 0
            || self.words[0]
                .compare_exchange(revision, revision + 1, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            self.lost();
            return;
        }
        // Ignore call number only. The stable final pending key, including the
        // semantic stage/owner/phase, is compared after the whole call finishes.
        let same = self.words[12].load(Ordering::Relaxed) == 1
            && (1..32).all(|i| self.words[16 + i].load(Ordering::Relaxed) == record.words[i]);
        if !same {
            self.store_record(16, record);
            self.words[12].store(1, Ordering::Relaxed);
        }
        if record.error() != 0
            && record.terminal_owner_scope()
            && self.words[13].load(Ordering::Relaxed) == 0
        {
            self.store_record(48, record);
            self.words[13].store(1, Ordering::Relaxed);
        }
        self.words[0].store(next, Ordering::Release);
    }
    fn store_record(&self, start: usize, record: Record) {
        for (i, v) in record.words.into_iter().enumerate() {
            self.words[start + i].store(v, Ordering::Relaxed)
        }
        let _ = self.increment(11, u64::MAX);
    }
    pub fn snapshot(&self) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        let first = self.words[0].load(Ordering::Acquire);
        for (i, v) in self.words.iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&v.load(Ordering::Relaxed).to_le_bytes())
        }
        fence(Ordering::Acquire);
        if first != self.words[0].load(Ordering::Acquire) {
            b[..8].copy_from_slice(&1u64.to_le_bytes())
        }
        b
    }
}
/// Call-local values only. There is deliberately no Drop publication/flush.
pub struct Attempt<'a> {
    memory: &'a Memory,
    record: Cell<Record>,
}
impl Attempt<'_> {
    fn update(&self, f: impl FnOnce(&mut Record)) {
        let mut r = self.record.get();
        f(&mut r);
        self.record.set(r)
    }
    pub fn stage(&self, stage: Stage) {
        self.update(|r| r.words[1] = stage as u64);
        let call = self.record.get().call();
        if call != 0 {
            self.memory.words[6].store((call << 8) | stage as u64, Ordering::Relaxed)
        }
    }
    pub fn owner(&self, grant: abi::input_lifecycle::InputLifecycleGrantV1) {
        self.update(|r| {
            r.words[4] |= OWNER;
            r.words[5] = grant.grantor_pid as u64;
            r.words[6] = grant.target_pid as u64;
            r.words[7] = grant.target_namespace as u64;
            put_digest(&mut r.words[14..18], grant.binding_set_digest.0)
        });
    }
    pub fn owner_tuple(
        &self,
        parent: u32,
        target: u32,
        namespace: u32,
        digest: abi::proof::Digest256,
    ) {
        self.update(|r| {
            r.words[4] |= OWNER;
            r.words[5] = parent as u64;
            r.words[6] = target as u64;
            r.words[7] = namespace as u64;
            put_digest(&mut r.words[14..18], digest.0)
        });
    }
    pub fn root(&self, public_resource: u32) {
        self.update(|r| {
            r.words[4] |= ROOT;
            r.words[8] = public_resource as u64
        })
    }
    pub fn lease(&self, generation: u64) {
        self.update(|r| {
            r.words[4] |= LEASE;
            r.words[9] = generation
        })
    }
    pub fn sequence(&self, sequence: u64) {
        self.update(|r| {
            r.words[4] |= SEQUENCE;
            r.words[10] = sequence
        })
    }
    pub fn protocol_phase(&self, phase: crate::input_lifecycle::ParentPhaseV1) {
        use crate::input_lifecycle::ParentPhaseV1 as P;
        let code = match phase {
            P::Prepared => 1,
            P::Bound => 2,
            P::Publishing => 3,
            P::PublicationRejected => 4,
            P::Withdrawing => 5,
            P::Withdrawn => 6,
            P::AwaitRequest => 7,
            P::PollPending => 8,
            P::RetirePending => 9,
            P::AckPending => 10,
            P::Completed => 11,
            P::Quarantined => 12,
        };
        self.update(|r| {
            r.words[4] |= PROTOCOL;
            r.words[11] = code
        });
    }
    pub fn window_phase(&self, code: u64) {
        self.update(|r| {
            r.words[4] |= WINDOW;
            r.words[12] = code
        })
    }
    pub fn raw_status(&self, status: isize) {
        self.update(|r| {
            r.words[4] |= RAW;
            r.words[13] = status as i64 as u64
        })
    }
    pub fn projection_failure(&self, failure: ProjectionFailure) {
        self.update(|r| {
            r.words[4] |= PROJECTION_FAILURE;
            r.words[24] = failure.kind as u64;
            if let Some(status) = failure.status {
                r.words[4] |= RAW;
                r.words[13] = status as u64;
            }
            if let Some(call) = failure.call {
                r.words[24] |=
                    (1 << 24) | ((u64::from(call.slot) + 1) << 8) | (call.operation << 16);
                r.words[25] = call.input;
                r.words[26] = u64::from(call.iommu_root) | (u64::from(call.endpoint) << 32);
                r.words[27] = u64::from(call.target_root);
                r.words[28] = call.generation;
                r.words[4] |= RAW;
                r.words[13] = call.status as u64;
                if let Some(window) = call.window {
                    r.words[24] |= 1 << 25;
                    r.words[29] = window.before;
                    r.words[30] = window.after;
                    r.words[31] = window.frequency;
                }
            }
        });
    }
    pub fn stopped(&self, digest: abi::proof::Digest256) {
        self.update(|r| {
            r.words[4] |= STOP;
            r.words[22] |= STOP_CANDIDATE | STOP_FRONTIER;
            put_digest(&mut r.words[18..22], digest.0)
        });
    }
    pub fn flags(&self, flags: u64) {
        self.update(|r| r.words[22] |= flags)
    }
    pub fn unit_error(&self) {
        self.update(|r| {
            r.words[2] = 4;
            r.words[3] = 6
        })
    }
    /// Record an intermediate unit failure even if the original API returns a
    /// bool. The public caller still returns its original value unchanged.
    pub fn finish(&self, result: crate::Result<bool>) {
        self.update(|r| match result {
            Err(e) => {
                r.words[2] = 3;
                r.words[3] = error_code(e)
            }
            Ok(v) if r.words[3] == 0 => r.words[2] = if v { 2 } else { 1 },
            _ => {}
        });
        let r = self.record.get();
        if r.call() == 0 {
            return;
        }
        if r.result() == 1 {
            let _ = self.memory.increment(7, u64::MAX);
        }
        if r.error() != 0 && !r.terminal_owner_scope() {
            let _ = self.memory.increment(8, u64::MAX);
        }
        if r.result() == 2 {
            let _ = self.memory.increment(14, u64::MAX);
        }
        self.memory.retain(r);
        let current = (r.call() << 8) | r.words[1];
        let _ = self.memory.words[6].compare_exchange(
            current,
            current | 128,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
}
fn put_digest(to: &mut [u64], bytes: [u8; 32]) {
    for (i, c) in bytes.chunks_exact(8).enumerate() {
        to[i] = u64::from_le_bytes(c.try_into().expect("digest word"))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub revision: u64,
    pub calls: u64,
    pub current: Option<(u64, Stage)>,
    pub current_return_observed: bool,
    pub pending: u64,
    pub unscoped_errors: u64,
    pub loss: u64,
    pub overflow: u64,
    pub full_record_writes: u64,
    pub completed: u64,
    pub latest: Option<Record>,
    pub first_terminal_owner_error: Option<Record>,
}
pub fn decode(bytes: &[u8]) -> Result<Snapshot, &'static str> {
    if bytes.len() != BYTES {
        return Err("PARENT_DIAGNOSTIC_SIZE");
    }
    let mut w = [0u64; 80];
    for (i, c) in bytes.chunks_exact(8).enumerate() {
        w[i] = u64::from_le_bytes(c.try_into().map_err(|_| "PARENT_DIAGNOSTIC_WORD")?)
    }
    if w[1] != MAGIC
        || w[2] != VERSION
        || w[3] != BYTES as u64
        || w[4] != RECORD_BYTES as u64
        || w[15] != 0
    {
        return Err("PARENT_DIAGNOSTIC_HEADER");
    }
    if w[0] & 1 != 0 {
        return Err("PARENT_DIAGNOSTIC_WRITING");
    }
    if w[5] > MAX_CALL || w[12] > 1 || w[13] > 1 {
        return Err("PARENT_DIAGNOSTIC_TAG");
    }
    let current = if w[6] == 0 {
        None
    } else {
        let call = w[6] >> 8;
        let stage = Stage::decode(w[6] & 127).ok_or("PARENT_DIAGNOSTIC_STAGE")?;
        if call == 0 || call > w[5] {
            return Err("PARENT_DIAGNOSTIC_CALL");
        };
        Some((call, stage))
    };
    let row = |start: usize, present: bool| -> Result<Option<Record>, &'static str> {
        let mut words = [0; 32];
        words.copy_from_slice(&w[start..start + 32]);
        let r = Record { words };
        if !present {
            if words.iter().any(|v| *v != 0) {
                return Err("PARENT_DIAGNOSTIC_ABSENT_ROW");
            };
            return Ok(None);
        }
        if !r.valid() || r.call() > w[5] {
            return Err("PARENT_DIAGNOSTIC_RECORD");
        };
        Ok(Some(r))
    };
    let latest = row(16, w[12] == 1)?;
    let first = row(48, w[13] == 1)?;
    if first.is_some_and(|r| r.error() == 0 || !r.terminal_owner_scope()) {
        return Err("PARENT_DIAGNOSTIC_FIRST_SCOPE");
    }
    Ok(Snapshot {
        revision: w[0],
        calls: w[5],
        current,
        current_return_observed: w[6] & 128 != 0,
        pending: w[7],
        unscoped_errors: w[8],
        loss: w[9],
        overflow: w[10],
        full_record_writes: w[11],
        completed: w[14],
        latest,
        first_terminal_owner_error: first,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn grant() -> abi::input_lifecycle::InputLifecycleGrantV1 {
        abi::input_lifecycle::InputLifecycleGrantV1 {
            grantor_pid: 1,
            target_pid: 2,
            target_namespace: 3,
            binding_set_digest: abi::proof::Digest256([4; 32]),
            ..Default::default()
        }
    }
    #[test]
    fn actual_publisher_preserves_first_scoped_error_and_original_result() {
        let m = Memory::new();
        let a = m.attempt();
        a.stage(Stage::Witness);
        let e = Err(crate::Error::WouldBlock);
        a.finish(e);
        assert_eq!(decode(&m.snapshot()).unwrap().unscoped_errors, 1);
        assert!(
            decode(&m.snapshot())
                .unwrap()
                .first_terminal_owner_error
                .is_none()
        );
        let a = m.attempt();
        a.owner(grant());
        a.lease(77);
        a.root(55);
        a.sequence(38);
        a.stopped(abi::proof::Digest256([9; 32]));
        a.stage(Stage::StopDecode);
        let actual = Err(crate::Error::PermissionDenied);
        a.finish(actual);
        assert_eq!(actual, Err(crate::Error::PermissionDenied));
        let first = decode(&m.snapshot())
            .unwrap()
            .first_terminal_owner_error
            .unwrap();
        assert_eq!((first.call(), first.error(), first.words[9]), (2, 2, 77));
        let a = m.attempt();
        a.owner(grant());
        a.lease(88);
        a.stopped(abi::proof::Digest256([7; 32]));
        a.stage(Stage::Projection);
        a.finish(Err(crate::Error::IOError));
        assert_eq!(
            decode(&m.snapshot()).unwrap().first_terminal_owner_error,
            Some(first)
        );
    }
}
