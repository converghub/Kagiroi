//! Separate finite interaction12 GPU wire. Shared evidence is mechanism only:
//! no old frame conversion, ordinal clamp, mode reset or ACK authority.
use crate::{
    input_target_window as w,
    mac_graphics_gpu::{CommandV1, FRAME_COMMANDS, FrameEvidenceV1},
    mac_graphics_interaction::{self as interaction, InputCycleV1, SeatBindingV1, SeatCycleV1},
    mac_graphics_startup::StartupV3,
};
use abi::proof::Digest256;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InteractionGpuFrameV1 {
    pub evidence: FrameEvidenceV1,
    pub seat: Option<SeatCycleV1>,
}
impl InteractionGpuFrameV1 {
    const SEAT_AT: usize = FrameEvidenceV1::PREFIX_BYTES;
    const COMMANDS_AT: usize = Self::SEAT_AT + SeatCycleV1::BYTES;
    const STARTUP_AT: usize = Self::COMMANDS_AT + FRAME_COMMANDS * CommandV1::BYTES;
    pub const BYTES: usize = Self::STARTUP_AT + crate::mac_graphics_startup::BYTES;
    pub const MODE: u32 = interaction::MODE;
    pub fn is_wire(bytes: &[u8]) -> bool {
        bytes.get(..4) == Some(b"KIGF")
    }
    pub fn expected_native_draw_count(&self) -> u32 {
        self.evidence.ordinal * 2
    }
    pub fn valid(&self) -> bool {
        let e = &self.evidence;
        (1..=interaction::FRAMES).contains(&e.ordinal)
            && e.valid()
            && if e.ordinal == 1 {
                self.seat.is_none()
            } else {
                self.seat.is_some_and(|s| {
                    s.valid()
                        && s.cycle + 1 == e.ordinal
                        && s.before_owned.same_source(&e.gtk)
                        && s.after_surface_digest == interaction::surface_digest(&e.gtk)
                        && s.after_pixels_digest.0 == e.gtk.pixels_bgra_digest
                        && s.after_commit == e.gtk.commit_sequence
                        && s.after_revision == e.gtk.owned_revision
                })
            }
    }
    /// Caller supplies original mode-selected record digests. This checks the
    /// adjacent input/frame chain, not a new digest of an old wire record.
    pub fn matches(
        &self,
        ready: &w::Ready,
        ready_digest: Digest256,
        binding: Option<&SeatBindingV1>,
        input: Option<(&InputCycleV1, Digest256)>,
        previous_input: Option<(&InputCycleV1, Digest256)>,
        prior: Option<(&Self, Digest256)>,
    ) -> bool {
        let e = &self.evidence;
        if !self.valid() || !e.matches_ready(ready, ready_digest) {
            return false;
        }
        if e.ordinal == 1 {
            return binding.is_none()
                && input.is_none()
                && previous_input.is_none()
                && prior.is_none();
        }
        let (Some(binding), Some((input, input_digest)), Some((prior, prior_digest))) =
            (binding, input, prior)
        else {
            return false;
        };
        let Some(seat) = self.seat else {
            return false;
        };
        let previous_prefix = prior
            .seat
            .map_or(Digest256::zero(), |s| s.input_prefix_digest);
        let previous_irq_ok = if e.ordinal == 2 {
            previous_input.is_none()
        } else if let Some((previous, previous_digest)) = previous_input {
            previous.matches(
                ready,
                e.ordinal - 2,
                prior.evidence.previous_frame_digest,
                previous.prior_input_prefix,
            ) && !previous_digest.is_zero()
                && prior.evidence.input_digest == previous_digest
                && previous.prefix_digest() == previous_prefix
                && input.input.events[..6].iter().all(|event| {
                    previous
                        .input
                        .irqs
                        .get(event.slot as usize)
                        .is_some_and(|irq| event.irq_delivery >= irq.delivered)
                })
        } else {
            false
        };
        previous_irq_ok
            && binding.valid()
            && binding.request.run_scope_digest
                == <[u8; 32]>::from(Sha256::digest(e.scope.encode()))
            && input.matches(ready, e.ordinal - 1, prior_digest, previous_prefix)
            && !input_digest.is_zero()
            && e.input_digest == input_digest
            && seat.input_prefix_digest == input.prefix_digest()
            && seat.matches(binding, &prior.evidence.gtk, &e.gtk)
            && prior.valid()
            && e.same_run_successor(&prior.evidence, prior_digest)
            && e.gtk.commit_sequence > prior.evidence.gtk.commit_sequence
            && e.gtk.owned_revision > prior.evidence.gtk.owned_revision
            && e.gtk.pixels_bgra_digest != prior.evidence.gtk.pixels_bgra_digest
    }
    pub fn pixel_oracle_binding(&self) -> Digest256 {
        self.evidence.pixel_oracle_binding()
    }
    pub fn expected_request(&self, index: usize) -> ([u8; 128], usize) {
        self.evidence.expected_request(index)
    }
    pub fn expected_requests_digest(&self) -> Digest256 {
        self.evidence.expected_requests_digest()
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        let prefix = self.evidence.encode_prefix();
        bytes[..Self::SEAT_AT].copy_from_slice(&prefix);
        bytes[..4].copy_from_slice(b"KIGF");
        put16(&mut bytes, 4, 1);
        put16(&mut bytes, 6, Self::BYTES as u16);
        put32(&mut bytes, 8, FRAME_COMMANDS as u32);
        put32(&mut bytes, 12, u32::from(self.evidence.startup.is_some()));
        put32(&mut bytes, 304, Self::MODE);
        put32(&mut bytes, 308, self.expected_native_draw_count());
        if let Some(seat) = self.seat {
            bytes[Self::SEAT_AT..Self::COMMANDS_AT].copy_from_slice(&seat.encode());
        }
        for (index, c) in self.evidence.commands.iter().enumerate() {
            let at = Self::COMMANDS_AT + index * CommandV1::BYTES;
            bytes[at..at + CommandV1::BYTES].copy_from_slice(&c.encode());
        }
        if let Some(v) = self.evidence.startup {
            bytes[Self::STARTUP_AT..].copy_from_slice(&v.encode());
        }
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES
            || !Self::is_wire(bytes)
            || word16(bytes, 4) != 1
            || word16(bytes, 6) as usize != Self::BYTES
            || word32(bytes, 8) != FRAME_COMMANDS as u32
            || word32(bytes, 12) > 1
            || word32(bytes, 304) != Self::MODE
            || !(1..=interaction::FRAMES).contains(&word32(bytes, 224))
            || word32(bytes, 308) != word32(bytes, 224) * 2
        {
            return None;
        }
        let mut commands = [CommandV1 {
            queue: w::FrameCompletionV1::default(),
            context_id: 0,
            request_bytes: 0,
        }; FRAME_COMMANDS];
        for (index, c) in commands.iter_mut().enumerate() {
            let at = Self::COMMANDS_AT + index * CommandV1::BYTES;
            *c = CommandV1::decode(&bytes[at..at + CommandV1::BYTES])?;
        }
        let startup = if word32(bytes, 12) == 1 {
            Some(StartupV3::decode(&bytes[Self::STARTUP_AT..])?)
        } else if bytes[Self::STARTUP_AT..].iter().all(|v| *v == 0) {
            None
        } else {
            return None;
        };
        let evidence = FrameEvidenceV1::decode_prefix(&bytes[..Self::SEAT_AT], commands, startup)?;
        let seat_bytes = &bytes[Self::SEAT_AT..Self::COMMANDS_AT];
        let seat = if seat_bytes.iter().all(|v| *v == 0) {
            None
        } else {
            Some(SeatCycleV1::decode(seat_bytes)?)
        };
        let value = Self { evidence, seat };
        value.valid().then_some(value)
    }
}
const _: () = assert!(InteractionGpuFrameV1::BYTES == 3056);
const _: () = assert!(InteractionGpuFrameV1::BYTES <= w::MAX_PAYLOAD);
fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn word16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}
fn word32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
