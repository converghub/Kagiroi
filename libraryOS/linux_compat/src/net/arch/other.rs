use core::sync::atomic::{AtomicU64, Ordering};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) const REQ_RING_BASE_UVA: usize = 0x1900_0000_0000;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const RESP_RING_BASE_UVA: usize = 0x1900_0000_4000;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const REQ_RING_BASE_UVA_V1: usize = 0x1900_0001_0000;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const RESP_RING_BASE_UVA_V1: usize = 0x1900_0001_4000;
pub(crate) const V1_SLOT_UVA_STRIDE: usize = 0x10_000;

#[inline(always)]
pub(crate) fn next_req_id(seq: &AtomicU64) -> u64 {
    seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
}

#[inline(always)]
pub(crate) fn maybe_log_ring_map_perm() {}
