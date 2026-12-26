//! Managed broker signals (HUP, INT, TERM): the first one is recorded and
//! the flight closes through its typed `broker_interrupted` path, as the bash
//! `handle_signal` trap does.  Library callers never install the handlers.

use std::sync::atomic::{AtomicI32, Ordering};

static PENDING: AtomicI32 = AtomicI32::new(0);

extern "C" fn record(signal: libc::c_int) {
    let _ = PENDING.compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst);
}

/// Installs the recording handler for HUP, INT and TERM.
pub fn install() {
    for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
        // SAFETY: `sigaction` is plain old data; the handler only performs an
        // atomic compare-exchange, which is async-signal-safe.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = record as extern "C" fn(libc::c_int) as usize;
            libc::sigemptyset(&mut action.sa_mask);
            action.sa_flags = libc::SA_RESTART;
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

/// Restores the default SIGCHLD disposition when the parent left it ignored
/// or with `SA_NOCLDWAIT`. An inherited disposition is an accident of the
/// caller, not a security setting: where the kernel honours it (Linux keeps
/// an inherited SIG_IGN; macOS clears its effect at exec but still reports
/// it) the kernel would reap the supervised leader at exit, and the unreaped
/// leader is the only proof that its session and group id still name the
/// broker's own session. Called at binary startup, before any thread or
/// child exists; library callers are refused by `supervise::run` instead.
pub fn keep_child_exit_status() {
    if crate::hostproc::sigchld_auto_reaps() {
        // SAFETY: `sigaction` is plain old data; SIG_DFL with no flags is
        // the default disposition, installed before any thread exists.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = libc::SIG_DFL;
            libc::sigemptyset(&mut action.sa_mask);
            action.sa_flags = 0;
            libc::sigaction(libc::SIGCHLD, &action, std::ptr::null_mut());
        }
    }
}

/// The process-wide pending signal cell (0 when none).
pub fn pending() -> &'static AtomicI32 {
    &PENDING
}

/// bash `trap 'handle_signal N'` exit code of `signal`.
pub fn exit_code(signal: i32) -> i32 {
    128 + signal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_follow_the_bash_trap_convention() {
        assert_eq!(exit_code(libc::SIGHUP), 129);
        assert_eq!(exit_code(libc::SIGINT), 130);
        assert_eq!(exit_code(libc::SIGTERM), 143);
    }

    #[test]
    fn library_callers_see_no_pending_signal() {
        // Tests never install the handlers: libtest keeps its own signal
        // dispositions and an in-process flight is never interrupted.
        assert_eq!(pending().load(Ordering::SeqCst), 0);
    }
}
