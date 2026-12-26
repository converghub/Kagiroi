use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(crate) const REQ_RING_BASE_UVA: usize = 0x0000_0003_3000_0000;
pub(crate) const RESP_RING_BASE_UVA: usize = 0x0000_0003_3000_4000;
pub(crate) const REQ_RING_BASE_UVA_V1: usize = abi::net::NET_SOCK_REQ_RING_BASE_UVA_V1_AARCH64;
pub(crate) const RESP_RING_BASE_UVA_V1: usize = abi::net::NET_SOCK_RESP_RING_BASE_UVA_V1_AARCH64;
pub(crate) const V1_SLOT_UVA_STRIDE: usize = abi::net::NET_SOCK_V1_SLOT_UVA_STRIDE;

static CLIENT_REQ_SEQ: AtomicU64 = AtomicU64::new(0);
static MAP_LOGGED: AtomicBool = AtomicBool::new(false);

#[inline(always)]
pub(crate) fn next_req_id(_seq: &AtomicU64) -> u64 {
    // Avoid 64-bit atomic RMW on UC-mapped shared pages.
    let next = CLIENT_REQ_SEQ
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    // req_id=0 is reserved as "unset".
    if next == 0 { 1 } else { next }
}

#[inline(always)]
pub(crate) fn maybe_log_ring_map_perm() {
    if !MAP_LOGGED.swap(true, Ordering::Relaxed) {
        serial_println!("[NET][sock] ring map perm=WB (UC=0) arch=aarch64");
    }
}
