//! Normal CPU-composited VirtioGPU2D evidence. All fields are observations,
//! never DMA/IRQ/renderer authority. RGB hashes contain pixels only.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameCompletionV1 {
    pub lifecycle_generation: u64,
    pub command: u32,
    pub response_type: u32,
    pub fence_id: u64,
    pub avail_idx: u16,
    pub expected_used_idx: u16,
    pub used_idx: u16,
    pub head_id: u32,
    pub used_length: u32,
    pub response_flags: u32,
}
impl FrameCompletionV1 {
    pub const BYTES: usize = 64;
    pub fn valid_for(&self, command: u32) -> bool {
        matches!(command, 0x0104 | 0x0105)
            && self.command == command
            && self.lifecycle_generation != 0
            && self.fence_id != 0
            && self.used_idx == self.expected_used_idx
            && self.head_id == 0
            && (24..=64).contains(&self.used_length)
            && self.response_type == 0x1100
            && self.response_flags == 1
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        put64(&mut b, 0, self.lifecycle_generation);
        put32(&mut b, 8, self.command);
        put32(&mut b, 12, self.response_type);
        put64(&mut b, 16, self.fence_id);
        put16(&mut b, 24, self.avail_idx);
        put16(&mut b, 26, self.expected_used_idx);
        put16(&mut b, 28, self.used_idx);
        put32(&mut b, 32, self.head_id);
        put32(&mut b, 36, self.used_length);
        put32(&mut b, 40, self.response_flags);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES || b[30..32] != [0; 2] || b[44..] != [0; 20] {
            return None;
        }
        let v = Self {
            lifecycle_generation: get64(b, 0),
            command: get32(b, 8),
            response_type: get32(b, 12),
            fence_id: get64(b, 16),
            avail_idx: get16(b, 24),
            expected_used_idx: get16(b, 26),
            used_idx: get16(b, 28),
            head_id: get32(b, 32),
            used_length: get32(b, 36),
            response_flags: get32(b, 40),
        };
        v.valid_for(v.command).then_some(v)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameSurfaceV1 {
    pub window_id: u64,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub source_rgb_digest: Digest256,
}
impl FrameSurfaceV1 {
    fn valid(&self, width: u32, height: u32) -> bool {
        self.window_id != 0
            && self.width != 0
            && self.height != 0
            && !self.source_rgb_digest.is_zero()
            && self
                .x
                .checked_add(self.width)
                .is_some_and(|end| end <= width)
            && self
                .y
                .checked_add(self.height)
                .is_some_and(|end| end <= height)
    }
    fn encode(self) -> [u8; 64] {
        let mut b = [0; 64];
        put64(&mut b, 0, self.window_id);
        put32(&mut b, 8, self.x);
        put32(&mut b, 12, self.y);
        put32(&mut b, 16, self.width);
        put32(&mut b, 20, self.height);
        b[32..].copy_from_slice(&self.source_rgb_digest.0);
        b
    }
    fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != 64 || b[24..32] != [0; 8] {
            return None;
        }
        Some(Self {
            window_id: get64(b, 0),
            x: get32(b, 8),
            y: get32(b, 12),
            width: get32(b, 16),
            height: get32(b, 20),
            source_rgb_digest: Digest256(b[32..64].try_into().ok()?),
        })
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameV1 {
    pub scope: Scope,
    /// 1=baseline before Armed, 2=after actual input, 3=continuous output.
    pub ordinal: u32,
    pub frame_id: u64,
    pub lifecycle_generation: u64,
    pub framebuffer_pfn: u64,
    pub arena_pages: u64,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub resource_width: u32,
    pub resource_id: u32,
    pub scanout_id: u32,
    /// Current immutable target BootInfo Binding grant, not an invented query.
    pub actual_hardware_domain: u32,
    pub ready_digest: Digest256,
    pub input_digest: Digest256,
    pub previous_frame_digest: Digest256,
    pub rgb_digest: Digest256,
    pub surfaces: [FrameSurfaceV1; 2],
    pub transfer: FrameCompletionV1,
    pub flush: FrameCompletionV1,
    pub dma: d::Observation,
    pub irq: q::LineObservation,
}
impl FrameV1 {
    pub const BYTES: usize = 864;
    pub fn valid(&self) -> bool {
        let bytes = u64::from(self.stride_bytes).checked_mul(u64::from(self.height));
        let pages = bytes
            .and_then(|bytes| bytes.checked_add(4095))
            .map(|bytes| bytes / 4096 + 2);
        self.scope.valid()
            && (1..=3).contains(&self.ordinal)
            && self.frame_id != 0
            && self.lifecycle_generation != 0
            && self.framebuffer_pfn != 0
            && pages == Some(self.arena_pages)
            && self.arena_pages <= 4096
            && self.width != 0
            && self.height != 0
            && self.stride_bytes % 4 == 0
            && self
                .width
                .checked_mul(4)
                .is_some_and(|bytes| bytes <= self.stride_bytes)
            && self.resource_width == self.stride_bytes / 4
            && self.resource_id == 1
            && self.scanout_id == 0
            && self.actual_hardware_domain == self.scope.expected_gpu.hardware_domain
            && !self.ready_digest.is_zero()
            && !self.rgb_digest.is_zero()
            && self
                .surfaces
                .iter()
                .all(|v| v.valid(self.width, self.height))
            && self.surfaces[0].window_id != self.surfaces[1].window_id
            && self.transfer.valid_for(0x0105)
            && self.flush.valid_for(0x0104)
            && self.transfer.lifecycle_generation == self.lifecycle_generation
            && self.flush.lifecycle_generation == self.lifecycle_generation
            && self.flush.fence_id > self.transfer.fence_id
            && self.flush.used_idx == self.transfer.used_idx.wrapping_add(1)
            && self.dma.valid()
            && self.dma.phase == d::ENABLED
            && self.dma.owner_pid == self.scope.target_pid
            && self.dma.namespace == self.scope.namespace
            && self.dma.domain_epoch == self.scope.domain_epoch
            && self.dma.address_root == self.scope.address_root
            && self.dma.binding_resource == self.scope.expected_gpu.binding_resource
            && self.dma.binding_incarnation == self.scope.expected_gpu.binding_generation
            && self.dma.endpoint == self.scope.expected_gpu.endpoint
            && self.irq.valid()
            && self.irq.operation == q::OBSERVE_LINE
            && matches!(self.irq.phase, q::BOUND | q::MASKED)
            && self.irq.owner_pid == self.scope.target_pid
            && self.irq.address_root == self.scope.address_root
            && self.irq.lost == 0
            && self.dma.irq_resource == (0x10000000 | self.irq.intid)
            && self.dma.irq_incarnation == self.irq.resource_incarnation
            && self.dma.irq_ring_generation == self.irq.ring_generation
            && if self.ordinal == 1 {
                self.input_digest.is_zero() && self.previous_frame_digest.is_zero()
            } else {
                !self.input_digest.is_zero() && !self.previous_frame_digest.is_zero()
            }
    }
    pub fn matches(
        &self,
        ready: &Ready,
        ready_digest: Digest256,
        input: Option<(&Input, Digest256)>,
        previous: Option<(&Self, Digest256)>,
    ) -> bool {
        if !self.valid()
            || !ready.valid()
            || self.scope != ready.scope
            || self.ready_digest != ready_digest
            || ready.devices.iter().any(|device| {
                self.dma.backend != device.dma.backend
                    || self.dma.address_incarnation != device.dma.address_incarnation
            })
        {
            return false;
        }
        if self.ordinal == 1 {
            return input.is_none() && previous.is_none();
        }
        let Some((input, input_digest)) = input else {
            return false;
        };
        let Some((prior, prior_digest)) = previous else {
            return false;
        };
        input.matches(ready, ready_digest)
            && input.program_complete(ready)
            && self.input_digest == input_digest
            && self.previous_frame_digest == prior_digest
            && prior.valid()
            && self.ordinal == prior.ordinal + 1
            && self.scope == prior.scope
            && self.lifecycle_generation == prior.lifecycle_generation
            && self.frame_id > prior.frame_id
            && self.transfer.fence_id > prior.flush.fence_id
            && self.dma.same_scope(&prior.dma)
            && same_irq(&self.irq, &prior.irq)
            && self.framebuffer_pfn == prior.framebuffer_pfn
            && self.arena_pages == prior.arena_pages
            && self.width == prior.width
            && self.height == prior.height
            && self.stride_bytes == prior.stride_bytes
            && self.resource_width == prior.resource_width
            && self.resource_id == prior.resource_id
            && self.scanout_id == prior.scanout_id
            && self.rgb_digest != prior.rgb_digest
            && self
                .surfaces
                .iter()
                .zip(prior.surfaces)
                .all(|(a, b)| a.window_id == b.window_id)
            && (self.ordinal != 2
                || (self.rgb_digest != prior.rgb_digest
                    && self
                        .surfaces
                        .iter()
                        .zip(prior.surfaces)
                        .any(|(a, b)| a.source_rgb_digest != b.source_rgb_digest)))
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        put16(&mut b, 0, 1);
        put16(&mut b, 2, Self::BYTES as u16);
        b[8..216].copy_from_slice(&self.scope.encode());
        put32(&mut b, 216, self.ordinal);
        put32(&mut b, 220, 2);
        put64(&mut b, 224, self.frame_id);
        put64(&mut b, 232, self.lifecycle_generation);
        put64(&mut b, 240, self.framebuffer_pfn);
        put64(&mut b, 248, self.arena_pages);
        for (o, v) in [
            (256, self.width),
            (260, self.height),
            (264, self.stride_bytes),
            (268, self.resource_width),
            (272, self.resource_id),
            (276, self.scanout_id),
            (280, self.actual_hardware_domain),
        ] {
            put32(&mut b, o, v);
        }
        for (i, digest) in [
            self.ready_digest,
            self.input_digest,
            self.previous_frame_digest,
            self.rgb_digest,
        ]
        .iter()
        .enumerate()
        {
            b[304 + i * 32..336 + i * 32].copy_from_slice(&digest.0);
        }
        for i in 0..2 {
            b[432 + i * 64..496 + i * 64].copy_from_slice(&self.surfaces[i].encode());
        }
        b[560..624].copy_from_slice(&self.transfer.encode());
        b[624..688].copy_from_slice(&self.flush.encode());
        b[688..800].copy_from_slice(&self.dma.encode());
        encode_irq(&mut b[800..864], self.irq);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || get16(b, 0) != 1
            || get16(b, 2) != Self::BYTES as u16
            || b[4..8] != [0; 4]
            || get32(b, 220) != 2
            || b[284..304] != [0; 20]
        {
            return None;
        }
        let v = Self {
            scope: Scope::decode(&b[8..216])?,
            ordinal: get32(b, 216),
            frame_id: get64(b, 224),
            lifecycle_generation: get64(b, 232),
            framebuffer_pfn: get64(b, 240),
            arena_pages: get64(b, 248),
            width: get32(b, 256),
            height: get32(b, 260),
            stride_bytes: get32(b, 264),
            resource_width: get32(b, 268),
            resource_id: get32(b, 272),
            scanout_id: get32(b, 276),
            actual_hardware_domain: get32(b, 280),
            ready_digest: Digest256(b[304..336].try_into().ok()?),
            input_digest: Digest256(b[336..368].try_into().ok()?),
            previous_frame_digest: Digest256(b[368..400].try_into().ok()?),
            rgb_digest: Digest256(b[400..432].try_into().ok()?),
            surfaces: [
                FrameSurfaceV1::decode(&b[432..496])?,
                FrameSurfaceV1::decode(&b[496..560])?,
            ],
            transfer: FrameCompletionV1::decode(&b[560..624])?,
            flush: FrameCompletionV1::decode(&b[624..688])?,
            dma: d::Observation::decode(&b[688..800])?,
            irq: decode_irq(&b[800..864])?,
        };
        v.valid().then_some(v)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuClosedV1 {
    pub lifecycle_generation: u64,
    pub completed_frames: u32,
    pub close_steps: u32,
    pub unregister_count: u32,
    pub cpu_unmapped: u32,
    pub last_frame_digest: Digest256,
    pub dma: d::Observation,
    pub irq: q::LineObservation,
}
impl GpuClosedV1 {
    pub const BYTES: usize = 240;
    pub fn valid(&self, scope: &Scope) -> bool {
        self.valid_for_completed_frames(scope, 3)
    }
    /// Physical GPU close mechanism only. The record's program fixes its
    /// expected frame count before calling; this method grants no ACK authority.
    pub(crate) fn valid_for_completed_frames(&self, scope: &Scope, expected_frames: u32) -> bool {
        scope.valid()
            && self.lifecycle_generation != 0
            && expected_frames != 0
            && self.completed_frames == expected_frames
            && self.close_steps == 127
            && self.unregister_count == 1
            && self.cpu_unmapped == 1
            && !self.last_frame_digest.is_zero()
            && self.dma.valid()
            && self.dma.phase == d::DISABLED
            && self.dma.owner_pid == scope.target_pid
            && self.dma.namespace == scope.namespace
            && self.dma.address_root == scope.address_root
            && self.dma.domain_epoch == scope.domain_epoch
            && self.dma.binding_resource == scope.expected_gpu.binding_resource
            && self.dma.binding_incarnation == scope.expected_gpu.binding_generation
            && self.dma.endpoint == scope.expected_gpu.endpoint
            && self.irq.valid()
            && self.irq.owner_pid == scope.target_pid
            && self.irq.address_root == scope.address_root
            && self.irq.lost == 0
            && matches!(self.irq.phase, q::BOUND | q::MASKED | q::RETIRED)
            && self.dma.irq_resource == (0x10000000 | self.irq.intid)
            && self.dma.irq_incarnation == self.irq.resource_incarnation
            && self.dma.irq_ring_generation == self.irq.ring_generation
    }
    pub fn matches(&self, frame: &FrameV1, frame_digest: Digest256) -> bool {
        self.valid(&frame.scope)
            && frame.valid()
            && frame.ordinal == 3
            && self.lifecycle_generation == frame.lifecycle_generation
            && self.last_frame_digest == frame_digest
            && self.dma.same_scope(&frame.dma)
            && same_irq(&self.irq, &frame.irq)
            && self.irq.delivered >= frame.irq.delivered
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        put64(&mut b, 0, self.lifecycle_generation);
        put32(&mut b, 8, self.completed_frames);
        put32(&mut b, 12, self.close_steps);
        put32(&mut b, 16, self.unregister_count);
        put32(&mut b, 20, self.cpu_unmapped);
        b[32..64].copy_from_slice(&self.last_frame_digest.0);
        b[64..176].copy_from_slice(&self.dma.encode());
        encode_irq(&mut b[176..240], self.irq);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES || b[24..32] != [0; 8] {
            return None;
        }
        Some(Self {
            lifecycle_generation: get64(b, 0),
            completed_frames: get32(b, 8),
            close_steps: get32(b, 12),
            unregister_count: get32(b, 16),
            cpu_unmapped: get32(b, 20),
            last_frame_digest: Digest256(b[32..64].try_into().ok()?),
            dma: d::Observation::decode(&b[64..176])?,
            irq: decode_irq(&b[176..240])?,
        })
    }
}
