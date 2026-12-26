use crate::serial_println;

const IOAPIC_BASE_PHYS: u64 = 0xFEC0_0000;
const IOAPIC_REGSEL: usize = 0x00;
const IOAPIC_WINDOW: usize = 0x10;
const IOAPIC_REDIR_TABLE_BASE: u8 = 0x10;

#[inline]
fn ioapic_virt_base() -> u64 {
    let boot = crate::BOOT_INFO
        .get()
        .expect("BOOT_INFO not initialized for IOAPIC");
    IOAPIC_BASE_PHYS + boot.physical_memory_offset as u64
}

#[inline]
fn regsel_ptr() -> *mut u32 {
    (ioapic_virt_base() as usize + IOAPIC_REGSEL) as *mut u32
}

#[inline]
fn window_ptr() -> *mut u32 {
    (ioapic_virt_base() as usize + IOAPIC_WINDOW) as *mut u32
}

unsafe fn write_register(reg: u8, value: u32) {
    unsafe {
        core::ptr::write_volatile(regsel_ptr(), reg as u32);
        core::ptr::write_volatile(window_ptr(), value);
    }
}

unsafe fn read_register(reg: u8) -> u32 {
    unsafe {
        core::ptr::write_volatile(regsel_ptr(), reg as u32);
        core::ptr::read_volatile(window_ptr())
    }
}

/// Route a legacy IRQ line through the IOAPIC to the given vector and APIC ID.
/// This programs the redirection entry to fixed delivery, physical destination,
/// edge triggered, active high, unmasked.
pub fn set_irq_vector(irq: u8, vector: u8, dest_apic_id: u8) {
    let entry = IOAPIC_REDIR_TABLE_BASE.wrapping_add(irq.saturating_mul(2));
    let mut lower = unsafe { read_register(entry) };
    // Clear delivery mode bits and destination mode (bits 10..8 and 11)
    lower &= !0x0000_8F00;
    // Force edge/level/polarity bits to desired values after clearing the vector region.
    lower &= !(1 << 16); // unmask
    lower &= !(1 << 15); // clear polarity bit before setting
    lower &= !(1 << 13); // clear trigger bit before setting
    lower &= 0xFFFF_FF00; // clear vector
    lower |= vector as u32;
    // bit11=0 → physical destination mode (required because we program upper dword with APIC ID)
    lower &= !(1 << 11);
    // ISA legacy IRQs (0-15) are edge/high. Others default to level/low.
    if irq >= 16 {
        lower |= 1 << 13; // level-triggered
        lower |= 1 << 15; // active low
    }

    let upper = (dest_apic_id as u32) << 24;

    unsafe {
        write_register(entry + 1, upper);
        write_register(entry, lower);
        let rd_upper = read_register(entry + 1);
        let rd_lower = read_register(entry);
        serial_println!(
            "[IOAPIC] route irq{} -> vector {} dest_apic_id={} lower=0x{:08x} (readback lower=0x{:08x} upper=0x{:08x})",
            irq,
            vector,
            dest_apic_id,
            lower,
            rd_lower,
            rd_upper
        );
    }
}
