//! Bounded diagnostic observation of an unchanged spawn-ring consumer.
//! No data here supplies authorization, progress, readiness, or a retry policy.
//! A is after the real callback has prepared Commit/Invalidate; B is the first
//! operation after the real consumer returns. The lock is outside both points.
extern crate alloc;

use abi::{proof::Digest256, spawn::*};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use kagiroi_rt::spawn::{
    SpawnRing, SpawnRingConsumeDecisionV2 as Decision, SpawnRingConsumeResultV2 as Consumed,
    SpawnRingConsumeSinkV2, SpawnRingEntryView, SpawnRingError, SpawnRingLaneV2,
};
use sha2::{Digest, Sha256};
use spin::Mutex;

pub const CAPACITY: usize = 1024;
pub(crate) const ENTRY_BYTES: usize = 128;
pub const HEADER_BYTES: usize = 640 + RECEIVE_BYTES;
pub const CLASSES: usize = 6;
pub const SUMMARY_BYTES: usize = 64;
pub const MAX_REPORT_BYTES: usize =
    HEADER_BYTES + STAGES * CLASSES * SUMMARY_BYTES + CAPACITY * ENTRY_BYTES + 32;
pub const MIN_REPORT_BYTES: usize = HEADER_BYTES + STAGES * CLASSES * SUMMARY_BYTES + 32;
pub const Q_OVERFLOW: u32 = 1;
pub const Q_LOCK_UNAVAILABLE: u32 = 2;
pub const Q_MISSING_CLOCK: u32 = 4;
pub const Q_FREQUENCY: u32 = 8;
pub const Q_BACKWARD: u32 = 16;
pub const Q_CALLBACK_NOT_REACHED: u32 = 32;
pub const Q_UNEXPECTED_RESULT: u32 = 64;
pub const Q_COUNTER_OVERFLOW: u32 = 128;
pub const Q_INCOMPLETE: u32 = 256;
pub const Q_IDENTITY_MISSING: u32 = 512;
pub(crate) const QUALITY_MASK: u32 = 1023;
const CLOSED: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Mode {
    Off = 1,
    Counts = 2,
    Timed = 3,
}
impl Mode {
    pub fn from_raw(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Off),
            2 => Some(Self::Counts),
            3 => Some(Self::Timed),
            _ => None,
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Counts => "counts",
            Self::Timed => "timed",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counter {
    pub counter: u64,
    pub frequency: u64,
}
impl Counter {
    pub const ZERO: Self = Self {
        counter: 0,
        frequency: 0,
    };
    pub fn elapsed_ns(self, end: Self) -> Option<u64> {
        if self.frequency == 0 || self.frequency != end.frequency {
            return None;
        }
        u64::try_from(
            u128::from(end.counter.checked_sub(self.counter)?) * 1_000_000_000
                / u128::from(self.frequency),
        )
        .ok()
    }
}
/// Guest-only passive physical counter. No syscall, soft clamp, or reset.
pub fn sample_counter() -> Option<Counter> {
    #[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
    {
        let counter: u64;
        let frequency: u64;
        unsafe {
            core::arch::asm!("isb", "mrs {counter}, cntpct_el0", "mrs {frequency}, cntfrq_el0", counter=out(reg) counter, frequency=out(reg) frequency, options(nostack, preserves_flags));
        }
        return (frequency != 0).then_some(Counter { counter, frequency });
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none", not(test))))]
    {
        None
    }
}

/// The virtual counter, which a guest reads in place: under a hypervisor every
/// physical counter read leaves the guest. Same frequency as `sample_counter`;
/// the two differ by a constant, so only samples of one kind are compared.
/// The caller has checked that the kernel publishes the EL0 virtual clock.
pub fn sample_virtual_counter() -> Option<Counter> {
    #[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
    {
        let counter: u64;
        let frequency: u64;
        unsafe {
            core::arch::asm!("isb", "mrs {counter}, cntvct_el0", "mrs {frequency}, cntfrq_el0", counter=out(reg) counter, frequency=out(reg) frequency, options(nomem, nostack, preserves_flags));
        }
        return (frequency != 0).then_some(Counter { counter, frequency });
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none", not(test))))]
    {
        None
    }
}

/// Read CNTVCT_EL0 only when this boot advertises it to user space.
/// No physical-counter fallback: the two origins need not coincide.
pub fn sample_available_virtual_counter() -> Option<Counter> {
    #[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
    {
        if kagiroi_rt::aarch64_el0_features()
            & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK
            != 0
        {
            return sample_virtual_counter();
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Actor {
    Display = 1,
    Orchestrator = 2,
}
impl Actor {
    pub const fn pid(self) -> u32 {
        match self {
            Self::Display => 2,
            Self::Orchestrator => 1,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Stage {
    Enqueued = 0,
    Coalesced = 1,
    Published = 2,
    Full = 3,
    ProducerLockUnavailable = 4,
    PublicationError = 5,
    Empty = 6,
    Retry = 7,
    Commit = 8,
    Invalidate = 9,
    ConsumerStalled = 10,
    SinkFull = 11,
    OtherConsumerError = 12,
}
pub const STAGES: usize = 13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub sequence: u64,
    pub trace: u64,
    pub request_sequence: u64,
    pub endpoint_generation: u32,
    pub kind: u32,
    pub flags: u32,
    pub payload_len: u32,
    pub slot_capacity: u32,
    pub lane: u8,
    pub class: u32,
    pub detail: u32,
}
impl Identity {
    pub const ZERO: Self = Self {
        sequence: 0,
        trace: 0,
        request_sequence: 0,
        endpoint_generation: 0,
        kind: 0,
        flags: 0,
        payload_len: 0,
        slot_capacity: 0,
        lane: 0,
        class: 0,
        detail: 0,
    };
    pub fn from_view(view: SpawnRingEntryView<'_>, lane: SpawnRingLaneV2, capacity: usize) -> Self {
        let mut request_sequence = if view.kind == SPAWN_MSG_KIND_REQUEST {
            view.seq
        } else {
            0
        };
        let mut class = 0;
        let mut detail = 0;
        // Only a known exact response shape yields its original request seq.
        // Other response kinds keep their real kind/length, never a 24B guess.
        if view.kind == SPAWN_MSG_KIND_RESPONSE
            && view.payload.len() == core::mem::size_of::<SpawnResponseV2>()
        {
            let reply = unsafe {
                core::ptr::read_unaligned(view.payload.as_ptr() as *const SpawnResponseV2)
            };
            request_sequence = reply.req_seq;
            class = 4;
        } else if view.kind == SPAWN_MSG_KIND_REQUEST
            && view.payload.len() == core::mem::size_of::<SpawnControlRequestV1>()
        {
            let control = unsafe {
                core::ptr::read_unaligned(view.payload.as_ptr() as *const SpawnControlRequestV1)
            };
            if control.abi_version == SPAWN_CONTROL_REQUEST_ABI_V1 {
                class = if control.op == SPAWN_CTRL_OP_HEARTBEAT {
                    1
                } else {
                    2
                };
                detail = (control.op & 0xffff) | ((control.node & 0xffff) << 16);
            }
        } else if view.kind == SPAWN_MSG_KIND_REQUEST {
            class = 3;
        } else if matches!(
            view.kind,
            SPAWN_MSG_KIND_GPU_PROGRESS | SPAWN_MSG_KIND_GPU_ARMED
        ) {
            class = 5;
        }
        Self {
            sequence: view.seq,
            trace: view.trace_id,
            request_sequence,
            endpoint_generation: view.transport_endpoint_generation.map_or(0, |v| v.get()),
            kind: view.kind,
            flags: view.flags,
            payload_len: view.payload.len() as u32,
            slot_capacity: capacity as u32,
            lane: lane.physical_offset() as u8 + 1,
            class,
            detail,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub ordinal: u64,
    pub identity: Identity,
    pub a: Option<Counter>,
    pub b: Option<Counter>,
    pub slot: u32,
    pub outcome: u32,
    pub decision: u8,
    pub quality: u32,
    pub bound_endpoint: Option<(u32, u64)>,
    pub bound_request_sequence: u64,
}
impl Entry {
    pub const ZERO: Self = Self {
        ordinal: 0,
        identity: Identity::ZERO,
        a: None,
        b: None,
        slot: u32::MAX,
        outcome: 0,
        decision: 0,
        quality: 0,
        bound_endpoint: None,
        bound_request_sequence: 0,
    };
    pub fn encode(self) -> [u8; ENTRY_BYTES] {
        let mut b = [0; ENTRY_BYTES];
        for (o, v) in [
            (0, self.ordinal),
            (8, self.identity.sequence),
            (16, self.identity.trace),
            (24, self.identity.request_sequence),
            (32, self.a.map_or(0, |v| v.counter)),
            (40, self.a.map_or(0, |v| v.frequency)),
            (48, self.b.map_or(0, |v| v.counter)),
            (56, self.b.map_or(0, |v| v.frequency)),
        ] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (64, self.identity.flags),
            (68, self.identity.endpoint_generation),
            (72, self.identity.payload_len),
            (76, self.identity.slot_capacity),
            (80, self.slot),
            (84, self.outcome),
            (88, self.identity.kind),
            (92, self.identity.class),
            (96, self.quality),
            (104, self.identity.detail),
        ] {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[100] = self.identity.lane;
        b[101] = self.decision;
        b[102] = u8::from(self.a.is_some()) | (u8::from(self.b.is_some()) << 1);
        if let Some((pid, generation)) = self.bound_endpoint {
            b[103] = 1;
            b[108..112].copy_from_slice(&pid.to_le_bytes());
            b[112..120].copy_from_slice(&generation.to_le_bytes());
        }
        b[120..128].copy_from_slice(&self.bound_request_sequence.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != ENTRY_BYTES || b[103] > 1 || b[102] & !3 != 0 {
            return None;
        }
        let u64_at = |o| Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?));
        let u32_at = |o| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?));
        let a = Counter {
            counter: u64_at(32)?,
            frequency: u64_at(40)?,
        };
        let z = Counter {
            counter: u64_at(48)?,
            frequency: u64_at(56)?,
        };
        if (b[102] & 1 == 0 && a != Counter::ZERO) || (b[102] & 2 == 0 && z != Counter::ZERO) {
            return None;
        }
        let bound_endpoint = (b[103] != 0).then_some((u32_at(108)?, u64_at(112)?));
        let value = Self {
            ordinal: u64_at(0)?,
            identity: Identity {
                sequence: u64_at(8)?,
                trace: u64_at(16)?,
                request_sequence: u64_at(24)?,
                flags: u32_at(64)?,
                endpoint_generation: u32_at(68)?,
                payload_len: u32_at(72)?,
                slot_capacity: u32_at(76)?,
                kind: u32_at(88)?,
                class: u32_at(92)?,
                detail: u32_at(104)?,
                lane: b[100],
            },
            a: (b[102] & 1 != 0).then_some(a),
            b: (b[102] & 2 != 0).then_some(z),
            slot: u32_at(80)?,
            outcome: u32_at(84)?,
            decision: b[101],
            quality: u32_at(96)?,
            bound_endpoint,
            bound_request_sequence: u64_at(120)?,
        };
        (value.bound_endpoint.is_some() == (value.bound_request_sequence != 0)
            && value
                .bound_endpoint
                .is_none_or(|(pid, generation)| pid != 0 && generation != 0)
            && value.ordinal != 0
            && value.quality & !QUALITY_MASK == 0
            && value.decision <= 3
            && value.identity.lane <= 2
            && value.encode().as_slice() == b)
            .then_some(value)
    }
    pub fn clock_quality(self, mode: Mode) -> u32 {
        if mode != Mode::Timed || !matches!(self.decision, 1 | 2) {
            return 0;
        }
        match (self.a, self.b) {
            (None, _) | (_, None) => Q_MISSING_CLOCK,
            (Some(a), Some(b)) if a.frequency == 0 || a.frequency != b.frequency => Q_FREQUENCY,
            (Some(a), Some(b)) if b.counter < a.counter => Q_BACKWARD,
            (Some(a), Some(b)) if a.elapsed_ns(b).is_none() => Q_COUNTER_OVERFLOW,
            _ => 0,
        }
    }
    pub fn valid_for(self, mode: Mode) -> bool {
        if self.identity.class >= CLASSES as u32
            || self.identity.lane == 0
            || self.identity.lane > 2
        {
            return false;
        }
        if mode == Mode::Off {
            return false;
        }
        if self.bound_endpoint.is_some() != (self.bound_request_sequence != 0) {
            return false;
        }
        if self
            .bound_endpoint
            .is_some_and(|(pid, generation)| pid == 0 || generation == 0)
        {
            return false;
        }
        let terminal = matches!(self.decision, 1 | 2);
        let clock_mask = Q_MISSING_CLOCK | Q_FREQUENCY | Q_BACKWARD | Q_COUNTER_OVERFLOW;
        if self.quality & clock_mask != self.clock_quality(mode) {
            return false;
        }
        if (!terminal || mode != Mode::Timed) && (self.a.is_some() || self.b.is_some()) {
            return false;
        }
        match (self.outcome, self.decision) {
            (2, 1) | (3, 2) | (4, 3) => {
                self.identity.sequence != 0
                    && self.identity.payload_len <= self.identity.slot_capacity
                    && self.slot != u32::MAX
                    && self.quality
                        & (Q_CALLBACK_NOT_REACHED | Q_UNEXPECTED_RESULT | Q_IDENTITY_MISSING)
                        == 0
            }
            (16..=24, 0) => {
                self.quality & (Q_CALLBACK_NOT_REACHED | Q_IDENTITY_MISSING)
                    == (Q_CALLBACK_NOT_REACHED | Q_IDENTITY_MISSING)
                    && self.a.is_none()
                    && self.b.is_none()
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Summary {
    pub count: u64,
    pub last: Identity,
}
impl Summary {
    pub const ZERO: Self = Self {
        count: 0,
        last: Identity::ZERO,
    };
}

/// Probe-owned FSM state. Only the probe and its child observation modules
/// mutate it; everyone else gets the read-only accessors below.
pub struct Ledger<const N: usize> {
    scope: Digest256,
    mode: Option<Mode>,
    frozen: bool,
    counts: [u64; STAGES],
    quality: u32,
    entries: [Entry; N],
    len: usize,
    dropped: u64,
    summaries: [Summary; STAGES * CLASSES],
    markers: StartupMarkers,
    hello: HelloObservation,
    receive: ReceiveObservation,
    selected_reply: SelectedReplyObservation,
}
impl<const N: usize> Ledger<N> {
    const fn new() -> Self {
        Self {
            scope: Digest256::zero(),
            mode: None,
            frozen: false,
            counts: [0; STAGES],
            quality: 0,
            entries: [Entry::ZERO; N],
            len: 0,
            dropped: 0,
            summaries: [Summary::ZERO; STAGES * CLASSES],
            markers: StartupMarkers::ZERO,
            hello: HelloObservation::ZERO,
            receive: ReceiveObservation::ZERO,
            selected_reply: SelectedReplyObservation::ZERO,
        }
    }
    fn add(&mut self, stage: Stage, identity: Identity) {
        let i = stage as usize;
        if let Some(v) = self.counts[i].checked_add(1) {
            self.counts[i] = v;
        } else {
            self.quality |= Q_COUNTER_OVERFLOW;
        }
        let class = identity.class as usize;
        if class >= CLASSES {
            self.quality |= Q_IDENTITY_MISSING;
            return;
        }
        let cell = &mut self.summaries[i * CLASSES + class];
        if let Some(v) = cell.count.checked_add(1) {
            cell.count = v;
        } else {
            self.quality |= Q_COUNTER_OVERFLOW;
        }
        cell.last = identity;
    }
}
impl<const N: usize> Ledger<N> {
    pub fn scope(&self) -> Digest256 {
        self.scope
    }
    pub fn counts(&self) -> &[u64; STAGES] {
        &self.counts
    }
    pub fn quality(&self) -> u32 {
        self.quality
    }
    pub fn entries(&self) -> &[Entry; N] {
        &self.entries
    }
    pub fn entry_count(&self) -> usize {
        self.len
    }
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
    pub fn markers(&self) -> &StartupMarkers {
        &self.markers
    }
}

/// Read-only lock guard: holds the ledger lock but grants no mutation.
pub struct LedgerView<'a, const N: usize>(spin::MutexGuard<'a, Ledger<N>>);
impl<const N: usize> core::ops::Deref for LedgerView<'_, N> {
    type Target = Ledger<N>;
    fn deref(&self) -> &Ledger<N> {
        &self.0
    }
}

pub struct Probe<const N: usize> {
    pub actor: Actor,
    mode: AtomicU32,
    ledger: Mutex<Ledger<N>>,
    lock_losses: AtomicU64,
    recording_full: AtomicU32,
    // CLOSED and the number of acquired observations share one CAS order.
    state: AtomicU32,
    external_quality: AtomicU32,
    hello_claims: AtomicU32,
    receive_queries: AtomicU32,
}
impl<const N: usize> Probe<N> {
    pub const fn new(actor: Actor) -> Self {
        Self {
            actor,
            mode: AtomicU32::new(0),
            ledger: Mutex::new(Ledger::new()),
            lock_losses: AtomicU64::new(0),
            recording_full: AtomicU32::new(0),
            state: AtomicU32::new(CLOSED),
            external_quality: AtomicU32::new(0),
            hello_claims: AtomicU32::new(0),
            receive_queries: AtomicU32::new(0),
        }
    }
    pub fn mode(&self) -> Option<Mode> {
        Mode::from_raw(self.mode.load(Ordering::Acquire))
    }
    /// Blocking read-only view of the ledger for host diagnostics and tests.
    pub fn ledger(&self) -> LedgerView<'_, N> {
        LedgerView(self.ledger.lock())
    }
    /// Non-blocking read-only view; `None` while any observation holds the lock.
    pub fn try_ledger(&self) -> Option<LedgerView<'_, N>> {
        self.ledger.try_lock().map(LedgerView)
    }
    pub fn incomplete(&self) {
        if self.mode() != Some(Mode::Off) {
            self.external_quality
                .fetch_or(Q_INCOMPLETE, Ordering::Relaxed);
        }
    }
    fn acquire(&self) -> bool {
        if !matches!(self.mode(), Some(Mode::Counts | Mode::Timed)) {
            return false;
        }
        let old = self.state.load(Ordering::Acquire);
        if old & CLOSED != 0 {
            return false;
        }
        if old == CLOSED - 1
            || self
                .state
                .compare_exchange(old, old + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            self.external_quality
                .fetch_or(Q_INCOMPLETE, Ordering::Relaxed);
            return false;
        }
        true
    }
    pub fn recording(&self) -> bool {
        matches!(self.mode(), Some(Mode::Counts | Mode::Timed))
            && self.state.load(Ordering::Acquire) & CLOSED == 0
    }
    pub fn configure(&self, mode: Mode, scope: Digest256) -> bool {
        if scope.is_zero() {
            return false;
        }
        let Some(mut state) = self.ledger.try_lock() else {
            return false;
        };
        if let Some(old) = state.mode {
            return old == mode && state.scope == scope && !state.frozen;
        }
        if state.frozen {
            return false;
        }
        state.mode = Some(mode);
        state.scope = scope;
        self.mode.store(mode as u32, Ordering::Release);
        self.state.store(0, Ordering::Release);
        true
    }
    fn record(&self, stage: Stage, id: Identity, mut entry: Option<Entry>) {
        if !matches!(self.mode(), Some(Mode::Counts | Mode::Timed))
            || self.state.load(Ordering::Acquire) & CLOSED != 0
        {
            return;
        }
        let Some(mut state) = self.ledger.try_lock() else {
            let _ = self
                .lock_losses
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1));
            return;
        };
        if state.frozen {
            return;
        }
        state.add(stage, id);
        if let Some(ref mut e) = entry {
            state.quality |= e.quality;
            if state.len < N {
                e.ordinal = state.len as u64 + 1;
                let cursor = state.len;
                state.entries[cursor] = *e;
                state.len += 1;
            } else {
                state.quality |= Q_OVERFLOW;
                state.dropped = state.dropped.saturating_add(1);
                self.recording_full.store(1, Ordering::Relaxed);
            }
        }
    }
    /// Producer stages are counts plus last identity. Individual entry storage
    /// is reserved for consumer decisions and nonempty failures.
    pub fn stage(&self, stage: Stage, identity: Identity) {
        if !self.acquire() {
            return;
        }
        self.record(stage, identity, None);
        self.state.fetch_sub(1, Ordering::Release);
    }
    pub fn freeze(&self) -> bool {
        // Stop new A/B and producer observations before taking the ledger
        // lock. An already-started pair may finish B, but is explicitly partial
        // if it crossed this frontier; it cannot be silently dropped as clean.
        let previous = self.state.fetch_or(CLOSED, Ordering::AcqRel);
        if previous & !CLOSED != 0 {
            self.external_quality
                .fetch_or(Q_INCOMPLETE, Ordering::Relaxed);
        }
        let Some(mut state) = self.ledger.try_lock() else {
            return false;
        };
        if state.mode.is_none() || state.frozen {
            return false;
        }
        state.frozen = true;
        if self.lock_losses.load(Ordering::Relaxed) != 0 {
            state.quality |= Q_LOCK_UNAVAILABLE;
        }
        state.quality |= self.external_quality.load(Ordering::Relaxed);
        true
    }
    /// The real consumer and callback are invoked exactly once, even OFF,
    /// missing configuration, overflow, or observer-lock contention.
    pub fn consume<T, const S: usize>(
        &self,
        ring: &SpawnRing,
        lane: SpawnRingLaneV2,
        sink: &mut SpawnRingConsumeSinkV2<T, S>,
        mut callback: impl FnMut(SpawnRingEntryView<'_>) -> Decision<T>,
        mut clock: impl FnMut() -> Option<Counter>,
    ) -> Result<Consumed, SpawnRingError> {
        self.consume_bound(ring, lane, sink, &mut callback, |_| None, &mut clock)
    }
    pub fn consume_bound<T, const S: usize>(
        &self,
        ring: &SpawnRing,
        lane: SpawnRingLaneV2,
        sink: &mut SpawnRingConsumeSinkV2<T, S>,
        mut callback: impl FnMut(SpawnRingEntryView<'_>) -> Decision<T>,
        mut bound: impl FnMut(&Decision<T>) -> Option<(u32, u64, u64)>,
        mut clock: impl FnMut() -> Option<Counter>,
    ) -> Result<Consumed, SpawnRingError> {
        let mut entry = Entry::ZERO;
        let mut timed = false;
        // Known active probes cover even pre-callback errors/Empty. The very
        // first GTK callback can configure an unarmed probe and acquire there.
        let mut observed = self.acquire();
        let result = ring.try_consume_on_lane_with_sink(lane, sink, |view| {
            let decision = callback(view);
            // The callback may configure the initial GTK request's probe. No
            // observer lock or mutation occurs between A and the real return.
            let mode = self.mode();
            if matches!(mode, Some(Mode::Counts | Mode::Timed)) {
                if !observed {
                    observed = self.acquire();
                }
                if !observed {
                    return decision;
                }
                entry.identity = Identity::from_view(view, lane, ring.payload_capacity());
                if let Some((pid, generation, sequence)) = bound(&decision) {
                    entry.bound_endpoint = Some((pid, generation));
                    entry.bound_request_sequence = sequence;
                }
                entry.decision = match &decision {
                    Decision::Commit(_) => 1,
                    Decision::Invalidate(_) => 2,
                    Decision::Retry => 3,
                };
                let terminal = matches!(&decision, Decision::Commit(_) | Decision::Invalidate(_));
                timed = terminal
                    && mode == Some(Mode::Timed)
                    && self.recording_full.load(Ordering::Relaxed) == 0;
                if timed {
                    entry.a = clock();
                }
            }
            decision
        });
        // B: no consumer_result, accounting, lock, or other observation first.
        if timed {
            entry.b = clock();
        }
        if !matches!(self.mode(), Some(Mode::Counts | Mode::Timed)) {
            return result;
        }
        let stage = match result {
            Ok(Consumed::Empty { .. }) => Stage::Empty,
            Ok(Consumed::Committed { slot, sequence, .. }) => {
                entry.slot = slot;
                if entry.identity.sequence != sequence || entry.decision != 1 {
                    entry.quality |= Q_UNEXPECTED_RESULT;
                }
                Stage::Commit
            }
            Ok(Consumed::Invalidated { slot, sequence, .. }) => {
                entry.slot = slot;
                if entry.identity.sequence != sequence || entry.decision != 2 {
                    entry.quality |= Q_UNEXPECTED_RESULT;
                }
                Stage::Invalidate
            }
            Ok(Consumed::Retried { slot, sequence, .. }) => {
                entry.slot = slot;
                if entry.identity.sequence != sequence || entry.decision != 3 {
                    entry.quality |= Q_UNEXPECTED_RESULT;
                }
                Stage::Retry
            }
            Err(SpawnRingError::ConsumerStalled) => Stage::ConsumerStalled,
            Err(SpawnRingError::SinkFull) => Stage::SinkFull,
            Err(_) => Stage::OtherConsumerError,
        };
        entry.outcome = outcome_code(result);
        if entry.decision == 0 && !matches!(result, Ok(Consumed::Empty { .. })) {
            entry.quality |= Q_CALLBACK_NOT_REACHED | Q_IDENTITY_MISSING;
            entry.identity.lane = lane.physical_offset() as u8 + 1;
            entry.identity.slot_capacity = ring.payload_capacity() as u32;
        }
        if self.mode() == Some(Mode::Timed) && matches!(entry.decision, 1 | 2) {
            match (entry.a, entry.b) {
                (Some(a), Some(b)) if a.frequency == 0 || a.frequency != b.frequency => {
                    entry.quality |= Q_FREQUENCY
                }
                (Some(a), Some(b)) if b.counter < a.counter => entry.quality |= Q_BACKWARD,
                (None, _) | (_, None) => entry.quality |= Q_MISSING_CLOCK,
                _ => {}
            }
        }
        let id = entry.identity;
        self.record(
            stage,
            id,
            (!matches!(result, Ok(Consumed::Empty { .. }))).then_some(entry),
        );
        if observed {
            self.state.fetch_sub(1, Ordering::Release);
        }
        result
    }
}
fn outcome_code(result: Result<Consumed, SpawnRingError>) -> u32 {
    match result {
        Ok(Consumed::Empty { .. }) => 1,
        Ok(Consumed::Committed { .. }) => 2,
        Ok(Consumed::Invalidated { .. }) => 3,
        Ok(Consumed::Retried { .. }) => 4,
        Err(SpawnRingError::BadLayout) => 16,
        Err(SpawnRingError::Full) => 17,
        Err(SpawnRingError::PayloadTooLarge) => 18,
        Err(SpawnRingError::Corrupt) => 19,
        Err(SpawnRingError::SequenceExhausted) => 20,
        Err(SpawnRingError::CursorExhausted) => 21,
        Err(SpawnRingError::ReservationStalled) => 22,
        Err(SpawnRingError::ConsumerStalled) => 23,
        Err(SpawnRingError::SinkFull) => 24,
    }
}
pub fn scope_digest(bytes: &[u8]) -> Digest256 {
    Digest256(Sha256::digest(bytes).into())
}

#[path = "control_retirement_report.rs"]
mod report;
pub use report::{Report, StartupBinding, StartupMarkers};
#[path = "control_hello_observation.rs"]
mod hello;
pub use hello::{
    HelloClient, HelloError, HelloObservation, HelloQueueReceipt, HelloToken, HelloWriteReceipt,
};
#[path = "control_dbus_receive.rs"]
mod receive;
use receive::RECEIVE_BYTES;
pub use receive::{
    RECEIVE_READS, RECEIVE_REQUESTS, ReceiveCounter, ReceiveObservation, ReceiveRequest,
    ReceiveSpan,
};
#[path = "control_dbus_selected_reply.rs"]
mod selected_reply;
pub use selected_reply::{
    SELECTED_PARTIAL, SELECTED_QUEUED, SELECTED_REQUEST_DIGEST, SELECTED_REQUEST_SERIAL,
    SELECTED_SEND_ERROR, SELECTED_WOULD_BLOCK, SELECTED_WRITTEN, SELECTED_ZERO_WRITE,
    SelectedReplyClient, SelectedReplyObservation, SelectedReplyQueueReceipt,
    SelectedReplySignalReceipt, SelectedReplyWriteReceipt,
};
