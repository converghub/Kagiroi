pub mod boot;
pub mod cpu;
mod el0_features;
mod el1_stack_core;
pub(crate) mod entropy;
pub mod entry;
pub mod exception;
pub mod fdt;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod fido_console;
pub mod gic;
mod gic_redistributor_core;
mod handoff_timer_entry_core;
pub mod irq;
#[cfg(feature = "aarch64-live-kernel")]
pub(crate) mod live_code;
#[cfg(feature = "aarch64-live-kernel")]
mod live_code_core;
mod machine_power;
mod machine_power_core;
pub mod mem;
mod memcmp;
mod memcpy;
pub mod mmu;
pub mod paging;
pub mod pci;
mod pci_controller_core;
mod pci_discovery_core;
mod pci_irq_core;
mod secondary_dispatch_core;
pub mod syscall;
mod system_counter_core;
pub mod timer;
pub mod uart;
pub(crate) mod uart_rx_lease;
pub mod usb_xhci;
pub mod usermode;
mod virt_ram;

pub const SPEC_HASH_LOADER_LEN: u64 = 256;
pub const SPEC_HASH_LOADER_ALIGN: u64 = 0x1000;
pub const LINUX_COMPAT_BOOT_FILE0_ALIGN: u64 = 0x1000;
pub const LINUX_COMPAT_BOOT_FILE0_MAX_LEN: u64 = 64 * 1024;
pub const SPEC_HASH_LOADER_RESERVE: u64 = SPEC_HASH_LOADER_ALIGN
    + SPEC_HASH_LOADER_LEN
    + LINUX_COMPAT_BOOT_FILE0_ALIGN
    + LINUX_COMPAT_BOOT_FILE0_MAX_LEN;

pub use boot::{current_el, enable_el0_cntvct, setup_el2_for_timer};
pub use cpu::{ArchImpl, enable_interrupts};
pub use exception::install_vectors;
use gic::init_gic;
pub use gic::raise_execution_kick;
pub(crate) use irq::{push_irq_event, push_keyboard_event};
pub use mmu::{init_mmu, init_mmu_secondary};
pub(crate) use paging::alloc_user_pagetables;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) use paging::translate_user_va;
pub use paging::{
    UserPageTables, map_device_block_2m, map_kernel_block_2m_nc, phys_to_virt, tlb_flush_all,
};
pub use timer::{enable_timer, tick_count};
pub use uart::{UartWriter, enable_log_ring, init_uart, uart_puts};
pub use usermode::TrapFrame;

use super::KernelEntry;

impl KernelEntry for ArchImpl {
    fn kernel_main() -> ! {
        entry::kernel_main_inner()
    }
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod fido_device;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) mod fido_events;
mod kernel_heap;
