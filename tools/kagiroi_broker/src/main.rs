//! Entry point of `kagiroi-broker` (Phase 2b-1, caller 0).

use kagiroi_broker::envscan::Env;
use kagiroi_broker::output::{Outcome, Stream};
use kagiroi_broker::{preexec, signals};
use std::io::Write;
use std::os::unix::ffi::OsStringExt;

fn environment() -> Env {
    std::env::vars_os()
        .map(|(name, value)| (name.into_vec(), value.into_vec()))
        .collect()
}

fn main() {
    // The test durability request is decided here, once, before any entry
    // branch below (readers, pre-exec): a build that cannot select plain
    // fsync refuses it with exit 64, a test build consumes it. It only reads
    // (and in a test build removes) environment entries.
    // SAFETY: the single startup thread; nothing else exists yet.
    unsafe { ::kagiroi_broker::fsio::enforce_test_durability_request("kagiroi-broker") };
    // Every broker file is private (bash runs with umask 077).
    // SAFETY: umask only replaces the process file mode mask.
    unsafe {
        libc::umask(0o077);
    }
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments.first().is_some_and(|arg| {
        arg == kagiroi_broker::source_context_issue::RUNNER_SWITCH
            || arg == kagiroi_broker::source_context_issue::ISOLATED_TEST_RUNNER_SWITCH
    }) {
        // The cargo target runner of a flight's `cargo run` (#239 K3-2b):
        // reads its launch grant at 196 once and execs the executable with
        // its descriptor at 197; returns only on a refusal.
        let (bytes, exit_code) = kagiroi_broker::source_context_issue::run_runner(&arguments);
        let _ = std::io::stderr().lock().write_all(&bytes);
        std::process::exit(exit_code);
    }
    // A caller's source context handoff (196/197) is the caller's; a flight
    // hands its child its own at these numbers (#239 K3-2b).
    kagiroi_broker::source_context_issue::release_inherited_handoffs();
    signals::install();
    signals::keep_child_exit_status();
    // SAFETY: single-threaded binary startup, before opening Rust-owned files;
    // the process exclusively owns inherited authority and reserved FDs.
    let outcome = unsafe { preexec::run(arguments, environment()) };
    match outcome {
        Outcome::Write {
            stream,
            bytes,
            exit_code,
            close_fd,
        } => {
            if let Some(fd) = close_fd {
                // SAFETY: the caller-named stdio descriptor is revoked before
                // the record is written, as `exec N>&-` does in bash.
                unsafe {
                    libc::close(fd);
                }
            }
            let _ = match stream {
                Stream::Stdout => std::io::stdout().lock().write_all(&bytes),
                Stream::Stderr => std::io::stderr().lock().write_all(&bytes),
            };
            std::process::exit(exit_code);
        }
        Outcome::Finished {
            stdout,
            stderr,
            exit_code,
        } => {
            let _ = std::io::stderr().lock().write_all(&stderr);
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(&stdout);
            let _ = out.flush();
            std::process::exit(exit_code);
        }
    }
}
