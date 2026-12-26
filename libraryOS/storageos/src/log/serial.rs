use core::fmt;
use core::sync::atomic::{AtomicU8, Ordering};
use libos_common::{STDERR_FD, STDOUT_FD, log_sanitize};

#[inline]
fn write_stdout_with_fallback(bytes: &[u8]) {
    if kagiroi_rt::io::write(STDOUT_FD as usize, bytes).is_err() {
        let _ = kagiroi_rt::io::write(STDERR_FD as usize, bytes);
    }
}

static LOG_ROUTE: AtomicU8 = AtomicU8::new(1);

pub(crate) fn set_log_route(route: u8) {
    let r = if route == 0 { 0 } else { 1 };
    LOG_ROUTE.store(r, Ordering::Release);
    let _ = kagiroi_rt::io::route_set(r as usize);
}

#[cfg_attr(test, allow(dead_code))]
pub(crate) fn write_line_bytes(buf: &[u8]) {
    let route = LOG_ROUTE.load(Ordering::Relaxed) as usize;
    let _ = kagiroi_rt::io::route_set(route);
    let mut scratch = [0u8; 256];
    log_sanitize::for_each_sanitized_ascii_chunk(buf, &mut scratch, |chunk| {
        write_stdout_with_fallback(chunk);
    });
    write_stdout_with_fallback(b"\n");
}

pub(crate) fn write_line(args: fmt::Arguments<'_>) {
    // Keep short completion records and their newline together even if
    // another service is writing diagnostics at the same time.
    let route = LOG_ROUTE.load(Ordering::Relaxed) as usize;
    let _ = kagiroi_rt::io::route_set(route);
    let _ = log_sanitize::format_sanitized_ascii_chunks(args, true, write_stdout_with_fallback);
}
