use core::fmt::{self, Write};
use libos_common::log_sanitize;

pub struct Ser;

impl Write for Ser {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut scratch = [0u8; 256];
        log_sanitize::for_each_sanitized_ascii_chunk(s.as_bytes(), &mut scratch, |chunk| {
            if kagiroi_rt::io::write(libos_common::STDOUT_FD as usize, chunk).is_err() {
                let _ = kagiroi_rt::io::write(libos_common::STDERR_FD as usize, chunk);
            }
        });
        Ok(())
    }
}

#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {
        let _ = core::fmt::write(&mut $crate::serial::Ser, format_args!($($arg)*));
    }
}

#[macro_export]
macro_rules! serial_println {
    ($($arg:tt)*) => {
        $crate::serial_print!($($arg)*);
        $crate::serial_print!("\n");
    }
}
