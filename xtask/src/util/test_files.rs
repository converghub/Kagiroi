//! What a test has to wait for on Linux before it changes a file again.

/// Linux stamps a file with the time of the last timer tick (4 ms apart at
/// 250 Hz, 10 ms at 100 Hz), and may give a new file the inode number of a
/// removed one. A change within the tick of the observation it follows is
/// invisible to an identity made of these. APFS stamps each change on its own.
pub(crate) fn next_file_time() {
    if cfg!(target_os = "linux") {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}
