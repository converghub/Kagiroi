mod level;
pub mod text_ring;

pub use level::{Color, LogLevel, LogLevelFilter};

use crate::drivers::framebuffer_logger::FB_LOGGER;
use crate::sync::Mutex;
use core::fmt::{self, Arguments};
use core::sync::atomic::{AtomicBool, Ordering};

pub struct CompositeLogger {
    serial: fn(&Arguments) -> (),
    framebuffer: &'static Mutex<Option<super::framebuffer_logger::FrameBufferLogger>>,
    serial_filter: LogLevelFilter,
    framebuffer_filter: LogLevelFilter,
}

// Global log mute to avoid re-entrancy during critical PT updates
static LOG_MUTE: AtomicBool = AtomicBool::new(false);

pub struct LogMuteGuard;
impl Drop for LogMuteGuard {
    fn drop(&mut self) {
        LOG_MUTE.store(false, Ordering::SeqCst);
    }
}

pub fn mute_scope() -> LogMuteGuard {
    LOG_MUTE.store(false, Ordering::SeqCst); // ensure known state, then set
    LOG_MUTE.store(true, Ordering::SeqCst);
    LogMuteGuard
}

impl CompositeLogger {
    pub fn log(&mut self, level: LogLevel, args: &fmt::Arguments) {
        if LOG_MUTE.load(Ordering::Relaxed) {
            return;
        }
        // dmesgリングへも書き込む
        {
            use core::fmt::Write;
            struct RingW;
            impl core::fmt::Write for RingW {
                fn write_str(&mut self, s: &str) -> fmt::Result {
                    self::text_ring::append_str(s);
                    Ok(())
                }
            }
            let mut w = RingW;
            let _ = write!(w, "[{}] {}\n", level.as_str(), args);
        }
        // シリアルへ
        if self.serial_filter.allows(level) {
            (self.serial)(&format_args!("[{}] {}\n", level.as_str(), args));
        }
        // フレームバッファへ
        if self.framebuffer_filter.allows(level) {
            if LOG_MUTE.load(Ordering::Relaxed) {
                return;
            }
            if let Some(ref mut fb) = *self.framebuffer.lock() {
                fb.log(level, args);
            }
        }
    }
}

// グローバルインスタンス
lazy_static::lazy_static! {
    pub static ref COMPOSITE_LOGGER: Mutex<Option<CompositeLogger>> = Mutex::new(None);
}

/// 初期化
pub fn init_logger() {
    let logger = CompositeLogger {
        serial: |args: &Arguments| crate::drivers::serial::_print(*args),
        framebuffer: &FB_LOGGER,
        serial_filter: LogLevelFilter::Debug, // シリアルはすべてのログを出力
        framebuffer_filter: LogLevelFilter::Info, // フレームバッファはInfo以上を出力
    };
    *COMPOSITE_LOGGER.lock() = Some(logger);
}

pub fn log(level: LogLevel, args: fmt::Arguments) {
    if let Some(ref mut logger) = *COMPOSITE_LOGGER.lock() {
        logger.log(level, &args);
    }
}

#[macro_export]
macro_rules! log {
    ($lvl:expr, $($arg:tt)*) => ({
        $crate::drivers::log::log($lvl, format_args!($($arg)*));
    });
}

#[macro_export]
macro_rules! debug {
    ($($arg:tt)*) => ($crate::log!($crate::drivers::log::LogLevel::Debug, $($arg)*));
}

#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => ($crate::log!($crate::drivers::log::LogLevel::Info, $($arg)*));
}

#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => ($crate::log!($crate::drivers::log::LogLevel::Warn, $($arg)*));
}

#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => ($crate::log!($crate::drivers::log::LogLevel::Error, $($arg)*));
}

#[macro_export]
macro_rules! fatal {
    ($($arg:tt)*) => ($crate::log!($crate::drivers::log::LogLevel::Fatal, $($arg)*));
}

// -----------------------------------------------------------------------------
// Trace macro: expands to nothing.
// -----------------------------------------------------------------------------
#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {};
}
