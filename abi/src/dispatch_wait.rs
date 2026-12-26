//! One policy-free observation of actual registered-wait guard inputs.
//! Prepared describes only the wait guard. A matching terminal token may
//! observe current publication and its first EL0 exception. This does not
//! establish instructions executed, CPU allocation or scheduling authority.

pub const PROC_STATS_MODE_V1: u64 = 0;
pub const PROC_STATS_MODE_DISPATCH_WAIT_V1: u64 = 1;
pub const MIN_ABI_MINOR: u16 = 0x0039;
pub const MAGIC: u32 = 0x5744_4f31;
pub const VERSION: u16 = 5;
pub const BYTES: usize = 200;

pub const STATUS_OBSERVED: u16 = 1;
pub const STATUS_NOT_OBSERVED: u16 = 2;
pub const STATUS_LOST: u16 = 3;
pub const SOURCE_UNOBSERVED: u8 = 0;
pub const SOURCE_HINT: u8 = 1;
pub const SOURCE_RUN_QUEUE: u8 = 2;
/// The exact-target selector entry, whether its owned source is a hint,
/// run queue or bare Direct. It did not observe a registered-wait guard.
pub const SOURCE_EXACT_TARGET_SELECTION: u8 = 3;
pub const GUARD_UNOBSERVED: u8 = 0;
pub const GUARD_STATE_UNAVAILABLE: u8 = 1;
pub const GUARD_NOT_READY: u8 = 2;
pub const GUARD_PENDING: u8 = 3;
pub const GUARD_PREPARED: u8 = 4;
pub const BLOCKED_UNKNOWN: u8 = 2;
pub const POST_GUARD_UNOBSERVED: u8 = 0;
/// This selection attempt ended without current publication. It says nothing
/// about source loss, process exit or a later attempt's eligibility.
pub const POST_GUARD_NOT_PUBLISHED: u8 = 1;
/// Actual current publication for this exact guard token; not instructions,
/// CPU allocation, responsiveness, or an acceptance/liveness guarantee.
pub const POST_GUARD_CURRENT_PUBLISHED: u8 = 2;
pub const MAX_WAIT_QUERY_ERROR: u16 = 9;
pub const ENTRY_UNOBSERVED: u8 = 0;
pub const ENTRY_ARMED: u8 = 1;
pub const ENTRY_OBSERVED: u8 = 2;
pub const ENTRY_SYNC: u8 = 1;
pub const ENTRY_TIMER_INTERRUPT: u8 = 2;
pub const ENTRY_OTHER_INTERRUPT: u8 = 3;
pub const ENTRY_OTHER_EXCEPTION: u8 = 4;
pub const ENTRY_BUDGET_SYSCALLS: u8 = 1;
pub const ENTRY_BUDGET_TIMER_TICKS: u8 = 2;
pub const ENTRY_MAX_CORE: u32 = 32;

pub const FAULT_OBSERVED: u32 = 1;
pub const FAULT_FAR_VALID: u32 = 2;
pub const FAULT_PROCESSING: u32 = 4;
pub const FAULT_MEMORY_RESULT: u32 = 8;
pub const FAULT_MEMORY_HANDLED: u32 = 16;
pub const FAULT_UNHANDLED_CALLED: u32 = 32;
pub const FAULT_UNHANDLED_RETURNED: u32 = 64;
pub const FAULT_AFTER_PID_READ: u32 = 128;
pub const FAULT_AFTER_PID_PRESENT: u32 = 256;
pub const FAULT_FLAGS: u32 = 511;
pub const fn is_lower_el_abort(esr: u64) -> bool {
    matches!((esr >> 26) & 63, 0x20 | 0x24)
}
pub const fn abort_far_is_valid(esr: u64) -> bool {
    is_lower_el_abort(esr) && esr & (1 << 10) == 0
}

pub const QUEUE_WAKE_UNOBSERVED: u8 = 0;
pub const QUEUE_WAKE_OBSERVED: u8 = 1;
pub const QUEUE_OUTCOME_QUEUED: u8 = 1;
pub const QUEUE_OUTCOME_EXISTING_SOURCE: u8 = 2;
pub const QUEUE_OUTCOME_DEFERRED: u8 = 3;
pub const QUEUE_OUTCOME_REJECTED: u8 = 4;
pub const QUEUE_REJECT_INVALID_PID: u8 = 1;
pub const QUEUE_REJECT_INTRODUCTION: u8 = 2;
pub const QUEUE_REJECT_PID_STATE_UNAVAILABLE: u8 = 3;
pub const QUEUE_REJECT_STALE_GENERATION: u8 = 4;
pub const QUEUE_REJECT_RUN_QUEUE_OWNER_BUSY: u8 = 5;
pub const QUEUE_REJECT_ACTIVATION_UNAVAILABLE: u8 = 6;
pub const QUEUE_REJECT_REGISTRATION_CANCELLED: u8 = 7;
pub const QUEUE_INTRO_EMPTY_SET: u8 = 1;
pub const QUEUE_INTRO_CAPACITY_EXCEEDED: u8 = 2;
pub const QUEUE_INTRO_INVALID_PID: u8 = 3;
pub const QUEUE_INTRO_UNSORTED_OR_DUPLICATE_PID: u8 = 4;
pub const QUEUE_INTRO_DUPLICATE_SLOT: u8 = 5;
pub const QUEUE_INTRO_SLOT_OUT_OF_RANGE: u8 = 6;
pub const QUEUE_INTRO_EPOCH_EXHAUSTED: u8 = 7;
pub const QUEUE_INTRO_REPLACEMENT_CLAIM_EPOCH_EXHAUSTED: u8 = 8;
pub const QUEUE_INTRO_COUNTER_EXHAUSTED: u8 = 9;
pub const QUEUE_INTRO_CREATION_PHASE_NOT_COMMITTED: u8 = 10;
pub const QUEUE_INTRO_CREATION_ADMISSION_CONFLICT: u8 = 11;
pub const QUEUE_INTRO_CREATION_ADMISSION_MISMATCH: u8 = 12;
pub const QUEUE_INTRO_CREATION_INTRODUCTIONS_ACTIVE: u8 = 13;
pub const QUEUE_INTRO_FENCE_CONFLICT: u8 = 14;
pub const QUEUE_INTRO_REPLACEMENT_CLAIM_CONFLICT: u8 = 15;
pub const QUEUE_INTRO_REPLACEMENT_CLAIM_MISMATCH: u8 = 16;
pub const QUEUE_INTRO_LOCAL_EXECUTOR_PENDING: u8 = 17;
pub const QUEUE_INTRO_WRONG_EPOCH: u8 = 18;
pub const QUEUE_INTRO_REPLAY: u8 = 19;
pub const QUEUE_SWITCH_UNOBSERVED: u8 = 0;
pub const QUEUE_SWITCH_RETURNED: u8 = 1;
pub const QUEUE_SWITCH_NOT_EXECUTED: u8 = 2;

/// Actual timer-return frontier wake publication and raw candidate switch
/// result. It is not proof of source execution, fairness or CPU service.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueWakeAttemptV1 {
    pub tick: u64,
    pub candidate_pid: u32,
    pub status: u8,
    pub outcome: u8,
    pub rejected: u8,
    pub introduction: u8,
    pub introduction_detail: u32,
    pub switch_status: u8,
    pub reserved: [u8; 3],
    pub switch_result: i64,
}
impl QueueWakeAttemptV1 {
    pub const BYTES: usize = 32;
    pub fn valid_for(&self, row: &DispatchWaitObservationV1) -> bool {
        if self.status == QUEUE_WAKE_UNOBSERVED {
            return *self == Self::default();
        }
        if self.status != QUEUE_WAKE_OBSERVED
            || row.status != STATUS_OBSERVED
            || row.post_guard_status != POST_GUARD_CURRENT_PUBLISHED
            || row.entry_status == ENTRY_UNOBSERVED
            || !crate::proc::exact_pid_identity_is_valid_v1(self.candidate_pid)
            || self.candidate_pid == row.target_pid
            || self.tick < row.entry_publication_tick
            || self.tick > row.query_tick
            || (row.entry_status == ENTRY_OBSERVED && self.tick < row.entry_tick)
            || self.reserved != [0; 3]
            || !(QUEUE_OUTCOME_QUEUED..=QUEUE_OUTCOME_REJECTED).contains(&self.outcome)
            || self.switch_status > QUEUE_SWITCH_NOT_EXECUTED
            || (self.switch_status != QUEUE_SWITCH_RETURNED && self.switch_result != 0)
        {
            return false;
        }
        if self.outcome != QUEUE_OUTCOME_REJECTED {
            return self.rejected == 0 && self.introduction == 0 && self.introduction_detail == 0;
        }
        if !(QUEUE_REJECT_INVALID_PID..=QUEUE_REJECT_REGISTRATION_CANCELLED)
            .contains(&self.rejected)
        {
            return false;
        }
        if self.rejected != QUEUE_REJECT_INTRODUCTION {
            return self.introduction == 0 && self.introduction_detail == 0;
        }
        (QUEUE_INTRO_EMPTY_SET..=QUEUE_INTRO_REPLAY).contains(&self.introduction)
            && match self.introduction {
                QUEUE_INTRO_CREATION_PHASE_NOT_COMMITTED => {
                    self.introduction_detail <= u8::MAX as u32
                }
                QUEUE_INTRO_CREATION_INTRODUCTIONS_ACTIVE => true,
                _ => self.introduction_detail == 0,
            }
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..8].copy_from_slice(&self.tick.to_le_bytes());
        b[8..12].copy_from_slice(&self.candidate_pid.to_le_bytes());
        b[12] = self.status;
        b[13] = self.outcome;
        b[14] = self.rejected;
        b[15] = self.introduction;
        b[16..20].copy_from_slice(&self.introduction_detail.to_le_bytes());
        b[20] = self.switch_status;
        b[21..24].copy_from_slice(&self.reserved);
        b[24..32].copy_from_slice(&self.switch_result.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES {
            return None;
        }
        Some(Self {
            tick: u64::from_le_bytes(b[..8].try_into().ok()?),
            candidate_pid: u32::from_le_bytes(b[8..12].try_into().ok()?),
            status: b[12],
            outcome: b[13],
            rejected: b[14],
            introduction: b[15],
            introduction_detail: u32::from_le_bytes(b[16..20].try_into().ok()?),
            switch_status: b[20],
            reserved: b[21..24].try_into().ok()?,
            switch_result: i64::from_le_bytes(b[24..32].try_into().ok()?),
        })
    }
}

pub const fn queue_outcome_label(value: u8) -> Option<&'static str> {
    match value {
        QUEUE_OUTCOME_QUEUED => Some("queued"),
        QUEUE_OUTCOME_EXISTING_SOURCE => Some("existing_source"),
        QUEUE_OUTCOME_DEFERRED => Some("deferred"),
        QUEUE_OUTCOME_REJECTED => Some("rejected"),
        _ => None,
    }
}

pub const fn queue_rejection_label(value: u8) -> Option<&'static str> {
    match value {
        QUEUE_REJECT_INVALID_PID => Some("invalid_pid"),
        QUEUE_REJECT_INTRODUCTION => Some("introduction"),
        QUEUE_REJECT_PID_STATE_UNAVAILABLE => Some("pid_state_unavailable"),
        QUEUE_REJECT_STALE_GENERATION => Some("stale_generation"),
        QUEUE_REJECT_RUN_QUEUE_OWNER_BUSY => Some("run_queue_owner_busy"),
        QUEUE_REJECT_ACTIVATION_UNAVAILABLE => Some("activation_unavailable"),
        QUEUE_REJECT_REGISTRATION_CANCELLED => Some("registration_cancelled"),
        _ => None,
    }
}

pub const fn queue_introduction_label(value: u8) -> Option<&'static str> {
    match value {
        QUEUE_INTRO_EMPTY_SET => Some("empty_set"),
        QUEUE_INTRO_CAPACITY_EXCEEDED => Some("capacity_exceeded"),
        QUEUE_INTRO_INVALID_PID => Some("invalid_pid"),
        QUEUE_INTRO_UNSORTED_OR_DUPLICATE_PID => Some("unsorted_or_duplicate_pid"),
        QUEUE_INTRO_DUPLICATE_SLOT => Some("duplicate_slot"),
        QUEUE_INTRO_SLOT_OUT_OF_RANGE => Some("slot_out_of_range"),
        QUEUE_INTRO_EPOCH_EXHAUSTED => Some("epoch_exhausted"),
        QUEUE_INTRO_REPLACEMENT_CLAIM_EPOCH_EXHAUSTED => Some("replacement_claim_epoch_exhausted"),
        QUEUE_INTRO_COUNTER_EXHAUSTED => Some("counter_exhausted"),
        QUEUE_INTRO_CREATION_PHASE_NOT_COMMITTED => Some("creation_phase_not_committed"),
        QUEUE_INTRO_CREATION_ADMISSION_CONFLICT => Some("creation_admission_conflict"),
        QUEUE_INTRO_CREATION_ADMISSION_MISMATCH => Some("creation_admission_mismatch"),
        QUEUE_INTRO_CREATION_INTRODUCTIONS_ACTIVE => Some("creation_introductions_active"),
        QUEUE_INTRO_FENCE_CONFLICT => Some("fence_conflict"),
        QUEUE_INTRO_REPLACEMENT_CLAIM_CONFLICT => Some("replacement_claim_conflict"),
        QUEUE_INTRO_REPLACEMENT_CLAIM_MISMATCH => Some("replacement_claim_mismatch"),
        QUEUE_INTRO_LOCAL_EXECUTOR_PENDING => Some("local_executor_pending"),
        QUEUE_INTRO_WRONG_EPOCH => Some("wrong_epoch"),
        QUEUE_INTRO_REPLAY => Some("replay"),
        _ => None,
    }
}

pub const fn queue_switch_label(value: u8) -> Option<&'static str> {
    match value {
        QUEUE_SWITCH_UNOBSERVED => Some("unobserved"),
        QUEUE_SWITCH_RETURNED => Some("returned"),
        QUEUE_SWITCH_NOT_EXECUTED => Some("not_executed"),
        _ => None,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DispatchWaitObservationV1 {
    pub magic: u32,
    pub version: u16,
    pub bytes: u16,
    pub target_pid: u32,
    pub status: u16,
    pub source: u8,
    pub wait_guard_verdict: u8,
    pub sequence: u64,
    pub decision_tick: u64,
    pub query_tick: u64,
    pub wait_mask: u64,
    pub ready_mask: u64,
    pub deadline_tick: u64,
    pub blocked_reason: u32,
    pub wait_query_error: u16,
    pub blocked: u8,
    pub post_guard_status: u8,
    pub loss_count: u32,
    pub reserved0: u32,
    pub entry_status: u8,
    pub entry_kind: u8,
    pub entry_budget_kind: u8,
    pub entry_budget_remaining: u8,
    pub entry_core: u32,
    pub entry_handoff_generation: u32,
    pub entry_source_pid: u32,
    pub entry_publication_tick: u64,
    pub entry_tick: u64,
    pub entry_elr: u64,
    pub entry_esr: u64,
    pub entry_publication_word: u64,
    pub entry_resume_elr: u64,
    pub queue_wake: QueueWakeAttemptV1,
    pub fault_far: u64,
    pub fault_result_tick: u64,
    pub fault_flags: u32,
    pub fault_after_pid: u32,
}

impl DispatchWaitObservationV1 {
    pub fn absent(target_pid: u32, query_tick: u64, loss_count: u32) -> Self {
        Self {
            magic: MAGIC,
            version: VERSION,
            bytes: BYTES as u16,
            target_pid,
            status: if loss_count == 0 {
                STATUS_NOT_OBSERVED
            } else {
                STATUS_LOST
            },
            query_tick,
            blocked: BLOCKED_UNKNOWN,
            loss_count,
            ..Self::default()
        }
    }

    pub fn ready_or_expired(&self) -> bool {
        self.wait_mask != 0
            && (self.ready_mask & self.wait_mask != 0
                || (self.wait_mask & crate::waitset::WAITSET_TIMER0 != 0
                    && self.blocked == 1
                    && self.deadline_tick != 0
                    && self.decision_tick >= self.deadline_tick))
    }

    pub fn valid(&self) -> bool {
        if self.magic != MAGIC
            || self.version != VERSION
            || self.bytes as usize != BYTES
            || !crate::proc::exact_pid_identity_is_valid_v1(self.target_pid)
            || self.reserved0 != 0
            || self.post_guard_status > POST_GUARD_CURRENT_PUBLISHED
            || !self.valid_entry()
            || !self.valid_fault()
            || !self.queue_wake.valid_for(self)
        {
            return false;
        }
        if self.status == STATUS_NOT_OBSERVED || self.status == STATUS_LOST {
            return (self.status == STATUS_LOST) == (self.loss_count != 0)
                && self.post_guard_status == POST_GUARD_UNOBSERVED
                && self.source == SOURCE_UNOBSERVED
                && self.wait_guard_verdict == GUARD_UNOBSERVED
                && self.sequence == 0
                && self.decision_tick == 0
                && self.wait_mask == 0
                && self.ready_mask == 0
                && self.deadline_tick == 0
                && self.blocked_reason == 0
                && self.wait_query_error == 0
                && self.blocked == BLOCKED_UNKNOWN;
        }
        if self.status != STATUS_OBSERVED
            || self.loss_count != 0
            || self.sequence == 0
            || self.query_tick < self.decision_tick
            || !(SOURCE_HINT..=SOURCE_EXACT_TARGET_SELECTION).contains(&self.source)
        {
            return false;
        }
        if self.source == SOURCE_EXACT_TARGET_SELECTION {
            return self.wait_guard_verdict == GUARD_UNOBSERVED
                && self.blocked == BLOCKED_UNKNOWN
                && self.wait_query_error == 0
                && self.blocked_reason == 0
                && self.wait_mask == 0
                && self.ready_mask == 0
                && self.deadline_tick == 0;
        }
        if self.post_guard_status == POST_GUARD_CURRENT_PUBLISHED
            && self.wait_guard_verdict != GUARD_PREPARED
        {
            return false;
        }
        if self.wait_guard_verdict == GUARD_STATE_UNAVAILABLE {
            return (1..=MAX_WAIT_QUERY_ERROR).contains(&self.wait_query_error)
                && self.blocked == BLOCKED_UNKNOWN
                && self.wait_mask == 0
                && self.ready_mask == 0
                && self.deadline_tick == 0
                && self.blocked_reason == 0;
        }
        if self.blocked > 1 || self.wait_query_error != 0 {
            return false;
        }
        match self.wait_guard_verdict {
            GUARD_NOT_READY => self.blocked == 1 && !self.ready_or_expired(),
            GUARD_PENDING | GUARD_PREPARED => self.blocked == 0 || self.ready_or_expired(),
            _ => false,
        }
    }

    fn valid_entry(&self) -> bool {
        if self.entry_status == ENTRY_UNOBSERVED {
            return self.entry_kind == 0
                && self.entry_budget_kind == 0
                && self.entry_budget_remaining == 0
                && self.entry_core == 0
                && self.entry_handoff_generation == 0
                && self.entry_source_pid == 0
                && self.entry_publication_tick == 0
                && self.entry_tick == 0
                && self.entry_elr == 0
                && self.entry_esr == 0
                && self.entry_publication_word == 0
                && self.entry_resume_elr == 0;
        }
        if self.status != STATUS_OBSERVED
            || self.post_guard_status != POST_GUARD_CURRENT_PUBLISHED
            || self.entry_core >= ENTRY_MAX_CORE
            || self.entry_handoff_generation == 0
            || !crate::proc::exact_pid_identity_is_valid_v1(self.entry_source_pid)
            || self.entry_source_pid == self.target_pid
            || self.entry_publication_word as u32 != self.target_pid
            || self.entry_publication_word >> 32 == 0
            || !(ENTRY_BUDGET_SYSCALLS..=ENTRY_BUDGET_TIMER_TICKS).contains(&self.entry_budget_kind)
            || self.entry_budget_remaining == 0
            || self.entry_publication_tick < self.decision_tick
            || self.entry_publication_tick > self.query_tick
        {
            return false;
        }
        match self.entry_status {
            ENTRY_ARMED => {
                self.entry_kind == 0
                    && self.entry_tick == 0
                    && self.entry_elr == 0
                    && self.entry_esr == 0
            }
            ENTRY_OBSERVED => {
                (ENTRY_SYNC..=ENTRY_OTHER_EXCEPTION).contains(&self.entry_kind)
                    && self.entry_tick >= self.entry_publication_tick
                    && self.entry_tick <= self.query_tick
                    && (self.entry_kind == ENTRY_SYNC || self.entry_esr == 0)
            }
            _ => false,
        }
    }

    fn valid_fault(&self) -> bool {
        let f = self.fault_flags;
        if f == 0 {
            return self.fault_far == 0 && self.fault_result_tick == 0 && self.fault_after_pid == 0;
        }
        if f & !FAULT_FLAGS != 0
            || f & FAULT_OBSERVED == 0
            || self.entry_status != ENTRY_OBSERVED
            || self.entry_kind != ENTRY_SYNC
            || !is_lower_el_abort(self.entry_esr)
            || (f & FAULT_FAR_VALID != 0) != abort_far_is_valid(self.entry_esr)
        {
            return false;
        }
        if f & FAULT_MEMORY_RESULT == 0 {
            return f & !(FAULT_OBSERVED | FAULT_FAR_VALID | FAULT_PROCESSING) == 0
                && self.fault_result_tick == 0
                && self.fault_after_pid == 0;
        }
        f & FAULT_PROCESSING == 0
            && f & FAULT_AFTER_PID_READ != 0
            && self.fault_result_tick >= self.entry_tick
            && self.fault_result_tick <= self.query_tick
            && if f & FAULT_MEMORY_HANDLED != 0 {
                f & (FAULT_UNHANDLED_CALLED | FAULT_UNHANDLED_RETURNED) == 0
            } else {
                f & FAULT_UNHANDLED_CALLED != 0
            }
            && if f & FAULT_AFTER_PID_PRESENT != 0 {
                crate::proc::exact_pid_identity_is_valid_v1(self.fault_after_pid)
            } else {
                self.fault_after_pid == 0
            }
    }

    pub fn encode(&self) -> Option<[u8; BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; BYTES];
        macro_rules! put {
            ($off:expr, $v:expr) => {{
                let v = $v.to_le_bytes();
                b[$off..$off + v.len()].copy_from_slice(&v);
            }};
        }
        put!(0, self.magic);
        put!(4, self.version);
        put!(6, self.bytes);
        put!(8, self.target_pid);
        put!(12, self.status);
        b[14] = self.source;
        b[15] = self.wait_guard_verdict;
        put!(16, self.sequence);
        put!(24, self.decision_tick);
        put!(32, self.query_tick);
        put!(40, self.wait_mask);
        put!(48, self.ready_mask);
        put!(56, self.deadline_tick);
        put!(64, self.blocked_reason);
        put!(68, self.wait_query_error);
        b[70] = self.blocked;
        b[71] = self.post_guard_status;
        put!(72, self.loss_count);
        put!(76, self.reserved0);
        b[80] = self.entry_status;
        b[81] = self.entry_kind;
        b[82] = self.entry_budget_kind;
        b[83] = self.entry_budget_remaining;
        put!(84, self.entry_core);
        put!(88, self.entry_handoff_generation);
        put!(92, self.entry_source_pid);
        put!(96, self.entry_publication_tick);
        put!(104, self.entry_tick);
        put!(112, self.entry_elr);
        put!(120, self.entry_esr);
        put!(128, self.entry_publication_word);
        put!(136, self.entry_resume_elr);
        b[144..176].copy_from_slice(&self.queue_wake.encode());
        put!(176, self.fault_far);
        put!(184, self.fault_result_tick);
        put!(192, self.fault_flags);
        put!(196, self.fault_after_pid);
        Some(b)
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES {
            return None;
        }
        macro_rules! u {
            ($type:ty,$off:expr) => {
                <$type>::from_le_bytes(
                    b[$off..$off + core::mem::size_of::<$type>()]
                        .try_into()
                        .ok()?,
                )
            };
        }
        let d = Self {
            magic: u!(u32, 0),
            version: u!(u16, 4),
            bytes: u!(u16, 6),
            target_pid: u!(u32, 8),
            status: u!(u16, 12),
            source: b[14],
            wait_guard_verdict: b[15],
            sequence: u!(u64, 16),
            decision_tick: u!(u64, 24),
            query_tick: u!(u64, 32),
            wait_mask: u!(u64, 40),
            ready_mask: u!(u64, 48),
            deadline_tick: u!(u64, 56),
            blocked_reason: u!(u32, 64),
            wait_query_error: u!(u16, 68),
            blocked: b[70],
            post_guard_status: b[71],
            loss_count: u!(u32, 72),
            reserved0: u!(u32, 76),
            entry_status: b[80],
            entry_kind: b[81],
            entry_budget_kind: b[82],
            entry_budget_remaining: b[83],
            entry_core: u!(u32, 84),
            entry_handoff_generation: u!(u32, 88),
            entry_source_pid: u!(u32, 92),
            entry_publication_tick: u!(u64, 96),
            entry_tick: u!(u64, 104),
            entry_elr: u!(u64, 112),
            entry_esr: u!(u64, 120),
            entry_publication_word: u!(u64, 128),
            entry_resume_elr: u!(u64, 136),
            queue_wake: QueueWakeAttemptV1::decode(&b[144..176])?,
            fault_far: u!(u64, 176),
            fault_result_tick: u!(u64, 184),
            fault_flags: u!(u32, 192),
            fault_after_pid: u!(u32, 196),
        };
        d.valid().then_some(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_el0_wire_keeps_actual_zero_and_rejects_unknown_or_foreign_tail() {
        let mut d = DispatchWaitObservationV1 {
            status: STATUS_OBSERVED,
            source: SOURCE_EXACT_TARGET_SELECTION,
            sequence: 3,
            decision_tick: 10,
            post_guard_status: POST_GUARD_CURRENT_PUBLISHED,
            entry_status: ENTRY_OBSERVED,
            entry_kind: ENTRY_TIMER_INTERRUPT,
            entry_budget_kind: ENTRY_BUDGET_SYSCALLS,
            entry_budget_remaining: 3,
            entry_core: 0,
            entry_handoff_generation: 7,
            entry_source_pid: 2,
            entry_publication_tick: 11,
            entry_tick: 11,
            entry_elr: 0,
            entry_esr: 0,
            entry_publication_word: (1u64 << 32) | 0x1007,
            entry_resume_elr: 0,
            ..DispatchWaitObservationV1::absent(0x1007, 12, 0)
        };
        let b = d.encode().unwrap();
        assert_eq!(b.len(), 200);
        assert_eq!(DispatchWaitObservationV1::decode(&b), Some(d));
        let mut old = b[..80].to_vec();
        old[4..6].copy_from_slice(&2u16.to_le_bytes());
        old[6..8].copy_from_slice(&80u16.to_le_bytes());
        assert!(DispatchWaitObservationV1::decode(&old).is_none());
        for bad in [
            DispatchWaitObservationV1 { entry_kind: 5, ..d },
            DispatchWaitObservationV1 { entry_esr: 1, ..d },
            DispatchWaitObservationV1 {
                entry_handoff_generation: 0,
                ..d
            },
            DispatchWaitObservationV1 {
                entry_publication_word: (1u64 << 32) | 0x1008,
                ..d
            },
            DispatchWaitObservationV1 {
                entry_tick: 10,
                ..d
            },
            DispatchWaitObservationV1 {
                wait_guard_verdict: GUARD_PREPARED,
                ..d
            },
        ] {
            assert!(bad.encode().is_none());
        }
        d.entry_kind = ENTRY_SYNC;
        assert!(d.encode().is_some());
        let mut absent = DispatchWaitObservationV1::absent(0x1007, 12, 0);
        absent.entry_elr = 1;
        assert!(absent.encode().is_none());
    }
    fn observed() -> DispatchWaitObservationV1 {
        DispatchWaitObservationV1 {
            status: STATUS_OBSERVED,
            source: SOURCE_RUN_QUEUE,
            wait_guard_verdict: GUARD_NOT_READY,
            sequence: 1,
            decision_tick: 10,
            query_tick: 11,
            wait_mask: 0x104,
            ready_mask: 0x82,
            deadline_tick: 20,
            blocked: 1,
            ..DispatchWaitObservationV1::absent(4103, 11, 0)
        }
    }
    #[test]
    fn wrong_pid_schema_size_clock_guard_and_final_dispatch_claim_are_rejected() {
        let d = observed();
        let b = d.encode().unwrap();
        assert!(DispatchWaitObservationV1::decode(&b[..79]).is_none());
        for i in 0..9 {
            let mut bad = d;
            match i {
                0 => bad.target_pid = 0,
                1 => bad.version += 1,
                2 => bad.bytes += 1,
                3 => bad.query_tick = 9,
                4 => bad.wait_guard_verdict = GUARD_PREPARED,
                5 => bad.ready_mask = 0x100,
                6 => bad.post_guard_status = POST_GUARD_CURRENT_PUBLISHED,
                7 => bad.wait_query_error = 6,
                _ => bad.loss_count = 1,
            }
            assert!(!bad.valid());
        }
    }
}
