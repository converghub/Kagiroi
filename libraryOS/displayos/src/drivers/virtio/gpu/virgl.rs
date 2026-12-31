//! Bounded legacy VirGL clear/readback commands. This module grants no DMA,
//! queue, IRQ or execution authority; the existing GPU owner supplies all of it.
//! Wire definitions follow the pinned QEMU virtio_gpu.h and virgl_protocol.h.

pub(super) const CAPSET_BYTES: usize = 308; // struct virgl_caps_v1
pub(super) const WIDTH: u32 = 8;
pub(super) const HEIGHT: u32 = 8;
pub(super) const PIXEL_BYTES: usize = (WIDTH * HEIGHT * 4) as usize;
pub(super) const DAWN_SIDE: usize = 128;
pub(super) const DAWN_BYTES: usize = DAWN_SIDE * DAWN_SIDE * 4;
// 2x2 source in BGRA8, top to bottom: charcoal, indigo, charcoal, ember: the
// colors the shell gives the same corners when it draws its light itself.
const PALETTE: [u32; 4] = [0xff09090b, 0xff151430, 0xff0c0b10, 0xff38211f];

const HEADER_BYTES: usize = 24;
const VIRGL_FEATURE: u64 = 1;
const CAPSET: u32 = 1;
const CAPSET_VERSION: u32 = 1;
const FORMAT_BGRA: u32 = 1;
const FENCE: u32 = 1;
const OK_NODATA: u32 = 0x1100;
const OK_CAPSET_INFO: u32 = 0x1102;
const OK_CAPSET: u32 = 0x1103;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    CapsetInfo,
    Capset,
    CreateContext,
    CreateResource,
    AttachBacking,
    AttachContextResource,
    Clear,
    CreatePalette,
    AttachPalette,
    UploadPalette,
    Blit,
    DetachPalette,
    UnrefPalette,
    Readback,
    VerifyPixels,
    DetachContextResource,
    DetachBacking,
    UnrefResource,
    DestroyContext,
    Closed,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    VirglNotNegotiated,
    InvalidIdentity,
    InvalidBacking,
    WrongOrder,
    WrongFence,
    WrongGeneration,
    MalformedResponse,
    UnsupportedCapset,
    UnsupportedFormat,
    DeviceError(u32),
    PixelMismatch,
    QueueUnavailable,
}

/// Initialized bytes only. Bounded below the existing 256B controlq request.
#[derive(Clone, Copy, Debug)]
pub(super) struct Command {
    bytes: [u8; 128],
    len: usize,
    pub(super) response_bytes: usize,
    pub(super) response_type: u32,
    pub(super) fence_id: u64,
    pub(super) context_id: u32,
    pub(super) lifecycle_generation: u64,
}

impl Command {
    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn word(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn submit_words(&mut self, words: &[u32]) {
        debug_assert_eq!(32 + words.len() * 4, self.len);
        self.word(24, (words.len() * 4) as u32);
        for (i, value) in words.iter().enumerate() {
            self.word(32 + i * 4, *value);
        }
    }

    fn wide(&mut self, offset: usize, value: u64) {
        self.bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
}

/// One attempt, one outstanding operation. Unknown retains the outstanding
/// command and prevents replay; recovery belongs to the existing GPU close FSM.
pub(super) struct ClearReadback {
    phase: Phase,
    generation: u64,
    context: u32,
    resource: u32,
    backing_iova: u64,
    palette: Option<u32>,
    previous_fence: u64,
    pending: Option<Command>,
    clear_fence: Option<u64>,
    readback_fence: Option<u64>,
    pixels_verified: bool,
    first_error: Option<Error>,
}

impl ClearReadback {
    pub(super) fn new(
        negotiated_features: u64,
        lifecycle_generation: u64,
        context: u32,
        resource: u32,
        backing_iova: u64,
        backing_bytes: usize,
    ) -> Result<Self, Error> {
        if negotiated_features & VIRGL_FEATURE == 0 {
            return Err(Error::VirglNotNegotiated);
        }
        if lifecycle_generation == 0 || context == 0 || resource == 0 {
            return Err(Error::InvalidIdentity);
        }
        if backing_iova == 0
            || backing_iova & 4095 != 0
            || backing_bytes < PIXEL_BYTES
            || backing_iova.checked_add(PIXEL_BYTES as u64).is_none()
        {
            return Err(Error::InvalidBacking);
        }
        Ok(Self {
            phase: Phase::CapsetInfo,
            generation: lifecycle_generation,
            context,
            resource,
            backing_iova,
            palette: None,
            previous_fence: 0,
            pending: None,
            clear_fence: None,
            readback_fence: None,
            pixels_verified: false,
            first_error: None,
        })
    }

    /// A separate, finite product pass. The destination uses the existing
    /// DMA prefix; the palette is inline data and owns no guest mapping.
    pub(super) fn new_dawn(
        features: u64,
        generation: u64,
        context: u32,
        resource: u32,
        backing: u64,
        bytes: usize,
    ) -> Result<Self, Error> {
        let mut pass = Self::new(features, generation, context, resource, backing, bytes)?;
        if bytes < DAWN_BYTES || backing.checked_add(DAWN_BYTES as u64).is_none() {
            return Err(Error::InvalidBacking);
        }
        pass.palette = Some(resource.checked_add(1).ok_or(Error::InvalidIdentity)?);
        Ok(pass)
    }

    pub(super) fn phase(&self) -> Phase {
        self.phase
    }

    pub(super) fn pending(&self) -> Option<Command> {
        self.pending
    }

    fn fail<T>(&mut self, error: Error) -> Result<T, Error> {
        self.first_error.get_or_insert(error);
        self.phase = Phase::Unknown;
        Err(error)
    }

    pub(super) fn invalidate(&mut self, error: Error) {
        let _: Result<(), Error> = self.fail(error);
    }

    pub(super) fn first_error(&self) -> Option<Error> {
        self.first_error
    }

    pub(super) fn begin(&mut self, fence_id: u64) -> Result<Command, Error> {
        if self.pending.is_some()
            || matches!(
                self.phase,
                Phase::VerifyPixels | Phase::Closed | Phase::Unknown
            )
        {
            return self.fail(Error::WrongOrder);
        }
        if fence_id == 0 || fence_id <= self.previous_fence {
            return self.fail(Error::WrongFence);
        }
        let (request_type, len, response_type, response_bytes, context_id) = match self.phase {
            Phase::CapsetInfo => (0x0108, 32, OK_CAPSET_INFO, 40, 0),
            Phase::Capset => (0x0109, 32, OK_CAPSET, HEADER_BYTES + CAPSET_BYTES, 0),
            Phase::CreateContext => (0x0200, 96, OK_NODATA, HEADER_BYTES, self.context),
            Phase::CreateResource | Phase::CreatePalette => {
                (0x0204, 72, OK_NODATA, HEADER_BYTES, 0)
            }
            Phase::AttachBacking => (0x0106, 48, OK_NODATA, HEADER_BYTES, 0),
            Phase::AttachContextResource | Phase::AttachPalette => {
                (0x0202, 32, OK_NODATA, HEADER_BYTES, self.context)
            }
            Phase::Clear => (0x0207, 108, OK_NODATA, HEADER_BYTES, self.context),
            Phase::UploadPalette => (0x0207, 96, OK_NODATA, HEADER_BYTES, self.context),
            Phase::Blit => (0x0207, 120, OK_NODATA, HEADER_BYTES, self.context),
            Phase::Readback => (0x0206, 72, OK_NODATA, HEADER_BYTES, self.context),
            Phase::DetachContextResource | Phase::DetachPalette => {
                (0x0203, 32, OK_NODATA, HEADER_BYTES, self.context)
            }
            Phase::DetachBacking => (0x0107, 32, OK_NODATA, HEADER_BYTES, 0),
            Phase::UnrefResource | Phase::UnrefPalette => (0x0102, 32, OK_NODATA, HEADER_BYTES, 0),
            Phase::DestroyContext => (0x0201, HEADER_BYTES, OK_NODATA, HEADER_BYTES, self.context),
            _ => return self.fail(Error::WrongOrder),
        };
        let mut command = Command {
            bytes: [0; 128],
            len,
            response_bytes,
            response_type,
            fence_id,
            context_id,
            lifecycle_generation: self.generation,
        };
        command.word(0, request_type);
        command.word(4, FENCE);
        command.wide(8, fence_id);
        command.word(16, context_id);
        let width = if self.palette.is_some() {
            DAWN_SIDE as u32
        } else {
            WIDTH
        };
        let height = if self.palette.is_some() {
            DAWN_SIDE as u32
        } else {
            HEIGHT
        };
        match self.phase {
            Phase::CapsetInfo => command.word(24, 0),
            Phase::Capset => {
                command.word(24, CAPSET);
                command.word(28, CAPSET_VERSION);
            }
            Phase::CreateContext => {
                // Legacy capset1 needs no VIRTIO_GPU_F_CONTEXT_INIT. No Venus
                // or alternate timeline is requested implicitly.
                let name = b"kagiroi-clear";
                command.word(24, name.len() as u32);
                command.bytes[32..32 + name.len()].copy_from_slice(name);
            }
            Phase::CreateResource | Phase::CreatePalette => {
                let (id, bind, w, h) = if self.phase == Phase::CreatePalette {
                    (self.palette.ok_or(Error::WrongOrder)?, 1 << 3, 2, 2)
                } else {
                    (self.resource, 1 << 1, width, height)
                };
                let fields = [id, 2, FORMAT_BGRA, bind, w, h, 1, 1, 0, 0, 1, 0];
                for (i, value) in fields.into_iter().enumerate() {
                    command.word(24 + i * 4, value);
                }
            }
            Phase::AttachBacking => {
                command.word(24, self.resource);
                command.word(28, 1);
                command.wide(32, self.backing_iova);
                command.word(40, width * height * 4);
            }
            Phase::Clear => {
                // CREATE_OBJECT(surface8, five payload dwords), SET_FB(one
                // color attachment), CLEAR(color0). Opaque red, no CPU fill.
                let words = [
                    1 | (8 << 8) | (5 << 16),
                    1,
                    self.resource,
                    FORMAT_BGRA,
                    0,
                    0,
                    5 | (3 << 16),
                    1,
                    0,
                    1,
                    7 | (8 << 16),
                    1 << 2,
                    1.0f32.to_bits(),
                    0,
                    0,
                    1.0f32.to_bits(),
                    0,
                    0,
                    0,
                ];
                command.word(24, (words.len() * 4) as u32);
                for (i, value) in words.into_iter().enumerate() {
                    command.word(32 + i * 4, value);
                }
            }
            Phase::AttachPalette | Phase::DetachPalette | Phase::UnrefPalette => {
                command.word(24, self.palette.ok_or(Error::WrongOrder)?);
            }
            Phase::UploadPalette => {
                let palette = self.palette.ok_or(Error::WrongOrder)?;
                let words = [
                    9 | (15 << 16),
                    palette,
                    0,
                    0,
                    8,
                    16,
                    0,
                    0,
                    0,
                    2,
                    2,
                    1,
                    PALETTE[0],
                    PALETTE[1],
                    PALETTE[2],
                    PALETTE[3],
                ];
                command.submit_words(&words);
            }
            Phase::Blit => {
                let palette = self.palette.ok_or(Error::WrongOrder)?;
                // VIRGL_CCMD_BLIT: RGBA mask, linear filtering and two level-0 boxes.
                let words = [
                    16 | (21 << 16),
                    0x10f,
                    0,
                    0,
                    self.resource,
                    0,
                    FORMAT_BGRA,
                    0,
                    0,
                    0,
                    width,
                    height,
                    1,
                    palette,
                    0,
                    FORMAT_BGRA,
                    0,
                    0,
                    0,
                    2,
                    2,
                    1,
                ];
                command.submit_words(&words);
            }
            Phase::Readback => {
                let fields = [0, 0, 0, width, height, 1];
                for (i, value) in fields.into_iter().enumerate() {
                    command.word(24 + i * 4, value);
                }
                command.word(56, self.resource);
                command.word(64, width * 4);
                command.word(68, width * height * 4);
            }
            Phase::AttachContextResource
            | Phase::DetachContextResource
            | Phase::DetachBacking
            | Phase::UnrefResource => command.word(24, self.resource),
            Phase::DestroyContext => {}
            _ => return self.fail(Error::WrongOrder),
        }
        self.previous_fence = fence_id;
        self.pending = Some(command); // retained before caller submits/effects
        Ok(command)
    }

    pub(super) fn complete(
        &mut self,
        lifecycle_generation: u64,
        response: &[u8],
    ) -> Result<(), Error> {
        if self.phase == Phase::Unknown {
            return Err(Error::WrongOrder);
        }
        let Some(command) = self.pending else {
            return self.fail(Error::WrongOrder);
        };
        if lifecycle_generation != self.generation {
            return self.fail(Error::WrongGeneration);
        }
        if response.len() < HEADER_BYTES {
            return self.fail(Error::MalformedResponse);
        }
        let word = |offset| u32::from_le_bytes(response[offset..offset + 4].try_into().unwrap());
        let actual_fence = u64::from_le_bytes(response[8..16].try_into().unwrap());
        if word(4) != FENCE || actual_fence != command.fence_id {
            return self.fail(Error::WrongFence);
        }
        if word(16) != command.context_id || word(20) != 0 {
            return self.fail(Error::MalformedResponse);
        }
        let response_type = word(0);
        if (0x1200..=0x1205).contains(&response_type) {
            if response.len() != HEADER_BYTES {
                return self.fail(Error::MalformedResponse);
            }
            return self.fail(Error::DeviceError(response_type));
        }
        if response_type != command.response_type || response.len() != command.response_bytes {
            return self.fail(Error::MalformedResponse);
        }
        let next = match self.phase {
            Phase::CapsetInfo => {
                if word(24) != CAPSET
                    || word(28) != CAPSET_VERSION
                    || word(32) != CAPSET_BYTES as u32
                    || word(36) != 0
                {
                    return self.fail(Error::UnsupportedCapset);
                }
                Phase::Capset
            }
            Phase::Capset => {
                // Actual render-format mask, not host device/type availability.
                // virgl_caps_v1: max_version, sampler[16], render[16], ...
                if word(24) != CAPSET_VERSION {
                    return self.fail(Error::UnsupportedCapset);
                }
                if word(24 + 68) & (1 << FORMAT_BGRA) == 0
                    || word(24 + 280) == 0
                    || self.palette.is_some() && word(24 + 4) & (1 << FORMAT_BGRA) == 0
                {
                    return self.fail(Error::UnsupportedFormat);
                }
                Phase::CreateContext
            }
            Phase::CreateContext => Phase::CreateResource,
            Phase::CreateResource => Phase::AttachBacking,
            Phase::AttachBacking => Phase::AttachContextResource,
            Phase::AttachContextResource if self.palette.is_some() => Phase::CreatePalette,
            Phase::AttachContextResource => Phase::Clear,
            Phase::CreatePalette => Phase::AttachPalette,
            Phase::AttachPalette => Phase::UploadPalette,
            Phase::UploadPalette => Phase::Blit,
            Phase::DetachPalette => Phase::UnrefPalette,
            Phase::UnrefPalette => Phase::DetachContextResource,
            Phase::Clear | Phase::Blit => {
                self.clear_fence = Some(command.fence_id);
                Phase::Readback
            }
            Phase::Readback => {
                self.readback_fence = Some(command.fence_id);
                Phase::VerifyPixels
            }
            Phase::DetachContextResource => Phase::DetachBacking,
            Phase::DetachBacking => Phase::UnrefResource,
            Phase::UnrefResource => Phase::DestroyContext,
            Phase::DestroyContext => Phase::Closed,
            _ => return self.fail(Error::WrongOrder),
        };
        self.pending = None;
        self.phase = next;
        Ok(())
    }

    /// Caller reads the exact owned backing only after the readback used/fence
    /// receipt. This compares all pixels; counters alone cannot prove rendering.
    pub(super) fn verify_pixels(
        &mut self,
        lifecycle_generation: u64,
        bgra: &[u8],
    ) -> Result<(), Error> {
        if self.phase != Phase::VerifyPixels || self.pending.is_some() {
            return self.fail(Error::WrongOrder);
        }
        if lifecycle_generation != self.generation {
            return self.fail(Error::WrongGeneration);
        }
        let valid = if self.palette.is_some() {
            dawn_pixels_match(bgra)
        } else {
            bgra.len() == PIXEL_BYTES && bgra.chunks_exact(4).all(|p| p == [0, 0, 255, 255])
        };
        if !valid {
            return self.fail(Error::PixelMismatch);
        }
        self.pixels_verified = true;
        self.phase = if self.palette.is_some() {
            Phase::DetachPalette
        } else {
            Phase::DetachContextResource
        };
        Ok(())
    }

    pub(super) fn completed_fences(&self) -> Option<(u64, u64)> {
        if self.phase != Phase::Closed || !self.pixels_verified {
            return None;
        }
        Some((self.clear_fence?, self.readback_fence?))
    }
}

/// Verify bilinear sampling at texel centers, allowing one UNORM rounding step.
fn dawn_pixels_match(bytes: &[u8]) -> bool {
    let d = 2 * DAWN_SIDE as i32;
    let weight = |i: usize| (4 * i as i32 + 2 - DAWN_SIDE as i32).clamp(0, d);
    bytes.len() == DAWN_BYTES
        && bytes.chunks_exact(4).enumerate().all(|(index, pixel)| {
            let x = weight(index % DAWN_SIDE);
            let y = weight(index / DAWN_SIDE);
            pixel[3] == 255
                && (0..3).all(|c| {
                    let [a, b, e, f] = PALETTE.map(|p| i32::from(p.to_le_bytes()[c]));
                    let sum = (a * (d - x) + b * x) * (d - y) + (e * (d - x) + f * x) * y;
                    (i32::from(pixel[c]) - (sum + d * d / 2) / (d * d)).abs() <= 1
                })
        })
}
