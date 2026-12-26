#![cfg_attr(not(target_arch = "wasm32"), no_std)]
#![no_main]
#![cfg_attr(target_arch = "x86_64", feature(abi_x86_interrupt))]
#![feature(alloc_error_handler)]
#![feature(allocator_api)]

#[cfg(not(target_arch = "wasm32"))]
extern crate alloc;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod aarch64_mmu_config_contract;
pub mod arch;
#[cfg(target_arch = "x86_64")]
pub mod boot_progress;
#[cfg(target_arch = "x86_64")]
#[macro_use]
pub mod drivers;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod boot_archive_backing;
#[cfg(not(target_arch = "wasm32"))]
pub mod bootchk;
#[cfg(not(target_arch = "wasm32"))]
pub mod cap;
#[cfg(not(target_arch = "wasm32"))]
pub mod dev_hotload;
#[cfg(not(target_arch = "wasm32"))]
pub mod event;
#[cfg(not(target_arch = "wasm32"))]
pub mod exo;
#[cfg(not(target_arch = "wasm32"))]
pub mod iommu;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod ipc;
#[cfg(not(target_arch = "wasm32"))]
pub mod log;
#[cfg(not(target_arch = "wasm32"))]
pub mod memory;
#[cfg(not(target_arch = "wasm32"))]
pub mod namespace;
#[cfg(not(target_arch = "wasm32"))]
pub mod proc;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod protected_endpoint;
#[cfg(not(target_arch = "wasm32"))]
pub mod sched;
#[cfg(target_arch = "x86_64")]
pub mod shell;
#[cfg(not(target_arch = "wasm32"))]
pub mod spec;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod stop;
#[cfg(not(target_arch = "wasm32"))]
pub mod storage;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod sync;
#[cfg(not(target_arch = "wasm32"))]
pub mod util;

#[cfg(target_arch = "aarch64")]
pub(crate) use arch::aarch64::entry::alloc_phys_range;
#[cfg(target_arch = "x86_64")]
pub use arch::x86_64::entry::{BOOT_INFO, FRAME_ALLOCATOR, KERNEL_CR3_PHYS, MEMORY_REGIONS};
#[cfg(not(target_arch = "wasm32"))]
pub use cap::RES_TABLE;

#[cfg(not(target_arch = "wasm32"))]
use arch::KernelEntry;

#[cfg(not(target_arch = "wasm32"))]
#[unsafe(no_mangle)]
pub extern "C" fn kernel_entry() -> ! {
    arch::ActiveArch::kernel_main()
}
