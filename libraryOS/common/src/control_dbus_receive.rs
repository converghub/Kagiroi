//! One AUTH-bound stream. A request's completing positive read is an upper
//! boundary for byte availability, not parser/client/GTask completion.
use super::*;

pub const RECEIVE_READS: usize = 32;
pub const RECEIVE_REQUESTS: usize = 16;
pub(super) const RECEIVE_BYTES: usize = 64 + RECEIVE_READS * 32 + RECEIVE_REQUESTS * 64;

/// Lives in the actual accepted client. OFF never advances a new counter.
pub struct ReceiveCounter {
    enabled: bool,
    total: u64,
}
impl ReceiveCounter {
    pub const fn new(enabled: bool) -> Self {
        Self { enabled, total: 0 }
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn total(&self) -> u64 {
        self.total
    }
    pub fn advance(&mut self, read: usize, submitted: usize) -> Result<Option<(u64, u64)>, ()> {
        if !self.enabled {
            return Ok(None);
        }
        if read == 0 || read > submitted {
            self.enabled = false;
            return Err(());
        }
        let start = self.total;
        let Some(end) = start.checked_add(read as u64) else {
            self.enabled = false;
            return Err(());
        };
        self.total = end;
        Ok(Some((start, end)))
    }
    pub fn message_range(&self, buffered: usize, bytes: usize) -> Option<(u64, u64)> {
        if !self.enabled || bytes == 0 || bytes > buffered {
            return None;
        }
        let start = self.total.checked_sub(buffered as u64)?;
        Some((start, start.checked_add(bytes as u64)?))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiveSpan {
    pub start: u64,
    pub end: u64,
    pub sample: Counter,
}
impl ReceiveSpan {
    pub const ZERO: Self = Self {
        start: 0,
        end: 0,
        sample: Counter::ZERO,
    };
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiveRequest {
    pub serial: u32,
    pub method: u32,
    pub message_type: u8,
    pub header_flags: u8,
    pub start: u64,
    pub end: u64,
    pub wire_digest: Digest256,
}
impl ReceiveRequest {
    pub const ZERO: Self = Self {
        serial: 0,
        method: 0,
        message_type: 0,
        header_flags: 0,
        start: 0,
        end: 0,
        wire_digest: Digest256::zero(),
    };
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiveObservation {
    pub bound: bool,
    pub quality: u32,
    pub received: u64,
    pub pre_scope: u64,
    pub parsed: u64,
    pub read_count: u32,
    pub request_count: u32,
    pub queries: u32,
    pub dropped_reads: u32,
    pub dropped_requests: u32,
    pub presence: u32,
    pub reads: [ReceiveSpan; RECEIVE_READS],
    pub requests: [ReceiveRequest; RECEIVE_REQUESTS],
}
impl ReceiveObservation {
    pub const ZERO: Self = Self {
        bound: false,
        quality: 0,
        received: 0,
        pre_scope: 0,
        parsed: 0,
        read_count: 0,
        request_count: 0,
        queries: 0,
        dropped_reads: 0,
        dropped_requests: 0,
        presence: 0,
        reads: [ReceiveSpan::ZERO; RECEIVE_READS],
        requests: [ReceiveRequest::ZERO; RECEIVE_REQUESTS],
    };

    pub fn completing_read(&self, request: &ReceiveRequest) -> Option<(usize, ReceiveSpan, bool)> {
        if request.end <= self.pre_scope {
            return None;
        }
        self.reads
            .get(..self.read_count as usize)?
            .iter()
            .copied()
            .enumerate()
            .find(|(_, r)| r.start < request.end && request.end <= r.end)
            .map(|(i, r)| (i, r, self.presence & (1 << i) != 0))
    }
    pub fn required_quality(
        &self,
        actor: Actor,
        mode: Mode,
        hello: &HelloObservation,
        markers: &StartupMarkers,
    ) -> u32 {
        if actor == Actor::Orchestrator || mode == Mode::Off {
            return 0;
        }
        let mut q = self.quality;
        if self.read_count > RECEIVE_READS as u32 || self.request_count > RECEIVE_REQUESTS as u32 {
            return q | Q_OVERFLOW | Q_INCOMPLETE;
        }
        if !self.bound {
            return q | Q_INCOMPLETE;
        }
        if self.parsed != self.received {
            q |= Q_INCOMPLETE;
        }
        if self.dropped_reads != 0 || self.dropped_requests != 0 {
            q |= Q_OVERFLOW;
        }
        if mode == Mode::Timed && self.queries != self.read_count {
            q |= Q_INCOMPLETE;
        }
        let mut prior = markers.samples[1];
        for (i, r) in self.reads[..self.read_count as usize].iter().enumerate() {
            if mode == Mode::Timed {
                if self.presence & (1 << i) == 0 {
                    q |= Q_MISSING_CLOCK;
                    continue;
                }
                if r.sample.frequency == 0 {
                    q |= Q_FREQUENCY;
                }
                if let Some(p) = prior {
                    if p.frequency != r.sample.frequency {
                        q |= Q_FREQUENCY;
                    } else if p.counter > r.sample.counter {
                        q |= Q_BACKWARD;
                    }
                }
                prior = Some(r.sample);
            }
        }
        if let (Some(a), Some(b)) = (prior, markers.samples[2]) {
            if a.frequency != b.frequency {
                q |= Q_FREQUENCY;
            } else if a.counter > b.counter {
                q |= Q_BACKWARD;
            }
        }
        if hello.connection == 0 || hello.lifetime == 0 {
            q |= Q_IDENTITY_MISSING;
        }
        if !self.requests[..self.request_count as usize]
            .iter()
            .any(|r| r.method == 1 && r.serial == hello.request_serial && r.serial != 0)
        {
            q |= Q_INCOMPLETE;
        }
        for r in &self.requests[..self.request_count as usize] {
            if r.end > self.pre_scope && self.completing_read(r).is_none() {
                q |= Q_INCOMPLETE;
            }
        }
        q
    }
    pub fn valid(&self, actor: Actor, mode: Mode) -> bool {
        if actor == Actor::Orchestrator || mode == Mode::Off || !self.bound {
            return *self == Self::ZERO;
        }
        if self.quality & !QUALITY_MASK != 0
            || self.pre_scope > self.received
            || self.parsed > self.received
            || self.read_count > RECEIVE_READS as u32
            || self.request_count > RECEIVE_REQUESTS as u32
            || self.queries > RECEIVE_READS as u32
            || (mode != Mode::Timed && (self.queries != 0 || self.presence != 0))
            || (self.read_count < 32 && self.presence >> self.read_count != 0)
        {
            return false;
        }
        let mut last = self.pre_scope;
        for (i, r) in self.reads.iter().enumerate() {
            if i >= self.read_count as usize {
                if *r != ReceiveSpan::ZERO {
                    return false;
                }
                continue;
            }
            if r.start != last || r.start >= r.end || r.end > self.received {
                return false;
            }
            if self.presence & (1 << i) == 0 && r.sample != Counter::ZERO {
                return false;
            }
            last = r.end;
        }
        if last != self.received && self.dropped_reads == 0 {
            return false;
        }
        if mode == Mode::Timed && self.queries < self.read_count {
            return false;
        }
        let mut last = 0;
        for (i, r) in self.requests.iter().enumerate() {
            if i >= self.request_count as usize {
                if *r != ReceiveRequest::ZERO {
                    return false;
                }
                continue;
            }
            if r.serial == 0
                || r.message_type != 1
                || r.start < last
                || r.start >= r.end
                || r.end > self.parsed
                || r.wire_digest.is_zero()
                || !matches!(r.method, 1..=10 | 20..=22 | 30..=32 | 255)
            {
                return false;
            }
            last = r.end;
        }
        true
    }
    pub fn encode(&self) -> [u8; RECEIVE_BYTES] {
        let mut b = [0; RECEIVE_BYTES];
        if !self.bound {
            return b;
        }
        b[..8].copy_from_slice(b"KGDBRX01");
        fn p32(b: &mut [u8], o: usize, v: u32) {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        fn p64(b: &mut [u8], o: usize, v: u64) {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        p32(&mut b, 8, 1);
        p32(&mut b, 12, self.quality);
        p64(&mut b, 16, self.received);
        p64(&mut b, 24, self.pre_scope);
        p64(&mut b, 32, self.parsed);
        for (o, v) in [
            (40, self.read_count),
            (44, self.request_count),
            (48, self.queries),
            (52, self.dropped_reads),
            (56, self.dropped_requests),
            (60, self.presence),
        ] {
            p32(&mut b, o, v);
        }
        for (i, r) in self.reads.iter().enumerate() {
            let o = 64 + i * 32;
            p64(&mut b, o, r.start);
            p64(&mut b, o + 8, r.end);
            p64(&mut b, o + 16, r.sample.counter);
            p64(&mut b, o + 24, r.sample.frequency);
        }
        for (i, r) in self.requests.iter().enumerate() {
            let o = 64 + RECEIVE_READS * 32 + i * 64;
            p32(&mut b, o, r.serial);
            p32(&mut b, o + 4, r.method);
            b[o + 8] = r.message_type;
            b[o + 9] = r.header_flags;
            p64(&mut b, o + 16, r.start);
            p64(&mut b, o + 24, r.end);
            b[o + 32..o + 64].copy_from_slice(&r.wire_digest.0);
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != RECEIVE_BYTES {
            return None;
        }
        if b.iter().all(|v| *v == 0) {
            return Some(Self::ZERO);
        }
        if &b[..8] != b"KGDBRX01" {
            return None;
        }
        let u32at = |o| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?));
        let u64at = |o| Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?));
        if u32at(8)? != 1 {
            return None;
        }
        let mut v = Self::ZERO;
        v.bound = true;
        v.quality = u32at(12)?;
        v.received = u64at(16)?;
        v.pre_scope = u64at(24)?;
        v.parsed = u64at(32)?;
        v.read_count = u32at(40)?;
        v.request_count = u32at(44)?;
        v.queries = u32at(48)?;
        v.dropped_reads = u32at(52)?;
        v.dropped_requests = u32at(56)?;
        v.presence = u32at(60)?;
        if v.read_count > RECEIVE_READS as u32
            || v.request_count > RECEIVE_REQUESTS as u32
            || v.queries > RECEIVE_READS as u32
        {
            return None;
        }
        for (i, r) in v.reads.iter_mut().enumerate() {
            let o = 64 + i * 32;
            *r = ReceiveSpan {
                start: u64at(o)?,
                end: u64at(o + 8)?,
                sample: Counter {
                    counter: u64at(o + 16)?,
                    frequency: u64at(o + 24)?,
                },
            };
        }
        for (i, r) in v.requests.iter_mut().enumerate() {
            let o = 64 + RECEIVE_READS * 32 + i * 64;
            *r = ReceiveRequest {
                serial: u32at(o)?,
                method: u32at(o + 4)?,
                message_type: b[o + 8],
                header_flags: b[o + 9],
                start: u64at(o + 16)?,
                end: u64at(o + 24)?,
                wire_digest: Digest256(b[o + 32..o + 64].try_into().ok()?),
            };
        }
        (v.encode().as_slice() == b).then_some(v)
    }
}

impl<const N: usize> Probe<N> {
    /// Start only a private absolute byte counter at client acceptance. The
    /// mode is configured before launch, but its startup key can arrive later.
    /// No target selection, ledger lock/record, clock, or digest occurs here.
    /// Only a later exact AUTH token can admit reads into this probe's ledger.
    pub fn accepted_receive_counter(&self) -> ReceiveCounter {
        ReceiveCounter::new(self.actor == Actor::Display && self.recording())
    }
    fn receive_token(&self, token: HelloToken) -> bool {
        if self.actor != Actor::Display || token.origin != self as *const Self as usize {
            if self.recording() {
                self.external_quality
                    .fetch_or(Q_IDENTITY_MISSING, Ordering::Relaxed);
            }
            return false;
        }
        self.acquire()
    }
    pub fn receive_bound(&self, token: HelloToken, total: u64, parsed: u64) {
        if !self.receive_token(token) {
            return;
        }
        if let Some(mut s) = self.ledger.try_lock() {
            if s.frozen {
                self.external_quality
                    .fetch_or(Q_INCOMPLETE, Ordering::Relaxed);
            } else if !s.hello.matches(token) || s.receive.bound || parsed > total {
                s.quality |= Q_UNEXPECTED_RESULT;
            } else {
                s.receive.bound = true;
                s.receive.received = total;
                s.receive.pre_scope = total;
                s.receive.parsed = parsed;
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
    pub fn receive_read(
        &self,
        token: HelloToken,
        start: u64,
        end: u64,
        clock: impl FnOnce() -> Option<Counter>,
    ) {
        if !self.receive_token(token) {
            return;
        }
        // A positive recv has returned. Sample before ledger acquisition/hashing.
        let sample = if token.mode == Mode::Timed {
            if self
                .receive_queries
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                    (v < RECEIVE_READS as u32).then_some(v + 1)
                })
                .is_ok()
            {
                clock()
            } else {
                self.external_quality
                    .fetch_or(Q_OVERFLOW, Ordering::Relaxed);
                None
            }
        } else {
            None
        };
        if let Some(mut s) = self.ledger.try_lock() {
            if s.frozen {
                self.external_quality
                    .fetch_or(Q_INCOMPLETE, Ordering::Relaxed);
            } else if !s.hello.matches(token)
                || !s.receive.bound
                || s.receive.received != start
                || start >= end
            {
                s.quality |= Q_UNEXPECTED_RESULT;
            } else {
                let r = &mut s.receive;
                r.received = end;
                if r.read_count < RECEIVE_READS as u32 {
                    let i = r.read_count as usize;
                    r.reads[i] = ReceiveSpan {
                        start,
                        end,
                        sample: sample.unwrap_or(Counter::ZERO),
                    };
                    if sample.is_some() {
                        r.presence |= 1 << i;
                    }
                    r.read_count += 1;
                } else {
                    r.dropped_reads = r.dropped_reads.saturating_add(1);
                    r.quality |= Q_OVERFLOW;
                }
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
    pub fn receive_parsed(
        &self,
        token: HelloToken,
        start: u64,
        end: u64,
        request: Option<(u32, u32, u8)>,
        wire: &[u8],
    ) {
        if !self.receive_token(token) {
            return;
        }
        if let Some(mut s) = self.ledger.try_lock() {
            if s.frozen {
                self.external_quality
                    .fetch_or(Q_INCOMPLETE, Ordering::Relaxed);
            } else if !s.hello.matches(token)
                || !s.receive.bound
                || s.receive.parsed != start
                || start >= end
                || end > s.receive.received
                || end - start != wire.len() as u64
            {
                s.quality |= Q_UNEXPECTED_RESULT;
            } else {
                let r = &mut s.receive;
                r.parsed = end;
                if let Some((serial, method, flags)) = request {
                    if serial == 0 {
                        r.quality |= Q_UNEXPECTED_RESULT;
                    } else if r.request_count < RECEIVE_REQUESTS as u32 {
                        let i = r.request_count as usize;
                        r.requests[i] = ReceiveRequest {
                            serial,
                            method,
                            message_type: 1,
                            header_flags: flags,
                            start,
                            end,
                            wire_digest: Digest256(Sha256::digest(wire).into()),
                        };
                        r.request_count += 1;
                    } else {
                        r.dropped_requests = r.dropped_requests.saturating_add(1);
                        r.quality |= Q_OVERFLOW;
                    }
                }
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
    /// Exact bytes drained by the same AUTH parser, including subsequent
    /// NEGOTIATE/BEGIN lines. No request, hash, clock, or implicit gap allowance.
    pub fn receive_nonrequest(&self, token: HelloToken, start: u64, end: u64) {
        if !self.receive_token(token) {
            return;
        }
        if let Some(mut s) = self.ledger.try_lock() {
            if s.frozen {
                self.external_quality
                    .fetch_or(Q_INCOMPLETE, Ordering::Relaxed);
            } else if !s.hello.matches(token)
                || !s.receive.bound
                || s.receive.parsed != start
                || start >= end
                || end > s.receive.received
            {
                s.quality |= Q_UNEXPECTED_RESULT;
            } else {
                s.receive.parsed = end;
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
}
