use crate::stdout_ring;
use crate::syscall;
use kagiroi_compat_rt::{sys_log_bind, sys_log_register_sink};

/// Register current DisplayOS stdout ring as a LogSink and bind to it.
/// Falls back silently if kernel doesn't support LogSink yet.
pub fn register_and_bind() {
    // Get ring UVA/len from our static buffer
    let (uva, total) = stdout_ring::uva_and_total_len();
    // Try register; if -ENOSYS, just keep using legacy route
    match sys_log_register_sink(uva, total) {
        Ok(id) => {
            let _ = sys_log_bind(id);
            // Also keep legacy route for older producers that still rely on it
            let _ = syscall::sys_route_set(1);
        }
        Err(_) => {
            // Legacy fallback: leave current route untouched
        }
    }
}
