#![allow(dead_code)]

// Minimal, copy-based external surface descriptor for DisplayOS.
// This is a first step toward zero-copy shared surfaces using capabilities.

use libos_common::cap::Capability;

/// External ARGB8888 surface reference.
/// - pixels: pointer to first pixel (top-left), ARGB8888
/// - stride: pixels per row in the source buffer (>= width)
/// - w,h: logical content size in pixels
/// - opaque: the high byte is undefined padding (e.g. wl_shm XRGB8888), so the
///   compositor must never interpret it as alpha
#[derive(Clone, Copy, Debug)]
pub struct ExternalSurfaceRef {
    pub pixels: *const u32,
    pub stride: i32,
    pub w: i32,
    pub h: i32,
    pub opaque: bool,
}

impl ExternalSurfaceRef {
    #[inline]
    pub fn is_null(&self) -> bool {
        self.pixels.is_null() || self.w <= 0 || self.h <= 0 || self.stride <= 0
    }
}

// Safety: This is a plain pointer + dimensions. The compositor treats it as read-only
// and uses it on a single UI thread. Marking as Send/Sync is acceptable under these constraints.
unsafe impl Send for ExternalSurfaceRef {}
unsafe impl Sync for ExternalSurfaceRef {}

// -------- Inter-process: SHM Surface Channel (control page) --------

// A compact control block placed in one page, used by a producer process to
// publish a shared ARGB surface to the compositor via capabilities.
// Layout is packed so it can be shared between address spaces verbatim.
#[repr(C, packed)]
pub struct ShmSurfaceHeader {
    pub magic: u32,   // 'SHMS'
    pub version: u16, // 0x0001
    pub flags: u16,   // reserved
    pub w: i32,
    pub h: i32,
    pub stride: i32,     // in pixels
    pub page_count: u32, // number of PFN caps below
    pub dest_uva: usize, // where compositor will map pages
    pub ready: u32,      // 0->not ready, 1->ready
}

pub const SHM_SURF_MAGIC: u32 = 0x53484D53; // 'SHMS'
pub const SHM_SURF_VERSION: u16 = 0x0001;

// Max entries that fit in a 4KiB page:
// header ~ 32 bytes; Capability is 16 bytes; allow up to 248 caps.
pub const SHM_SURF_MAX_CAPS: usize = 248;

#[repr(C, packed)]
pub struct ShmSurfaceDesc {
    pub hdr: ShmSurfaceHeader,
    pub caps: [Capability; SHM_SURF_MAX_CAPS],
}

impl ShmSurfaceDesc {
    pub fn init(&mut self, w: i32, h: i32, stride: i32, page_count: usize, dest_uva: usize) {
        self.hdr.magic = SHM_SURF_MAGIC;
        self.hdr.version = SHM_SURF_VERSION;
        self.hdr.flags = 0;
        self.hdr.w = w;
        self.hdr.h = h;
        self.hdr.stride = stride;
        self.hdr.page_count = page_count as u32;
        self.hdr.dest_uva = dest_uva;
        self.hdr.ready = 0;
    }
}
