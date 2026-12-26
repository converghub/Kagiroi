use abi::storage::StorageQueueHeader;
use core::arch::x86_64::{_mm_clflush, _mm_lfence, _mm_mfence, _mm_sfence};
use libos_common::cap::Perm;

pub(crate) const QUEUE_BASE_UVA: usize = 0x1800_0000_0000;

#[inline(always)]
pub(crate) fn queue_perm() -> Perm {
    Perm::R | Perm::W | Perm::UC
}

#[inline(always)]
pub(crate) fn log_header_after_init(_: &StorageQueueHeader) {}

#[inline(always)]
pub(crate) unsafe fn flush_cache_range(ptr: *const u8, len: usize) {
    unsafe {
        _mm_mfence();
        _mm_sfence();
        let mut offset = 0usize;
        while offset < len {
            _mm_clflush(ptr.add(offset));
            offset = offset.saturating_add(64);
        }
        _mm_sfence();
        _mm_mfence();
        _mm_lfence();
    }
}
