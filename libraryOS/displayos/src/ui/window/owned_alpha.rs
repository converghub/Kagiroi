//! Format metadata follows the DisplayOS-owned backing across resize/copy.
use abi::gsp::GspAlphaMode;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OwnedSurfaceAlpha {
    Opaque,
    Premultiplied,
}
/// Verify the part of each row that will be copied to the framebuffer.
/// The last row need not include the padding to the next stride.
pub(super) fn opaque_rows(pixels: &[u32], stride: usize, w: usize, h: usize) -> bool {
    w > 0
        && h > 0
        && stride >= w
        && (h - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(w))
            .is_some_and(|n| n <= pixels.len())
        && pixels
            .chunks(stride)
            .take(h)
            .all(|row| row[..w].iter().fold(u32::MAX, |mask, &px| mask & px) >> 24 == 255)
}

impl OwnedSurfaceAlpha {
    pub(crate) fn from_shm(format: u32) -> Option<Self> {
        match format {
            0 => Some(Self::Premultiplied),
            1 => Some(Self::Opaque),
            _ => None,
        }
    }
    pub(crate) fn normalize(self, pixel: u32) -> u32 {
        match self {
            Self::Opaque => pixel | 0xff000000,
            Self::Premultiplied => pixel,
        }
    }
    /// How a buffer a client drew is laid over what lies beneath it. Whether
    /// its window has the keyboard plays no part: the margin a client keeps
    /// for its own shadow stays clear either way.
    pub(crate) fn of_client_buffer(opaque: bool) -> Self {
        if opaque {
            Self::Opaque
        } else {
            Self::Premultiplied
        }
    }
    pub(crate) fn composition(self) -> GspAlphaMode {
        match self {
            Self::Opaque => GspAlphaMode::None,
            Self::Premultiplied => GspAlphaMode::Premult,
        }
    }
}
