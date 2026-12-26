use crate::arch::x86_64::interrupts::{InterruptIndex, PICS, PicsExt};
use crate::event::push_keyboard_event;
use crate::sync::Mutex;
use x86_64::instructions::{interrupts, port::Port};

const KEYBUF_SIZE: usize = 32;
const KBC_WAIT_SPINS: u32 = 200_000;

struct KeyBuffer {
    buf: [u8; KEYBUF_SIZE],
    read_idx: usize,
    write_idx: usize,
}

impl KeyBuffer {
    const fn new() -> Self {
        Self {
            buf: [0; KEYBUF_SIZE],
            read_idx: 0,
            write_idx: 0,
        }
    }
    fn is_full(&self) -> bool {
        (self.write_idx + 1) % KEYBUF_SIZE == self.read_idx
    }
    fn push(&mut self, val: u8) {
        self.buf[self.write_idx] = val;
        self.write_idx = (self.write_idx + 1) % KEYBUF_SIZE;
    }
    fn pop(&mut self) -> Option<u8> {
        if self.read_idx == self.write_idx {
            None
        } else {
            let val = self.buf[self.read_idx];
            self.read_idx = (self.read_idx + 1) % KEYBUF_SIZE;
            Some(val)
        }
    }
    fn drop_oldest(&mut self) {
        if self.read_idx != self.write_idx {
            self.read_idx = (self.read_idx + 1) % KEYBUF_SIZE;
        }
    }
}

static KEYBUF: Mutex<KeyBuffer> = Mutex::new(KeyBuffer::new());

pub fn push_scancode(scancode: u8) {
    interrupts::without_interrupts(|| {
        let mut buf = KEYBUF.lock();
        if buf.is_full() {
            buf.drop_oldest();
        }
        buf.push(scancode);
    });
    push_keyboard_event(scancode);
}

pub extern "x86-interrupt" fn keyboard_interrupt_handler(
    _stack_frame: x86_64::structures::idt::InterruptStackFrame,
) {
    // avoid serial logging in ISR to prevent lock inversion/deadlock（最小限の直送のみ）
    let mut status_port = Port::<u8>::new(0x64);
    let mut data_port = Port::<u8>::new(0x60);

    loop {
        let status: u8 = unsafe { status_port.read() };
        if (status & 0x01) == 0 {
            break; // 出力なし
        }
        if (status & 0x20) != 0 {
            // AUX=1 → これはマウスのデータ。ここでは消費しない（IRQ12側に任せる）。
            break;
        }
        let scancode: u8 = unsafe { data_port.read() };
        // (intr) suppress verbose logging
        push_scancode(scancode);
    }

    unsafe {
        PICS.lock()
            .notify_end_of_interrupt(InterruptIndex::Keyboard.as_u8())
    };
    // (intr) suppress verbose logging
}

pub fn get_scancode() -> u8 {
    interrupts::without_interrupts(|| {
        if let Some(sc) = KEYBUF.lock().pop() {
            return sc;
        }
        poll_scancode_from_kbc().unwrap_or(0)
    })
}

/// キーボード入力があるまで待ち、スキャンコードを返す
pub fn wait_scancode() -> u8 {
    loop {
        // キーボードバッファを割り込み不可で参照
        if let Some(sc) =
            x86_64::instructions::interrupts::without_interrupts(|| KEYBUF.lock().pop())
        {
            return sc;
        }

        // 割り込みを有効化してHLTで待機
        x86_64::instructions::interrupts::enable_and_hlt();
        // 起床後は割り込みを再び無効化
        x86_64::instructions::interrupts::disable();
    }
}

pub fn init_keyboard() -> Result<(), &'static str> {
    // Avoid deadlock with ISR using the same PICS lock by disabling interrupts
    // while taking and operating on the PICS mutex.
    x86_64::instructions::interrupts::without_interrupts(|| {
        let (m1, m2) = unsafe { PICS.lock().read_masks_io() };
        // Unmask IRQ1 (keyboard) and IRQ2 (cascade to slave PIC)
        let new_mask1 = m1 & !(1 << 1) & !(1 << 2);
        unsafe {
            PICS.lock().write_masks_io(new_mask1, m2);
        }
    });
    // Ensure PS/2 controller is ready and scanning is enabled (best-effort).
    reenable_irq1();
    Ok(())
}

/// 8259A: IRR/ISR/IMR を読み出してダンプ（デバッグ用）
fn dump_8259(tag: &str) {
    unsafe {
        // IMR はデータポート
        let mut imr1 = Port::<u8>::new(0x21);
        let mut imr2 = Port::<u8>::new(0xA1);
        let m1: u8 = imr1.read();
        let m2: u8 = imr2.read();

        // OCW3: IRR=0x0A, ISR=0x0B
        let mut cmd1 = Port::<u8>::new(0x20);
        let mut cmd2 = Port::<u8>::new(0xA0);
        cmd1.write(0x0A);
        let irr1: u8 = cmd1.read();
        cmd2.write(0x0A);
        let irr2: u8 = cmd2.read();
        cmd1.write(0x0B);
        let isr1: u8 = cmd1.read();
        cmd2.write(0x0B);
        let isr2: u8 = cmd2.read();

        crate::serial_println!(
            "[PIC] {} IMR=({:#04x},{:#04x}) IRR=({:#04x},{:#04x}) ISR=({:#04x},{:#04x})",
            tag,
            m1,
            m2,
            irr1,
            irr2,
            isr1,
            isr2
        );
    }
}

/// 8042ステータス読み（OBF=bit0, IBF=bit1）
#[inline]
unsafe fn kbc_status() -> u8 {
    unsafe { Port::<u8>::new(0x64).read() }
}

fn poll_scancode_from_kbc() -> Option<u8> {
    unsafe {
        let status = kbc_status();
        if (status & 0x01) == 0 {
            return None;
        }
        if (status & 0x20) != 0 {
            // AUX=1 (mouse). Leave it for IRQ12.
            return None;
        }
        let mut data = Port::<u8>::new(0x60);
        Some(data.read())
    }
}

/// 8042の入力待ち（IBF=0になるまで）
unsafe fn wait_kbc_input_empty() {
    unsafe {
        let mut status = kbc_status();
        let mut spins: u32 = 0;
        while (status & 0x02) != 0 {
            core::hint::spin_loop();
            spins = spins.saturating_add(1);
            if spins >= KBC_WAIT_SPINS {
                crate::serial_println!("[KEYBOARD] kbc wait input timeout status=0x{:02x}", status);
                break;
            }
            status = kbc_status();
        }
    }
}

/// 8042の出力ドレイン（OBF=1→read(0x60)を繰り返す）
unsafe fn drain_kbc_output() -> u32 {
    unsafe {
        let mut status = kbc_status();
        let mut drained = 0;
        let mut data = Port::<u8>::new(0x60);
        for _ in 0..64 {
            if (status & 0x01) == 0 {
                break;
            }
            let _ = data.read();
            drained += 1;
            status = kbc_status();
        }
        drained
    }
}

/// 8042 Command Byte 読み出し/書き戻し
unsafe fn read_kbc_cmd_byte() -> u8 {
    unsafe {
        let mut cmd = Port::<u8>::new(0x64);
        let mut data = Port::<u8>::new(0x60);
        wait_kbc_input_empty();
        cmd.write(0x20); // Read Command Byte
        // OBF待ち
        let mut spins = 0u32;
        while (kbc_status() & 0x01) == 0 {
            core::hint::spin_loop();
            spins = spins.saturating_add(1);
            if spins >= KBC_WAIT_SPINS {
                crate::serial_println!(
                    "[KEYBOARD] kbc wait output timeout tag=read_cmd_byte status=0x{:02x}",
                    kbc_status()
                );
                return 0;
            }
        }
        data.read()
    }
}
unsafe fn write_kbc_cmd_byte(new_cb: u8) {
    unsafe {
        let mut cmd = Port::<u8>::new(0x64);
        let mut data = Port::<u8>::new(0x60);
        wait_kbc_input_empty();
        cmd.write(0x60); // Write Command Byte
        wait_kbc_input_empty();
        data.write(new_cb);
    }
}

/// 再度IRQ1を有効化（冪等・PICS専用・原子的）
pub fn reenable_irq1() {
    crate::serial_println!("[KEYBOARD] reenable_irq1 ++");

    x86_64::instructions::interrupts::without_interrupts(|| {
        // (1) 現在のマスクを直接I/Oで取得
        let (m1, m2) = unsafe { PICS.lock().read_masks_io() };

        crate::serial_println!("[KEYBOARD] IO IMR(before) = ({:#04x},{:#04x})", m1, m2);
        dump_8259("before");

        // (2) まず IRQ1 をマスク（安全側）- 直接I/O
        let m1_masked = m1 | (1 << 1);
        unsafe {
            PICS.lock().write_masks_io(m1_masked, m2);
        }
        crate::serial_println!("[KEYBOARD] mask IRQ1: {:#04x}->{:#04x}", m1, m1_masked);

        // (3) 直前のキーボード割り込みが In-Service に残っている可能性があるので、EOI を先に打つ
        unsafe {
            PICS.lock()
                .notify_end_of_interrupt(InterruptIndex::Keyboard.as_u8());
        }
        crate::serial_println!("[KEYBOARD] sent EOI for IRQ1");

        // (4) 8042 を秩序立てて再武装
        unsafe {
            // 4-1) 走行中のスキャンを停止（F5）
            wait_kbc_input_empty();
            Port::<u8>::new(0x60).write(0xF5);
            // ACK待ち（任意）
            if (kbc_status() & 0x01) != 0 {
                let ack = Port::<u8>::new(0x60).read();
                crate::serial_println!("[KEYBOARD] F5 ack={:#04x}", ack);
            }

            // 4-2) 出力バッファを十分にドレイン
            let drained = drain_kbc_output();
            crate::serial_println!("[KEYBOARD] drained {} bytes", drained);

            // 4-3) Command Byte を正す
            // bit0=1: KBD IRQ enable（IRQ1許可）
            // bit4=0: KBDポート有効（bit4=1はキーボードdisable）
            let cb = read_kbc_cmd_byte();
            let desired = (cb | (1 << 0)) & !(1 << 4);
            if cb != desired {
                write_kbc_cmd_byte(desired);
                crate::serial_println!("[KEYBOARD] CB {:#04x}->{:#04x}", cb, desired);
            } else {
                crate::serial_println!("[KEYBOARD] CB keep {:#04x}", cb);
            }

            // 4-4) 8042 キーボードインタフェース有効化（AE）
            wait_kbc_input_empty();
            Port::<u8>::new(0x64).write(0xAE);

            // 4-5) 既定設定（F6→ACKは任意）
            wait_kbc_input_empty();
            Port::<u8>::new(0x60).write(0xF6);
            if (kbc_status() & 0x01) != 0 {
                let ack = Port::<u8>::new(0x60).read();
                crate::serial_println!("[KEYBOARD] F6 ack={:#04x}", ack);
            }

            // 4-6) スキャン開始（F4→ACK必須）
            wait_kbc_input_empty();
            Port::<u8>::new(0x60).write(0xF4);
            let mut spins = 0u32;
            while (kbc_status() & 0x01) == 0 {
                core::hint::spin_loop();
                spins = spins.saturating_add(1);
                if spins >= KBC_WAIT_SPINS {
                    crate::serial_println!(
                        "[KEYBOARD] F4 ack timeout status=0x{:02x}",
                        kbc_status()
                    );
                    break;
                }
            }
            if (kbc_status() & 0x01) != 0 {
                let ack = Port::<u8>::new(0x60).read();
                crate::serial_println!("[KEYBOARD] F4 ack={:#04x}", ack);
            }
        }

        // (5) IRQ1 とカスケードIRQ2 をアンマスク - 直接I/O
        let m1_unmasked = m1 & !(1 << 1) & !(1 << 2);
        unsafe {
            PICS.lock().write_masks_io(m1_unmasked, m2);
        }
        crate::serial_println!(
            "[KEYBOARD] unmask IRQ1: {:#04x}->{:#04x}",
            m1_masked,
            m1_unmasked
        );

        // (6) 直後の観測（IMR/IRR/ISR）- 直接I/O
        let (mm1, mm2) = unsafe { PICS.lock().read_masks_io() };
        crate::serial_println!("[KEYBOARD] IO IMR(after) = ({:#04x},{:#04x})", mm1, mm2);
        dump_8259("after");
    });

    // 最終的にCR8(APIC TPR)を 0 にして全外部割り込みを受理可能に
    // ※ フラグを汚さない形にする（UB回避）
    unsafe {
        core::arch::asm!(
            "mov cr8, rax",
            in("rax") 0u64,
            options(nostack, nomem)
        );
    }

    crate::serial_println!("[KEYBOARD] reenable_irq1 -- (CR8=0 set)");

    // IDT診断: IRQ0/IRQ1のゲート情報をダンプ
    crate::arch::x86_64::idt::dump_idt_gate(0x20); // Timer
    crate::arch::x86_64::idt::dump_idt_gate(0x21); // Keyboard
}
