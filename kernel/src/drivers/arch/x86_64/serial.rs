use crate::event::push_keyboard_event;
use crate::sync::Mutex;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use lazy_static::lazy_static;
pub use uart_16550::SerialPort;

lazy_static! {
    pub static ref SERIAL1: Mutex<SerialPort> = {
        let mut serial_port = unsafe { SerialPort::new(0x3F8) };
        serial_port.init();
        Mutex::new(serial_port)
    };
}

static SERIAL_PORT: Mutex<Option<SerialPort>> = Mutex::new(None);

pub static SERIAL_RX_IRQS: AtomicU64 = AtomicU64::new(0);
pub static SERIAL_RX_BYTES: AtomicU64 = AtomicU64::new(0);
static SERIAL_RX_LOGGED: AtomicU64 = AtomicU64::new(0);

pub fn _print(args: fmt::Arguments) {
    // dmesg テキストリングにもミラー（ANSI等はそのまま残す）
    {
        struct RingW;
        impl fmt::Write for RingW {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                crate::drivers::log::text_ring::append_bytes(s.as_bytes());
                Ok(())
            }
        }
        let _ = fmt::write(&mut RingW, args);
    }
    // try_lockでシリアルロック長期保持を避け、デッドロックの芽を減らす
    if let Some(mut serial) = SERIAL1.try_lock() {
        let _ = serial.write_fmt(args);
    }
}

// 改行付きの出力用の新しい関数
pub fn _println(args: fmt::Arguments) {
    // dmesg テキストリングにもミラー（改行付加）
    {
        struct RingW;
        impl fmt::Write for RingW {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                crate::drivers::log::text_ring::append_bytes(s.as_bytes());
                Ok(())
            }
        }
        let _ = fmt::write(&mut RingW, args);
        crate::drivers::log::text_ring::append_bytes(b"\n");
    }
    if let Some(mut serial) = SERIAL1.try_lock() {
        let _ = serial.write_fmt(args);
        let _ = serial.write_str("\n");
    }
}

/// シリアルポートへの出力用マクロ
///
/// 注意: マクロ本体で末尾セミコロンを含めないことで、
/// 式位置（`let _ = serial_print!(...)` など）でも警告なく利用できる。
#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {{
        $crate::drivers::serial::_print(format_args!($($arg)*))
    }};
}

/// シリアルポートへの出力用マクロ（改行付き）
#[macro_export]
macro_rules! serial_println {
    () => ($crate::serial_print!("\n"));
    ($fmt:expr) => ($crate::serial_print!(concat!($fmt, "\n")));
    ($fmt:expr, $($arg:tt)*) => ($crate::serial_print!(
        concat!($fmt, "\n"), $($arg)*));
}

pub fn init_serial() {
    // シリアルポートの初期化を強制的に実行
    let mut serial = SERIAL1.lock();
    serial.init();
    drop(serial); // ロックを解放

    // 初期化テスト用の出力
    _print(format_args!(
        "\x1b[32m[INIT] Serial port initialized at 0x3F8\x1b[0m\n"
    ));
    _print(format_args!(
        "\x1b[36m[TEST] Serial output test message\x1b[0m\n"
    ));
}

/// UART 16550 受信割り込みを有効化
pub unsafe fn enable_rx_interrupt() {
    unsafe {
        let mut port = SerialPort::new(0x3F8);
        port.init();

        // 受信データ有り割り込みを許可 (IER の bit0)
        // IER (Interrupt Enable Register) のアドレスは 0x3F8 + 1 = 0x3F9
        use x86_64::instructions::port::Port;
        let mut ier_port = Port::<u8>::new(0x3F9);
        ier_port.write(0x01); // bit0: Received Data Available Interrupt Enable

        *SERIAL_PORT.lock() = Some(port);

        crate::serial_println!("[DEBUG] UART RX interrupt enabled");
    }
}

/// シリアル割り込み (IRQ4) をPICで有効化
pub fn init_serial_interrupt() -> Result<(), &'static str> {
    use crate::arch::x86_64::interrupts::{PICS, PicsExt};

    crate::debug!("Initializing serial interrupt driver...");
    crate::debug!("  - Interrupt vector: IRQ4 (36)");
    crate::debug!("  - I/O ports: 0x3F8 (data), 0x3F9 (IER)");

    // 現在のPICマスクを直接I/Oで取得
    let (m1, m2) = unsafe { PICS.lock().read_masks_io() };
    crate::debug!("Current PIC masks: {:#x}, {:#x}", m1, m2);

    // IRQ4（シリアル）を有効化
    let new_mask1 = m1 & !(1 << 4); // IRQ4のビットをクリア
    unsafe {
        PICS.lock().write_masks_io(new_mask1, m2);
    }
    crate::debug!("Updated PIC1 mask: {:#x}", new_mask1);

    Ok(())
}

pub fn emit_serial_rx_trace(byte: u8) {
    SERIAL_RX_BYTES.fetch_add(1, Ordering::Relaxed);
    // 64 byte まで視認用ログを出す。try_lock 失敗時は黙る。
    let logged = SERIAL_RX_LOGGED.load(Ordering::Relaxed);
    if logged >= 64 {
        return;
    }
    if let Some(mut serial) = SERIAL1.try_lock() {
        if SERIAL_RX_LOGGED
            .compare_exchange(logged, logged + 1, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            let _ = serial.write_str("[PF][uart] rx byte=0x");
            let _ = write!(serial, "{:02x}", byte);
            let _ = serial.write_str("\n");
        }
    }
}

fn ascii_to_scancode(byte: u8) -> Option<u8> {
    match byte {
        b'a' => Some(0x1E),
        b'b' => Some(0x30),
        b'c' => Some(0x2E),
        b'd' => Some(0x20),
        b'e' => Some(0x12),
        b'f' => Some(0x21),
        b'g' => Some(0x22),
        b'h' => Some(0x23),
        b'i' => Some(0x17),
        b'j' => Some(0x24),
        b'k' => Some(0x25),
        b'l' => Some(0x26),
        b'm' => Some(0x32),
        b'n' => Some(0x31),
        b'o' => Some(0x18),
        b'p' => Some(0x19),
        b'q' => Some(0x10),
        b'r' => Some(0x13),
        b's' => Some(0x1F),
        b't' => Some(0x14),
        b'u' => Some(0x16),
        b'v' => Some(0x2F),
        b'w' => Some(0x11),
        b'x' => Some(0x2D),
        b'y' => Some(0x15),
        b'z' => Some(0x2C),
        b'0' => Some(0x0B),
        b'1' => Some(0x02),
        b'2' => Some(0x03),
        b'3' => Some(0x04),
        b'4' => Some(0x05),
        b'5' => Some(0x06),
        b'6' => Some(0x07),
        b'7' => Some(0x08),
        b'8' => Some(0x09),
        b'9' => Some(0x0A),
        b' ' => Some(0x39),
        b'\t' => Some(0x0F),
        b'\r' | b'\n' => Some(0x1C),
        _ => None,
    }
}

fn push_make_break(scancode: u8) {
    push_keyboard_event(scancode);
    push_keyboard_event(scancode | 0x80);
}

pub fn process_serial_byte(byte: u8) {
    emit_serial_rx_trace(byte);
    let normalized = if byte.is_ascii_uppercase() {
        byte.to_ascii_lowercase()
    } else {
        byte
    };
    if let Some(scancode) = ascii_to_scancode(normalized) {
        push_make_break(scancode);
    }
}

pub fn poll_serial_port() {
    use x86_64::instructions::port::Port;

    let mut lsr_port = Port::<u8>::new(0x3FD);
    let mut data_port = Port::<u8>::new(0x3F8);
    static POLL_LOGGED: AtomicBool = AtomicBool::new(false);

    if !POLL_LOGGED.load(Ordering::Relaxed) {
        if let Some(mut serial) = SERIAL1.try_lock() {
            let _ = serial.write_str("[PF][uart] poll active\n");
            POLL_LOGGED.store(true, Ordering::Relaxed);
        }
    }

    for _ in 0..64 {
        let status = unsafe { lsr_port.read() };
        if status & 0x01 == 0 {
            break;
        }
        let byte = unsafe { data_port.read() };
        process_serial_byte(byte);
    }
}
