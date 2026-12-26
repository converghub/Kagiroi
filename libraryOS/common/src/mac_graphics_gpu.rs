//! Fixed GTK texture composition observations, separate from CPU2D FrameV1.
//! These bytes bind the owner's actual requests/readback and actor's independent
//! pixel oracle. They grant no DMA, GTK, renderer or acceptance authority.
use crate::{input_target_window as w, mac_graphics_frame as m};
use abi::{endpoint_dma as d, pci_irq as q, proof::Digest256};
use sha2::{Digest, Sha256};

pub const FRAME_COMMANDS: usize = 13;
pub const REQUEST_DOMAIN: &[u8] = b"Kagiroi.Virgl.FrameRequests\0";
const OPS: [u32; FRAME_COMMANDS] = [
    0x205, 0x205, 0x205, 0x207, 0x207, 0x207, 0x207, 0x207, 0x207, 0x207, 0x207, 0x206, 0x104,
];
const LENGTHS: [u32; FRAME_COMMANDS] = [72, 72, 72, 56, 68, 48, 48, 84, 48, 48, 84, 72, 48];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceV1 {
    pub resource_id: u32,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub x: u32,
    pub y: u32,
    pub owner_id: u64,
    pub window_id: u64,
    pub surface_id: u64,
    pub revision: u64,
    /// Canonical immutable premultiplied BGRA snapshot, including its pitch.
    pub bgra_digest: Digest256,
}
impl SourceV1 {
    pub const BYTES: usize = 96;
    fn valid(&self, width: u32, height: u32, backing_bytes: u64) -> bool {
        self.owner_id != 0
            && self.window_id != 0
            && self.surface_id != 0
            && self.revision != 0
            && !self.bgra_digest.is_zero()
            && self.width != 0
            && self.height != 0
            && self.stride_bytes % 4 == 0
            && self
                .width
                .checked_mul(4)
                .is_some_and(|row| row <= self.stride_bytes)
            && self.x.checked_add(self.width).is_some_and(|v| v <= width)
            && self.y.checked_add(self.height).is_some_and(|v| v <= height)
            && u64::from(self.stride_bytes) * u64::from(self.height) <= backing_bytes
    }
    fn same_identity(&self, prior: &Self) -> bool {
        self.resource_id == prior.resource_id
            && self.owner_id == prior.owner_id
            && self.window_id == prior.window_id
            && self.surface_id == prior.surface_id
            && self.width == prior.width
            && self.height == prior.height
            && self.stride_bytes == prior.stride_bytes
            && self.revision >= prior.revision
            && (self.revision != prior.revision || self.bgra_digest == prior.bgra_digest)
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        put16(&mut b, 0, 1);
        put16(&mut b, 2, Self::BYTES as u16);
        for (i, v) in [
            self.resource_id,
            self.width,
            self.height,
            self.stride_bytes,
            self.x,
            self.y,
        ]
        .into_iter()
        .enumerate()
        {
            put32(&mut b, 8 + i * 4, v);
        }
        for (i, v) in [
            self.owner_id,
            self.window_id,
            self.surface_id,
            self.revision,
        ]
        .into_iter()
        .enumerate()
        {
            put64(&mut b, 32 + i * 8, v);
        }
        b[64..96].copy_from_slice(&self.bgra_digest.0);
        b
    }
    fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || word16(b, 0) != 1
            || word16(b, 2) as usize != Self::BYTES
            || b[4..8] != [0; 4]
        {
            return None;
        }
        Some(Self {
            resource_id: word32(b, 8),
            width: word32(b, 12),
            height: word32(b, 16),
            stride_bytes: word32(b, 20),
            x: word32(b, 24),
            y: word32(b, 28),
            owner_id: word64(b, 32),
            window_id: word64(b, 40),
            surface_id: word64(b, 48),
            revision: word64(b, 56),
            bgra_digest: digest(b, 64),
        })
    }
}

/// GPU-only terminal codec. FrameCompletionV1::valid_for/decode remain CPU2D.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandV1 {
    pub queue: w::FrameCompletionV1,
    pub context_id: u32,
    pub request_bytes: u32,
}
impl CommandV1 {
    pub const BYTES: usize = 72;
    pub(crate) fn valid(&self, generation: u64, op: u32, context: u32, length: u32) -> bool {
        let v = self.queue;
        generation != 0
            && v.lifecycle_generation == generation
            && v.command == op
            && self.context_id == context
            && self.request_bytes == length
            && v.fence_id != 0
            && v.fence_id != u64::MAX
            && v.used_idx == v.expected_used_idx
            && v.head_id == 0
            && v.used_length == 24
            && v.response_type == 0x1100
            && v.response_flags == 1
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..64].copy_from_slice(&self.queue.encode());
        put32(&mut b, 64, self.context_id);
        put32(&mut b, 68, self.request_bytes);
        b
    }
    pub(crate) fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES || b[30..32] != [0; 2] || b[44..64] != [0; 20] {
            return None;
        }
        Some(Self {
            queue: w::FrameCompletionV1 {
                lifecycle_generation: word64(b, 0),
                command: word32(b, 8),
                response_type: word32(b, 12),
                fence_id: word64(b, 16),
                avail_idx: word16(b, 24),
                expected_used_idx: word16(b, 26),
                used_idx: word16(b, 28),
                head_id: word32(b, 32),
                used_length: word32(b, 36),
                response_flags: word32(b, 40),
            },
            context_id: word32(b, 64),
            request_bytes: word32(b, 68),
        })
    }
}

/// Shared observations only. This type has no program mode, seat, record
/// header, frame cap, ACK authority or baseline-to-interaction conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameEvidenceV1 {
    pub scope: w::Scope,
    pub ordinal: u32,
    pub frame_id: u64,
    pub lifecycle_generation: u64,
    pub framebuffer_pfn: u64,
    pub arena_pages: u64,
    pub backing_iova: u64,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub context_id: u32,
    pub output_resource: u32,
    pub vertex_resource: u32,
    pub scanout_id: u32,
    pub actual_hardware_domain: u32,
    pub ready_digest: Digest256,
    pub input_digest: Digest256,
    pub previous_frame_digest: Digest256,
    pub rgb_digest: Digest256,
    pub bgra_digest: Digest256,
    /// Actor-computed independent CPU oracle over both immutable sources.
    pub expected_rgb_digest: Digest256,
    pub expected_bgra_digest: Digest256,
    pub oracle_binding_digest: Digest256,
    /// Driver hash of 13 full actual descriptor requests, never serial text.
    pub ordered_requests_digest: Digest256,
    /// Fixed draw order: opaque full output background, then real GTK source.
    pub sources: [SourceV1; 2],
    pub dma: d::Observation,
    pub irq: q::LineObservation,
    pub clear: m::ClearReadbackV1,
    pub configuration: Option<m::DisplayConfigurationReceiptV1>,
    pub gtk: crate::mac_graphics_gtk_surface::GtkSurfaceV1,
    pub commands: [CommandV1; FRAME_COMMANDS],
    pub startup: Option<crate::mac_graphics_startup::StartupV3>,
}
impl FrameEvidenceV1 {
    pub(crate) fn valid(&self) -> bool {
        let bytes = u64::from(self.stride_bytes) * u64::from(self.height);
        let first = self.commands[0].queue;
        let source = self.sources[1];
        self.scope.valid()
            && self.startup.is_none_or(|v| {
                v.end == crate::mac_graphics_startup::FIRST_SURFACE
                    && v.matches_key(self.gtk.pid, self.gtk.request_seq, self.gtk.request_trace)
            })
            && self.ordinal != 0
            && self.frame_id != 0
            && self.frame_id == self.commands[12].queue.fence_id
            && self.lifecycle_generation != 0
            && self.framebuffer_pfn != 0
            && bytes.checked_add(4095).map(|v| v / 4096 + 2) == Some(self.arena_pages)
            && self.arena_pages <= 4096
            && self.backing_iova != 0
            && self.backing_iova % 4096 == 0
            && bytes >= 192
            && self.width != 0
            && self.height != 0
            && self.width.checked_mul(4) == Some(self.stride_bytes)
            && self.context_id == 2
            && self.output_resource == 1
            && self.vertex_resource == 5
            && self.scanout_id == 0
            && self.actual_hardware_domain == self.scope.expected_gpu.hardware_domain
            && !self.ready_digest.is_zero()
            && !self.rgb_digest.is_zero()
            && !self.bgra_digest.is_zero()
            && self.rgb_digest == self.expected_rgb_digest
            && self.bgra_digest == self.expected_bgra_digest
            && self.oracle_binding_digest == self.pixel_oracle_binding()
            && self
                .sources
                .iter()
                .all(|s| s.valid(self.width, self.height, bytes))
            && self.sources[0].resource_id == 3
            && source.resource_id == 4
            && self.sources[0].owner_id == u64::from(self.scope.target_pid)
            && self.sources[0].x == 0
            && self.sources[0].y == 0
            && self.sources[0].width == self.width
            && self.sources[0].height == self.height
            && self.sources[0].stride_bytes == self.stride_bytes
            && self.sources[0].window_id != source.window_id
            && self.gtk.valid()
            && source.owner_id == u64::from(self.gtk.pid)
            && source.window_id == u64::from(self.gtk.window_id)
            && source.surface_id == u64::from(self.gtk.surface_id)
            && source.revision == self.gtk.owned_revision
            && source.bgra_digest.0 == self.gtk.pixels_bgra_digest
            && source.width == self.gtk.span.width
            && source.height == self.gtk.span.height
            && source.width.checked_mul(4) == Some(source.stride_bytes)
            && self.clear.valid()
            && self.clear.lifecycle_generation == self.lifecycle_generation
            && self.clear.readback_fence < first.fence_id
            && self.configuration.is_none_or(|c| {
                c.valid()
                    && c.endpoint == self.scope.expected_gpu.endpoint
                    && c.width == self.width
                    && c.height == self.height
                    && c.stride_bytes == self.stride_bytes
                    && c.irq_delivery <= self.irq.delivered
            })
            && self.commands.iter().enumerate().all(|(i, c)| {
                c.valid(
                    self.lifecycle_generation,
                    OPS[i],
                    if i == 12 { 0 } else { self.context_id },
                    LENGTHS[i],
                ) && first.fence_id.checked_add(i as u64) == Some(c.queue.fence_id)
                    && c.queue.used_idx == first.used_idx.wrapping_add(i as u16)
                    && c.queue.avail_idx == first.avail_idx.wrapping_add(i as u16)
            })
            && self.ordered_requests_digest == self.expected_requests_digest()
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
            && dma_irq_matches(&self.dma, &self.irq)
            && if self.ordinal == 1 {
                self.input_digest.is_zero() && self.previous_frame_digest.is_zero()
            } else {
                !self.input_digest.is_zero() && !self.previous_frame_digest.is_zero()
            }
    }
    pub(crate) fn matches_ready(&self, ready: &w::Ready, ready_digest: Digest256) -> bool {
        self.valid()
            && ready.valid()
            && self.scope == ready.scope
            && self.ready_digest == ready_digest
            && ready.devices.iter().all(|v| {
                self.dma.backend == v.dma.backend
                    && self.dma.address_incarnation == v.dma.address_incarnation
            })
    }
    pub(crate) fn same_run_successor(&self, prior: &Self, prior_digest: Digest256) -> bool {
        let last = prior.commands[12].queue;
        let first = self.commands[0].queue;
        self.valid()
            && prior.valid()
            && !prior_digest.is_zero()
            && self.previous_frame_digest == prior_digest
            && prior.ordinal.checked_add(1) == Some(self.ordinal)
            && self.scope == prior.scope
            && self.lifecycle_generation == prior.lifecycle_generation
            && self.frame_id > prior.frame_id
            && last.fence_id.checked_add(1) == Some(first.fence_id)
            && first.used_idx == last.used_idx.wrapping_add(1)
            && first.avail_idx == last.avail_idx.wrapping_add(1)
            && self.dma.same_scope(&prior.dma)
            && same_irq(&self.irq, &prior.irq)
            && self.irq.delivered >= prior.irq.delivered
            && (
                self.framebuffer_pfn,
                self.arena_pages,
                self.backing_iova,
                self.width,
                self.height,
                self.stride_bytes,
            ) == (
                prior.framebuffer_pfn,
                prior.arena_pages,
                prior.backing_iova,
                prior.width,
                prior.height,
                prior.stride_bytes,
            )
            && self
                .sources
                .iter()
                .zip(&prior.sources)
                .all(|(a, b)| a.same_identity(b))
            && self.clear == prior.clear
            && self.gtk.same_source(&prior.gtk)
            && self.gtk.commit_sequence >= prior.gtk.commit_sequence
            && self.gtk.owned_revision >= prior.gtk.owned_revision
            && self.rgb_digest != prior.rgb_digest
    }
    /// Binds oracle results to source identity, pitch, placement, output, run
    /// and ordinal. The producer must compute them from retained source bytes.
    pub fn pixel_oracle_binding(&self) -> Digest256 {
        let mut h = Sha256::new();
        h.update(b"Kagiroi.Virgl.PixelOracle\0");
        h.update(1u32.to_le_bytes());
        h.update(self.scope.encode());
        h.update(self.lifecycle_generation.to_le_bytes());
        h.update(self.ordinal.to_le_bytes());
        for v in [self.width, self.height, self.stride_bytes] {
            h.update(v.to_le_bytes());
        }
        for s in self.sources {
            h.update(s.encode());
        }
        h.update(self.expected_rgb_digest.0);
        h.update(self.expected_bgra_digest.0);
        Digest256(h.finalize().into())
    }
    /// Independently reconstructs the fixed request transcript. Equality with
    /// the owner's ACTUAL request aggregate excludes metadata-only opcodes.
    pub fn expected_requests_digest(&self) -> Digest256 {
        let mut h = Sha256::new();
        h.update((REQUEST_DOMAIN.len() as u32).to_le_bytes());
        h.update(REQUEST_DOMAIN);
        h.update(1u32.to_le_bytes());
        h.update(self.lifecycle_generation.to_le_bytes());
        h.update(self.ordinal.to_le_bytes());
        h.update((FRAME_COMMANDS as u32).to_le_bytes());
        for i in 0..FRAME_COMMANDS {
            let (packet, len) = self.expected_request(i);
            h.update((i as u32).to_le_bytes());
            h.update((len as u32).to_le_bytes());
            h.update(&packet[..len]);
        }
        Digest256(h.finalize().into())
    }
    pub fn expected_request(&self, i: usize) -> ([u8; 128], usize) {
        let mut b = [0; 128];
        let Some(c) = self.commands.get(i) else {
            return (b, 0);
        };
        put32(&mut b, 0, OPS[i]);
        put32(&mut b, 4, 1);
        put64(&mut b, 8, c.queue.fence_id);
        put32(&mut b, 16, if i == 12 { 0 } else { self.context_id });
        match i {
            0 | 1 | 2 | 11 => {
                let (id, width, height, stride) = match i {
                    0 | 1 => {
                        let s = self.sources[i];
                        (s.resource_id, s.width, s.height, s.stride_bytes)
                    }
                    2 => (self.vertex_resource, 192, 1, 0),
                    _ => (
                        self.output_resource,
                        self.width,
                        self.height,
                        self.stride_bytes,
                    ),
                };
                put32(&mut b, 36, width);
                put32(&mut b, 40, height);
                put32(&mut b, 44, 1);
                put32(&mut b, 56, id);
                put32(&mut b, 64, stride);
                put32(&mut b, 68, stride.wrapping_mul(height));
            }
            12 => {
                put32(&mut b, 32, self.width);
                put32(&mut b, 36, self.height);
                put32(&mut b, 40, self.output_resource);
            }
            _ => {
                let cmd = |op: u32, n: u32| op | (n << 16);
                let (words, n): ([u32; 13], usize) = match i {
                    3 => (
                        [
                            cmd(31, 2),
                            0x108,
                            0,
                            cmd(31, 2),
                            0x109,
                            1,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ],
                        6,
                    ),
                    4 => (
                        [cmd(7, 8), 4, 0, 0, 0, 1f32.to_bits(), 0, 0, 0, 0, 0, 0, 0],
                        9,
                    ),
                    5 | 8 => (
                        [
                            cmd(6, 3),
                            24,
                            if i == 5 { 0 } else { 96 },
                            self.vertex_resource,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ],
                        4,
                    ),
                    6 | 9 => (
                        [
                            cmd(10, 3),
                            1,
                            0,
                            if i == 6 { 0x106 } else { 0x107 },
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ],
                        4,
                    ),
                    7 | 10 => ([cmd(8, 12), 0, 4, 5, 0, 1, 0, 0, 0, 0, 0, 3, 0], 13),
                    _ => unreachable!(),
                };
                put32(&mut b, 24, (n * 4) as u32);
                for (j, v) in words[..n].iter().enumerate() {
                    put32(&mut b, 32 + j * 4, *v);
                }
            }
        }
        (b, LENGTHS[i] as usize)
    }
    pub const PREFIX_BYTES: usize = 1384;
    pub(crate) fn encode_prefix(self) -> [u8; Self::PREFIX_BYTES] {
        let mut b = [0; Self::PREFIX_BYTES];
        b[16..224].copy_from_slice(&self.scope.encode());
        put32(&mut b, 224, self.ordinal);
        put32(&mut b, 228, 2);
        for (i, v) in [
            self.frame_id,
            self.lifecycle_generation,
            self.framebuffer_pfn,
            self.arena_pages,
            self.backing_iova,
        ]
        .into_iter()
        .enumerate()
        {
            put64(&mut b, 232 + i * 8, v);
        }
        for (i, v) in [
            self.width,
            self.height,
            self.stride_bytes,
            self.context_id,
            self.output_resource,
            self.vertex_resource,
            self.scanout_id,
            self.actual_hardware_domain,
        ]
        .into_iter()
        .enumerate()
        {
            put32(&mut b, 272 + i * 4, v);
        }
        for (i, v) in [
            self.ready_digest,
            self.input_digest,
            self.previous_frame_digest,
            self.rgb_digest,
            self.bgra_digest,
            self.expected_rgb_digest,
            self.expected_bgra_digest,
            self.oracle_binding_digest,
            self.ordered_requests_digest,
        ]
        .into_iter()
        .enumerate()
        {
            b[312 + i * 32..344 + i * 32].copy_from_slice(&v.0);
        }
        for i in 0..2 {
            b[600 + i * 96..696 + i * 96].copy_from_slice(&self.sources[i].encode());
        }
        b[792..904].copy_from_slice(&self.dma.encode());
        encode_irq(&mut b[904..968], self.irq);
        b[968..1064].copy_from_slice(&self.clear.encode());
        if let Some(c) = self.configuration {
            b[1064..1128].copy_from_slice(&c.encode());
        }
        b[1128..1384].copy_from_slice(&self.gtk.encode());
        b
    }
    pub(crate) fn decode_prefix(
        b: &[u8],
        commands: [CommandV1; FRAME_COMMANDS],
        startup: Option<crate::mac_graphics_startup::StartupV3>,
    ) -> Option<Self> {
        if b.len() != Self::PREFIX_BYTES || word32(b, 228) != 2 {
            return None;
        }
        let c = &b[1064..1128];
        let v = Self {
            scope: w::Scope::decode(&b[16..224])?,
            ordinal: word32(b, 224),
            frame_id: word64(b, 232),
            lifecycle_generation: word64(b, 240),
            framebuffer_pfn: word64(b, 248),
            arena_pages: word64(b, 256),
            backing_iova: word64(b, 264),
            width: word32(b, 272),
            height: word32(b, 276),
            stride_bytes: word32(b, 280),
            context_id: word32(b, 284),
            output_resource: word32(b, 288),
            vertex_resource: word32(b, 292),
            scanout_id: word32(b, 296),
            actual_hardware_domain: word32(b, 300),
            ready_digest: digest(b, 312),
            input_digest: digest(b, 344),
            previous_frame_digest: digest(b, 376),
            rgb_digest: digest(b, 408),
            bgra_digest: digest(b, 440),
            expected_rgb_digest: digest(b, 472),
            expected_bgra_digest: digest(b, 504),
            oracle_binding_digest: digest(b, 536),
            ordered_requests_digest: digest(b, 568),
            sources: [
                SourceV1::decode(&b[600..696])?,
                SourceV1::decode(&b[696..792])?,
            ],
            dma: d::Observation::decode(&b[792..904])?,
            irq: decode_irq(&b[904..968])?,
            clear: m::ClearReadbackV1::decode(&b[968..1064])?,
            configuration: if c == [0; 64] {
                None
            } else {
                Some(m::DisplayConfigurationReceiptV1::decode(c)?)
            },
            gtk: crate::mac_graphics_gtk_surface::GtkSurfaceV1::decode(&b[1128..1384])?,
            commands,
            startup,
        };
        v.valid().then_some(v)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuFrameV1 {
    pub scope: w::Scope,
    pub ordinal: u32,
    pub frame_id: u64,
    pub lifecycle_generation: u64,
    pub framebuffer_pfn: u64,
    pub arena_pages: u64,
    pub backing_iova: u64,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub context_id: u32,
    pub output_resource: u32,
    pub vertex_resource: u32,
    pub scanout_id: u32,
    pub actual_hardware_domain: u32,
    pub ready_digest: Digest256,
    pub input_digest: Digest256,
    pub previous_frame_digest: Digest256,
    pub rgb_digest: Digest256,
    pub bgra_digest: Digest256,
    /// Actor-computed independent CPU oracle over both immutable sources.
    pub expected_rgb_digest: Digest256,
    pub expected_bgra_digest: Digest256,
    pub oracle_binding_digest: Digest256,
    /// Driver hash of 13 full actual descriptor requests, never serial text.
    pub ordered_requests_digest: Digest256,
    /// Fixed draw order: opaque full output background, then real GTK source.
    pub sources: [SourceV1; 2],
    pub dma: d::Observation,
    pub irq: q::LineObservation,
    pub clear: m::ClearReadbackV1,
    pub configuration: Option<m::DisplayConfigurationReceiptV1>,
    pub gtk: crate::mac_graphics_gtk_surface::GtkSurfaceV1,
    pub seat: Option<crate::mac_graphics_seat::GtkSeatV1>,
    pub commands: [CommandV1; FRAME_COMMANDS],
    pub startup: Option<crate::mac_graphics_startup::StartupV3>,
}
impl GpuFrameV1 {
    const SEAT_AT: usize = 1384;
    const COMMANDS_AT: usize = Self::SEAT_AT + crate::mac_graphics_seat::GtkSeatV1::BYTES;
    const STARTUP_AT: usize = Self::COMMANDS_AT + FRAME_COMMANDS * CommandV1::BYTES;
    pub const BYTES: usize = Self::STARTUP_AT + crate::mac_graphics_startup::BYTES;
    pub fn is_wire(b: &[u8]) -> bool {
        b.get(..4) == Some(b"KGPU")
    }
    pub fn evidence(&self) -> FrameEvidenceV1 {
        FrameEvidenceV1 {
            scope: self.scope,
            ordinal: self.ordinal,
            frame_id: self.frame_id,
            lifecycle_generation: self.lifecycle_generation,
            framebuffer_pfn: self.framebuffer_pfn,
            arena_pages: self.arena_pages,
            backing_iova: self.backing_iova,
            width: self.width,
            height: self.height,
            stride_bytes: self.stride_bytes,
            context_id: self.context_id,
            output_resource: self.output_resource,
            vertex_resource: self.vertex_resource,
            scanout_id: self.scanout_id,
            actual_hardware_domain: self.actual_hardware_domain,
            ready_digest: self.ready_digest,
            input_digest: self.input_digest,
            previous_frame_digest: self.previous_frame_digest,
            rgb_digest: self.rgb_digest,
            bgra_digest: self.bgra_digest,
            expected_rgb_digest: self.expected_rgb_digest,
            expected_bgra_digest: self.expected_bgra_digest,
            oracle_binding_digest: self.oracle_binding_digest,
            ordered_requests_digest: self.ordered_requests_digest,
            sources: self.sources,
            dma: self.dma,
            irq: self.irq,
            clear: self.clear,
            configuration: self.configuration,
            gtk: self.gtk,
            commands: self.commands,
            startup: self.startup,
        }
    }
    /// Field constructor only. Baseline valid/matches and v4 decoding retain
    /// their own cap/seat policy; this does not convert an interaction record.
    pub fn from_evidence(
        v: FrameEvidenceV1,
        seat: Option<crate::mac_graphics_seat::GtkSeatV1>,
    ) -> Self {
        Self {
            scope: v.scope,
            ordinal: v.ordinal,
            frame_id: v.frame_id,
            lifecycle_generation: v.lifecycle_generation,
            framebuffer_pfn: v.framebuffer_pfn,
            arena_pages: v.arena_pages,
            backing_iova: v.backing_iova,
            width: v.width,
            height: v.height,
            stride_bytes: v.stride_bytes,
            context_id: v.context_id,
            output_resource: v.output_resource,
            vertex_resource: v.vertex_resource,
            scanout_id: v.scanout_id,
            actual_hardware_domain: v.actual_hardware_domain,
            ready_digest: v.ready_digest,
            input_digest: v.input_digest,
            previous_frame_digest: v.previous_frame_digest,
            rgb_digest: v.rgb_digest,
            bgra_digest: v.bgra_digest,
            expected_rgb_digest: v.expected_rgb_digest,
            expected_bgra_digest: v.expected_bgra_digest,
            oracle_binding_digest: v.oracle_binding_digest,
            ordered_requests_digest: v.ordered_requests_digest,
            sources: v.sources,
            dma: v.dma,
            irq: v.irq,
            clear: v.clear,
            configuration: v.configuration,
            gtk: v.gtk,
            commands: v.commands,
            startup: v.startup,
            seat,
        }
    }
    pub fn valid(&self) -> bool {
        (1..=3).contains(&self.ordinal)
            && self.evidence().valid()
            && if self.ordinal == 1 {
                self.input_digest.is_zero()
                    && self.previous_frame_digest.is_zero()
                    && self.seat.is_none()
            } else {
                !self.input_digest.is_zero()
                    && !self.previous_frame_digest.is_zero()
                    && self.seat.is_some_and(|s| {
                        s.valid()
                            && s.matches_keymap_scope(&self.scope)
                            && s.input_digest == self.input_digest.0
                            && (s.pid, s.client_tag, s.window_id, s.surface_id)
                                == (
                                    self.gtk.pid,
                                    self.gtk.client_tag,
                                    self.gtk.window_id,
                                    self.gtk.surface_id,
                                )
                            && self.gtk.commit_sequence > s.commit_at_delivery
                            && self.gtk.owned_revision > s.before_revision
                    })
            }
    }
    pub fn matches(
        &self,
        ready: &w::Ready,
        ready_digest: Digest256,
        input: Option<(&w::Input, Digest256)>,
        prior: Option<(&Self, Digest256)>,
    ) -> bool {
        if !self.valid() || !self.evidence().matches_ready(ready, ready_digest) {
            return false;
        }
        if self.ordinal == 1 {
            return input.is_none() && prior.is_none();
        }
        let (Some((input, input_digest)), Some((prior, prior_digest))) = (input, prior) else {
            return false;
        };
        input.matches(ready, ready_digest)
            && input.program_complete(ready)
            && self.input_digest == input_digest
            && prior.valid()
            && self
                .evidence()
                .same_run_successor(&prior.evidence(), prior_digest)
            && (self.ordinal != 2
                || (self.gtk.commit_sequence > prior.gtk.commit_sequence
                    && self.gtk.owned_revision > prior.gtk.owned_revision
                    && self.gtk.pixels_bgra_digest != prior.gtk.pixels_bgra_digest
                    && self
                        .seat
                        .is_some_and(|s| s.matches_after(&prior.gtk, &self.gtk))))
            && (self.ordinal != 3 || self.seat == prior.seat)
    }
    pub fn pixel_oracle_binding(&self) -> Digest256 {
        self.evidence().pixel_oracle_binding()
    }
    pub fn expected_requests_digest(&self) -> Digest256 {
        self.evidence().expected_requests_digest()
    }
    pub fn expected_request(&self, i: usize) -> ([u8; 128], usize) {
        self.evidence().expected_request(i)
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..4].copy_from_slice(b"KGPU");
        put16(&mut b, 4, 4);
        put32(&mut b, 12, u32::from(self.startup.is_some()));
        put16(&mut b, 6, Self::BYTES as u16);
        put32(&mut b, 8, FRAME_COMMANDS as u32);
        let prefix = self.evidence().encode_prefix();
        b[16..Self::SEAT_AT].copy_from_slice(&prefix[16..]);
        if let Some(s) = self.seat {
            b[Self::SEAT_AT..Self::COMMANDS_AT].copy_from_slice(&s.encode());
        }
        for i in 0..FRAME_COMMANDS {
            b[Self::COMMANDS_AT + i * 72..Self::COMMANDS_AT + (i + 1) * 72]
                .copy_from_slice(&self.commands[i].encode());
        }
        if let Some(v) = self.startup {
            b[Self::STARTUP_AT..].copy_from_slice(&v.encode());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || !Self::is_wire(b)
            || word16(b, 4) != 4
            || word16(b, 6) as usize != Self::BYTES
            || word32(b, 8) != FRAME_COMMANDS as u32
            || word32(b, 12) > 1
            || word32(b, 228) != 2
            || b[304..312] != [0; 8]
        {
            return None;
        }
        let s = &b[Self::SEAT_AT..Self::COMMANDS_AT];
        let mut commands = [CommandV1 {
            queue: w::FrameCompletionV1::default(),
            context_id: 0,
            request_bytes: 0,
        }; FRAME_COMMANDS];
        for i in 0..FRAME_COMMANDS {
            commands[i] = CommandV1::decode(
                &b[Self::COMMANDS_AT + i * 72..Self::COMMANDS_AT + (i + 1) * 72],
            )?;
        }
        let startup = if word32(b, 12) == 1 {
            Some(crate::mac_graphics_startup::StartupV3::decode(
                &b[Self::STARTUP_AT..],
            )?)
        } else if b[Self::STARTUP_AT..].iter().all(|v| *v == 0) {
            None
        } else {
            return None;
        };
        let evidence = FrameEvidenceV1::decode_prefix(&b[..Self::SEAT_AT], commands, startup)?;
        let v = Self::from_evidence(
            evidence,
            if s.iter().all(|v| *v == 0) {
                None
            } else {
                Some(crate::mac_graphics_seat::GtkSeatV1::decode(s)?)
            },
        );
        v.valid().then_some(v)
    }
}

/// Composition cleanup and physical GPU/Input close share the final exact
/// acknowledged full frame record. ParentClosed binds this whole stop record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuStoppedV1 {
    pub stopped: w::Stopped,
    pub context_id: u32,
    pub output_resource: u32,
    pub cleanup_commands: u32,
    pub acknowledged_frame_digest: Digest256,
    pub cleanup_terminal: CommandV1,
}
impl GpuStoppedV1 {
    pub const BYTES: usize = 1048;
    pub fn valid(&self) -> bool {
        self.stopped.valid()
            && self.context_id == 2
            && self.output_resource == 1
            && self.cleanup_commands == 21
            && !self.acknowledged_frame_digest.is_zero()
            && self.acknowledged_frame_digest == self.stopped.gpu.last_frame_digest
            && self.cleanup_terminal.valid(
                self.stopped.gpu.lifecycle_generation,
                0x201,
                self.context_id,
                24,
            )
    }
    pub fn matches(
        &self,
        ready: &w::Ready,
        ready_digest: Digest256,
        input_digest: Digest256,
        frame: &GpuFrameV1,
        frame_digest: Digest256,
    ) -> bool {
        let last = frame.commands[12].queue;
        let end = self.cleanup_terminal.queue;
        let physical = self.stopped.gpu;
        self.valid()
            && frame.valid()
            && frame.ordinal == 3
            && self.stopped.matches(ready, ready_digest, input_digest)
            && self.stopped.scope == frame.scope
            && physical.lifecycle_generation == frame.lifecycle_generation
            && self.acknowledged_frame_digest == frame_digest
            && physical.last_frame_digest == frame_digest
            && physical.dma.same_scope(&frame.dma)
            && same_irq(&physical.irq, &frame.irq)
            && physical.irq.delivered >= frame.irq.delivered
            && last.fence_id.checked_add(21) == Some(end.fence_id)
            && end.used_idx == last.used_idx.wrapping_add(21)
            && end.avail_idx == last.avail_idx.wrapping_add(21)
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..4].copy_from_slice(b"KGSP");
        put16(&mut b, 4, 1);
        put16(&mut b, 6, Self::BYTES as u16);
        b[16..928].copy_from_slice(&self.stopped.encode());
        put32(&mut b, 928, self.context_id);
        put32(&mut b, 932, self.output_resource);
        put32(&mut b, 936, self.cleanup_commands);
        b[944..976].copy_from_slice(&self.acknowledged_frame_digest.0);
        b[976..1048].copy_from_slice(&self.cleanup_terminal.encode());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || b[..4] != *b"KGSP"
            || word16(b, 4) != 1
            || word16(b, 6) as usize != Self::BYTES
            || b[8..16] != [0; 8]
            || b[940..944] != [0; 4]
        {
            return None;
        }
        let v = Self {
            stopped: w::Stopped::decode(&b[16..928])?,
            context_id: word32(b, 928),
            output_resource: word32(b, 932),
            cleanup_commands: word32(b, 936),
            acknowledged_frame_digest: digest(b, 944),
            cleanup_terminal: CommandV1::decode(&b[976..1048])?,
        };
        v.valid().then_some(v)
    }
}

fn dma_irq_matches(d: &d::Observation, q: &q::LineObservation) -> bool {
    d.irq_resource == (0x10000000 | q.intid)
        && d.irq_incarnation == q.resource_incarnation
        && d.irq_ring_generation == q.ring_generation
}
pub(crate) fn same_irq(a: &q::LineObservation, b: &q::LineObservation) -> bool {
    (
        a.owner_pid,
        a.intid,
        a.trigger,
        a.resource_incarnation,
        a.address_root,
        a.ring_generation,
    ) == (
        b.owner_pid,
        b.intid,
        b.trigger,
        b.resource_incarnation,
        b.address_root,
        b.ring_generation,
    )
}
pub(crate) fn encode_irq(b: &mut [u8], v: q::LineObservation) {
    put16(b, 0, v.version);
    put16(b, 2, v.size);
    for (i, v) in [v.operation, v.phase, v.owner_pid, v.intid, v.trigger]
        .into_iter()
        .enumerate()
    {
        put32(b, 4 + i * 4, v);
    }
    for (i, v) in [
        v.resource_incarnation,
        v.address_root,
        v.ring_generation,
        v.delivered,
        v.lost,
    ]
    .into_iter()
    .enumerate()
    {
        put64(b, 24 + i * 8, v);
    }
}
pub(crate) fn decode_irq(b: &[u8]) -> Option<q::LineObservation> {
    let v = q::LineObservation {
        version: word16(b, 0),
        size: word16(b, 2),
        operation: word32(b, 4),
        phase: word32(b, 8),
        owner_pid: word32(b, 12),
        intid: word32(b, 16),
        trigger: word32(b, 20),
        resource_incarnation: word64(b, 24),
        address_root: word64(b, 32),
        ring_generation: word64(b, 40),
        delivered: word64(b, 48),
        lost: word64(b, 56),
    };
    v.valid().then_some(v)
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
fn word16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn word32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn word64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn digest(b: &[u8], o: usize) -> Digest256 {
    Digest256(b[o..o + 32].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpu_layout_fits_record_and_does_not_relax_cpu2d() {
        assert!(GpuFrameV1::BYTES <= w::MAX_PAYLOAD);
        assert_eq!(
            GpuFrameV1::BYTES,
            GpuFrameV1::COMMANDS_AT
                + FRAME_COMMANDS * CommandV1::BYTES
                + crate::mac_graphics_startup::BYTES
        );
        assert_eq!(GpuFrameV1::BYTES, 3072);
        assert!(GpuFrameV1::decode(&[0; 2672]).is_none());
        assert!(GpuFrameV1::decode(&[0; w::MAX_PAYLOAD + 1]).is_none());
        for op in [0x205, 0x206, 0x207, 0x201] {
            let v = w::FrameCompletionV1 {
                lifecycle_generation: 1,
                command: op,
                response_type: 0x1100,
                fence_id: 1,
                expected_used_idx: 2,
                used_idx: 2,
                used_length: 24,
                response_flags: 1,
                ..Default::default()
            };
            assert!(!v.valid_for(op));
            assert!(w::FrameCompletionV1::decode(&v.encode()).is_none());
            let gpu = CommandV1 {
                queue: v,
                context_id: 2,
                request_bytes: 72,
            };
            assert_eq!(CommandV1::decode(&gpu.encode()), Some(gpu));
            assert!(gpu.valid(1, op, 2, 72));
        }
    }
    #[test]
    fn gpu_decoders_are_total_for_all_short_and_overlong_payloads() {
        let bytes = [0; w::MAX_PAYLOAD + 1];
        for len in 0..=bytes.len() {
            assert!(GpuFrameV1::decode(&bytes[..len]).is_none());
            assert!(GpuStoppedV1::decode(&bytes[..len]).is_none());
        }
    }
}
