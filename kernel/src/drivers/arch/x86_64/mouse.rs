use crate::arch::x86_64::interrupts::{InterruptIndex, Masked, PICS, PicMaskState};
use crate::event::push_irq_event;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use x86_64::instructions::port::Port;

// 簡易PS/2マウスRAWパケット組立て（3バイト想定: b0,b1,b2）
struct MouseBuf {
    buf: [u8; 4],
    idx: u8,
}

static mut MOUSEBUF: MouseBuf = MouseBuf {
    buf: [0; 4],
    idx: 0,
};
static MOUSE_IRQ_COUNT: AtomicU32 = AtomicU32::new(0);
static MOUSE_IRQ_LOG_CNT: AtomicU32 = AtomicU32::new(0);
static WHEEL_MODE: AtomicBool = AtomicBool::new(false);

#[inline]
unsafe fn kbc_status() -> u8 {
    unsafe { Port::<u8>::new(0x64).read() }
}

/// IRQ12 ハンドラ（RAW 3/4バイトを data64 へ詰めて EVENT_TYPE_IRQ でpush）
pub extern "x86-interrupt" fn mouse_interrupt_handler(
    _stack_frame: x86_64::structures::idt::InterruptStackFrame,
) {
    // できる限り最小の処理のみ行い、ログは抑制
    let cnt = MOUSE_IRQ_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    let log_sample = MOUSE_IRQ_LOG_CNT.load(Ordering::Relaxed);
    if log_sample < 8 {
        MOUSE_IRQ_LOG_CNT.fetch_add(1, Ordering::Relaxed);
        crate::serial_println!("[MOUSE][IRQ12] count={} status=0x{:02x}", cnt, unsafe {
            kbc_status()
        });
    }

    let mut data_port = Port::<u8>::new(0x60);
    let mut status = unsafe { kbc_status() };

    // 8042 出力がある限り読む（AUX=bit5=1 ならマウスデータ）
    while (status & 0x01) != 0 {
        // AUX=1 のときだけ（マウスデータ）消費する
        if (status & 0x20) == 0 {
            break;
        }
        let byte: u8 = unsafe { data_port.read() };
        // 簡易同期（b0のbit3=1 を要求）
        unsafe {
            if MOUSEBUF.idx == 0 {
                if (byte & 0x08) == 0 {
                    // 同期待ち
                    status = kbc_status();
                    continue;
                }
                MOUSEBUF.buf[0] = byte;
                MOUSEBUF.idx = 1;
            } else {
                let i = MOUSEBUF.idx as usize;
                MOUSEBUF.buf[i] = byte;
                MOUSEBUF.idx += 1;
                let need = if WHEEL_MODE.load(Ordering::Relaxed) {
                    4
                } else {
                    3
                };
                if MOUSEBUF.idx >= need {
                    let b0 = MOUSEBUF.buf[0] as u64;
                    let b1 = MOUSEBUF.buf[1] as u64;
                    let b2 = MOUSEBUF.buf[2] as u64;
                    let mut data64 = b0 | (b1 << 8) | (b2 << 16);
                    if need == 4 {
                        let b3 = MOUSEBUF.buf[3] as u64;
                        data64 |= b3 << 32;
                    }
                    data64 |= (need as u64) << 24;
                    // IRQ12 = マウス
                    push_irq_event(crate::event::IRQ_MOUSE, data64);
                    MOUSEBUF.idx = 0;
                }
            }
        }
        status = unsafe { kbc_status() };
    }

    unsafe {
        PICS.lock()
            .notify_end_of_interrupt(InterruptIndex::Mouse.as_u8());
    }
}

/// 内部ユーティリティ：KBC 入出力待ち
#[inline]
unsafe fn kbc_wait_input_empty() {
    unsafe {
        while (kbc_status() & 0x02) != 0 {
            core::hint::spin_loop();
        }
    }
}

#[inline]
unsafe fn kbc_wait_output_full() {
    unsafe {
        while (kbc_status() & 0x01) == 0 {
            core::hint::spin_loop();
        }
    }
}

/// マウスへ 1 バイト送信（0xD4 経由）。ACK を返す。
unsafe fn mouse_send_byte(val: u8) -> u8 {
    unsafe {
        let mut cmd = Port::<u8>::new(0x64);
        let mut data = Port::<u8>::new(0x60);
        kbc_wait_input_empty();
        cmd.write(0xD4);
        kbc_wait_input_empty();
        data.write(val);
        // ACK 読み取り（FA=ACK, FE=RESEND だがここではそのまま返す）
        for _ in 0..10000 {
            if (kbc_status() & 0x21) == 0x21 {
                // 出力あり & AUX=1
                return data.read();
            }
            core::hint::spin_loop();
        }
        0
    }
}

/// マウスコマンド + 引数（例: F3, sample_rate）を送る。各バイトのACKを読む。
unsafe fn mouse_send_cmd_arg(cmdb: u8, arg: u8) {
    unsafe {
        let _ = mouse_send_byte(cmdb);
        let _ = mouse_send_byte(arg);
    }
}

/// マウスIDを取得（F2）。ACK 後に ID を返す（失敗時は 0）。
unsafe fn mouse_get_id() -> u8 {
    unsafe {
        let mut data = Port::<u8>::new(0x60);
        let _ack = mouse_send_byte(0xF2);
        // 期待: すぐに ID バイトが来る（AUX データ）
        for _ in 0..10000 {
            if (kbc_status() & 0x21) == 0x21 {
                return data.read();
            }
            core::hint::spin_loop();
        }
        0
    }
}

/// 初期化: AUX 有効化、IntelliMouse ホイール有効化（可能なら）、IRQ12 アンマスク
pub fn init_mouse() {
    unsafe {
        // 1) Enable AUX port (0xA8) and set Command Byte: enable mouse IRQ (bit1), clear disable bit (bit5)
        let mut cmd = Port::<u8>::new(0x64);
        let mut data = Port::<u8>::new(0x60);

        // drain pending output
        for _ in 0..64 {
            if (kbc_status() & 0x01) == 0 {
                break;
            }
            let _ = data.read();
        }

        // Enable AUX device
        kbc_wait_input_empty();
        cmd.write(0xA8);

        // Read Command Byte
        kbc_wait_input_empty();
        cmd.write(0x20);
        kbc_wait_output_full();
        let mut cb: u8 = data.read();
        // enable mouse IRQ (bit1), ensure mouse not disabled (bit5=0)
        cb |= 1 << 1; // enable mouse IRQ12
        cb &= !(1 << 5); // ensure mouse not disabled
        // Write Command Byte
        kbc_wait_input_empty();
        cmd.write(0x60);
        kbc_wait_input_empty();
        data.write(cb);

        // 2) マウス初期化（F6）
        let _ = mouse_send_byte(0xF6);

        // 3) IntelliMouse ホイール有効化シーケンス: F3 200 → F3 100 → F3 80 を最大2回リトライ
        let mut wheel_ok = false;
        for _attempt in 0..2 {
            mouse_send_cmd_arg(0xF3, 200);
            mouse_send_cmd_arg(0xF3, 100);
            mouse_send_cmd_arg(0xF3, 80);
            let id = mouse_get_id();
            if id == 0x03 || id == 0x04 {
                wheel_ok = true;
                break;
            }
        }
        WHEEL_MODE.store(wheel_ok, Ordering::SeqCst);

        // 4) データレポート有効化（F4）
        let _ = mouse_send_byte(0xF4);

        // 5) Unmask PIC IRQ12 and ensure cascade (IRQ2) is unmasked (typed state)
        let mut pics = PICS.lock();
        let mask = PicMaskState::<Masked>::snapshot(&mut pics)
            .unmask(12)
            .unmask(2);
        mask.apply(&mut pics);
    }
    let wheel = if WHEEL_MODE.load(Ordering::Relaxed) {
        "4B"
    } else {
        "3B"
    };
    crate::serial_println!(
        "[MOUSE] AUX on, IRQ12 unmasked, reporting on, mode={} (wheel:{} )",
        wheel,
        if WHEEL_MODE.load(Ordering::Relaxed) {
            "on"
        } else {
            "off"
        }
    );
}
