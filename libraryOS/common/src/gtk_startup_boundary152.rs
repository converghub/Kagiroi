//! Finite startup sidecar; observational keys never confer process authority.
//! Raw samples are kind 2 CNTPCT/CNTFRQ. GPU accepted milliseconds use the
//! existing passive kind-2 clock, with floor-to-ms quantization, not kind 1.
use crate::{control_retirement_probe::Counter, gtk_cold_capture::Binding};
use sha2::{Digest, Sha256};

pub const BYTES: usize = 1024;
const CONSTRUCTOR_BYTES: usize = 256;
const MARKERS: usize = 7;
pub const PHASES: usize = 4;
const HELPERS: usize = 2;
pub const CLOCK_MISSING: u32 = 1;
const BINDING_INVALID: u32 = 2;
const ORDER_INVALID: u32 = 4;
pub const OVERFLOW: u32 = 8;
const CONTENDED: u32 = 16;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Marker {
    Launch,
    QueueInserted,
    RingBefore,
    RingAfter,
    ResponseObserved,
    OwnedSurface,
    GpuValidated,
}
pub const MARKER_NAMES: [&str; MARKERS] = [
    "launch_before_prepare",
    "queue_inserted_before_kick",
    "ring_write_lower_bound",
    "ring_receipt_upper_bound",
    "response_observed",
    "first_owned_surface",
    "frame1_gpu_validated",
];
pub const PHASE_NAMES: [&str; PHASES] = [
    "launch_to_response_observed",
    "response_to_owned",
    "owned_to_gpu_validated",
    "after_gpu_validated",
];
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PidWork {
    pub calls: u64,
    pub candidates: u64,
    pub normalizations: u64,
    pub proc_stats_queries: u64,
}
impl PidWork {
    fn add(&mut self, v: Self) -> Option<()> {
        let next = Self {
            calls: self.calls.checked_add(v.calls)?,
            candidates: self.candidates.checked_add(v.candidates)?,
            normalizations: self.normalizations.checked_add(v.normalizations)?,
            proc_stats_queries: self.proc_stats_queries.checked_add(v.proc_stats_queries)?,
        };
        *self = next;
        Some(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub quality: u32,
    pub loss: u64,
    pub attempt: u64,
    pub binding: Binding,
    pub namespace: u32,
    pub launch_digest: [u8; 32],
    pub entry_digest: [u8; 32],
    pub samples: [Option<Counter>; MARKERS],
    pub attempted: u64,
    pub accepted_flush_clock_ms: Option<u64>,
    pub frame_digest: [u8; 32],
    pub flush_digest: [u8; 32],
    pub work: [[PidWork; HELPERS]; PHASES],
}
impl Report {
    pub const fn empty() -> Self {
        Self {
            quality: 0,
            loss: 0,
            attempt: 0,
            binding: Binding {
                run: [0; 32],
                pid: 0,
                generation: 0,
                request_sequence: 0,
                trace: 0,
                scope: [0; 32],
            },
            namespace: 0,
            launch_digest: [0; 32],
            entry_digest: [0; 32],
            samples: [None; MARKERS],
            attempted: 0,
            accepted_flush_clock_ms: None,
            frame_digest: [0; 32],
            flush_digest: [0; 32],
            work: [[PidWork {
                calls: 0,
                candidates: 0,
                normalizations: 0,
                proc_stats_queries: 0,
            }; HELPERS]; PHASES],
        }
    }
    pub fn encode(&self) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        b[..8].copy_from_slice(b"KGS15201");
        b[8..10].copy_from_slice(&1u16.to_le_bytes());
        b[10..12].copy_from_slice(&(BYTES as u16).to_le_bytes());
        put32(&mut b, 12, self.quality);
        put64(&mut b, 16, 1);
        put64(&mut b, 24, self.loss);
        b[32..64].copy_from_slice(&self.binding.run);
        b[64..96].copy_from_slice(&self.binding.scope);
        for (o, v) in [
            (96, self.attempt),
            (104, self.binding.trace),
            (112, self.binding.request_sequence),
            (304, self.accepted_flush_clock_ms.unwrap_or(0)),
        ] {
            put64(&mut b, o, v)
        }
        put32(&mut b, 120, self.binding.pid);
        put32(&mut b, 124, self.binding.generation);
        b[128..160].copy_from_slice(&self.launch_digest);
        b[160..192].copy_from_slice(&self.entry_digest);
        let mut seen = 0;
        for (i, c) in self.samples.iter().enumerate() {
            if let Some(c) = c {
                seen |= 1 << i;
                put64(&mut b, 192 + i * 16, c.counter);
                put64(&mut b, 200 + i * 16, c.frequency)
            }
        }
        b[312..344].copy_from_slice(&self.frame_digest);
        b[344..376].copy_from_slice(&self.flush_digest);
        if self.accepted_flush_clock_ms.is_some() {
            seen |= 1 << 7;
        }
        put64(&mut b, 376, seen);
        put64(&mut b, 648, self.attempted);
        for (phase, work) in self.work.iter().enumerate() {
            for (helper, w) in work.iter().enumerate() {
                for (i, v) in [
                    w.calls,
                    w.candidates,
                    w.normalizations,
                    w.proc_stats_queries,
                ]
                .iter()
                .enumerate()
                {
                    put64(&mut b, 384 + (phase * HELPERS + helper) * 32 + i * 8, *v)
                }
            }
        }
        put32(&mut b, 640, self.namespace);
        put32(&mut b, 644, 2);
        let hash = Sha256::digest(&b[..BYTES - 32]);
        b[BYTES - 32..].copy_from_slice(&hash);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES {
            return None;
        }
        let mut r = Self::empty();
        r.quality = u32at(b, 12)?;
        r.loss = u64at(b, 24)?;
        r.binding = Binding {
            run: b[32..64].try_into().ok()?,
            scope: b[64..96].try_into().ok()?,
            pid: u32at(b, 120)?,
            generation: u32at(b, 124)?,
            request_sequence: u64at(b, 112)?,
            trace: u64at(b, 104)?,
        };
        r.attempt = u64at(b, 96)?;
        r.namespace = u32at(b, 640)?;
        r.launch_digest = b[128..160].try_into().ok()?;
        r.entry_digest = b[160..192].try_into().ok()?;
        let seen = u64at(b, 376)?;
        if seen >> 8 != 0 {
            return None;
        }
        for i in 0..MARKERS {
            if seen & (1 << i) != 0 {
                r.samples[i] = Some(Counter {
                    counter: u64at(b, 192 + i * 16)?,
                    frequency: u64at(b, 200 + i * 16)?,
                });
            }
        }
        r.attempted = u64at(b, 648)?;
        r.accepted_flush_clock_ms = if seen & (1 << 7) != 0 {
            Some(u64at(b, 304)?)
        } else {
            None
        };
        r.frame_digest = b[312..344].try_into().ok()?;
        r.flush_digest = b[344..376].try_into().ok()?;
        for p in 0..PHASES {
            for h in 0..HELPERS {
                let o = 384 + (p * HELPERS + h) * 32;
                r.work[p][h] = PidWork {
                    calls: u64at(b, o)?,
                    candidates: u64at(b, o + 8)?,
                    normalizations: u64at(b, o + 16)?,
                    proc_stats_queries: u64at(b, o + 24)?,
                };
            }
        }
        (r.encode().as_slice() == b).then_some(r)
    }
    /// All local endpoints, exact source and no loss. External constructor and
    /// HEADER linkage is checked separately against the actual stdout prefix.
    pub fn complete(&self) -> bool {
        self.quality == 0
            && self.loss == 0
            && self.attempt == 1
            && self.binding.valid()
            && self.namespace != 0
            && self.launch_digest != [0; 32]
            && self.entry_digest != [0; 32]
            && self.frame_digest != [0; 32]
            && self.flush_digest != [0; 32]
            && self.accepted_flush_clock_ms.is_some()
            && self.attempted == (1 << MARKERS) - 1
            && self
                .samples
                .iter()
                .all(|c| c.is_some_and(|v| v.frequency != 0))
            && self.ordered(Marker::Launch, Marker::QueueInserted)
            && self.ordered(Marker::QueueInserted, Marker::RingBefore)
            && self.ordered(Marker::RingBefore, Marker::RingAfter)
            && self.ordered(Marker::RingBefore, Marker::ResponseObserved)
            && self.ordered(Marker::ResponseObserved, Marker::OwnedSurface)
            && self.ordered(Marker::OwnedSurface, Marker::GpuValidated)
            && self
                .counter_ms(Marker::OwnedSurface)
                .is_some_and(|v| self.accepted_flush_clock_ms.is_some_and(|end| v <= end))
            && self
                .counter_ms(Marker::GpuValidated)
                .is_some_and(|v| self.accepted_flush_clock_ms.is_some_and(|end| v >= end))
    }
    fn ordered(&self, a: Marker, b: Marker) -> bool {
        self.elapsed_ns(a, b).is_some()
    }
    pub fn elapsed_ns(&self, a: Marker, b: Marker) -> Option<u64> {
        self.samples[a as usize]?.elapsed_ns(self.samples[b as usize]?)
    }
    pub fn counter_ms(&self, m: Marker) -> Option<u64> {
        let c = self.samples[m as usize]?;
        if c.frequency == 0 {
            return None;
        }
        u64::try_from(u128::from(c.counter) * 1000 / u128::from(c.frequency)).ok()
    }
    pub fn joins_frame(
        &self,
        binding: Binding,
        namespace: u32,
        launch: [u8; 32],
        entry: [u8; 32],
        frame: [u8; 32],
        flush: [u8; 32],
    ) -> bool {
        self.complete()
            && self.binding == binding
            && self.namespace == namespace
            && self.launch_digest == launch
            && self.entry_digest == entry
            && self.frame_digest == frame
            && self.flush_digest == flush
    }
}
/// A single launch attempt. No PID/sequence is synthesized before observation.
pub struct Recorder {
    report: Report,
    phase: usize,
    frozen: bool,
}
impl Recorder {
    pub const fn new() -> Self {
        Self {
            report: Report::empty(),
            phase: 0,
            frozen: false,
        }
    }
    pub fn begin(&mut self, c: Option<Counter>) {
        if self.report.attempt != 0 || self.frozen {
            self.report.quality |= ORDER_INVALID;
            return;
        }
        self.report.attempt = 1;
        self.mark(Marker::Launch, c);
    }
    pub fn prepared(&mut self, namespace: u32, launch: [u8; 32], entry: [u8; 32]) {
        if self.report.namespace != 0 || namespace == 0 || launch == [0; 32] || entry == [0; 32] {
            self.report.quality |= BINDING_INVALID;
            return;
        }
        self.report.namespace = namespace;
        self.report.launch_digest = launch;
        self.report.entry_digest = entry;
    }
    pub fn queued(&mut self, run: [u8; 32], scope: [u8; 32], trace: u64, c: Option<Counter>) {
        if self.report.binding.trace != 0
            || run == [0; 32]
            || scope == [0; 32]
            || !abi::spawn::spawn_trace_requires_stdout_sink_binding(trace)
        {
            self.report.quality |= BINDING_INVALID;
            return;
        }
        self.report.binding.run = run;
        self.report.binding.scope = scope;
        self.report.binding.trace = trace;
        self.mark(Marker::QueueInserted, c);
    }
    pub fn ring(&mut self, trace: u64, seq: u64, before: Option<Counter>, after: Option<Counter>) {
        if !(self.report.binding.trace == trace
            || crate::gtk_cold_capture::TracePair::matches(self.report.binding.trace, trace))
            || seq == 0
            || self.report.binding.request_sequence != 0
        {
            self.report.quality |= BINDING_INVALID;
            return;
        }
        self.report.binding.request_sequence = seq;
        self.mark(Marker::RingBefore, before);
        self.mark(Marker::RingAfter, after);
    }
    pub fn response(&mut self, key: Binding, c: Option<Counter>) {
        let old = self.report.binding;
        if old.run != key.run
            || old.scope != key.scope
            || old.trace != key.trace
            || old.request_sequence != key.request_sequence
            || !key.valid()
        {
            self.report.quality |= BINDING_INVALID;
            return;
        }
        self.report.binding = key;
        self.mark(Marker::ResponseObserved, c);
        self.phase = 1;
    }
    pub fn owned(&mut self, pid: u32, seq: u64, trace: u64, c: Option<Counter>) {
        if self.report.attempted & (1 << (Marker::OwnedSurface as usize)) != 0 {
            return;
        }
        if self.report.binding.pid != pid
            || self.report.binding.request_sequence != seq
            || !crate::gtk_cold_capture::TracePair::matches(self.report.binding.trace, trace)
        {
            self.report.quality |= BINDING_INVALID;
            return;
        }
        self.mark(Marker::OwnedSurface, c);
        self.phase = 2;
    }
    pub fn gpu(
        &mut self,
        pid: u32,
        seq: u64,
        trace: u64,
        frame: [u8; 32],
        flush: [u8; 32],
        accepted_ms: Option<u64>,
        c: Option<Counter>,
    ) {
        if self.report.binding.pid != pid
            || self.report.binding.request_sequence != seq
            || !crate::gtk_cold_capture::TracePair::matches(self.report.binding.trace, trace)
            || frame == [0; 32]
            || flush == [0; 32]
        {
            self.report.quality |= BINDING_INVALID;
            return;
        }
        self.report.frame_digest = frame;
        self.report.flush_digest = flush;
        self.report.accepted_flush_clock_ms = accepted_ms;
        if accepted_ms.is_none() {
            self.report.quality |= CLOCK_MISSING;
        }
        self.mark(Marker::GpuValidated, c);
        self.phase = 3;
    }
    fn mark(&mut self, m: Marker, c: Option<Counter>) {
        if self.frozen || self.report.attempted & (1 << (m as usize)) != 0 {
            self.report.quality |= ORDER_INVALID;
            return;
        }
        self.report.attempted |= 1 << (m as usize);
        if c.is_none_or(|v| v.frequency == 0) {
            self.report.quality |= CLOCK_MISSING
        }
        self.report.samples[m as usize] = c;
    }
    pub fn work(&mut self, helper: usize, work: PidWork) {
        if self.frozen || self.report.attempt == 0 {
            return;
        }
        if helper >= HELPERS || self.report.work[self.phase][helper].add(work).is_none() {
            self.report.quality |= OVERFLOW;
        }
    }
    pub fn freeze(&mut self, loss: u64) -> Report {
        self.frozen = true;
        self.report.loss = loss;
        if loss != 0 {
            self.report.quality |= CONTENDED
        }
        self.report
    }
}
impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

/// Independent constructor record. Emitted after real run/PID binding, while
/// its saved entry sample precedes dlsym. It consumes no KCS11901 sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Constructor {
    pub sequence: u64,
    pub loss: u64,
    pub flags: u32,
    pub pid: u32,
    pub run: [u8; 32],
    pub entry: Counter,
    pub emitted: Counter,
}
impl Constructor {
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != CONSTRUCTOR_BYTES
            || &b[..8] != b"KCS152CT"
            || u32at(b, 8)? != 1
            || u32at(b, 12)? != 256
            || b[112..224].iter().any(|v| *v != 0)
            || Sha256::digest(&b[..224]).as_slice() != &b[224..]
        {
            return None;
        }
        Some(Self {
            sequence: u64at(b, 16)?,
            loss: u64at(b, 24)?,
            flags: u32at(b, 32)?,
            pid: u32at(b, 36)?,
            run: b[40..72].try_into().ok()?,
            entry: Counter {
                counter: u64at(b, 72)?,
                frequency: u64at(b, 80)?,
            },
            emitted: Counter {
                counter: u64at(b, 88)?,
                frequency: u64at(b, 96)?,
            },
        })
        .filter(|_| u64at(b, 104) == Some(2))
    }
    pub fn joins(&self, r: &Report) -> bool {
        self.sequence == 1
            && self.loss == 0
            && self.flags == 0
            && self.pid == r.binding.pid
            && self.run == r.binding.run
            && self.entry.elapsed_ns(self.emitted).is_some()
            && r.samples[Marker::RingBefore as usize]
                .is_some_and(|start| start.elapsed_ns(self.entry).is_some())
    }
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes())
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes())
}
fn u32at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Parse actual source writes, not a Display-synthesized stdout record. A
/// constructor has its independent sequence, while HEADER retains sequence 1.
pub fn join_prefix(r: &Report, bytes: &[u8]) -> Option<(Constructor, Counter)> {
    let prefix = crate::gtk_cold_capture::View::decode(bytes)?;
    if prefix.binding != r.binding || prefix.quality != 0 || prefix.ring_loss != 0 {
        return None;
    }
    let mut body = prefix.body;
    let mut ctor = None;
    let mut header = None;
    while !body.is_empty() {
        let n = u32at(body, 0)? as usize;
        let record = body.get(4..4 + n)?;
        body = body.get(4 + n..)?;
        if record.get(..8) == Some(b"KCS152CT") {
            if ctor.is_some() {
                return None;
            }
            ctor = Some(Constructor::decode(record)?);
        }
        if record.get(..8) == Some(b"KCS11901") && u32at(record, 12) == Some(1) {
            if header.is_some()
                || record.len() != 256
                || record.get(8..10) != Some(2u16.to_le_bytes().as_slice())
                || record.get(10..12) != Some(256u16.to_le_bytes().as_slice())
                || u64at(record, 16) != Some(1)
                || u32at(record, 72) != Some(r.binding.pid)
                || u32at(record, 84) != Some(0)
                || record.get(120..152) != Some(r.binding.run.as_slice())
            {
                return None;
            }
            header = Some(Counter {
                counter: u64at(record, 48)?,
                frequency: u64at(record, 56)?,
            });
        }
    }
    let ctor = ctor?;
    let header = header?;
    (r.complete()
        && ctor.joins(r)
        && ctor.emitted.elapsed_ns(header).is_some()
        && header
            .elapsed_ns(r.samples[Marker::OwnedSurface as usize]?)
            .is_some())
    .then_some((ctor, header))
}
