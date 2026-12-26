//! Pixel references for the fixed GTK4 demo and rootfs. Odd input cycles
//! show the list filtered by "a". Even cycles show the full list after clearing
//! the field. Each state has two observed caret phases on the full 448 × 309
//! BGRA surface. Other layouts need their own measurements.
//! These digests are diagnostic references. They cannot establish a live result.
use crate::mac_graphics_gtk_surface::GtkSurfaceV1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateV1 {
    SearchA,
    Empty,
}

pub const SEARCH_A: [[u8; 32]; 2] = [
    [
        0xc7, 0x98, 0xde, 0x50, 0xaf, 0x8a, 0x12, 0x7d, 0xf2, 0x51, 0x36, 0x0c, 0x0c, 0x31, 0x13,
        0xd6, 0xb5, 0xe8, 0x0a, 0x1a, 0x26, 0xdf, 0x87, 0x98, 0x46, 0x1c, 0x9f, 0xfa, 0xfe, 0xc5,
        0x79, 0x83,
    ],
    [
        0xd0, 0x33, 0xf2, 0x7a, 0x84, 0xe7, 0xb6, 0x8d, 0x93, 0x23, 0xa6, 0xf3, 0xf0, 0xab, 0x84,
        0x17, 0xe3, 0xc4, 0xce, 0x5c, 0x29, 0x93, 0x25, 0xa6, 0xd4, 0x1e, 0x06, 0x5c, 0xb8, 0x2f,
        0x5f, 0xad,
    ],
];
pub const EMPTY: [[u8; 32]; 2] = [
    [
        0x9a, 0x93, 0x0d, 0xd3, 0x9c, 0xd0, 0x1d, 0x39, 0x1b, 0x39, 0x32, 0xda, 0x33, 0x88, 0xeb,
        0x9b, 0x4d, 0x7d, 0x4d, 0x03, 0x86, 0x1c, 0x96, 0x14, 0x3e, 0x87, 0x01, 0x76, 0x82, 0x7c,
        0x89, 0x69,
    ],
    [
        0x8a, 0x5d, 0xed, 0x93, 0xd3, 0xb3, 0xdd, 0x18, 0x17, 0x96, 0x19, 0x90, 0xd4, 0xcc, 0x41,
        0xad, 0xda, 0xa0, 0x1f, 0xb1, 0xb0, 0xc6, 0x69, 0xa5, 0xb1, 0x7f, 0x4a, 0x02, 0xec, 0xc5,
        0x62, 0x9b,
    ],
];

pub fn expected(cycle: u32) -> Option<StateV1> {
    match cycle {
        1..=11 if cycle % 2 == 1 => Some(StateV1::SearchA),
        1..=11 => Some(StateV1::Empty),
        _ => None,
    }
}

/// The sealed profile supplies the fixed rootfs. The receipt independently
/// binds the fixed GTK ELF, app identity, source and full owned surface digest.
/// A nonmatching legitimate commit means "not yet the requested screen";
/// callers must continue ordinary buffer release/frame callback processing.
pub fn classify(surface: &GtkSurfaceV1) -> Option<StateV1> {
    if !surface.valid()
        || surface.span.width != 448
        || surface.span.height != 309
        || surface.span.stride != 1792
    {
        return None;
    }
    if SEARCH_A.contains(&surface.pixels_bgra_digest) {
        Some(StateV1::SearchA)
    } else if EMPTY.contains(&surface.pixels_bgra_digest) {
        Some(StateV1::Empty)
    } else {
        None
    }
}

pub fn matches_cycle(cycle: u32, surface: &GtkSurfaceV1) -> bool {
    expected(cycle).is_some_and(|state| classify(surface) == Some(state))
}
