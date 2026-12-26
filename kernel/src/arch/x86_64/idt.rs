use crate::serial_println;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Once;
use x86_64::structures::idt::InterruptDescriptorTable;

use super::gdt;
use super::interrupts::{
    IRQ11_VECTOR, InterruptIndex, PIC_1_OFFSET, breakpoint_handler, doorbell_interrupt_handler,
    double_fault_handler, general_protection_fault_handler, irq2_handler, irq3_handler,
    irq5_handler, irq6_handler, irq7_handler, irq8_handler, irq9_handler, irq10_handler,
    irq11_handler, irq13_handler, irq14_handler, irq15_handler, page_fault_handler,
    serial_interrupt_handler, timer_interrupt_handler,
};

// IDTを静的メモリに固定（CPL=0でのみ初期化）
static IDT_STORAGE: Once<InterruptDescriptorTable> = Once::new();
static IDT_INITIALIZED: AtomicBool = AtomicBool::new(false);
static IDT_RELOAD_LOGGED: AtomicBool = AtomicBool::new(false);
// IDT 初期化フラグがメモリ破壊で落ちていないかのガード
static IDT_GUARD: AtomicU64 = AtomicU64::new(0);

/// IDTゲート診断用構造体
#[repr(C, packed)]
struct Gate64 {
    off_lo: u16,
    sel: u16,
    ist: u8, // 3bit
    typ: u8, // type(4) | S(1=0) | DPL(2) | P(1)
    off_mid: u16,
    off_hi: u32,
    zero: u32,
}

/// IDTゲートの詳細をダンプ（診断用）
pub fn dump_idt_gate(vec: u8) {
    use x86_64::instructions::tables::sidt;
    let idtr = sidt();
    let base = idtr.base.as_u64() as *const Gate64;
    let d = unsafe { core::ptr::read_volatile(base.add(vec as usize)) };

    // packed構造体からのunaligned読み取り
    let sel = d.sel;
    let typ = d.typ;
    let off_lo = d.off_lo;
    let off_mid = d.off_mid;
    let off_hi = d.off_hi;

    let off = (off_lo as u64) | ((off_mid as u64) << 16) | ((off_hi as u64) << 32);
    let dpl = (typ >> 5) & 0b11;
    let p = (typ >> 7) & 1;

    serial_println!(
        "[IDT] vec={:#04x} sel=0x{:04x} dpl={} P={} off=0x{:016x}",
        vec,
        sel,
        dpl,
        p,
        off
    );
}

/// IDTを一度だけ初期化（必ずCPL=0で呼ぶこと）
pub fn init_idt_once() {
    // 既に初期化済みならスキップ
    if IDT_INITIALIZED.load(Ordering::Acquire) {
        serial_println!("[IDT] Already initialized, skipping");
        return;
    }

    serial_println!("[IDT] Initializing IDT in static memory (CPL=0)");
    let idt_ref = IDT_STORAGE.call_once(|| {
        let mut idt = InterruptDescriptorTable::new();

        // ハンドラ設定（必ずCPL=0で実行）
        idt.breakpoint.set_handler_fn(breakpoint_handler);

        // Double Fault用の専用スタックを設定
        unsafe {
            use x86_64::VirtAddr;
            idt.double_fault
                .set_handler_addr(VirtAddr::new(double_fault_handler as *const () as u64))
                .set_stack_index(gdt::DOUBLE_FAULT_IST_INDEX);
        }

        unsafe {
            idt.page_fault
                .set_handler_fn(page_fault_handler)
                .set_stack_index(gdt::DOUBLE_FAULT_IST_INDEX);
            idt.general_protection_fault
                .set_handler_fn(general_protection_fault_handler)
                .set_stack_index(gdt::DOUBLE_FAULT_IST_INDEX);
        }

        // 割り込みハンドラの設定（CPL=0でカーネルCSが設定される）
        idt[InterruptIndex::Timer.as_usize()].set_handler_fn(timer_interrupt_handler);
        idt[InterruptIndex::Keyboard.as_usize()]
            .set_handler_fn(crate::drivers::keyboard::keyboard_interrupt_handler);
        idt[InterruptIndex::Serial.as_usize()].set_handler_fn(serial_interrupt_handler);
        idt[InterruptIndex::Mouse.as_usize()]
            .set_handler_fn(crate::drivers::mouse::mouse_interrupt_handler);
        idt[usize::from(PIC_1_OFFSET + 2)].set_handler_fn(irq2_handler); // PIC cascade
        idt[usize::from(PIC_1_OFFSET + 3)].set_handler_fn(irq3_handler);
        idt[usize::from(PIC_1_OFFSET + 5)].set_handler_fn(irq5_handler);
        idt[usize::from(PIC_1_OFFSET + 6)].set_handler_fn(irq6_handler);
        idt[usize::from(PIC_1_OFFSET + 7)].set_handler_fn(irq7_handler);
        idt[usize::from(PIC_1_OFFSET + 8)].set_handler_fn(irq8_handler);
        idt[usize::from(PIC_1_OFFSET + 9)].set_handler_fn(irq9_handler);
        idt[usize::from(PIC_1_OFFSET + 10)].set_handler_fn(irq10_handler);
        idt[usize::from(IRQ11_VECTOR)].set_handler_fn(irq11_handler);
        idt[usize::from(PIC_1_OFFSET + 13)].set_handler_fn(irq13_handler);
        idt[usize::from(PIC_1_OFFSET + 14)].set_handler_fn(irq14_handler);
        idt[usize::from(PIC_1_OFFSET + 15)].set_handler_fn(irq15_handler);
        // Doorbell self-IPI vector
        idt[InterruptIndex::Doorbell.as_usize()].set_handler_fn(doorbell_interrupt_handler);

        idt
    });

    // IDTをCPUにロード
    idt_ref.load();
    serial_println!(
        "[IDT] Dumping IRQ11 vector (0x{:02x}) gate after load",
        IRQ11_VECTOR
    );
    dump_idt_gate(IRQ11_VECTOR);

    IDT_INITIALIZED.store(true, Ordering::Release);
    IDT_GUARD.store(0xBADD_F00D_D15A_B1E0u64, Ordering::Release);
    serial_println!("[IDT] IDT initialized and loaded successfully");
}

/// IDTを再ロード（既に初期化済みのIDTを再度CPUに読み込む）
pub fn init_idt() {
    if !IDT_INITIALIZED.load(Ordering::Acquire)
        || IDT_GUARD.load(Ordering::Acquire) != 0xBADD_F00D_D15A_B1E0u64
    {
        serial_println!("[IDT] WARN: guard/flag cleared; reinitializing IDT");
        init_idt_once();
        if !IDT_INITIALIZED.load(Ordering::Acquire) {
            serial_println!("[IDT] ERROR: init_idt called before init_idt_once!");
            panic!("IDT not initialized");
        }
    }

    let idt = IDT_STORAGE.get().expect("IDT not initialized");
    idt.load();
    if !IDT_RELOAD_LOGGED.swap(true, Ordering::Relaxed) {
        serial_println!("[IDT] IDT reloaded successfully");
    }
}
