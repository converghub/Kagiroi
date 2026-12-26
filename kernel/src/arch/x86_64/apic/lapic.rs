use crate::serial_println;
use core::{
    hint::spin_loop,
    ptr::{read_volatile, write_volatile},
};
use x86::msr::rdmsr;

const APIC_ICR_LOW: usize = 0x300;
const APIC_ICR_HIGH: usize = 0x310;
const DELIVERY_STATUS_BIT: u32 = 1 << 12;

// MSR indices
const IA32_APIC_BASE: u32 = 0x1B;

// LAPIC registers (offsets)
const APIC_ID: usize = 0x020;
const APIC_SVR: usize = 0x0F0; // Spurious Interrupt Vector Register
const APIC_LVT_TIMER: usize = 0x320;
const APIC_EOI: usize = 0x0B0;
const APIC_TMR_INITCNT: usize = 0x380;
const APIC_TMR_CURRCNT: usize = 0x390;
const APIC_TMR_DIV: usize = 0x3E0;
// LVT Timer bits
const LVT_TIMER_MASKED: u32 = 1 << 16;
const LVT_TIMER_PERIODIC: u32 = 1 << 17;

#[inline]
fn lapic_base() -> *mut u32 {
    // IA32_APIC_BASE MSR [12:35] is the base physical address (aligned to 4KiB)
    const IA32_APIC_BASE_ADDR_MASK: u64 = 0xfffff000;
    let phys_base = unsafe { rdmsr(IA32_APIC_BASE) } & IA32_APIC_BASE_ADDR_MASK;

    // カーネルは物理メモリ全体を `physical_memory_offset` で直線射影しているので、
    // そのオフセットを足してカーネル仮想アドレスを得る
    let phys_offset = crate::BOOT_INFO.get().unwrap().physical_memory_offset as u64;
    let virt_addr = phys_offset + phys_base;
    virt_addr as *mut u32
}

#[inline]
fn write_reg(offset: usize, value: u32) {
    unsafe {
        write_volatile(lapic_base().add(offset / 4), value);
    }
}

#[inline]
fn read_reg(offset: usize) -> u32 {
    unsafe { read_volatile(lapic_base().add(offset / 4)) }
}

#[inline]
pub fn id() -> u32 {
    // Local APIC ID register (offset 0x20) holds the ID in bits [31:24]
    read_reg(APIC_ID) >> 24
}

#[inline]
fn wait_for_delivery() {
    while (read_reg(APIC_ICR_LOW) & DELIVERY_STATUS_BIT) != 0 {
        spin_loop();
    }
}

/// INIT → (10ms) → SIPI → (200µs) → SIPI のシーケンスで AP を起動する
/// `trampoline_phys` は 4KiB 境界の物理アドレス
pub fn start_ap(apic_id: u8, trampoline_phys: u32) {
    serial_println!(
        "[DEBUG] LAPIC start_ap: id={}, tramp=0x{:x}",
        apic_id,
        trampoline_phys
    );

    // 1) INIT IPI (assert)
    write_reg(APIC_ICR_HIGH, (apic_id as u32) << 24);
    write_reg(APIC_ICR_LOW, 0x0000_4500); // Delivery Mode=INIT, Level=Assert
    wait_for_delivery();

    // 2) INIT IPI (de-assert)
    write_reg(APIC_ICR_LOW, 0x0000_8500); // Level=De-assert
    wait_for_delivery();

    // ≈10ms 待機 (簡易 busy-loop)
    for _ in 0..10_000_000 {
        spin_loop();
    }

    // SIPI #1
    write_reg(APIC_ICR_HIGH, (apic_id as u32) << 24);
    write_reg(APIC_ICR_LOW, 0x0000_4600 | ((trampoline_phys >> 12) & 0xFF));
    wait_for_delivery();

    // ≈200µs 待機
    for _ in 0..20_000 {
        spin_loop();
    }

    // SIPI #2
    write_reg(APIC_ICR_HIGH, (apic_id as u32) << 24);
    write_reg(APIC_ICR_LOW, 0x0000_4600 | ((trampoline_phys >> 12) & 0xFF));
    wait_for_delivery();
}

/// Enable the Local APIC (set SVR.ENABLE bit) with a spurious vector.
pub fn enable() {
    // Vector 0xFF as spurious (not used), enable bit (bit8)
    let svr = (0xFFu32) | (1 << 8);
    write_reg(APIC_SVR, svr);
    serial_println!("[APIC] Local APIC enabled (SVR=0x{:x})", svr);
}

/// Program the Local APIC timer in periodic mode.
/// - `vector`: IDT vector to deliver timer IRQ (use 32 to share with PIT route)
/// - `divide`: Divide configuration value to write into APIC_TMR_DIV (0..=7 encodes 1,2,4,8,16,32,64,128)
/// - `initial_count`: Initial countdown value (raw). No calibration here; pick a rough value.
pub fn init_timer_periodic(vector: u8, divide: u32, initial_count: u32) {
    // Program divide config. Hardware encoding: 0=>2, 1=>4, 2=>8, 3=>16, 8=>1, 9=>32, A=>64, B=>128
    // We pass-through raw value to allow callers to choose exactly.
    write_reg(APIC_TMR_DIV, divide);

    // Set LVT Timer vector and periodic mode, unmask
    let lvt = (vector as u32) | LVT_TIMER_PERIODIC;
    write_reg(APIC_LVT_TIMER, lvt);

    // Load initial count (starts the timer)
    write_reg(APIC_TMR_INITCNT, initial_count);

    // Read back for debug
    let cur = read_reg(APIC_TMR_CURRCNT);
    serial_println!(
        "[APIC] Timer periodic set: vec={} div=0x{:x} init={} cur={}",
        vector,
        divide,
        initial_count,
        cur
    );
}

/// Program the Local APIC timer in one-shot mode (masked) for calibration.
pub fn init_timer_oneshot(vector: u8, divide: u32, initial_count: u32) {
    // Program divide config. Hardware encoding is the same as periodic.
    write_reg(APIC_TMR_DIV, divide);
    // Mask the timer interrupt during calibration to avoid stray IRQs.
    let lvt = (vector as u32) | LVT_TIMER_MASKED;
    write_reg(APIC_LVT_TIMER, lvt);
    // Load initial count (starts the timer)
    write_reg(APIC_TMR_INITCNT, initial_count);
    let cur = read_reg(APIC_TMR_CURRCNT);
    serial_println!(
        "[APIC] Timer oneshot set: vec={} div=0x{:x} init={} cur={}",
        vector,
        divide,
        initial_count,
        cur
    );
}

/// Read the current countdown value of the Local APIC timer.
pub fn timer_current() -> u32 {
    read_reg(APIC_TMR_CURRCNT)
}

/// Signal End of Interrupt to the Local APIC
#[inline]
pub fn eoi() {
    write_reg(APIC_EOI, 0);
}

/// Send an IPI to self using Destination Shorthand=Self (xAPIC mode)
pub fn self_ipi(vector: u8) {
    // Use ICR with delivery mode=Fixed, dest shorthand=Self (01b)
    // ICR[19:18] = 01 (self), [10:8] = 000 (fixed), [7:0] = vector
    let value: u32 = (vector as u32) | (1 << 18);
    wait_for_delivery();
    write_reg(APIC_ICR_HIGH, 0); // ignored when dest shorthand is used
    write_reg(APIC_ICR_LOW, value);
    wait_for_delivery();
}

/// Send one fixed-delivery IPI to an exact xAPIC ID.
pub fn fixed_ipi(apic_id: u8, vector: u8) {
    wait_for_delivery();
    write_reg(APIC_ICR_HIGH, (apic_id as u32) << 24);
    write_reg(APIC_ICR_LOW, vector as u32);
    wait_for_delivery();
}
