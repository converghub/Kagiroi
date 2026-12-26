//! Bounded diagnostic of the Display request lane's consumer (OrchestratorOS).
//!
//! Two read-only observations travel with each existing consumer sample:
//! the raw result of progress handoffs to that PID, kept before it is folded
//! into `Error`/`KernelBusy` (the latest attempt and the first attempt that
//! returned an errno), and the consumer's latest kernel dispatch-wait record
//! (`PROC_STATS_MODE_DISPATCH_WAIT_V1`).
//!
//! Nothing here issues, retries or changes a handoff, a wait or a scheduling
//! decision, and no value is a progress, acceptance or release verdict:
//! - A dispatch-wait row is the kernel's latest recorded selection for the
//!   PID. A row that did not change since the previous sample means only that
//!   no newer record exists; it is not evidence that the consumer did not run.
//! - `entry_core` / `entry_elr` describe the first EL0 entry after that
//!   recorded selection, never the core or PC at query time.
//! - The handoff errno is the one `kagiroi_rt` decoded from the syscall return;
//!   no handoff is reissued to obtain it.
//!
//! Wire layout (each item is one `AppEffectObserved`; `target` is the sample
//! index; the order is fixed and a missing index or code means a lost record):
//! - `HANDOFF_ATTEMPT`: the latest attempt. line = attempt sequence (0 = none
//!   recorded), status = `ATTEMPT_*`, flags = errno (0 unless `ATTEMPT_ERRNO`).
//! - `HANDOFF_ATTEMPT_TICK`: line = the caller's monotonic ms for that attempt,
//!   status = attempted PID, flags = low 32 bits of the attempt sequence.
//! - `HANDOFF_FIRST_ERROR` / `HANDOFF_FIRST_ERROR_TICK`: the same two items
//!   for the first attempt to the PID that returned an errno.
//! - `DISPATCH_WAIT_QUERY`: line = DisplayOS monotonic ms before the query,
//!   status = `QUERY_*`/`ROW_*` class | `DETAIL_POSITIVE` when the raw result
//!   was positive, flags = magnitude of the raw result for the failure classes
//!   (the read errno, kept apart from the handoff errno), otherwise 0.
//! - Only for a decoded row (`ROW_*`), six more items:
//!   - `DISPATCH_WAIT_ROW`: line = sequence, status = row status |
//!     source << 16 | wait guard verdict << 24, flags = loss count.
//!   - `DISPATCH_WAIT_DECISION`: line = decision tick, status = blocked |
//!     post-guard (publication) status << 8 | entry status << 16 |
//!     entry kind << 24, flags = blocked reason.
//!   - `DISPATCH_WAIT_QUERY_TICK`: line = kernel query tick, status = wait
//!     query error | entry budget kind << 16 | entry budget remaining << 24,
//!     flags = low 32 bits of the wait mask.
//!   - `DISPATCH_WAIT_PUBLICATION`: line = entry publication tick, status =
//!     entry source PID, flags = entry core.
//!   - `DISPATCH_WAIT_ENTRY`: line = entry tick, status = low 32 bits of the
//!     entry ESR, flags = entry handoff generation.
//!   - `DISPATCH_WAIT_ENTRY_PC`: line = entry ELR, status = low 32 bits of the
//!     ready mask, flags = high 32 bits of the entry ESR.
use abi::dispatch_wait as dw;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use kagiroi_rt::dispatch_wait::QueryOutcomeV1;
use spin::Mutex;

pub(crate) const HANDOFF_ATTEMPT_EFFECT_CODE_V1: u32 = 0x5350_0003;
pub(crate) const HANDOFF_ATTEMPT_TICK_EFFECT_CODE_V1: u32 = 0x5350_0004;
pub(crate) const HANDOFF_FIRST_ERROR_EFFECT_CODE_V1: u32 = 0x5350_0005;
pub(crate) const HANDOFF_FIRST_ERROR_TICK_EFFECT_CODE_V1: u32 = 0x5350_0006;
pub(crate) const DISPATCH_WAIT_QUERY_EFFECT_CODE_V1: u32 = 0x5350_0007;
pub(crate) const DISPATCH_WAIT_ROW_EFFECT_CODE_V1: u32 = 0x5350_0008;
pub(crate) const DISPATCH_WAIT_DECISION_EFFECT_CODE_V1: u32 = 0x5350_0009;
pub(crate) const DISPATCH_WAIT_QUERY_TICK_EFFECT_CODE_V1: u32 = 0x5350_000a;
pub(crate) const DISPATCH_WAIT_PUBLICATION_EFFECT_CODE_V1: u32 = 0x5350_000b;
pub(crate) const DISPATCH_WAIT_ENTRY_EFFECT_CODE_V1: u32 = 0x5350_000c;
pub(crate) const DISPATCH_WAIT_ENTRY_PC_EFFECT_CODE_V1: u32 = 0x5350_000d;

/// No such handoff to the PID was recorded before the sample.
pub(crate) const ATTEMPT_NONE_V1: u32 = 0;
/// The handoff syscall returned 0.
pub(crate) const ATTEMPT_RETURNED_ZERO_V1: u32 = 1;
/// The handoff syscall returned an errno (in `flags`).
pub(crate) const ATTEMPT_ERRNO_V1: u32 = 2;

pub(crate) const QUERY_INVALID_TARGET_V1: u32 = 1;
pub(crate) const QUERY_UNSUPPORTED_ABI_V1: u32 = 2;
pub(crate) const QUERY_ABI_UNAVAILABLE_V1: u32 = 3;
pub(crate) const QUERY_READ_FAILED_V1: u32 = 4;
pub(crate) const QUERY_REPLY_INVALID_V1: u32 = 5;
/// The kernel holds no record for the PID (`STATUS_NOT_OBSERVED`).
pub(crate) const ROW_NOT_OBSERVED_V1: u32 = 6;
/// The kernel reports lost records for the PID (`STATUS_LOST`).
pub(crate) const ROW_LOST_V1: u32 = 7;
/// An observed row with no earlier decoded row to compare with.
pub(crate) const ROW_FIRST_V1: u32 = 8;
/// An observed row whose sequence differs from the previous decoded row.
pub(crate) const ROW_NEW_V1: u32 = 9;
/// An observed row with the previous decoded row's sequence: no newer record.
pub(crate) const ROW_UNCHANGED_V1: u32 = 10;
/// Set on a failure class when the raw result was positive, not an errno.
pub(crate) const DETAIL_POSITIVE_V1: u32 = 1 << 8;

/// Independent bound on top of the existing consumer sample caps.
pub(crate) const SAMPLE_MAX_V1: u32 = 8;
pub(crate) const SAMPLE_EVENTS_MAX_V1: usize = 11;
/// Fixed service PIDs 1..=5 carry no generation; only they are recorded, so a
/// reused generation-bearing PID can never alias another process's attempt.
pub(crate) const HANDOFF_ATTEMPT_SLOTS_V1: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HandoffAttemptV1 {
    pub seq: u64,
    pub tick_ms: u64,
    pub target_pid: u32,
    /// 0 when the syscall returned 0, otherwise the decoded errno.
    pub errno: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HandoffAttemptsV1 {
    pub latest: Option<HandoffAttemptV1>,
    pub first_error: Option<HandoffAttemptV1>,
}

/// One reserved attempt. Not `Clone`: each reservation finishes at most once.
#[derive(Debug)]
pub(crate) struct HandoffAttemptTicketV1 {
    seq: u64,
    tick_ms: u64,
    target_pid: u32,
}

pub(crate) struct HandoffAttemptLogV1 {
    next: AtomicU64,
    slots: [Mutex<HandoffAttemptsV1>; HANDOFF_ATTEMPT_SLOTS_V1],
}

impl HandoffAttemptLogV1 {
    pub(crate) const fn new() -> Self {
        Self {
            next: AtomicU64::new(0),
            slots: [const {
                Mutex::new(HandoffAttemptsV1 {
                    latest: None,
                    first_error: None,
                })
            }; HANDOFF_ATTEMPT_SLOTS_V1],
        }
    }

    fn slot(&self, pid: u32) -> Option<&Mutex<HandoffAttemptsV1>> {
        if pid == 0 {
            return None;
        }
        self.slots.get(usize::try_from(pid).ok()?)
    }

    /// Reserves the attempt identity before the syscall. Returns `None` for a
    /// PID outside the fixed service range or once the sequence is exhausted.
    pub(crate) fn begin(&self, target_pid: u32, tick_ms: u64) -> Option<HandoffAttemptTicketV1> {
        self.slot(target_pid)?;
        let seq = self
            .next
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_add(1))
            .ok()?
            + 1;
        Some(HandoffAttemptTicketV1 {
            seq,
            tick_ms,
            target_pid,
        })
    }

    /// Records the syscall's own result. A newer attempt is never replaced by
    /// an older one, the first errno attempt is kept once, and no lock is held
    /// across the syscall.
    pub(crate) fn finish(&self, ticket: HandoffAttemptTicketV1, errno: i32) {
        let Some(slot) = self.slot(ticket.target_pid) else {
            return;
        };
        let attempt = HandoffAttemptV1 {
            seq: ticket.seq,
            tick_ms: ticket.tick_ms,
            target_pid: ticket.target_pid,
            errno,
        };
        let mut attempts = slot.lock();
        if errno != 0
            && attempts
                .first_error
                .is_none_or(|first| first.seq > attempt.seq)
        {
            attempts.first_error = Some(attempt);
        }
        if attempts
            .latest
            .is_none_or(|previous| previous.seq < attempt.seq)
        {
            attempts.latest = Some(attempt);
        }
    }

    pub(crate) fn attempts(&self, target_pid: u32) -> HandoffAttemptsV1 {
        self.slot(target_pid)
            .map(|slot| *slot.lock())
            .unwrap_or_default()
    }
}

/// The errno of a handoff result as `kagiroi_rt` decoded it (0 on success).
pub(crate) fn handoff_errno(result: &kagiroi_rt::RtResult<()>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(status) => status.errno,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DispatchWaitResultV1 {
    /// `QUERY_*` or `ROW_*`, with `DETAIL_POSITIVE_V1` where applicable.
    pub class: u32,
    /// Magnitude of the raw result for the failure classes, otherwise 0.
    pub detail: u32,
    pub row: Option<dw::DispatchWaitObservationV1>,
}

fn raw_detail(class: u32, raw: i64) -> DispatchWaitResultV1 {
    let magnitude = raw.unsigned_abs().min(u64::from(u32::MAX)) as u32;
    DispatchWaitResultV1 {
        class: class | if raw > 0 { DETAIL_POSITIVE_V1 } else { 0 },
        detail: magnitude,
        row: None,
    }
}

pub(crate) struct ConsumerSamplerV1 {
    samples: AtomicU32,
    previous_sequence: Mutex<Option<u64>>,
}

impl ConsumerSamplerV1 {
    pub(crate) const fn new() -> Self {
        Self {
            samples: AtomicU32::new(0),
            previous_sequence: Mutex::new(None),
        }
    }

    /// The next sample index, or `None` once `SAMPLE_MAX_V1` were taken.
    pub(crate) fn next_index(&self) -> Option<u32> {
        self.samples
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                (v < SAMPLE_MAX_V1).then_some(v + 1)
            })
            .ok()
    }

    /// Classifies one query outcome for `target_pid`. Only a reply of the exact
    /// size that decodes, validates and names `target_pid` yields a row.
    pub(crate) fn classify(
        &self,
        target_pid: u32,
        outcome: &QueryOutcomeV1,
    ) -> DispatchWaitResultV1 {
        let (raw, reply) = match outcome {
            QueryOutcomeV1::InvalidTarget => return raw_detail(QUERY_INVALID_TARGET_V1, 0),
            QueryOutcomeV1::UnsupportedAbi => return raw_detail(QUERY_UNSUPPORTED_ABI_V1, 0),
            QueryOutcomeV1::AbiQueryUnavailable { raw_result } => {
                return raw_detail(QUERY_ABI_UNAVAILABLE_V1, *raw_result);
            }
            QueryOutcomeV1::Attempted { raw_result, reply } => (*raw_result, reply),
        };
        if raw < 0 {
            return raw_detail(QUERY_READ_FAILED_V1, raw);
        }
        let row = (raw == dw::BYTES as i64)
            .then(|| dw::DispatchWaitObservationV1::decode(reply))
            .flatten()
            .filter(|row| row.valid() && row.target_pid == target_pid);
        let Some(row) = row else {
            return raw_detail(QUERY_REPLY_INVALID_V1, raw);
        };
        let class = match row.status {
            dw::STATUS_NOT_OBSERVED => ROW_NOT_OBSERVED_V1,
            dw::STATUS_LOST => ROW_LOST_V1,
            _ => {
                let mut previous = self.previous_sequence.lock();
                let class = match *previous {
                    None => ROW_FIRST_V1,
                    Some(sequence) if sequence == row.sequence => ROW_UNCHANGED_V1,
                    Some(_) => ROW_NEW_V1,
                };
                *previous = Some(row.sequence);
                class
            }
        };
        DispatchWaitResultV1 {
            class,
            detail: 0,
            row: Some(row),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AppEffectV1 {
    pub line_seq: u64,
    pub effect_code: u32,
    pub status: u32,
    pub target: u32,
    pub flags: u32,
}

fn low(value: u64) -> u32 {
    value as u32
}

fn high(value: u64) -> u32 {
    (value >> 32) as u32
}

fn attempt_status(attempt: Option<HandoffAttemptV1>) -> (HandoffAttemptV1, u32, u32) {
    let attempt = attempt.unwrap_or_default();
    let (status, errno) = match (attempt.seq, attempt.errno) {
        (0, _) => (ATTEMPT_NONE_V1, 0),
        (_, 0) => (ATTEMPT_RETURNED_ZERO_V1, 0),
        (_, errno) => (ATTEMPT_ERRNO_V1, errno as u32),
    };
    (attempt, status, errno)
}

/// Encodes one sample. Returns the items and how many are used.
pub(crate) fn encode_sample_v1(
    index: u32,
    attempts: HandoffAttemptsV1,
    query_ms: u64,
    result: &DispatchWaitResultV1,
) -> ([AppEffectV1; SAMPLE_EVENTS_MAX_V1], usize) {
    let mut out = [AppEffectV1::default(); SAMPLE_EVENTS_MAX_V1];
    let mut used = 0;
    let mut push = |line_seq: u64, effect_code: u32, status: u32, flags: u32| {
        out[used] = AppEffectV1 {
            line_seq,
            effect_code,
            status,
            target: index,
            flags,
        };
        used += 1;
    };
    for (attempt, code, tick_code) in [
        (
            attempts.latest,
            HANDOFF_ATTEMPT_EFFECT_CODE_V1,
            HANDOFF_ATTEMPT_TICK_EFFECT_CODE_V1,
        ),
        (
            attempts.first_error,
            HANDOFF_FIRST_ERROR_EFFECT_CODE_V1,
            HANDOFF_FIRST_ERROR_TICK_EFFECT_CODE_V1,
        ),
    ] {
        let (attempt, status, errno) = attempt_status(attempt);
        push(attempt.seq, code, status, errno);
        push(
            attempt.tick_ms,
            tick_code,
            attempt.target_pid,
            low(attempt.seq),
        );
    }
    push(
        query_ms,
        DISPATCH_WAIT_QUERY_EFFECT_CODE_V1,
        result.class,
        result.detail,
    );
    if let Some(row) = result.row {
        push(
            row.sequence,
            DISPATCH_WAIT_ROW_EFFECT_CODE_V1,
            u32::from(row.status)
                | (u32::from(row.source) << 16)
                | (u32::from(row.wait_guard_verdict) << 24),
            row.loss_count,
        );
        push(
            row.decision_tick,
            DISPATCH_WAIT_DECISION_EFFECT_CODE_V1,
            u32::from(row.blocked)
                | (u32::from(row.post_guard_status) << 8)
                | (u32::from(row.entry_status) << 16)
                | (u32::from(row.entry_kind) << 24),
            row.blocked_reason,
        );
        push(
            row.query_tick,
            DISPATCH_WAIT_QUERY_TICK_EFFECT_CODE_V1,
            u32::from(row.wait_query_error)
                | (u32::from(row.entry_budget_kind) << 16)
                | (u32::from(row.entry_budget_remaining) << 24),
            low(row.wait_mask),
        );
        push(
            row.entry_publication_tick,
            DISPATCH_WAIT_PUBLICATION_EFFECT_CODE_V1,
            row.entry_source_pid,
            row.entry_core,
        );
        push(
            row.entry_tick,
            DISPATCH_WAIT_ENTRY_EFFECT_CODE_V1,
            low(row.entry_esr),
            row.entry_handoff_generation,
        );
        push(
            row.entry_elr,
            DISPATCH_WAIT_ENTRY_PC_EFFECT_CODE_V1,
            low(row.ready_mask),
            high(row.entry_esr),
        );
    }
    (out, used)
}
