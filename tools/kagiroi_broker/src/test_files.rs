//! What a test has to wait for on Linux before it uses a file it just wrote.

use std::path::Path;

/// Linux stamps a file with the time of the last timer tick (4 ms apart at
/// 250 Hz, 10 ms at 100 Hz). Two writes within one tick get the same `mtime`
/// and `ctime`, so an identity made of them cannot tell the writes apart.
/// Tests that change a file right after it was observed wait for a new tick.
/// APFS stamps each write on its own.
pub(crate) fn next_file_time() {
    if cfg!(target_os = "linux") {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Waits until no process has `program` open for writing.
///
/// Linux refuses to execute such a file (`ETXTBSY`). A test that writes a
/// program closes it, but a child that another test thread forks meanwhile
/// holds the descriptor until its own exec. A read lease is granted only when
/// no writer is left.
pub(crate) fn wait_until_executable(program: &Path) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open(program).unwrap();
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            // SAFETY: fcntl on a descriptor owned by `file`; the lease ends below.
            let leased =
                unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLEASE, libc::F_RDLCK) } == 0;
            if leased {
                // SAFETY: as above.
                unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLEASE, libc::F_UNLCK) };
                return;
            }
            let error = std::io::Error::last_os_error();
            assert!(
                error.raw_os_error() == Some(libc::EAGAIN) && std::time::Instant::now() < give_up,
                "{}: {error}",
                program.display()
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = program;
}
