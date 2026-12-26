use crate::{RES_TABLE, drivers, memory};

use super::{gdt, idt, interrupts};

pub fn init_bsp() {
    crate::early_print!("[DEBUG] Before GDT initialization\n");
    gdt::init_bsp();
    crate::early_print!("[INIT] GDT initialized\n");

    crate::early_print!("[DEBUG] Before IDT initialization\n");
    idt::init_idt_once(); // 静的IDTを一度だけ初期化（CPL=0）
    crate::early_print!("[INIT] IDT initialized\n");

    // システムコール初期化は後回しに
    crate::early_print!("[DEBUG] Syscall initialization deferred until user mode test\n");

    crate::early_print!("[DEBUG] Before PIC initialization\n");
    unsafe {
        interrupts::PICS.lock().initialize();
        crate::early_print!("[INIT] PIC initialized\n");
        // Phase9: PIT(IRQ0) は停止し、LAPIC タイマへ移行
        use interrupts::PicsExt;
        interrupts::PICS.lock().mask_irq(0); // mask legacy PIT
        crate::early_print!("[DEBUG] IRQ0 (PIT) masked; switching to LAPIC timer\n");
    }

    // Register keyboard IRQ line as a resource
    if memory::register_irq_line_raw(&RES_TABLE, 1) {
        crate::early_print!("[DEBUG] IRQ1 registered in RES_TABLE\n");
    } else {
        crate::early_print!("[ERROR] Failed to register IRQ1\n");
    }
    // Register mouse (PS/2) IRQ12 as a resource and unmask (RAW mode)
    if memory::register_irq_line_raw(&RES_TABLE, 12) {
        crate::early_print!("[DEBUG] IRQ12 registered in RES_TABLE\n");
    } else {
        crate::early_print!("[ERROR] Failed to register IRQ12\n");
    }

    // Initialize basic PS/2 mouse (RAW mode unmask)
    drivers::mouse::init_mouse();
}
