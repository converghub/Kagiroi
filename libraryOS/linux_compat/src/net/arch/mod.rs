#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod other;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
pub(crate) use aarch64::*;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(crate) use other::*;
#[cfg(target_arch = "x86_64")]
pub(crate) use x86_64::*;

#[cfg(target_arch = "wasm32")]
fn wasm_rings() -> usize {
    use libos_common::wasm_window::Window;
    // Slot zero is the V0 pair; each V1 pair has the same native stride.
    const N: usize = (1 + abi::net::NET_XCHAN_V1_SLOT_COUNT) * V1_SLOT_UVA_STRIDE;
    static mut RINGS: Window<N> = Window([0; N]);
    core::ptr::addr_of_mut!(RINGS) as usize
}
pub(crate) fn request_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        REQ_RING_BASE_UVA
    }
    #[cfg(target_arch = "wasm32")]
    {
        wasm_rings()
    }
}
pub(crate) fn response_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        RESP_RING_BASE_UVA
    }
    #[cfg(target_arch = "wasm32")]
    {
        wasm_rings() + abi::net::NET_XCHAN_V1_PAGES_PER_RING * 4096
    }
}
pub(crate) fn request_v1_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        REQ_RING_BASE_UVA_V1
    }
    #[cfg(target_arch = "wasm32")]
    {
        wasm_rings() + V1_SLOT_UVA_STRIDE
    }
}
pub(crate) fn response_v1_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        RESP_RING_BASE_UVA_V1
    }
    #[cfg(target_arch = "wasm32")]
    {
        wasm_rings() + V1_SLOT_UVA_STRIDE + abi::net::NET_XCHAN_V1_PAGES_PER_RING * 4096
    }
}
