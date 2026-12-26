//! One passive reply frontier, owned by the existing private AUTH lifetime.
//! The selector names this fixed experiment; it never chooses a DBus response.
use super::*;

pub const SELECTED_REQUEST_SERIAL: u32 = 13;
pub const SELECTED_REQUEST_DIGEST: [u8; 32] = [
    0x1c, 0x2b, 0x40, 0x7f, 0x64, 0xc0, 0x01, 0xf5, 0xde, 0xcd, 0x69, 0x29, 0x85, 0x96, 0x83, 0x4a,
    0x99, 0x5f, 0xcc, 0xad, 0xc1, 0xe7, 0x17, 0x16, 0xd6, 0x0f, 0x51, 0xec, 0x49, 0xe4, 0x0e, 0x57,
];
const SELECTED_REPLY_BYTES: usize = 88;
pub const SELECTED_QUEUED: u32 = 1;
pub const SELECTED_WRITTEN: u32 = 2;
pub const SELECTED_WOULD_BLOCK: u32 = 4;
pub const SELECTED_ZERO_WRITE: u32 = 8;
pub const SELECTED_SEND_ERROR: u32 = 16;
const SELECTED_OVERFLOW: u32 = 32;
const SELECTED_UNEXPECTED: u32 = 64;
pub const SELECTED_PARTIAL: u32 = 128;
const FLAGS: u32 = 255;
const QUEUED_CLOCK: u32 = 1 << 16;
const WRITTEN_CLOCK: u32 = 1 << 17;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectedReplyObservation {
    pub flags: u32,
    pub request_serial: u32,
    pub reply_serial: u32,
    pub message_bytes: u32,
    pub prefix: u32,
    pub through: u32,
    pub queued: Option<Counter>,
    pub written: Option<Counter>,
    pub wire_digest: Digest256,
}
impl SelectedReplyObservation {
    pub const ZERO: Self = Self {
        flags: 0,
        request_serial: 0,
        reply_serial: 0,
        message_bytes: 0,
        prefix: 0,
        through: 0,
        queued: None,
        written: None,
        wire_digest: Digest256::zero(),
    };
    pub fn end(&self) -> Option<u32> {
        self.prefix.checked_add(self.message_bytes)
    }
    pub fn valid(&self, actor: Actor, mode: Mode) -> bool {
        if actor == Actor::Orchestrator || mode == Mode::Off || self.flags == 0 {
            return *self == Self::ZERO;
        }
        self.flags & !FLAGS == 0
            && self.flags & SELECTED_QUEUED != 0
            && self.request_serial == SELECTED_REQUEST_SERIAL
            && self.reply_serial != 0
            && self.message_bytes != 0
            && self.end().is_some()
            && !self.wire_digest.is_zero()
            && (self.flags & SELECTED_WRITTEN == 0 || self.through >= self.end().unwrap())
            && (self.written.is_none() || self.flags & SELECTED_WRITTEN != 0)
            && (mode == Mode::Timed || (self.queued.is_none() && self.written.is_none()))
    }
    pub fn required_quality(
        &self,
        actor: Actor,
        mode: Mode,
        rx: &ReceiveObservation,
        markers: &StartupMarkers,
    ) -> u32 {
        if actor != Actor::Display || mode == Mode::Off {
            return 0;
        }
        let request = rx.requests[..rx.request_count as usize]
            .iter()
            .find(|r| r.serial == SELECTED_REQUEST_SERIAL);
        let Some(request) = request else {
            return if *self == Self::ZERO {
                0
            } else {
                Q_IDENTITY_MISSING
            };
        };
        if request.method != 5 || request.wire_digest.0 != SELECTED_REQUEST_DIGEST {
            return Q_IDENTITY_MISSING | Q_INCOMPLETE;
        }
        let mut q = 0;
        if self.flags & (SELECTED_QUEUED | SELECTED_WRITTEN) != (SELECTED_QUEUED | SELECTED_WRITTEN)
        {
            q |= Q_INCOMPLETE;
        }
        if self.flags & SELECTED_OVERFLOW != 0 {
            q |= Q_OVERFLOW;
        }
        if self.flags & (SELECTED_ZERO_WRITE | SELECTED_SEND_ERROR | SELECTED_UNEXPECTED) != 0 {
            q |= Q_UNEXPECTED_RESULT;
        }
        if mode == Mode::Timed {
            if self.queued.is_none() || self.written.is_none() {
                q |= Q_MISSING_CLOCK;
            }
            let start = rx
                .completing_read(request)
                .and_then(|(_, r, present)| present.then_some(r.sample));
            let mut prior = start;
            for value in [self.queued, self.written, markers.samples[2]]
                .into_iter()
                .flatten()
            {
                if value.frequency == 0 {
                    q |= Q_FREQUENCY;
                }
                if let Some(p) = prior {
                    if p.frequency != value.frequency {
                        q |= Q_FREQUENCY;
                    } else if p.counter > value.counter {
                        q |= Q_BACKWARD;
                    }
                }
                prior = Some(value);
            }
        }
        q
    }
    pub fn encode(&self) -> [u8; SELECTED_REPLY_BYTES] {
        let mut b = [0; SELECTED_REPLY_BYTES];
        let flags = self.flags
            | if self.queued.is_some() {
                QUEUED_CLOCK
            } else {
                0
            }
            | if self.written.is_some() {
                WRITTEN_CLOCK
            } else {
                0
            };
        for (i, value) in [
            flags,
            self.request_serial,
            self.reply_serial,
            self.message_bytes,
            self.prefix,
            self.through,
        ]
        .into_iter()
        .enumerate()
        {
            b[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (i, value) in [self.queued, self.written].into_iter().enumerate() {
            if let Some(v) = value {
                let o = 24 + i * 16;
                b[o..o + 8].copy_from_slice(&v.counter.to_le_bytes());
                b[o + 8..o + 16].copy_from_slice(&v.frequency.to_le_bytes());
            }
        }
        b[56..88].copy_from_slice(&self.wire_digest.0);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != SELECTED_REPLY_BYTES {
            return None;
        }
        let n = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let flags = n(0);
        if flags & !(FLAGS | QUEUED_CLOCK | WRITTEN_CLOCK) != 0 {
            return None;
        }
        let sample = |o| Counter {
            counter: u64::from_le_bytes(b[o..o + 8].try_into().unwrap()),
            frequency: u64::from_le_bytes(b[o + 8..o + 16].try_into().unwrap()),
        };
        let v = Self {
            flags: flags & FLAGS,
            request_serial: n(4),
            reply_serial: n(8),
            message_bytes: n(12),
            prefix: n(16),
            through: n(20),
            queued: (flags & QUEUED_CLOCK != 0).then(|| sample(24)),
            written: (flags & WRITTEN_CLOCK != 0).then(|| sample(40)),
            wire_digest: Digest256(b[56..88].try_into().ok()?),
        };
        (v.encode().as_slice() == b).then_some(v)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SelectedReplyQueueReceipt {
    token: HelloToken,
    observation: SelectedReplyObservation,
}
#[derive(Clone, Copy, Debug)]
pub struct SelectedReplyWriteReceipt {
    token: HelloToken,
    through: u32,
    complete: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct SelectedReplySignalReceipt {
    token: HelloToken,
    flag: u32,
}

pub struct SelectedReplyClient {
    token: HelloToken,
    request_matches: bool,
    queued: bool,
    finished: bool,
    end: u32,
    through: u32,
}
impl SelectedReplyClient {
    pub const fn new(token: HelloToken) -> Self {
        Self {
            token,
            request_matches: false,
            queued: false,
            finished: false,
            end: 0,
            through: 0,
        }
    }
    pub fn request(&mut self, serial: u32, method: u32, wire: &[u8]) {
        if !self.queued && serial == SELECTED_REQUEST_SERIAL && method == 5 {
            self.request_matches =
                <[u8; 32]>::from(Sha256::digest(wire)) == SELECTED_REQUEST_DIGEST;
        }
    }
    /// The caller has decoded the actual error serializer's bytes and passes
    /// its real header fields, rather than the request's configured phase.
    pub fn prepare_queue(
        &mut self,
        request_serial: u32,
        reply_serial: u32,
        actual_error: &str,
        prefix: usize,
        wire: &[u8],
    ) -> Result<Option<SelectedReplyQueueReceipt>, SelectedReplySignalReceipt> {
        if request_serial != SELECTED_REQUEST_SERIAL || !self.request_matches {
            return Ok(None);
        }
        if self.queued || self.finished {
            return Err(self.signal(SELECTED_UNEXPECTED));
        }
        self.queued = true;
        if actual_error != "org.freedesktop.DBus.Error.NameHasNoOwner"
            || wire.len() < 16
            || wire[0] != b'l'
            || wire[1] != 3
            || wire[3] != 1
            || reply_serial == 0
            || u32::from_le_bytes(wire[8..12].try_into().unwrap()) != reply_serial
        {
            self.finished = true;
            return Err(self.signal(SELECTED_UNEXPECTED));
        }
        let shape = || {
            let prefix = u32::try_from(prefix).ok()?;
            let bytes = u32::try_from(wire.len()).ok()?;
            Some((prefix, bytes, prefix.checked_add(bytes)?))
        };
        let Some((prefix, bytes, end)) = shape() else {
            self.finished = true;
            return Err(self.signal(SELECTED_OVERFLOW));
        };
        self.end = end;
        Ok(Some(SelectedReplyQueueReceipt {
            token: self.token,
            observation: SelectedReplyObservation {
                flags: SELECTED_QUEUED,
                request_serial,
                reply_serial,
                message_bytes: bytes,
                prefix,
                through: 0,
                queued: None,
                written: None,
                wire_digest: Digest256(Sha256::digest(wire).into()),
            },
        }))
    }
    pub fn positive_write(
        &mut self,
        wrote: usize,
        submitted: usize,
    ) -> Result<Option<SelectedReplyWriteReceipt>, SelectedReplySignalReceipt> {
        if !self.queued || self.finished {
            return Ok(None);
        }
        if wrote == 0 || wrote > submitted {
            self.finished = true;
            return Err(self.signal(if wrote == 0 {
                SELECTED_ZERO_WRITE
            } else {
                SELECTED_UNEXPECTED
            }));
        }
        let Some(through) = u32::try_from(wrote)
            .ok()
            .and_then(|n| self.through.checked_add(n))
        else {
            self.finished = true;
            return Err(self.signal(SELECTED_OVERFLOW));
        };
        self.through = through;
        let complete = through >= self.end;
        self.finished = complete;
        Ok(Some(SelectedReplyWriteReceipt {
            token: self.token,
            through,
            complete,
        }))
    }
    fn signal(&self, flag: u32) -> SelectedReplySignalReceipt {
        SelectedReplySignalReceipt {
            token: self.token,
            flag,
        }
    }
    pub fn would_block(&self) -> Option<SelectedReplySignalReceipt> {
        (self.queued && !self.finished).then(|| self.signal(SELECTED_WOULD_BLOCK))
    }
    pub fn send_error(&mut self) -> Option<SelectedReplySignalReceipt> {
        if !self.queued || self.finished {
            return None;
        }
        self.finished = true;
        Some(self.signal(SELECTED_SEND_ERROR))
    }
}

impl<const N: usize> Probe<N> {
    fn selected_token(&self, token: HelloToken) -> bool {
        if self.actor != Actor::Display || token.origin != self as *const Self as usize {
            if self.recording() {
                self.external_quality
                    .fetch_or(Q_IDENTITY_MISSING, Ordering::Relaxed);
            }
            return false;
        }
        self.acquire()
    }
    pub fn selected_reply_queued(
        &self,
        value: SelectedReplyQueueReceipt,
        clock: impl FnOnce() -> Option<Counter>,
    ) {
        if !self.selected_token(value.token) {
            return;
        }
        let reserved = if let Some(mut s) = self.ledger.try_lock() {
            let matches = s.markers.key == value.token.key
                && s.hello.matches(value.token)
                && s.receive.requests[..s.receive.request_count as usize]
                    .iter()
                    .any(|r| {
                        r.serial == SELECTED_REQUEST_SERIAL
                            && r.method == 5
                            && r.wire_digest.0 == SELECTED_REQUEST_DIGEST
                    });
            if s.frozen || !matches || s.selected_reply != SelectedReplyObservation::ZERO {
                s.quality |= Q_UNEXPECTED_RESULT;
                false
            } else {
                s.selected_reply = value.observation;
                true
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
            false
        };
        if reserved && value.token.mode == Mode::Timed {
            let sample = clock();
            if let Some(mut s) = self.ledger.try_lock() {
                s.selected_reply.queued = sample;
            } else {
                self.external_quality
                    .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
            }
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
    pub fn selected_reply_written(
        &self,
        value: SelectedReplyWriteReceipt,
        clock: impl FnOnce() -> Option<Counter>,
    ) {
        if !self.selected_token(value.token) {
            return;
        }
        let reserved = if let Some(mut s) = self.ledger.try_lock() {
            if s.frozen
                || s.markers.key != value.token.key
                || !s.hello.matches(value.token)
                || s.selected_reply.flags & SELECTED_QUEUED == 0
                || s.selected_reply.flags & SELECTED_WRITTEN != 0
                || value.through <= s.selected_reply.through
            {
                s.quality |= Q_UNEXPECTED_RESULT;
                false
            } else {
                s.selected_reply.through = value.through;
                s.selected_reply.flags |= if value.complete {
                    SELECTED_WRITTEN
                } else {
                    SELECTED_PARTIAL
                };
                value.complete
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
            false
        };
        if reserved && value.token.mode == Mode::Timed {
            let sample = clock();
            if let Some(mut s) = self.ledger.try_lock() {
                s.selected_reply.written = sample;
            } else {
                self.external_quality
                    .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
            }
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
    pub fn selected_reply_signal(&self, value: SelectedReplySignalReceipt) {
        if !self.selected_token(value.token) {
            return;
        }
        if let Some(mut s) = self.ledger.try_lock() {
            if !s.frozen && s.markers.key == value.token.key && s.hello.matches(value.token) {
                if s.selected_reply.flags & SELECTED_QUEUED != 0 {
                    s.selected_reply.flags |= value.flag;
                } else {
                    s.quality |= if value.flag == SELECTED_OVERFLOW {
                        Q_OVERFLOW
                    } else {
                        Q_UNEXPECTED_RESULT
                    };
                }
            } else {
                s.quality |= Q_IDENTITY_MISSING;
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
}
