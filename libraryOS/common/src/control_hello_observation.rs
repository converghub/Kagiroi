//! One AUTH-bound client and one Hello reply. Byte-frontier reduction is shared
//! by the real send queue and native fixtures; it has no transport effect.
use super::*;

const HELLO_BYTES: usize = 128;
const BOUND: u32 = 1;
const QUEUED: u32 = 2;
const WRITTEN: u32 = 4;
const DISCONNECTED: u32 = 8;
const OVERFLOW: u32 = 16;
const UNEXPECTED: u32 = 32;
const MASK: u32 = 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelloToken {
    pub(super) key: StartupBinding,
    pub(super) connection: u32,
    pub(super) lifetime: u64,
    pub(super) origin: usize,
    pub(super) mode: Mode,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelloError {
    Disconnected,
    Overflow,
    Unexpected,
}
#[derive(Clone, Copy, Debug)]
pub struct HelloQueueReceipt {
    token: HelloToken,
    request_serial: u32,
    reply_serial: u32,
    prefix: u64,
    message_bytes: u64,
    end: u64,
    digest: Digest256,
}
#[derive(Clone, Copy, Debug)]
pub struct HelloWriteReceipt {
    token: HelloToken,
    through: u64,
}

/// Held by the actual DbusClient instance, never reconstructed from its
/// wrapping unique_id or an FD. A token is issued once per scoped GTK startup.
pub struct HelloClient {
    token: HelloToken,
    queued: bool,
    done: bool,
    end: u64,
    through: u64,
    pub selected_reply: SelectedReplyClient,
}
impl HelloClient {
    pub const fn new(token: HelloToken) -> Self {
        Self {
            token,
            queued: false,
            done: false,
            end: 0,
            through: 0,
            selected_reply: SelectedReplyClient::new(token),
        }
    }
    pub fn token(&self) -> HelloToken {
        self.token
    }
    /// Call with the exact Vec built by the Hello method-return serializer.
    /// The owner appends that same Vec before publishing this receipt.
    pub fn prepare_queue(
        &mut self,
        request_serial: u32,
        reply_serial: u32,
        prefix: usize,
        wire: &[u8],
    ) -> Result<Option<HelloQueueReceipt>, HelloError> {
        if self.queued || self.done {
            return Ok(None);
        }
        self.queued = true;
        let prefix = u64::try_from(prefix).map_err(|_| HelloError::Overflow)?;
        let message_bytes = u64::try_from(wire.len()).map_err(|_| HelloError::Overflow)?;
        let end = prefix
            .checked_add(message_bytes)
            .ok_or(HelloError::Overflow)?;
        if request_serial == 0 || reply_serial == 0 || message_bytes == 0 {
            return Err(HelloError::Unexpected);
        }
        let digest = Digest256(Sha256::digest(wire).into());
        self.end = end;
        Ok(Some(HelloQueueReceipt {
            token: self.token,
            request_serial,
            reply_serial,
            prefix,
            message_bytes,
            end,
            digest,
        }))
    }
    /// `submitted` is the real prefix passed to send; only its positive return
    /// advances the frontier. Later messages can share the completing write.
    pub fn positive_write(
        &mut self,
        wrote: usize,
        submitted: usize,
    ) -> Result<Option<HelloWriteReceipt>, HelloError> {
        if !self.queued || self.done {
            return Ok(None);
        }
        if wrote == 0 || wrote > submitted || self.end == 0 {
            self.done = true;
            return Err(HelloError::Unexpected);
        }
        let Some(through) = self.through.checked_add(wrote as u64) else {
            self.done = true;
            return Err(HelloError::Overflow);
        };
        self.through = through;
        if through < self.end {
            return Ok(None);
        }
        self.done = true;
        Ok(Some(HelloWriteReceipt {
            token: self.token,
            through,
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelloObservation {
    pub flags: u32,
    pub connection: u32,
    pub request_serial: u32,
    pub reply_serial: u32,
    pub prefix: u64,
    pub message_bytes: u64,
    pub end: u64,
    pub queued: Option<Counter>,
    pub written: Option<Counter>,
    pub through: u64,
    pub lifetime: u64,
    pub wire_digest: Digest256,
}
impl HelloObservation {
    pub const ZERO: Self = Self {
        flags: 0,
        connection: 0,
        request_serial: 0,
        reply_serial: 0,
        prefix: 0,
        message_bytes: 0,
        end: 0,
        queued: None,
        written: None,
        through: 0,
        lifetime: 0,
        wire_digest: Digest256::zero(),
    };
    pub(super) fn matches(&self, token: HelloToken) -> bool {
        self.flags & BOUND != 0
            && self.connection == token.connection
            && self.lifetime == token.lifetime
    }
    pub fn required_quality(&self, mode: Mode, actor: Actor, markers: &StartupMarkers) -> u32 {
        if mode == Mode::Off || actor == Actor::Orchestrator {
            return 0;
        }
        let mut q = if self.flags & 7 != 7 { Q_INCOMPLETE } else { 0 };
        if self.flags & DISCONNECTED != 0 {
            q |= Q_INCOMPLETE;
        }
        if self.flags & OVERFLOW != 0 {
            q |= Q_COUNTER_OVERFLOW;
        }
        if self.flags & UNEXPECTED != 0 {
            q |= Q_UNEXPECTED_RESULT;
        }
        if mode == Mode::Timed {
            for (bit, value) in [(QUEUED, self.queued), (WRITTEN, self.written)] {
                if self.flags & bit != 0 && value.is_none() {
                    q |= Q_MISSING_CLOCK;
                }
            }
            let mut previous = markers.samples[1];
            for value in [self.queued, self.written, markers.samples[2]]
                .into_iter()
                .flatten()
            {
                if value.frequency == 0 {
                    q |= Q_FREQUENCY;
                }
                if let Some(p) = previous {
                    if p.frequency != value.frequency {
                        q |= Q_FREQUENCY;
                    } else if p.counter > value.counter {
                        q |= Q_BACKWARD;
                    }
                }
                previous = Some(value);
            }
        }
        q
    }
    pub fn valid(&self, actor: Actor, mode: Mode) -> bool {
        if mode == Mode::Off || actor == Actor::Orchestrator {
            return *self == Self::ZERO;
        }
        if self.flags & !MASK != 0
            || self.flags & WRITTEN != 0 && self.flags & (DISCONNECTED | OVERFLOW | UNEXPECTED) != 0
        {
            return false;
        }
        if self.flags & BOUND == 0 {
            return *self == Self::ZERO;
        }
        if self.connection == 0 || self.lifetime != 1 {
            return false;
        }
        if self.flags & QUEUED == 0 {
            return self.flags & WRITTEN == 0
                && self.request_serial == 0
                && self.reply_serial == 0
                && self.prefix == 0
                && self.message_bytes == 0
                && self.end == 0
                && self.queued.is_none()
                && self.written.is_none()
                && self.through == 0
                && self.wire_digest.is_zero();
        }
        self.request_serial != 0
            && self.reply_serial != 0
            && self.message_bytes != 0
            && self.prefix.checked_add(self.message_bytes) == Some(self.end)
            && !self.wire_digest.is_zero()
            && (mode == Mode::Timed || (self.queued.is_none() && self.written.is_none()))
            && if self.flags & WRITTEN != 0 {
                self.through >= self.end
            } else {
                self.written.is_none() && self.through == 0
            }
    }
    pub fn encode(&self) -> [u8; HELLO_BYTES] {
        let mut b = [0u8; HELLO_BYTES];
        let flags = self.flags
            | if self.queued.is_some() { 1 << 8 } else { 0 }
            | if self.written.is_some() { 1 << 9 } else { 0 };
        for (o, v) in [
            (0, flags),
            (4, self.connection),
            (8, self.request_serial),
            (12, self.reply_serial),
        ] {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (16, self.prefix),
            (24, self.message_bytes),
            (32, self.end),
            (72, self.through),
            (80, self.lifetime),
        ] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [(40, self.queued), (56, self.written)] {
            if let Some(v) = v {
                b[o..o + 8].copy_from_slice(&v.counter.to_le_bytes());
                b[o + 8..o + 16].copy_from_slice(&v.frequency.to_le_bytes());
            }
        }
        b[88..120].copy_from_slice(&self.wire_digest.0);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != HELLO_BYTES || b[120..].iter().any(|v| *v != 0) {
            return None;
        }
        let u32at = |o: usize| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?));
        let u64at = |o: usize| Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?));
        let flags = u32at(0)?;
        if flags & !(MASK | (3 << 8)) != 0 {
            return None;
        }
        let clock = |bit: u32, o: usize| -> Option<Option<Counter>> {
            let v = Counter {
                counter: u64at(o)?,
                frequency: u64at(o + 8)?,
            };
            if flags & (1u32 << bit) != 0u32 {
                Some(Some(v))
            } else if v == Counter::ZERO {
                Some(None)
            } else {
                None
            }
        };
        let v = Self {
            flags: flags & MASK,
            connection: u32at(4)?,
            request_serial: u32at(8)?,
            reply_serial: u32at(12)?,
            prefix: u64at(16)?,
            message_bytes: u64at(24)?,
            end: u64at(32)?,
            queued: clock(8, 40)?,
            written: clock(9, 56)?,
            through: u64at(72)?,
            lifetime: u64at(80)?,
            wire_digest: Digest256(b[88..120].try_into().ok()?),
        };
        (v.encode().as_slice() == b).then_some(v)
    }
}

impl<const N: usize> Probe<N> {
    pub fn bind_hello_client(&self, key: StartupBinding, connection: u32) -> Option<HelloToken> {
        let mode = self.mode()?;
        if self.actor != Actor::Display || connection == 0 || !self.acquire() {
            return None;
        }
        let result = if let Some(mut s) = self.ledger.try_lock() {
            if s.frozen || s.markers.key != key || s.markers.seen & 2 == 0 || s.hello.flags != 0 {
                None
            } else {
                s.hello.flags = BOUND;
                s.hello.connection = connection;
                s.hello.lifetime = 1;
                Some(HelloToken {
                    key,
                    connection,
                    lifetime: 1,
                    origin: self as *const Self as usize,
                    mode,
                })
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
            None
        };
        self.state.fetch_sub(1, Ordering::Release);
        result
    }
    fn observe_hello(
        &self,
        token: HelloToken,
        written: bool,
        apply: impl FnOnce(&mut HelloObservation) -> bool,
        clock: impl FnOnce() -> Option<Counter>,
    ) {
        if self.actor != Actor::Display
            || token.origin != self as *const Self as usize
            || !self.acquire()
        {
            return;
        }
        let bit = if written { WRITTEN } else { QUEUED };
        let prior = self.hello_claims.fetch_or(bit, Ordering::AcqRel);
        if prior & bit != 0 {
            self.state.fetch_sub(1, Ordering::Release);
            return;
        }
        if written && prior & QUEUED == 0 {
            self.external_quality
                .fetch_or(Q_UNEXPECTED_RESULT, Ordering::Relaxed);
            self.state.fetch_sub(1, Ordering::Release);
            return;
        }
        // The opaque owner receipt and atomic one-shot claim precede this
        // sample. Ledger locking, mutation, logging and accounting follow it.
        let sample = if token.mode == Mode::Timed {
            clock()
        } else {
            None
        };
        if let Some(mut s) = self.ledger.try_lock() {
            if s.frozen {
                s.quality |= Q_INCOMPLETE;
            } else if s.markers.key != token.key || !s.hello.matches(token) {
                s.quality |= Q_IDENTITY_MISSING;
            } else {
                if apply(&mut s.hello) {
                    if written {
                        s.hello.written = sample;
                    } else {
                        s.hello.queued = sample;
                    }
                } else {
                    s.quality |= Q_INCOMPLETE;
                }
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
    pub fn hello_queued(&self, value: HelloQueueReceipt, clock: impl FnOnce() -> Option<Counter>) {
        self.observe_hello(
            value.token,
            false,
            |h| {
                h.flags |= QUEUED;
                h.request_serial = value.request_serial;
                h.reply_serial = value.reply_serial;
                h.prefix = value.prefix;
                h.message_bytes = value.message_bytes;
                h.end = value.end;
                h.wire_digest = value.digest;
                true
            },
            clock,
        );
    }
    pub fn hello_written(&self, value: HelloWriteReceipt, clock: impl FnOnce() -> Option<Counter>) {
        self.observe_hello(
            value.token,
            true,
            |h| {
                if h.flags & (QUEUED | DISCONNECTED | OVERFLOW | UNEXPECTED) != QUEUED {
                    return false;
                }
                h.flags |= WRITTEN;
                h.through = value.through;
                true
            },
            clock,
        );
    }
    pub fn hello_client_error(&self, token: HelloToken, error: HelloError) {
        if self.actor != Actor::Display
            || token.origin != self as *const Self as usize
            || !self.acquire()
        {
            return;
        }
        if let Some(mut s) = self.ledger.try_lock() {
            if !s.frozen
                && s.markers.key == token.key
                && s.hello.matches(token)
                && s.hello.flags & WRITTEN == 0
            {
                s.hello.flags |= match error {
                    HelloError::Disconnected => DISCONNECTED,
                    HelloError::Overflow => OVERFLOW,
                    HelloError::Unexpected => UNEXPECTED,
                };
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
}
