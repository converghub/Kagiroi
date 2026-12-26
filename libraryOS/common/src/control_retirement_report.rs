//! Post-freeze canonical encoding, never inside a consumer measurement.
//! The immutable snapshot is encoded after the existing startup endpoints;
//! transport/fragmentation waits until functional input measurement ends.
use super::*;
use crate::mac_graphics_gtk_surface::GtkSurfaceV1;
use alloc::{vec, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupBinding {
    pub pid: u32,
    pub request_sequence: u64,
    pub trace: u64,
}
impl StartupBinding {
    pub const ZERO: Self = Self {
        pid: 0,
        request_sequence: 0,
        trace: 0,
    };
    pub fn valid(self) -> bool {
        self.pid != 0 && self.request_sequence != 0 && self.trace != 0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupMarkers {
    pub key: StartupBinding,
    pub seen: u32,
    pub samples: [Option<Counter>; 3],
    pub surface: Option<GtkSurfaceV1>,
    pub quality: u32,
}
impl StartupMarkers {
    pub const ZERO: Self = Self {
        key: StartupBinding::ZERO,
        seen: 0,
        samples: [None; 3],
        surface: None,
        quality: 0,
    };
}

pub struct Report {
    pub actor: Actor,
    pub mode: Mode,
    pub scope: Digest256,
    pub quality: u32,
    pub lock_losses: u64,
    pub dropped: u64,
    pub markers: StartupMarkers,
    pub hello: HelloObservation,
    pub receive: ReceiveObservation,
    pub selected_reply: SelectedReplyObservation,
    pub summaries: Vec<Summary>,
    pub entries: Vec<Entry>,
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn get32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn get64(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}
fn encode_summary(b: &mut [u8], v: Summary) {
    put64(b, 0, v.count);
    put64(b, 8, v.last.sequence);
    put64(b, 16, v.last.trace);
    put64(b, 24, v.last.request_sequence);
    for (o, n) in [
        (32, v.last.endpoint_generation),
        (36, v.last.kind),
        (40, v.last.flags),
        (44, v.last.payload_len),
        (48, v.last.slot_capacity),
        (52, v.last.class),
        (56, v.last.detail),
    ] {
        put32(b, o, n)
    }
    b[60] = v.last.lane;
}
fn decode_summary(b: &[u8]) -> Option<Summary> {
    if b.len() != SUMMARY_BYTES || b[61..].iter().any(|v| *v != 0) {
        return None;
    }
    let last = Identity {
        sequence: get64(b, 8)?,
        trace: get64(b, 16)?,
        request_sequence: get64(b, 24)?,
        endpoint_generation: get32(b, 32)?,
        kind: get32(b, 36)?,
        flags: get32(b, 40)?,
        payload_len: get32(b, 44)?,
        slot_capacity: get32(b, 48)?,
        class: get32(b, 52)?,
        detail: get32(b, 56)?,
        lane: b[60],
    };
    let count = get64(b, 0)?;
    if count == 0 && last != Identity::ZERO {
        return None;
    }
    Some(Summary { count, last })
}
fn required_quality(
    actor: Actor,
    mode: Mode,
    m: &StartupMarkers,
    hello: &HelloObservation,
    receive: &ReceiveObservation,
    selected_reply: &SelectedReplyObservation,
    entries: &[Entry],
) -> u32 {
    if mode == Mode::Off {
        return 0;
    }
    let expected = if actor == Actor::Display { 7 } else { 1 };
    let mut q = if m.seen != expected || (actor == Actor::Display && m.surface.is_none()) {
        Q_INCOMPLETE
    } else {
        0
    };
    let mut frequency = None;
    for c in m
        .samples
        .iter()
        .copied()
        .chain([hello.queued, hello.written])
        .chain([selected_reply.queued, selected_reply.written])
        .chain(
            receive.reads[..receive.read_count as usize]
                .iter()
                .enumerate()
                .map(|(i, r)| (receive.presence & (1 << i) != 0).then_some(r.sample)),
        )
        .chain(entries.iter().flat_map(|e| [e.a, e.b]))
        .flatten()
    {
        if c.frequency == 0 || frequency.is_some_and(|v| v != c.frequency) {
            q |= Q_FREQUENCY;
        }
        frequency = Some(c.frequency);
    }
    if mode == Mode::Timed {
        let mut previous = None;
        for (i, c) in m.samples.iter().enumerate() {
            if m.seen & (1 << i) != 0 && c.is_none() {
                q |= Q_MISSING_CLOCK;
            }
            if let Some(c) = c {
                if previous.is_some_and(|p: Counter| p.counter > c.counter) {
                    q |= Q_BACKWARD;
                }
                previous = Some(*c);
            }
        }
    }
    q | hello.required_quality(mode, actor, m)
        | receive.required_quality(actor, mode, hello, m)
        | selected_reply.required_quality(actor, mode, receive, m)
}
impl<const N: usize> Probe<N> {
    /// Touches only a small marker. Identity was validated by the actual owner;
    /// marker failure never changes that owner's result or acknowledgement.
    pub fn milestone(
        &self,
        stage: usize,
        key: StartupBinding,
        surface: Option<GtkSurfaceV1>,
        clock: impl FnOnce() -> Option<Counter>,
    ) {
        let mode = self.mode();
        if !matches!(mode, Some(Mode::Counts | Mode::Timed)) || stage >= 3 {
            return;
        }
        let current = self.state.load(Ordering::Acquire);
        if current & CLOSED != 0 {
            return;
        }
        if self
            .state
            .compare_exchange(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.external_quality
                .fetch_or(Q_INCOMPLETE, Ordering::Relaxed);
            return;
        }
        let reserved = if let Some(mut s) = self.ledger.try_lock() {
            let m = &mut s.markers;
            if !key.valid() || (m.key != StartupBinding::ZERO && m.key != key) {
                m.quality |= Q_IDENTITY_MISSING;
                false
            } else if m.seen & (1 << stage) != 0 {
                false
            } else {
                m.key = key;
                m.seen |= 1 << stage;
                if stage == 2 {
                    m.surface = surface;
                }
                true
            }
        } else {
            self.external_quality
                .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
            false
        };
        if reserved {
            let sample = if mode == Some(Mode::Timed) {
                clock()
            } else {
                None
            };
            if let Some(mut s) = self.ledger.try_lock() {
                if s.frozen {
                    s.quality |= Q_INCOMPLETE;
                } else {
                    s.markers.samples[stage] = sample;
                    if mode == Some(Mode::Timed) && sample.is_none() {
                        s.markers.quality |= Q_MISSING_CLOCK;
                    }
                }
            } else {
                self.external_quality
                    .fetch_or(Q_LOCK_UNAVAILABLE, Ordering::Relaxed);
            }
        }
        self.state.fetch_sub(1, Ordering::Release);
    }
    pub fn encode_report(&self) -> Option<Vec<u8>> {
        let state = self.ledger.try_lock()?;
        let mode = state.mode?;
        if !state.frozen || state.len > N || state.len > CAPACITY {
            return None;
        }
        let total = HEADER_BYTES + STAGES * CLASSES * SUMMARY_BYTES + state.len * ENTRY_BYTES + 32;
        let mut b = vec![0; total];
        b[..8].copy_from_slice(b"KGRET004");
        b[8..10].copy_from_slice(&4u16.to_le_bytes());
        b[10..12].copy_from_slice(&(HEADER_BYTES as u16).to_le_bytes());
        put32(&mut b, 12, total as u32);
        put32(&mut b, 16, self.actor as u32);
        put32(&mut b, 20, mode as u32);
        put32(&mut b, 24, state.len as u32);
        put32(&mut b, 28, CAPACITY as u32);
        b[32..64].copy_from_slice(&state.scope.0);
        let loss = self.lock_losses.load(Ordering::Relaxed);
        let mut quality =
            state.quality | state.markers.quality | self.external_quality.load(Ordering::Relaxed);
        if loss != 0 {
            quality |= Q_LOCK_UNAVAILABLE;
        }
        put32(&mut b, 68, 1);
        put64(&mut b, 72, loss);
        put64(&mut b, 80, state.dropped);
        let m = state.markers;
        let mut flags = m.seen;
        for (i, value) in m.samples.iter().enumerate() {
            if let Some(v) = value {
                flags |= 1 << (8 + i);
                put64(&mut b, 120 + i * 16, v.counter);
                put64(&mut b, 128 + i * 16, v.frequency);
            }
        }
        if let Some(surface) = m.surface {
            flags |= 1 << 16;
            b[256..512].copy_from_slice(&surface.encode());
        }
        b[512..640].copy_from_slice(&state.hello.encode());
        b[168..256].copy_from_slice(&state.selected_reply.encode());
        let mut receive = state.receive;
        if receive.bound {
            receive.queries = self.receive_queries.load(Ordering::Acquire);
        }
        b[640..HEADER_BYTES].copy_from_slice(&receive.encode());
        put32(&mut b, 88, flags);
        put32(&mut b, 96, m.key.pid);
        put64(&mut b, 104, m.key.request_sequence);
        put64(&mut b, 112, m.key.trace);
        for (i, v) in state.summaries.iter().enumerate() {
            encode_summary(
                &mut b[HEADER_BYTES + i * SUMMARY_BYTES..HEADER_BYTES + (i + 1) * SUMMARY_BYTES],
                *v,
            )
        }
        let start = HEADER_BYTES + STAGES * CLASSES * SUMMARY_BYTES;
        for (i, v) in state.entries[..state.len].iter().enumerate() {
            let mut e = *v;
            e.quality |= e.clock_quality(mode);
            quality |= e.quality;
            b[start + i * ENTRY_BYTES..start + (i + 1) * ENTRY_BYTES].copy_from_slice(&e.encode());
        }
        quality |= required_quality(
            self.actor,
            mode,
            &m,
            &state.hello,
            &receive,
            &state.selected_reply,
            &state.entries[..state.len],
        );
        put32(&mut b, 64, quality);
        let digest = Sha256::digest(&b[..total - 32]);
        b[total - 32..].copy_from_slice(&digest);
        Some(b)
    }
}
impl Report {
    pub fn decode(b: &[u8]) -> Option<Self> {
        let prefix = HEADER_BYTES + STAGES * CLASSES * SUMMARY_BYTES;
        if b.len() < prefix + 32
            || b.len() > MAX_REPORT_BYTES
            || &b[..8] != b"KGRET004"
            || b[8..10] != 4u16.to_le_bytes()
            || b[10..12] != (HEADER_BYTES as u16).to_le_bytes()
            || get32(b, 12)? as usize != b.len()
            || get32(b, 28)? != CAPACITY as u32
            || get32(b, 68)? != 1
            || b[b.len() - 32..] != Sha256::digest(&b[..b.len() - 32])[..]
        {
            return None;
        }
        let actor = match get32(b, 16)? {
            1 => Actor::Display,
            2 => Actor::Orchestrator,
            _ => return None,
        };
        let mode = Mode::from_raw(get32(b, 20)?)?;
        let hello = HelloObservation::decode(&b[512..640])?;
        let receive = ReceiveObservation::decode(&b[640..HEADER_BYTES])?;
        let selected_reply = SelectedReplyObservation::decode(&b[168..256])?;
        if !hello.valid(actor, mode) {
            return None;
        }
        if !receive.valid(actor, mode) {
            return None;
        }
        if !selected_reply.valid(actor, mode) {
            return None;
        }
        let len = get32(b, 24)? as usize;
        if len > CAPACITY || b.len() != prefix + len * ENTRY_BYTES + 32 {
            return None;
        }
        if b[92..96].iter().chain(b[100..104].iter()).any(|v| *v != 0) {
            return None;
        }
        let quality = get32(b, 64)?;
        if quality & !QUALITY_MASK != 0 {
            return None;
        }
        let flags = get32(b, 88)?;
        if flags & !0x10707 != 0 {
            return None;
        }
        if ((flags >> 8) & 7) & !(flags & 7) != 0 || (flags & (1 << 16) != 0 && flags & 4 == 0) {
            return None;
        }
        let mut markers = StartupMarkers::ZERO;
        markers.key = StartupBinding {
            pid: get32(b, 96)?,
            request_sequence: get64(b, 104)?,
            trace: get64(b, 112)?,
        };
        markers.seen = flags & 7;
        for i in 0..3 {
            let value = Counter {
                counter: get64(b, 120 + i * 16)?,
                frequency: get64(b, 128 + i * 16)?,
            };
            if flags & (1 << (8 + i)) != 0 {
                markers.samples[i] = Some(value);
            } else if value != Counter::ZERO {
                return None;
            }
        }
        if flags & (1 << 16) != 0 {
            markers.surface = Some(GtkSurfaceV1::decode(&b[256..512])?);
        } else if b[256..512].iter().any(|v| *v != 0) {
            return None;
        }
        if markers.seen == 0 {
            if markers.key != StartupBinding::ZERO {
                return None;
            }
        } else if !markers.key.valid() {
            return None;
        }
        if mode != Mode::Timed && markers.samples.iter().any(Option::is_some) {
            return None;
        }
        if markers.surface.is_some_and(|s| {
            s.pid != markers.key.pid
                || s.request_seq != markers.key.request_sequence
                || s.request_trace != markers.key.trace
        }) {
            return None;
        }
        let mut summaries = Vec::with_capacity(STAGES * CLASSES);
        for i in 0..STAGES * CLASSES {
            let v = decode_summary(
                &b[HEADER_BYTES + i * SUMMARY_BYTES..HEADER_BYTES + (i + 1) * SUMMARY_BYTES],
            )?;
            if v.count != 0 && v.last.class != i as u32 % CLASSES as u32 {
                return None;
            }
            summaries.push(v);
        }
        let mut entries = Vec::with_capacity(len);
        let mut required = 0;
        for i in 0..len {
            let e = Entry::decode(&b[prefix + i * ENTRY_BYTES..prefix + (i + 1) * ENTRY_BYTES])?;
            if e.ordinal != i as u64 + 1 || !e.valid_for(mode) {
                return None;
            }
            required |= e.quality;
            entries.push(e);
        }
        let lock_losses = get64(b, 72)?;
        let dropped = get64(b, 80)?;
        if lock_losses != 0 {
            required |= Q_LOCK_UNAVAILABLE;
        }
        if dropped != 0 {
            required |= Q_OVERFLOW;
        }
        required |= required_quality(
            actor,
            mode,
            &markers,
            &hello,
            &receive,
            &selected_reply,
            &entries,
        );
        if required & !quality != 0 {
            return None;
        }
        if mode == Mode::Off
            && (len != 0
                || summaries.iter().any(|v| v.count != 0)
                || markers != StartupMarkers::ZERO
                || quality != 0
                || lock_losses != 0
                || dropped != 0)
        {
            return None;
        }
        let scope = Digest256(b[32..64].try_into().ok()?);
        if scope.is_zero() {
            return None;
        }
        Some(Self {
            actor,
            mode,
            scope,
            quality,
            lock_losses,
            dropped,
            markers,
            hello,
            receive,
            selected_reply,
            summaries,
            entries,
        })
    }
}
