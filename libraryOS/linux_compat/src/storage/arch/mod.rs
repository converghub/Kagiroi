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

pub(crate) fn queue_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        QUEUE_BASE_UVA
    }
    #[cfg(target_arch = "wasm32")]
    {
        use libos_common::wasm_window::Window;
        const N: usize = crate::storage::shm_queue::STORAGE_IPC_QUEUE_PAGE_COUNT * 4096;
        static mut QUEUE: Window<N> = Window([0; N]);
        core::ptr::addr_of_mut!(QUEUE) as usize
    }
}
