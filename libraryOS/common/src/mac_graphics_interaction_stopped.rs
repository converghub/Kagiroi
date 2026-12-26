//! Mode-selected interaction12 stop data. The complete record binds actual
//! input/GPU retirement and the last acknowledged new frame, never an old stop.
use crate::{
    input_target_window as w,
    mac_graphics_gpu::{self as gpu, CommandV1},
    mac_graphics_interaction::{self as interaction, InputCycleV1},
    mac_graphics_interaction_gpu::InteractionGpuFrameV1,
};
use abi::proof::Digest256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InteractionGpuStoppedV1 {
    /// Data-only physical fields/codec. The old Stopped::valid is NOT called:
    /// it remains baseline3, while this record explicitly checks completed12.
    pub physical: w::Stopped,
    pub context_id: u32,
    pub output_resource: u32,
    pub cleanup_commands: u32,
    pub acknowledged_frame_digest: Digest256,
    pub input_prefix_digest: Digest256,
    pub cleanup_terminal: CommandV1,
}
impl InteractionGpuStoppedV1 {
    pub const BYTES: usize = 1080;
    pub const MODE: u32 = interaction::MODE;
    pub fn valid(&self) -> bool {
        self.physical.input_dma_irq_close_valid()
            && self
                .physical
                .gpu
                .valid_for_completed_frames(&self.physical.scope, interaction::FRAMES)
            && self.context_id == 2
            && self.output_resource == 1
            && self.cleanup_commands == 21
            && !self.acknowledged_frame_digest.is_zero()
            && !self.input_prefix_digest.is_zero()
            && self.acknowledged_frame_digest == self.physical.gpu.last_frame_digest
            && self.cleanup_terminal.valid(
                self.physical.gpu.lifecycle_generation,
                0x201,
                self.context_id,
                24,
            )
    }
    /// Adjacent final join only. The trusted owner has validated all preceding
    /// InputCycle/Frame records and their original digests before this call.
    pub fn matches(
        &self,
        ready: &w::Ready,
        ready_digest: Digest256,
        input: (&InputCycleV1, Digest256),
        frame: &InteractionGpuFrameV1,
        frame_digest: Digest256,
    ) -> bool {
        let e = &frame.evidence;
        let (input, input_digest) = input;
        let Some(seat) = frame.seat else {
            return false;
        };
        let last = e.commands[12].queue;
        let end = self.cleanup_terminal.queue;
        let physical = self.physical.gpu;
        self.valid()
            && frame.valid()
            && e.ordinal == interaction::FRAMES
            && input.cycle == interaction::CYCLES
            && input.valid_shape()
            && input.matches(
                ready,
                interaction::CYCLES,
                e.previous_frame_digest,
                input.prior_input_prefix,
            )
            && self
                .physical
                .input_dma_irq_close_matches(ready, ready_digest, input_digest)
            && self.physical.scope == e.scope
            && e.input_digest == input_digest
            && self.input_prefix_digest == input.prefix_digest()
            && self.input_prefix_digest == seat.input_prefix_digest
            && physical.lifecycle_generation == e.lifecycle_generation
            && self.acknowledged_frame_digest == frame_digest
            && physical.last_frame_digest == frame_digest
            && physical.dma.same_scope(&e.dma)
            && gpu::same_irq(&physical.irq, &e.irq)
            && physical.irq.delivered >= e.irq.delivered
            && (0..2).all(|i| self.physical.irqs[i].delivered >= input.input.irqs[i].delivered)
            && last.fence_id.checked_add(21) == Some(end.fence_id)
            && end.used_idx == last.used_idx.wrapping_add(21)
            && end.avail_idx == last.avail_idx.wrapping_add(21)
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..4].copy_from_slice(b"KIGS");
        put16(&mut b, 4, 1);
        put16(&mut b, 6, Self::BYTES as u16);
        put32(&mut b, 8, Self::MODE);
        put32(&mut b, 12, interaction::TOTAL_EVENTS);
        b[16..928].copy_from_slice(&self.physical.encode());
        put32(&mut b, 928, self.context_id);
        put32(&mut b, 932, self.output_resource);
        put32(&mut b, 936, self.cleanup_commands);
        put32(&mut b, 940, interaction::FRAMES * 2);
        b[944..976].copy_from_slice(&self.acknowledged_frame_digest.0);
        b[976..1008].copy_from_slice(&self.input_prefix_digest.0);
        b[1008..1080].copy_from_slice(&self.cleanup_terminal.encode());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || b[..4] != *b"KIGS"
            || word16(b, 4) != 1
            || word16(b, 6) as usize != Self::BYTES
            || word32(b, 8) != Self::MODE
            || word32(b, 12) != interaction::TOTAL_EVENTS
            || word32(b, 940) != interaction::FRAMES * 2
        {
            return None;
        }
        let v = Self {
            physical: w::Stopped::decode(&b[16..928])?,
            context_id: word32(b, 928),
            output_resource: word32(b, 932),
            cleanup_commands: word32(b, 936),
            acknowledged_frame_digest: Digest256(b[944..976].try_into().ok()?),
            input_prefix_digest: Digest256(b[976..1008].try_into().ok()?),
            cleanup_terminal: CommandV1::decode(&b[1008..1080])?,
        };
        v.valid().then_some(v)
    }
}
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
