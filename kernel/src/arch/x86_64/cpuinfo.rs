use acpi::{AcpiHandler, AcpiTables, PhysicalMapping, platform::PlatformInfo};
use alloc::vec::Vec;
use core::ptr::NonNull;

#[derive(Clone, Copy)]
struct Handler;

impl AcpiHandler for Handler {
    unsafe fn map_physical_region<T>(
        &self,
        physical_address: usize,
        size: usize,
    ) -> PhysicalMapping<Self, T> {
        unsafe {
            let phys_offset = crate::BOOT_INFO.get().unwrap().physical_memory_offset;
            let virt = (phys_offset + physical_address as u64) as *mut T;
            let virt = NonNull::new(virt).expect("ACPI mapping failed");
            PhysicalMapping::new(physical_address, virt, size, size, *self)
        }
    }

    fn unmap_physical_region<T>(_region: &PhysicalMapping<Self, T>) {}
}

/// MADT から raw APIC ID を切り詰めずに列挙する。
/// MADT がない場合、processor count から宛先を捏造せず BSP のみを返す。
pub fn enumerate_cpus() -> Vec<u32> {
    if let Some(rsdp) = crate::BOOT_INFO.get().unwrap().rsdp_addr {
        if let Ok(tables) = unsafe { AcpiTables::from_rsdp(Handler, rsdp as usize) } {
            if let Ok(info) = PlatformInfo::new(&tables) {
                if let Some(proc_info) = info.processor_info {
                    let mut ids = Vec::with_capacity(proc_info.application_processors.len() + 1);
                    ids.push(proc_info.boot_processor.local_apic_id);
                    for p in proc_info.application_processors.iter() {
                        ids.push(p.local_apic_id);
                    }
                    return ids;
                }
            }
        }
    }

    // A logical-processor count is not an APIC-ID map. Without MADT, do not
    // fabricate contiguous destinations; keep only the directly observed BSP.
    let leaf = core::arch::x86_64::__cpuid(1);
    let mut ids = Vec::with_capacity(1);
    ids.push((leaf.ebx >> 24) & 0xff);
    ids
}
