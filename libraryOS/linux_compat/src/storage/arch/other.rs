use abi::storage::StorageQueueHeader;
use libos_common::cap::Perm;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) const QUEUE_BASE_UVA: usize = 0x1800_0000_0000;

#[inline(always)]
pub(crate) fn queue_perm() -> Perm {
    Perm::R | Perm::W
}

#[inline(always)]
pub(crate) fn log_header_after_init(_: &StorageQueueHeader) {}

#[inline(always)]
pub(crate) unsafe fn flush_cache_range(_: *const u8, _: usize) {}
