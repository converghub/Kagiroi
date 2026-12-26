use core::fmt::{self, Write};
#[cfg(all(not(test), not(target_os = "macos")))]
use libos_common::log_sanitize;
#[cfg(all(not(test), not(target_os = "macos")))]
use libos_common::{STDERR_FD, STDOUT_FD};

pub struct Ser;
#[cfg(all(not(test), not(target_os = "macos")))]
pub fn serial_write_bytes(bytes: &[u8]) {
    if kagiroi_rt::io::write(STDOUT_FD as usize, bytes).is_err() {
        let _ = kagiroi_rt::io::write(STDERR_FD as usize, bytes);
    }
}

#[cfg(any(test, target_os = "macos"))]
pub fn serial_write_bytes(_bytes: &[u8]) {}

pub fn serial_write_line(line: &[u8]) {
    serial_write_bytes(line);
    serial_write_bytes(b"\n");
}

#[cfg(all(not(test), not(target_os = "macos")))]
impl Write for Ser {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut scratch = [0u8; 256];
        log_sanitize::for_each_sanitized_ascii_chunk(s.as_bytes(), &mut scratch, |chunk| {
            serial_write_bytes(chunk);
        });
        Ok(())
    }
}

#[cfg(any(test, target_os = "macos"))]
impl Write for Ser {
    fn write_str(&mut self, _s: &str) -> fmt::Result {
        Ok(())
    }
}

macro_rules! serial_print {
    ($($arg:tt)*) => {
        let _ = core::fmt::write(&mut $crate::serial::Ser, format_args!($($arg)*));
    }
}
pub(crate) use serial_print;

macro_rules! serial_println {
    ($($arg:tt)*) => {
        $crate::serial::serial_print!($($arg)*);
        $crate::serial::serial_print!("\n");
    }
}
pub(crate) use serial_println;
