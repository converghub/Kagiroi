//! Bounded first-failure data. These observations grant no input/IRQ authority.
use crate::input_target_window::{InputEvent, Ready, Scope};
use abi::{pci_irq::LineObservation, proof::Digest256};
use sha2::{Digest, Sha256};

pub const BYTES: usize = 640;
pub const MAX_EVENTS: usize = 7;
const MAGIC: &[u8; 8] = b"KIF15301";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Cause {
    CapturePhase = 1,
    CaptureSlot = 2,
    CaptureCapacity = 3,
    CaptureReady = 4,
    CaptureEventLimit = 5,
    ArmedAck = 6,
    ReadyMissing = 7,
    ReadyDigest = 8,
    IrqSlot = 9,
    IrqObservation = 10,
    PriorFrame = 11,
    CycleAction = 12,
    InputMatch = 13,
    Publication = 14,
}
impl Cause {
    fn decode(v: u32) -> Option<Self> {
        Some(match v {
            1 => Self::CapturePhase,
            2 => Self::CaptureSlot,
            3 => Self::CaptureCapacity,
            4 => Self::CaptureReady,
            5 => Self::CaptureEventLimit,
            6 => Self::ArmedAck,
            7 => Self::ReadyMissing,
            8 => Self::ReadyDigest,
            9 => Self::IrqSlot,
            10 => Self::IrqObservation,
            11 => Self::PriorFrame,
            12 => Self::CycleAction,
            13 => Self::InputMatch,
            14 => Self::Publication,
            _ => return None,
        })
    }
}

/// Stable diagnostic codes, independent of cfg-dependent private enum layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Phase {
    Empty = 1,
    Mapping,
    Waiting,
    ReadyAck,
    OpenAck,
    GtkLaunchWaiting,
    Capturing,
    InputAck,
    GtkInputDelivering,
    GtkInputWaiting,
    NextFrame,
    InteractionArming,
    InteractionArmWaiting,
    TimingAck,
    Rendering,
    FrameAck,
    Releasing,
    GpuClosePending,
    GpuClosing,
    InputStopPending,
    Stopping,
    Parent,
    FinalAck,
    DiagnosticTail,
    Final,
    Unknown,
    Failed,
}
impl Phase {
    fn decode(v: u32) -> Option<Self> {
        Some(match v {
            1 => Self::Empty,
            2 => Self::Mapping,
            3 => Self::Waiting,
            4 => Self::ReadyAck,
            5 => Self::OpenAck,
            6 => Self::GtkLaunchWaiting,
            7 => Self::Capturing,
            8 => Self::InputAck,
            9 => Self::GtkInputDelivering,
            10 => Self::GtkInputWaiting,
            11 => Self::NextFrame,
            12 => Self::InteractionArming,
            13 => Self::InteractionArmWaiting,
            14 => Self::TimingAck,
            15 => Self::Rendering,
            16 => Self::FrameAck,
            17 => Self::Releasing,
            18 => Self::GpuClosePending,
            19 => Self::GpuClosing,
            20 => Self::InputStopPending,
            21 => Self::Stopping,
            22 => Self::Parent,
            23 => Self::FinalAck,
            24 => Self::DiagnosticTail,
            25 => Self::Final,
            26 => Self::Unknown,
            27 => Self::Failed,
            _ => return None,
        })
    }
}

/// Capture must not rewrite a terminal or a retained first-failure state.
/// Device ownership remains with the actor; ignoring a late event is not replay.
pub fn capture_is_held(phase: Phase) -> bool {
    matches!(phase, Phase::Empty | Phase::Unknown | Phase::Failed)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Device {
    pub endpoint: u32,
    pub queue_size: u16,
    pub used_baseline: u16,
    pub role: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub cause: Cause,
    pub phase: Phase,
    pub cycle: u32,
    pub captured_count: u32,
    pub prior_sequence: u64,
    pub scope_digest: Option<Digest256>,
    pub ready_digest: Option<Digest256>,
    pub ready: Option<[Device; 2]>,
    pub expected_irqs: Option<[LineObservation; 2]>,
    pub observed_irqs: [Option<LineObservation>; 2],
    pub irq_failure_slot: Option<u32>,
    pub events: [InputEvent; MAX_EVENTS],
    pub event_count: u32,
    pub rejected_index: Option<u32>,
    pub checks: u64,
}
impl Snapshot {
    pub fn capture(
        cause: Cause,
        phase: Phase,
        cycle: u32,
        prior_sequence: u64,
        ready: Option<Ready>,
        ready_digest: Option<Digest256>,
        events: &[InputEvent],
        captured_count: usize,
        rejected: Option<InputEvent>,
        observed_irqs: [Option<LineObservation>; 2],
        irq_failure_slot: Option<u32>,
        checks: u64,
    ) -> Self {
        let mut prefix = [InputEvent::default(); MAX_EVENTS];
        let len = captured_count.min(events.len()).min(MAX_EVENTS);
        prefix[..len].copy_from_slice(&events[..len]);
        let rejected_index = rejected.filter(|_| len < MAX_EVENTS).map(|event| {
            prefix[len] = event;
            len as u32
        });
        Self {
            cause,
            phase,
            cycle,
            captured_count: captured_count as u32,
            prior_sequence,
            scope_digest: ready.map(|r| Digest256(Sha256::digest(r.scope.encode()).into())),
            ready_digest,
            ready: ready.map(|r| {
                r.devices.map(|d| Device {
                    endpoint: d.dma.endpoint,
                    queue_size: d.queue_size,
                    used_baseline: d.used_baseline,
                    role: d.role,
                })
            }),
            expected_irqs: ready.map(|r| r.devices.map(|d| d.irq)),
            observed_irqs,
            irq_failure_slot,
            events: prefix,
            event_count: len as u32 + u32::from(rejected_index.is_some()),
            rejected_index,
            checks,
        }
    }
    pub fn record_first(slot: &mut Option<Self>, value: Self) -> bool {
        if slot.is_some() {
            return false;
        }
        *slot = Some(value);
        true
    }
    pub fn prefix_complete(&self) -> bool {
        self.captured_count
            .checked_add(u32::from(self.rejected_index.is_some()))
            == Some(self.event_count)
    }
    pub fn matches(&self, scope: &Scope, prior: u64) -> bool {
        self.prior_sequence == prior
            && self
                .scope_digest
                .is_none_or(|d| d == Digest256(Sha256::digest(scope.encode()).into()))
    }
    fn valid(&self) -> bool {
        self.event_count <= MAX_EVENTS as u32
            && self.event_count
                == self.captured_count.min(MAX_EVENTS as u32)
                    + u32::from(self.rejected_index.is_some())
            && self
                .rejected_index
                .is_none_or(|v| v == self.captured_count && v < MAX_EVENTS as u32)
            && self.irq_failure_slot.is_none_or(|v| v < 2)
            && self.ready.is_some() == self.expected_irqs.is_some()
            && self.scope_digest.is_some() == self.ready.is_some()
            && self.scope_digest.is_none_or(|v| !v.is_zero())
            && self.ready_digest.is_none_or(|v| !v.is_zero())
            && (self.checks >> 32) & !3 == 0
            && (self.checks & 0xffff_ffff) & !(self.checks >> 32) == 0
            && self.events[self.event_count as usize..]
                .iter()
                .all(|v| *v == InputEvent::default())
    }
    pub fn encode(&self) -> Option<[u8; BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; BYTES];
        b[..8].copy_from_slice(MAGIC);
        b[8..10].copy_from_slice(&1u16.to_le_bytes());
        b[10..12].copy_from_slice(&(BYTES as u16).to_le_bytes());
        for (o, v) in [
            (12, self.cause as u32),
            (16, self.phase as u32),
            (20, self.cycle),
            (24, self.captured_count),
            (28, self.event_count),
            (44, self.rejected_index.unwrap_or(u32::MAX)),
            (112, self.irq_failure_slot.unwrap_or(u32::MAX)),
        ] {
            put32(&mut b, o, v);
        }
        put64(&mut b, 32, self.prior_sequence);
        put64(&mut b, 120, self.checks);
        let flags = u32::from(self.ready.is_some())
            | (u32::from(self.ready_digest.is_some()) << 1)
            | (u32::from(self.observed_irqs[0].is_some()) << 2)
            | (u32::from(self.observed_irqs[1].is_some()) << 3)
            | (u32::from(self.scope_digest.is_some()) << 4);
        put32(&mut b, 40, flags);
        if let Some(v) = self.scope_digest {
            b[48..80].copy_from_slice(&v.0);
        }
        if let Some(v) = self.ready_digest {
            b[80..112].copy_from_slice(&v.0);
        }
        if let Some(v) = self.ready {
            for (i, d) in v.iter().enumerate() {
                let o = 128 + i * 16;
                put32(&mut b, o, d.endpoint);
                put16(&mut b, o + 4, d.queue_size);
                put16(&mut b, o + 6, d.used_baseline);
                put32(&mut b, o + 8, d.role);
            }
        }
        for i in 0..2 {
            if let Some(v) = self.expected_irqs {
                irq_encode(&mut b[160 + i * 64..224 + i * 64], v[i]);
            }
            if let Some(v) = self.observed_irqs[i] {
                irq_encode(&mut b[288 + i * 64..352 + i * 64], v);
            }
        }
        for (i, e) in self.events.iter().enumerate() {
            let o = 416 + i * 32;
            put32(&mut b, o, e.sequence);
            put32(&mut b, o + 4, e.slot);
            put64(&mut b, o + 8, e.irq_delivery);
            put16(&mut b, o + 16, e.used_index);
            put16(&mut b, o + 18, e.descriptor);
            put16(&mut b, o + 20, e.kind);
            put16(&mut b, o + 22, e.code);
            put32(&mut b, o + 24, e.value as u32);
            put32(&mut b, o + 28, e.endpoint);
        }
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES
            || &b[..8] != MAGIC
            || get16(b, 8) != 1
            || get16(b, 10) != BYTES as u16
            || b[116..120] != [0; 4]
        {
            return None;
        }
        let flags = get32(b, 40);
        if flags & !31 != 0 {
            return None;
        }
        let mut events = [InputEvent::default(); MAX_EVENTS];
        for (i, e) in events.iter_mut().enumerate() {
            let o = 416 + i * 32;
            *e = InputEvent {
                sequence: get32(b, o),
                slot: get32(b, o + 4),
                irq_delivery: get64(b, o + 8),
                used_index: get16(b, o + 16),
                descriptor: get16(b, o + 18),
                kind: get16(b, o + 20),
                code: get16(b, o + 22),
                value: get32(b, o + 24) as i32,
                endpoint: get32(b, o + 28),
            };
        }
        let value = Self {
            cause: Cause::decode(get32(b, 12))?,
            phase: Phase::decode(get32(b, 16))?,
            cycle: get32(b, 20),
            captured_count: get32(b, 24),
            event_count: get32(b, 28),
            prior_sequence: get64(b, 32),
            scope_digest: (flags & 16 != 0).then(|| Digest256(b[48..80].try_into().unwrap())),
            ready_digest: (flags & 2 != 0).then(|| Digest256(b[80..112].try_into().unwrap())),
            ready: (flags & 1 != 0).then(|| {
                core::array::from_fn(|i| {
                    let o = 128 + i * 16;
                    Device {
                        endpoint: get32(b, o),
                        queue_size: get16(b, o + 4),
                        used_baseline: get16(b, o + 6),
                        role: get32(b, o + 8),
                    }
                })
            }),
            expected_irqs: (flags & 1 != 0)
                .then(|| core::array::from_fn(|i| irq_decode(&b[160 + i * 64..224 + i * 64]))),
            observed_irqs: core::array::from_fn(|i| {
                (flags & (4 << i) != 0).then(|| irq_decode(&b[288 + i * 64..352 + i * 64]))
            }),
            irq_failure_slot: (get32(b, 112) != u32::MAX).then(|| get32(b, 112)),
            events,
            rejected_index: (get32(b, 44) != u32::MAX).then(|| get32(b, 44)),
            checks: get64(b, 120),
        };
        (value.encode()?.as_slice() == b).then_some(value)
    }
}

/// Terminal accounting only; the callback retains the real CPU-ACK contract.
#[derive(Debug)]
pub struct FailedAck {
    sequence: u64,
    digest: Digest256,
    consumed: bool,
}
impl FailedAck {
    pub fn new(sequence: u64, digest: Digest256) -> Option<Self> {
        (sequence != 0 && !digest.is_zero()).then_some(Self {
            sequence,
            digest,
            consumed: false,
        })
    }
    pub fn poll_with<E>(
        &mut self,
        sequence: u64,
        digest: Digest256,
        consume: impl FnOnce() -> Result<bool, E>,
    ) -> Result<bool, FailedAckError<E>> {
        if (sequence, digest) != (self.sequence, self.digest) {
            return Err(FailedAckError::Identity);
        }
        if self.consumed {
            return Ok(true);
        }
        let consumed = consume().map_err(FailedAckError::Consumption)?;
        if consumed {
            self.consumed = true;
        }
        Ok(consumed)
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum FailedAckError<E> {
    Identity,
    Consumption(E),
}

fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn get16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn get32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn get64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn irq_encode(b: &mut [u8], v: LineObservation) {
    put16(b, 0, v.version);
    put16(b, 2, v.size);
    for (o, v) in [
        (4, v.operation),
        (8, v.phase),
        (12, v.owner_pid),
        (16, v.intid),
        (20, v.trigger),
    ] {
        put32(b, o, v);
    }
    for (o, v) in [
        (24, v.resource_incarnation),
        (32, v.address_root),
        (40, v.ring_generation),
        (48, v.delivered),
        (56, v.lost),
    ] {
        put64(b, o, v);
    }
}
fn irq_decode(b: &[u8]) -> LineObservation {
    LineObservation {
        version: get16(b, 0),
        size: get16(b, 2),
        operation: get32(b, 4),
        phase: get32(b, 8),
        owner_pid: get32(b, 12),
        intid: get32(b, 16),
        trigger: get32(b, 20),
        resource_incarnation: get64(b, 24),
        address_root: get64(b, 32),
        ring_generation: get64(b, 40),
        delivered: get64(b, 48),
        lost: get64(b, 56),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_ack_binds_original_digest_and_consumes_once_without_republication() {
        let digest = Digest256([7; 32]);
        let mut t = FailedAck::new(5, digest).unwrap();
        let mut calls = 0;
        assert_eq!(
            t.poll_with(4, digest, || {
                calls += 1;
                Ok::<_, ()>(true)
            }),
            Err(FailedAckError::Identity)
        );
        assert_eq!(calls, 0);
        assert_eq!(
            t.poll_with(5, digest, || {
                calls += 1;
                Ok::<_, ()>(false)
            }),
            Ok(false)
        );
        assert_eq!(
            t.poll_with(5, digest, || {
                calls += 1;
                Err::<bool, _>(7)
            }),
            Err(FailedAckError::Consumption(7))
        );
        assert_eq!(
            t.poll_with(5, digest, || {
                calls += 1;
                Ok::<_, ()>(true)
            }),
            Ok(true)
        );
        assert_eq!(
            t.poll_with(5, digest, || {
                calls += 1;
                Ok::<_, ()>(true)
            }),
            Ok(true)
        );
        assert_eq!(calls, 3);
        assert_eq!(
            t.poll_with(5, Digest256([8; 32]), || Ok::<_, ()>(true)),
            Err(FailedAckError::Identity)
        );
    }
}
