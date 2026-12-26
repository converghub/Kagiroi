pub mod ap;
pub mod ap_trampoline;
pub mod apic;
pub mod boot;
pub mod core_state;
pub mod cpu;
pub mod cpuinfo;
pub mod entry;
pub mod execution;
pub mod gdt;
pub mod idt;
pub mod interrupts;
pub mod kernel_stack;
pub mod msr;
#[path = "paging/mod.rs"]
pub mod paging;
pub mod pci;
#[path = "syscall/mod.rs"]
pub mod syscall;
pub mod trapframe;
pub mod usermode;

pub use apic::lapic;

use super::KernelEntry;

pub struct ArchImpl;

impl KernelEntry for ArchImpl {
    fn kernel_main() -> ! {
        let boot_info = entry::boot_info_ptr();
        entry::kernel_main(boot_info)
    }
}
