//! Keep the desktop within the 900-page CPU mapping in its original units.
//! Only the GPU draws the world at UHD.
use core::{
    ptr,
    sync::atomic::{Ordering, fence},
};

pub(crate) const SPLIT: bool = cfg!(all(
    feature = "dawn-virgl-city-uhd",
    target_arch = "aarch64",
    target_os = "none"
));
pub(crate) const BOOT: (u32, u32) = (1280, 720);
pub(crate) const SCALE: u32 = 3;
pub(crate) const OUTPUT: (u32, u32) = (BOOT.0 * SCALE, BOOT.1 * SCALE);
pub(crate) const PITCH: u32 = BOOT.0 * 4;
pub(crate) const BYTES: usize = (PITCH * BOOT.1) as usize;
const _: () = assert!(BYTES == 900 * 4096 && SCALE == 3);

pub(crate) fn factor(w: u32, h: u32) -> u32 {
    if SPLIT && (w, h) == OUTPUT { SCALE } else { 1 }
}
pub(crate) fn logical(w: u32, h: u32) -> (u32, u32) {
    let n = factor(w, h);
    (w / n, h / n)
}

/// Reverse only a rectangle previously scaled from the fixed desktop.
/// Rounding a dirty rectangle could publish old pixels on either edge.
pub(crate) fn logical_damage([x, y, w, h]: [u32; 4]) -> Option<[u32; 4]> {
    if w == 0
        || h == 0
        || [x, y, w, h].iter().any(|v| !v.is_multiple_of(SCALE))
        || x.checked_add(w).is_none_or(|r| r > OUTPUT.0)
        || y.checked_add(h).is_none_or(|b| b > OUTPUT.1)
    {
        None
    } else {
        Some([x, y, w, h].map(|v| v / SCALE))
    }
}

/// The source identity is the expanded BGRA texture, even when only the
/// 720p desktop is cached in private RAM. Do not borrow the DMA attachment
/// before its terminal. Use one row of private scratch for the sampled frames.
pub(crate) fn expanded_digest(ui: &[u8]) -> Option<[u8; 32]> {
    extern crate alloc;
    use sha2::{Digest, Sha256};
    if ui.len() != BYTES {
        return None;
    }
    let mut hash = Sha256::new();
    let mut row = alloc::vec::Vec::new();
    row.try_reserve_exact((PITCH * SCALE) as usize).ok()?;
    for line in ui.chunks_exact(PITCH as usize) {
        row.clear();
        for pixel in line.chunks_exact(4) {
            for _ in 0..SCALE {
                row.extend_from_slice(pixel);
            }
        }
        for _ in 0..SCALE {
            hash.update(&row);
        }
    }
    Some(hash.finalize().into())
}

/// Source and destination are validated against separate, actual allocations
/// and the damage is already in output coordinates. Reject before any access.
/// # Safety
/// The caller owns the two indicated mappings for this synchronous operation.
/// The software frame is stable and the device no longer owns the output.
pub(crate) unsafe fn expand(
    (source, source_pitch, source_len): (usize, u32, usize),
    (out, out_pitch, out_len): (usize, u32, usize),
    idle: bool,
    [x, y, w, h]: [u32; 4],
) -> bool {
    if !idle
        || source == 0
        || out == 0
        || (source | out) & 3 != 0
        || source_pitch != PITCH
        || out_pitch != PITCH * SCALE
        || source_len != BYTES
        || out_len != BYTES * (SCALE * SCALE) as usize
        || logical_damage([x, y, w, h]).is_none()
    {
        return false;
    }
    let (Some(end_src), Some(end_out)) = (source.checked_add(source_len), out.checked_add(out_len))
    else {
        return false;
    };
    if source < end_out && out < end_src {
        return false;
    }
    let span = w as usize;
    let stride = OUTPUT.0 as usize;
    // All additions fit by the two end checks. The final replicated row
    // stops at most at out + out_len. Source and output do not overlap.
    for row in (y / SCALE)..((y + h) / SCALE) {
        let src = (source as *const u32).wrapping_add((row * BOOT.0 + x / SCALE) as usize);
        let dst = (out as *mut u32).wrapping_add((row * SCALE * OUTPUT.0 + x) as usize);
        unsafe {
            for column in 0..span / 3 {
                let pixel = src.add(column).read();
                let first = dst.add(3 * column);
                first.write(pixel);
                first.add(1).write(pixel);
                first.add(2).write(pixel);
            }
            ptr::copy_nonoverlapping(dst, dst.add(stride), span);
            ptr::copy_nonoverlapping(dst, dst.add(2 * stride), span);
        }
    }
    fence(Ordering::SeqCst);
    true
}
