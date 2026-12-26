use core::arch::asm;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::aarch64::mem::remap_mmio_addr;
use uart_tx::Device;

#[path = "../../drivers/log/text_ring.rs"]
mod text_ring;

#[path = "uart_tx.rs"]
mod uart_tx;

// === UART (PL011 on QEMU virt) ===
const UART_BASE: usize = 0x0900_0000;
const UART_DR: usize = 0x00;
const UART_FR: usize = 0x18;
const UART_IBRD: usize = 0x24;
const UART_FBRD: usize = 0x28;
const UART_LCRH: usize = 0x2C;
const UART_CR: usize = 0x30;
const UART_IMSC: usize = 0x38;
const UART_TX_WAIT_MAX: usize = 100_000;

static LOG_RING_READY: AtomicBool = AtomicBool::new(false);

#[inline]
fn queue_ready() -> bool {
    // A secondary can stop before its own MMU is ready even after the boot
    // core enabled logging. Exclusive atomics require ordinary memory here.
    LOG_RING_READY.load(Ordering::Acquire) && crate::stop::normal_memory_ready()
}

#[inline(always)]
unsafe fn mmio_write(offset: usize, value: u32) {
    unsafe {
        // NOTE: QEMU aarch64 + HVF は MMIO の data abort で isv=0 を返すケースがあり、
        // hvf 側で assert して落ちることがある（PL011 への初期化アクセスで再現）。
        // Rust の `ptr::write_volatile` だとコンパイラが write-back 形式の STR を生成し得るため、
        // ここでは明示的に "STR Wt, [Xn]" へ固定する。
        let addr = remap_mmio_addr(UART_BASE + offset);
        asm!(
            "str {value:w}, [{addr}]",
            addr = in(reg) addr,
            value = in(reg) value,
            options(nostack, preserves_flags)
        );
    }
}

#[inline(always)]
unsafe fn mmio_read(offset: usize) -> u32 {
    unsafe {
        let addr = remap_mmio_addr(UART_BASE + offset);
        let mut out: u32;
        asm!(
            "ldr {out:w}, [{addr}]",
            addr = in(reg) addr,
            out = out(reg) out,
            options(nostack, preserves_flags)
        );
        out
    }
}

pub struct UartWriter;

impl Write for UartWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        uart_puts(s);
        Ok(())
    }
}

/// # Safety
///
/// Caller must ensure PL011 UART MMIO is mapped and exclusive during init.
pub unsafe fn init_uart() {
    unsafe {
        // Disable UART before configuration
        mmio_write(UART_CR, 0);
        mmio_write(UART_IMSC, 0);

        // 24MHz ref clock on QEMU virt → 115200 baud
        // IBRD = int(24_000_000 / (16 * 115200)) = 13
        // FBRD = round(((24_000_000 % (16*115200)) * 64) / (16*115200)) = 1
        mmio_write(UART_IBRD, 13);
        mmio_write(UART_FBRD, 1);
        // 8N1 + FIFO enable
        mmio_write(UART_LCRH, 0x70);
        // Enable TX/RX + UART
        mmio_write(UART_CR, 0x301);
    }
}

/// Submit one untranslated byte to the serial FIFO.
#[inline]
pub fn uart_putc(c: u8) {
    put_raw_bytes(core::iter::once(c));
}

/// Bytes written after one observation of an empty transmit FIFO. The PL011
/// FIFO holds at least 16 bytes while enabled (`init_uart` sets FEN). The
/// queue owner alone spends the credits, or the single boot core before it.
const UART_TX_BURST: usize = 8;
const UART_FR_TXFF: u32 = 1 << 5;
const UART_FR_TXFE: u32 = 1 << 7;

/// Device writes with one flag-register read per burst instead of one per
/// byte. Every flag read and data write is a trap to the device model under a
/// hypervisor.
struct DeviceWriter {
    credit: usize,
    wrote: bool,
}

impl DeviceWriter {
    const fn new() -> Self {
        Self {
            credit: 0,
            wrote: false,
        }
    }
}

impl Device for DeviceWriter {
    #[inline]
    fn put(&mut self, c: u8) -> bool {
        unsafe {
            if self.credit == 0 {
                let mut spins = 0;
                let mut flags = mmio_read(UART_FR);
                while flags & UART_FR_TXFF != 0 {
                    spins += 1;
                    if spins >= UART_TX_WAIT_MAX {
                        return false;
                    }
                    flags = mmio_read(UART_FR);
                }
                self.credit = if flags & UART_FR_TXFE != 0 {
                    UART_TX_BURST
                } else {
                    1
                };
            }
            self.credit -= 1;
            mmio_write(UART_DR, c as u32);
            self.wrote = true;
        }
        true
    }
}

impl Drop for DeviceWriter {
    fn drop(&mut self) {
        if self.wrote {
            // Finish device writes before releasing the FIFO to another PE.
            unsafe { asm!("dsb oshst", options(nostack, preserves_flags)) };
        }
    }
}

// === Deferred transmit ===
//
// A serial byte costs a trap to the device model, and a line costs more than
// the kernel work it reports. Once a core has waited for work for the first
// time, output is queued in order and written by a core that has nothing else
// to run. A full queue writes its oldest bytes first. A permanently full
// hardware FIFO or a terminally interrupted owner can prevent delivery.
const TX_QUEUE_BYTES: usize = 256 * 1024;
/// Bytes one idle pass writes before the waiting core looks for work again.
const TX_IDLE_DRAIN_BYTES: usize = 32;
/// Timer ticks after which a queue that no idle core has drained is written
/// from the timer, and the bytes written then.
const TX_STALE_TICKS: u64 = 100;
const TX_STALE_DRAIN_BYTES: usize = 64;

static TX: uart_tx::Transmit<TX_QUEUE_BYTES> = uart_tx::Transmit::new();
static TX_LAST_DRAIN_TICK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

// A maskable interrupt cannot take the transmitting core away from a queue
// owner, including while a second core is trying to print. Terminal reentry
// uses only nonwaiting admission. Preserve a caller's already-masked state.
#[inline]
fn with_tx_irq_mask<R>(work: impl FnOnce() -> R) -> R {
    let saved: u64;
    unsafe {
        asm!("mrs {saved}, daif", "msr daifset, #3", saved = out(reg) saved,
             options(nostack, preserves_flags));
    }
    let result = work();
    unsafe {
        asm!("msr daif, {saved}", saved = in(reg) saved, options(nostack, preserves_flags));
    }
    result
}

/// Write queued bytes from a core that is about to wait. Returns whether any
/// byte was written; the caller then looks for work again before it sleeps.
pub(crate) fn uart_drain_idle() -> bool {
    TX.defer();
    if TX.pending() == 0 {
        return false;
    }
    let written = with_tx_irq_mask(|| TX.drain(TX_IDLE_DRAIN_BYTES, DeviceWriter::new));
    if written != 0 {
        TX_LAST_DRAIN_TICK.store(crate::arch::aarch64::tick_count(), Ordering::Relaxed);
    }
    written != 0
}

/// Timer-side bound on how long queued bytes wait while no core is idle.
pub(crate) fn uart_drain_stale(tick: u64) {
    if TX.pending() == 0 {
        TX_LAST_DRAIN_TICK.store(tick, Ordering::Relaxed);
        return;
    }
    if tick.saturating_sub(TX_LAST_DRAIN_TICK.load(Ordering::Relaxed)) < TX_STALE_TICKS {
        return;
    }
    if with_tx_irq_mask(|| TX.drain(TX_STALE_DRAIN_BYTES, DeviceWriter::new)) != 0 {
        TX_LAST_DRAIN_TICK.store(tick, Ordering::Relaxed);
    }
}

/// Try to submit every queued byte to the device. A progressing owner that
/// raced this request also flushes when it releases. A stopped owner or a
/// permanently full device leaves the unsubmitted tail in memory.
pub(crate) fn uart_enter_synchronous() {
    if queue_ready() {
        with_tx_irq_mask(|| TX.stop(DeviceWriter::new));
    }
}

/// Keep a bounded service line together when the deferred FIFO has room.
/// User copies, sanitization and the line scan precede the IRQ mask.
pub(crate) fn uart_put_service_bytes(bytes: &[u8]) {
    if let Some(body) = bytes.strip_suffix(b"\n")
        && !body.contains(&b'\n')
        && queue_ready()
        && with_tx_irq_mask(|| TX.try_line(body, DeviceWriter::new))
    {
        return;
    }
    uart_put_bytes(bytes.iter().copied());
}

/// Write bytes in order, with a carriage return before each line feed.
pub fn uart_put_bytes(bytes: impl Iterator<Item = u8>) {
    put_raw_bytes(bytes.flat_map(|b| {
        let cr = if b == b'\n' { Some(b'\r') } else { None };
        cr.into_iter().chain(core::iter::once(b))
    }));
}

fn put_raw_bytes(mut bytes: impl Iterator<Item = u8>) {
    if !LOG_RING_READY.load(Ordering::Acquire) {
        // Before normal memory, exclusive lock operations can fault. Only
        // the boot core runs here and there are no queued bytes.
        let mut device = DeviceWriter::new();
        for byte in bytes {
            if !device.put(byte) {
                break;
            }
        }
        return;
    }
    if !crate::stop::normal_memory_ready() {
        // A secondary that stopped before enabling its MMU may neither take
        // the shared FIFO lock nor write the boot core's high MMIO alias.
        return;
    }
    loop {
        // Iterate outside the lock. Bound device work and interrupt masking
        // even when a full queue makes this producer drain to obtain space.
        let mut chunk = [0; TX_IDLE_DRAIN_BYTES];
        let mut len = 0;
        for byte in bytes.by_ref().take(chunk.len()) {
            chunk[len] = byte;
            len += 1;
        }
        if len == 0 {
            return;
        }
        with_tx_irq_mask(|| TX.write(&chunk[..len], DeviceWriter::new));
        if len < chunk.len() {
            return;
        }
    }
}

pub fn uart_puts(s: &str) {
    if queue_ready() {
        text_ring::append_bytes(s.as_bytes());
    }
    uart_put_bytes(s.bytes());
}

#[inline(always)]
pub(crate) fn uart_read_byte() -> Option<u8> {
    // UART_FR bit4 = RXFE (1 means empty).
    if unsafe { mmio_read(UART_FR) } & (1 << 4) != 0 {
        return None;
    }
    let v = unsafe { mmio_read(UART_DR) } & 0xFF;
    Some(v as u8)
}

fn hex_nibble(n: u8) -> u8 {
    match n & 0xF {
        0..=9 => b'0' + (n & 0xF),
        v => b'a' + (v - 10),
    }
}

pub(crate) fn uart_hex64(mut v: u64) {
    let mut buf = [0u8; 16];
    for i in (0..16).rev() {
        buf[i] = hex_nibble((v & 0xF) as u8);
        v >>= 4;
    }
    for b in buf {
        uart_putc(b);
    }
}

pub(crate) fn uart_hex32(mut v: u32) {
    let mut buf = [0u8; 8];
    for i in (0..8).rev() {
        buf[i] = hex_nibble((v & 0xF) as u8);
        v >>= 4;
    }
    for b in buf {
        uart_putc(b);
    }
}

pub fn enable_log_ring() {
    LOG_RING_READY.store(true, Ordering::Release);
}
