//! Bounded passive Orchestrator wait and four D4 service-segment observations.
//! All intervals include syscall/handoff/preemption residency, not pure CPU time.

pub const BYTES: usize = 112;
pub const VERSION: u16 = 3;
const PHYSICAL_CLOCK_KIND: u16 = 2;
pub const MAX_CLOCK_SAMPLES: u16 = 65_532;
const MAGIC: [u8; 4] = *b"KGOW";

pub const START_VALID: u32 = 1 << 0;
pub const END_VALID: u32 = 1 << 1;
pub const FROZEN: u32 = 1 << 2;
pub const PARTIAL: u32 = 1 << 3;
pub const WAIT_PENDING: u32 = 1 << 4;
pub const ENTRY_PENDING: u32 = 1 << 5;
pub const CLOCK_MISSING: u32 = 1 << 6;
pub const CLOCK_BACKWARD: u32 = 1 << 7;
pub const SAMPLE_CAP: u32 = 1 << 8;
pub const LOSS: u32 = 1 << 9;
pub const OVERFLOW: u32 = 1 << 10;
pub const MISSED_FIRST_FRAME: u32 = 1 << 11;
pub const ORDER_ERROR: u32 = 1 << 12;
pub const PARTIAL_VALID: u32 = 1 << 13;
const SERVICE_ENABLED: u32 = 1 << 14;
pub const SERVICE_PENDING: u32 = 1 << 15;
const SERVICE_STAGE_SHIFT: u32 = 16;
const SERVICE_STAGE_MASK: u32 = 3 << SERVICE_STAGE_SHIFT;
/// The observed initial Bootstrap segment starts at successful response publication.
/// It excludes the earlier part of that already-running call.
pub const STARTED_IN_BOOTSTRAP: u32 = 1 << 18;
pub const CACHE_PENDING: u32 = 1 << 19;
const KNOWN_FLAGS: u32 = (1 << 20) - 1;
const INCOMPLETE: u32 = CLOCK_MISSING
    | CLOCK_BACKWARD
    | SAMPLE_CAP
    | LOSS
    | OVERFLOW
    | MISSED_FIRST_FRAME
    | ORDER_ERROR
    | CACHE_PENDING;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ServiceStage {
    ExecutionLifecycle = 0,
    InputLifecycle = 1,
    Cleanup = 2,
    Bootstrap = 3,
}
impl ServiceStage {
    fn next(self) -> Option<Self> {
        match self {
            Self::ExecutionLifecycle => Some(Self::InputLifecycle),
            Self::InputLifecycle => Some(Self::Cleanup),
            Self::Cleanup => Some(Self::Bootstrap),
            Self::Bootstrap => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub pid: u32,
    pub request_seq: u64,
    pub trace: u64,
}
impl Key {
    pub fn valid(self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && self.request_seq != 0
            && self.trace != 0
            && self.trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub flags: u32,
    pub pid: u32,
    pub request_seq: u64,
    pub trace: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    /// Only complete, ordered, representable clock pairs contribute.
    pub wait_count: u16,
    pub gap_count: u16,
    pub missing_samples: u16,
    pub backward_intervals: u16,
    pub total_wait_ms: u32,
    pub total_gap_ms: u32,
    pub max_wait_ms: u32,
    pub max_gap_ms: u32,
    pub clock_samples: u16,
    /// Rejected ordering or samples omitted by the finite cap; never repaired.
    pub loss_events: u16,
    /// The pending phase at freeze, separate from completed sums/counts.
    pub partial_ms: u32,
    /// Complete observed segments, not effect/call counts. A conditional no-op
    /// segment is still observed; the first Bootstrap segment may be clipped.
    pub service_count: [u16; 4],
    pub service_total_ms: [u32; 4],
    /// Actual successful Committed/Invalidated request-consumer outcomes.
    /// Empty/Retry do not increment this count; no extra clock is queried.
    /// A consumer error is sticky LOSS: zero alone cannot exclude its scrub.
    pub consumed_requests: u16,
    /// Complete clock pairs around one actual cache SVC attempt, including
    /// error outcomes and a separately attempted fallback. Not operation success.
    pub cache_count: u16,
    pub cache_total_ms: u32,
}
impl Snapshot {
    pub fn key(self) -> Key {
        Key {
            pid: self.pid,
            request_seq: self.request_seq,
            trace: self.trace,
        }
    }
    pub fn matches(self, pid: u32, request_seq: u64, trace: u64) -> bool {
        self.key()
            == Key {
                pid,
                request_seq,
                trace,
            }
    }
    pub fn elapsed_ms(self) -> Option<u64> {
        (self.flags & (START_VALID | END_VALID) == START_VALID | END_VALID).then_some(())?;
        self.end_ms.checked_sub(self.start_ms)
    }
    pub fn partial_service_stage(self) -> Option<ServiceStage> {
        if self.flags & SERVICE_PENDING == 0 {
            return None;
        }
        Some(
            match (self.flags & SERVICE_STAGE_MASK) >> SERVICE_STAGE_SHIFT {
                0 => ServiceStage::ExecutionLifecycle,
                1 => ServiceStage::InputLifecycle,
                2 => ServiceStage::Cleanup,
                _ => ServiceStage::Bootstrap,
            },
        )
    }
    pub fn valid(self) -> bool {
        let pending = self.flags & (WAIT_PENDING | ENTRY_PENDING | SERVICE_PENDING);
        let partial = self.flags & FROZEN == 0
            || pending != 0
            || self.flags & INCOMPLETE != 0
            || self.flags & (START_VALID | END_VALID) != START_VALID | END_VALID;
        let aggregate = |count: u16, total: u64, max: u32| {
            if count == 0 {
                total == 0 && max == 0
            } else {
                total >= u64::from(max) && total <= u64::from(count) * u64::from(max)
            }
        };
        let service_shape = if self.flags & SERVICE_ENABLED == 0 || self.flags & INCOMPLETE != 0 {
            true
        } else {
            let [execution, input, cleanup, bootstrap] = self.service_count.map(i64::from);
            let base = bootstrap - i64::from(self.flags & STARTED_IN_BOOTSTRAP != 0);
            match self.partial_service_stage() {
                Some(ServiceStage::ExecutionLifecycle) | None => {
                    execution == base && input == base && cleanup == base
                }
                Some(ServiceStage::InputLifecycle) => {
                    execution == base + 1 && input == base && cleanup == base
                }
                Some(ServiceStage::Cleanup) => {
                    execution == base + 1 && input == base + 1 && cleanup == base
                }
                Some(ServiceStage::Bootstrap) => {
                    execution == base + 1 && input == base + 1 && cleanup == base + 1
                }
            }
        };
        // All retained intervals belong to this one non-overlapping scope.
        // Missing/backward endpoints do not manufacture a zero elapsed bound.
        let within_scope = self.elapsed_ms().is_none_or(|elapsed| {
            u64::from(self.total_wait_ms)
                .checked_add(u64::from(self.total_gap_ms))
                .and_then(|total| {
                    self.service_total_ms
                        .iter()
                        .try_fold(total, |sum, &v| sum.checked_add(u64::from(v)))
                })
                .and_then(|total| {
                    total.checked_add(if self.flags & PARTIAL_VALID != 0 {
                        u64::from(self.partial_ms)
                    } else {
                        0
                    })
                })
                .is_some_and(|total| total <= elapsed)
        });
        self.key().valid()
            && self.flags & !KNOWN_FLAGS == 0
            && (self.flags & START_VALID != 0 || self.start_ms == 0)
            && (self.flags & END_VALID != 0 || self.end_ms == 0)
            && (self.flags & END_VALID == 0 || self.flags & FROZEN != 0)
            && (self.flags & PARTIAL != 0) == partial
            && pending.count_ones() <= 1
            && (self.flags & SERVICE_PENDING != 0 || self.flags & SERVICE_STAGE_MASK == 0)
            && (self.flags & (SERVICE_PENDING | STARTED_IN_BOOTSTRAP) == 0
                || self.flags & SERVICE_ENABLED != 0)
            && (self.flags & SERVICE_ENABLED != 0
                || (self.service_count == [0; 4] && self.service_total_ms == [0; 4]))
            && self
                .service_count
                .iter()
                .zip(self.service_total_ms)
                .all(|(&count, total)| count != 0 || total == 0)
            && service_shape
            && (self.cache_count != 0 || self.cache_total_ms == 0)
            && (self.flags & CACHE_PENDING == 0
                || self.partial_service_stage() == Some(ServiceStage::Bootstrap))
            && (self.flags & SERVICE_ENABLED != 0
                || (self.cache_count == 0
                    && self.cache_total_ms == 0
                    && self.consumed_requests == 0))
            && (self.flags & FROZEN == 0
                || self.flags & INCOMPLETE != 0
                || u64::from(self.cache_total_ms)
                    <= u64::from(self.service_total_ms[3])
                        + if self.partial_service_stage() == Some(ServiceStage::Bootstrap)
                            && self.flags & PARTIAL_VALID != 0
                        {
                            u64::from(self.partial_ms)
                        } else {
                            0
                        })
            && (self.flags & PARTIAL_VALID == 0
                || (pending != 0 && self.flags & (FROZEN | END_VALID) == FROZEN | END_VALID))
            && (self.flags & PARTIAL_VALID != 0 || self.partial_ms == 0)
            && (self.flags & CLOCK_MISSING != 0) == (self.missing_samples != 0)
            && (self.flags & CLOCK_BACKWARD != 0) == (self.backward_intervals != 0)
            && (self.flags & LOSS != 0) == (self.loss_events != 0)
            && (self.flags & SAMPLE_CAP == 0 || self.clock_samples == MAX_CLOCK_SAMPLES)
            && (self.flags & (SAMPLE_CAP | ORDER_ERROR) == 0 || self.flags & LOSS != 0)
            && self.clock_samples != 0
            && self.clock_samples <= MAX_CLOCK_SAMPLES
            && u32::from(self.wait_count)
                + u32::from(self.gap_count)
                + u32::from(self.cache_count) * 2
                + self
                    .service_count
                    .iter()
                    .map(|&v| u32::from(v))
                    .sum::<u32>()
                < u32::from(self.clock_samples)
            && u32::from(self.missing_samples) <= u32::from(self.clock_samples) + 1
            && (self.flags & START_VALID != 0 || self.flags & CLOCK_MISSING != 0)
            && (self.flags & FROZEN == 0
                || self.flags & END_VALID != 0
                || self.flags & (CLOCK_MISSING | CLOCK_BACKWARD | MISSED_FIRST_FRAME) != 0)
            && (self.flags & MISSED_FIRST_FRAME == 0
                || (self.flags & FROZEN != 0 && self.flags & END_VALID == 0))
            && (self.flags & (START_VALID | END_VALID) != START_VALID | END_VALID
                || self.end_ms >= self.start_ms
                || self.flags & CLOCK_BACKWARD != 0)
            && aggregate(
                self.wait_count,
                u64::from(self.total_wait_ms),
                self.max_wait_ms,
            )
            && aggregate(
                self.gap_count,
                u64::from(self.total_gap_ms),
                self.max_gap_ms,
            )
            && within_scope
    }
    pub fn encode(self) -> Option<[u8; BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut bytes = [0; BYTES];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..6].copy_from_slice(&VERSION.to_le_bytes());
        bytes[6..8].copy_from_slice(&PHYSICAL_CLOCK_KIND.to_le_bytes());
        for (offset, value) in [
            (8, self.flags),
            (12, self.pid),
            (56, self.total_wait_ms),
            (60, self.total_gap_ms),
            (64, self.max_wait_ms),
            (68, self.max_gap_ms),
            (76, self.partial_ms),
            (108, self.cache_total_ms),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [
            (16, self.request_seq),
            (24, self.trace),
            (32, self.start_ms),
            (40, self.end_ms),
        ] {
            bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [
            (48, self.wait_count),
            (50, self.gap_count),
            (52, self.missing_samples),
            (54, self.backward_intervals),
            (72, self.clock_samples),
            (74, self.loss_events),
            (104, self.consumed_requests),
            (106, self.cache_count),
        ] {
            bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }
        for i in 0..4 {
            bytes[80 + i * 4..84 + i * 4].copy_from_slice(&self.service_total_ms[i].to_le_bytes());
            bytes[96 + i * 2..98 + i * 2].copy_from_slice(&self.service_count[i].to_le_bytes());
        }
        Some(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != BYTES
            || bytes[..4] != MAGIC
            || u16::from_le_bytes(bytes[4..6].try_into().ok()?) != VERSION
            || u16::from_le_bytes(bytes[6..8].try_into().ok()?) != PHYSICAL_CLOCK_KIND
        {
            return None;
        }
        let u16at = |o| u16::from_le_bytes(bytes[o..o + 2].try_into().unwrap());
        let u32at = |o| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let u64at = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        let value = Self {
            flags: u32at(8),
            pid: u32at(12),
            request_seq: u64at(16),
            trace: u64at(24),
            start_ms: u64at(32),
            end_ms: u64at(40),
            wait_count: u16at(48),
            gap_count: u16at(50),
            missing_samples: u16at(52),
            backward_intervals: u16at(54),
            total_wait_ms: u32at(56),
            total_gap_ms: u32at(60),
            max_wait_ms: u32at(64),
            max_gap_ms: u32at(68),
            clock_samples: u16at(72),
            loss_events: u16at(74),
            partial_ms: u32at(76),
            service_count: core::array::from_fn(|i| u16at(96 + i * 2)),
            service_total_ms: core::array::from_fn(|i| u32at(80 + i * 4)),
            consumed_requests: u16at(104),
            cache_count: u16at(106),
            cache_total_ms: u32at(108),
        };
        value.valid().then_some(value)
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Idle,
    Waiting(Option<u64>),
    Returned(Option<u64>),
}

/// Opaque, one-use identity for one actual cache syscall attempt. A fallback
/// obtains its own token; a token cannot attach to another probe or call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheToken {
    key: Key,
    ordinal: u32,
}

pub struct Probe {
    value: Snapshot,
    phase: Phase,
    last_clock: Option<u64>,
    service: Option<(ServiceStage, Option<u64>)>,
    cache_pending: Option<(CacheToken, Option<u64>)>,
    cache_sequence: u32,
}
impl Probe {
    pub fn new(key: Key, clock: impl FnOnce() -> Option<u64>) -> Option<Self> {
        if !key.valid() {
            return None;
        }
        let mut probe = Self {
            value: Snapshot {
                pid: key.pid,
                request_seq: key.request_seq,
                trace: key.trace,
                ..Snapshot::default()
            },
            phase: Phase::Idle,
            last_clock: None,
            service: None,
            cache_pending: None,
            cache_sequence: 0,
        };
        if let Some(now) = probe.sample(clock) {
            probe.value.start_ms = now;
            probe.value.flags |= START_VALID;
        }
        Some(probe)
    }
    fn increment(value: &mut u16, flags: &mut u32) {
        match value.checked_add(1) {
            Some(next) => *value = next,
            None => *flags |= OVERFLOW,
        }
    }
    fn loss(&mut self) {
        Self::increment(&mut self.value.loss_events, &mut self.value.flags);
        self.value.flags |= LOSS;
    }
    fn ordered(&mut self, sample: Option<u64>) -> Option<u64> {
        let Some(now) = sample else {
            Self::increment(&mut self.value.missing_samples, &mut self.value.flags);
            self.value.flags |= CLOCK_MISSING;
            return None;
        };
        if self.last_clock.is_some_and(|last| now < last) {
            Self::increment(&mut self.value.backward_intervals, &mut self.value.flags);
            self.value.flags |= CLOCK_BACKWARD;
            return None;
        }
        self.last_clock = Some(now);
        Some(now)
    }
    fn sample(&mut self, clock: impl FnOnce() -> Option<u64>) -> Option<u64> {
        if self.value.clock_samples == MAX_CLOCK_SAMPLES {
            self.value.flags |= SAMPLE_CAP;
            self.loss();
            return None;
        }
        self.value.clock_samples += 1;
        self.ordered(clock())
    }
    fn running(&self) -> bool {
        self.value.flags & FROZEN == 0
    }
    fn wrong_order(&mut self) {
        self.value.flags |= ORDER_ERROR;
        self.loss();
    }
    fn complete(&mut self, wait: bool, start: Option<u64>, end: Option<u64>) {
        let Some(delta) = start
            .zip(end)
            .and_then(|(start, end)| end.checked_sub(start))
        else {
            return;
        };
        let Ok(delta32) = u32::try_from(delta) else {
            self.value.flags |= OVERFLOW;
            return;
        };
        let (count, total, max) = if wait {
            (
                &mut self.value.wait_count,
                &mut self.value.total_wait_ms,
                &mut self.value.max_wait_ms,
            )
        } else {
            (
                &mut self.value.gap_count,
                &mut self.value.total_gap_ms,
                &mut self.value.max_gap_ms,
            )
        };
        let Some(next_count) = count.checked_add(1) else {
            self.value.flags |= OVERFLOW;
            return;
        };
        let Some(next_total) = total.checked_add(delta32) else {
            self.value.flags |= OVERFLOW;
            return;
        };
        *count = next_count;
        *total = next_total;
        // A tie retains the first maximum; no later event overwrites it.
        if delta32 > *max {
            *max = delta32;
        }
    }
    fn complete_service(&mut self, stage: ServiceStage, start: Option<u64>, end: Option<u64>) {
        let Some(delta) = start.zip(end).and_then(|(a, b)| b.checked_sub(a)) else {
            return;
        };
        let i = stage as usize;
        let next = u32::try_from(delta).ok().and_then(|delta| {
            self.value.service_count[i]
                .checked_add(1)
                .zip(self.value.service_total_ms[i].checked_add(delta))
        });
        let Some((count, total)) = next else {
            self.value.flags |= OVERFLOW;
            return;
        };
        self.value.service_count[i] = count;
        self.value.service_total_ms[i] = total;
    }
    fn in_bootstrap(&self) -> bool {
        self.running()
            && self
                .service
                .is_some_and(|(stage, _)| stage == ServiceStage::Bootstrap)
    }
    pub fn consume_complete(&mut self) {
        if self.in_bootstrap() {
            Self::increment(&mut self.value.consumed_requests, &mut self.value.flags);
        }
    }
    /// Some rt error paths scrub and advance the entry before returning Err.
    /// Preserve uncertainty rather than treating a zero normal count as no scrub.
    pub fn consume_failed(&mut self) {
        if self.in_bootstrap() {
            self.loss();
        }
    }
    pub fn cache_enter(&mut self, clock: impl FnOnce() -> Option<u64>) -> Option<CacheToken> {
        if !self.in_bootstrap() {
            return None;
        }
        if self.cache_pending.is_some() {
            self.wrong_order();
            return None;
        }
        let Some(ordinal) = self.cache_sequence.checked_add(1) else {
            self.value.flags |= OVERFLOW;
            return None;
        };
        self.cache_sequence = ordinal;
        let token = CacheToken {
            key: self.value.key(),
            ordinal,
        };
        let start = self.sample(clock);
        self.cache_pending = Some((token, start));
        Some(token)
    }
    pub fn cache_return(&mut self, token: CacheToken, clock: impl FnOnce() -> Option<u64>) {
        if !self.running() {
            return;
        }
        let Some((pending, start)) = self.cache_pending else {
            self.wrong_order();
            return;
        };
        if pending != token {
            self.wrong_order();
            return;
        }
        self.cache_pending = None;
        let end = self.sample(clock);
        let Some(delta) = start.zip(end).and_then(|(a, b)| b.checked_sub(a)) else {
            return;
        };
        let next = u32::try_from(delta).ok().and_then(|delta| {
            self.value
                .cache_count
                .checked_add(1)
                .zip(self.value.cache_total_ms.checked_add(delta))
        });
        if let Some((count, total)) = next {
            self.value.cache_count = count;
            self.value.cache_total_ms = total;
        } else {
            self.value.flags |= OVERFLOW;
        }
    }
    /// Actual arm is inside native Bootstrap's successful response publication.
    /// Reuse the arm clock; there is no extra query or invented earlier start.
    pub fn bootstrap_remainder(&mut self) {
        if !self.running() || self.service.is_some() || !matches!(self.phase, Phase::Idle) {
            return;
        }
        self.value.flags |= SERVICE_ENABLED | STARTED_IN_BOOTSTRAP;
        self.service = Some((ServiceStage::Bootstrap, self.last_clock));
    }
    /// One shared boundary closes return→entry and starts the actual D4 segment.
    pub fn execution_lifecycle_service_entry(&mut self, clock: impl FnOnce() -> Option<u64>) {
        if !self.running() {
            return;
        }
        if self.service.is_some() || matches!(self.phase, Phase::Waiting(_)) {
            self.wrong_order();
            return;
        }
        let now = self.sample(clock);
        if let Phase::Returned(start) = self.phase {
            self.complete(false, start, now);
        }
        self.phase = Phase::Idle;
        self.value.flags |= SERVICE_ENABLED;
        self.service = Some((ServiceStage::ExecutionLifecycle, now));
    }
    /// Three intermediate boundaries add three passive samples per observed turn.
    pub fn service_stage_end(&mut self, stage: ServiceStage, clock: impl FnOnce() -> Option<u64>) {
        if !self.running() {
            return;
        }
        let Some((current, start)) = self.service else {
            // Pre-arm is skipped by the global observer. Once a probe exists,
            // a stage end in Waiting/Returned is a lost ordering boundary.
            self.wrong_order();
            return;
        };
        let Some(next) = stage.next().filter(|_| current == stage) else {
            self.wrong_order();
            return;
        };
        let now = self.sample(clock);
        self.complete_service(current, start, now);
        self.service = Some((next, now));
    }
    pub fn wait_enter(&mut self, clock: impl FnOnce() -> Option<u64>) {
        if !self.running() {
            return;
        }
        if !matches!(self.phase, Phase::Idle) || self.cache_pending.is_some() {
            self.wrong_order();
            return;
        }
        let now = self.sample(clock);
        if let Some((stage, start)) = self.service.take() {
            if stage == ServiceStage::Bootstrap {
                self.complete_service(stage, start, now);
            } else {
                // An omitted/misordered boundary is a loss, not a zero segment.
                self.wrong_order();
            }
        }
        self.phase = Phase::Waiting(now);
    }
    pub fn wait_return(&mut self, clock: impl FnOnce() -> Option<u64>) {
        if !self.running() {
            return;
        }
        let Phase::Waiting(start) = self.phase else {
            self.wrong_order();
            return;
        };
        let now = self.sample(clock);
        self.complete(true, start, now);
        self.phase = Phase::Returned(now);
    }
    pub fn service_entry(&mut self, clock: impl FnOnce() -> Option<u64>) {
        if !self.running() {
            return;
        }
        let Phase::Returned(start) = self.phase else {
            return;
        };
        let now = self.sample(clock);
        self.complete(false, start, now);
        self.phase = Phase::Idle;
    }
    pub fn freeze(&mut self, end: Option<u64>) -> Snapshot {
        if !self.running() {
            return self.snapshot();
        }
        if let Some(now) = self.ordered(end) {
            self.value.end_ms = now;
            self.value.flags |= END_VALID;
            let pending = match self.phase {
                Phase::Waiting(v) | Phase::Returned(v) => v,
                Phase::Idle => self.service.and_then(|(_, start)| start),
            };
            if let Some(delta) = pending.and_then(|start| now.checked_sub(start)) {
                match u32::try_from(delta) {
                    Ok(delta) => {
                        self.value.partial_ms = delta;
                        self.value.flags |= PARTIAL_VALID;
                    }
                    Err(_) => self.value.flags |= OVERFLOW,
                }
            }
        }
        self.value.flags |= FROZEN;
        self.snapshot()
    }
    pub fn missed_first_frame(&mut self) -> Snapshot {
        if self.running() {
            self.value.flags |= FROZEN | MISSED_FIRST_FRAME;
        }
        self.snapshot()
    }
    pub fn snapshot(&self) -> Snapshot {
        let mut value = self.value;
        value.flags &= !(WAIT_PENDING
            | ENTRY_PENDING
            | SERVICE_PENDING
            | SERVICE_STAGE_MASK
            | CACHE_PENDING
            | PARTIAL);
        value.flags |= match self.phase {
            Phase::Idle => 0,
            Phase::Waiting(_) => WAIT_PENDING,
            Phase::Returned(_) => ENTRY_PENDING,
        };
        if let Some((stage, _)) = self.service {
            value.flags |= SERVICE_PENDING | ((stage as u32) << SERVICE_STAGE_SHIFT);
        }
        if self.cache_pending.is_some() {
            value.flags |= CACHE_PENDING;
        }
        if value.flags & FROZEN == 0
            || value.flags & (WAIT_PENDING | ENTRY_PENDING | SERVICE_PENDING | INCOMPLETE) != 0
            || value.flags & (START_VALID | END_VALID) != START_VALID | END_VALID
        {
            value.flags |= PARTIAL;
        }
        value
    }
}
