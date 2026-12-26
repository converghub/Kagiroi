use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU8, Ordering};
use kagiroi_compat_rt as lc;
use libos_common::{STDOUT_FD, log_sanitize};

pub struct Ser;
impl Write for Ser {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let route = if FORCE_SERIAL {
            0usize
        } else {
            LOG_ROUTE.load(Ordering::Relaxed) as usize
        };
        let _ = lc::sys_route_set(route);
        let mut scratch = [0u8; 256];
        log_sanitize::for_each_sanitized_ascii_chunk(s.as_bytes(), &mut scratch, |chunk| {
            let _ = lc::sys_write(STDOUT_FD, chunk.as_ptr(), chunk.len());
        });
        Ok(())
    }
}

const FORCE_SERIAL: bool = option_env!("KAGIROI_NET_LOG_ROUTE_SERIAL").is_some();
const DEFAULT_LOG_ROUTE: u8 = if option_env!("KAGIROI_NET_LOG_ROUTE_SERIAL").is_some() {
    0
} else {
    1
};
static LOG_ROUTE: AtomicU8 = AtomicU8::new(DEFAULT_LOG_ROUTE);

pub(crate) fn set_log_route(route: u8) {
    let r = if route == 0 { 0 } else { 1 };
    LOG_ROUTE.store(r, Ordering::Release);
    let _ = lc::sys_route_set(r as usize);
}

/// One diagnostic line on the serial console whatever the log route (stage
/// B4-2d's INET observation), written whole with the native write (route 0,
/// as DisplayOS writes its lines), then the route restored.
pub(crate) fn serial_line(line: &str) {
    let mut scratch = [0u8; 256];
    let _ = kagiroi_rt::io::route_set(0);
    for part in [line.as_bytes(), b"\n"] {
        log_sanitize::for_each_sanitized_ascii_chunk(part, &mut scratch, |chunk| {
            let _ = kagiroi_rt::io::write(STDOUT_FD as usize, chunk);
        });
    }
    let route = if FORCE_SERIAL {
        0
    } else {
        LOG_ROUTE.load(Ordering::Relaxed) as usize
    };
    let _ = kagiroi_rt::io::route_set(route);
}

macro_rules! serial_print {
    ($($arg:tt)*) => {{
        let _ = core::fmt::write(&mut $crate::serial::Ser, format_args!($($arg)*));
    }}
}
pub(crate) use serial_print;

macro_rules! serial_println {
    ($($arg:tt)*) => {{
        $crate::serial::serial_print!($($arg)*);
        $crate::serial::serial_print!("\n");
    }}
}
pub(crate) use serial_println;
