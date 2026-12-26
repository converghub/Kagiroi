use core::fmt;

/// Preserve all diagnostic text while avoiding route/write/restore per format
/// fragment. The bounded formatter allocates no heap, including during boot.
pub fn print(args: fmt::Arguments<'_>, newline: bool) {
    #[cfg(test)]
    {
        let _ = (args, newline);
    }
    #[cfg(not(test))]
    {
        let _ = libos_common::log_sanitize::format_sanitized_ascii_chunks(args, newline, emit);
    }
}

fn emit(chunk: &[u8]) {
    #[cfg(test)]
    let _ = chunk;
    #[cfg(not(test))]
    {
        // Route after formatting so nested logging can restore the HUD route.
        let _ = crate::syscall::sys_route_set(0);
        let _ = crate::syscall::sys_write(1, chunk.as_ptr(), chunk.len());
        let want_ring = crate::drivers::framebuffer::hud_route_is_ring();
        let _ = crate::syscall::sys_route_set(if want_ring { 1 } else { 0 });
    }
}

/// A captured stdout record fits a single write including its source and LF.
/// Keep the general formatter's smaller stack buffer for unrelated diagnostics.
pub(crate) fn package_record(text: &str) {
    with_package_record(text, emit);
}

pub(crate) fn with_package_record(text: &str, output: impl FnOnce(&[u8])) {
    const PREFIX: &[u8] = b"[PKG][OUTPUT] ";
    const MAX: usize = abi::log::STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2;
    let text = text.trim_end().as_bytes();
    if text.len() > MAX {
        return;
    }
    let mut line = [0u8; PREFIX.len() + MAX + 1];
    line[..PREFIX.len()].copy_from_slice(PREFIX);
    for (to, &byte) in line[PREFIX.len()..].iter_mut().zip(text) {
        *to = libos_common::log_sanitize::sanitize_ascii_byte(byte);
    }
    let end = PREFIX.len() + text.len();
    line[end] = b'\n';
    output(&line[..=end]);
}

#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {{ $crate::serial::print(format_args!($($arg)*), false); }}
}

#[macro_export]
macro_rules! serial_println {
    ($($arg:tt)*) => {{ $crate::serial::print(format_args!($($arg)*), true); }}
}

#[macro_export]
macro_rules! serial_println_atomic {
    ($($arg:tt)*) => {{ $crate::serial::print(format_args!($($arg)*), true); }}
}
