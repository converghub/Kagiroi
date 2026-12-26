use core::arch::x86_64::_mm_clflush;
use core::sync::atomic::{Ordering, fence};
use libos_common::cap::Perm;

pub const PCI_MMIO_BASE: usize = 0x1900_2000_0000;
pub const VRING_UVA_BASE: usize = 0x1900_0000_0000;
/// storage.request_channel.v1 pages (BOOTREC_STORAGE_CAPS), mapped R|W.
pub const REQUEST_CHANNEL_UVA_BASE: Option<usize> = Some(0x1900_4000_0000);

pub fn vring_map_perm() -> Perm {
    Perm::R | Perm::W
}

pub fn flush_cache_range(ptr: *const u8, len: usize) {
    if len == 0 {
        return;
    }
    unsafe {
        let mut offset = 0usize;
        while offset < len {
            _mm_clflush(ptr.add(offset));
            offset = offset.saturating_add(64);
        }
        _mm_clflush(ptr.add(len.saturating_sub(1)));
    }
    fence(Ordering::SeqCst);
}
