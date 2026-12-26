#[cfg(all(test, unix))]
mod serial_capture_guard_tests {
    use super::start_serial_capture;
    use std::ffi::CString;
    use std::fs::{self, OpenOptions};
    use std::io::{self, Write as _};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    fn create_fifo(path: &Path) {
        let c_path = CString::new(path.as_os_str().as_bytes()).expect("FIFO CString");
        let result = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(result, 0, "mkfifo failed: {}", io::Error::last_os_error());
    }

    fn capture_paths(root: &Path, name: &str) -> (PathBuf, PathBuf, PathBuf) {
        (
            root.join(format!("{name}.out")),
            root.join(format!("{name}.serial.log")),
            root.join(format!("{name}.fifo.log")),
        )
    }

    #[test]
    fn serial_capture_cancel_before_writer_joins_within_500ms() {
        let root = tempfile::tempdir().expect("serial capture tempdir");
        let (fifo, log, dump) = capture_paths(root.path(), "before-writer");
        create_fifo(&fifo);
        let capture = start_serial_capture(fifo, log, dump).expect("start capture");

        let started = Instant::now();
        drop(capture);
        assert!(
            started.elapsed() <= Duration::from_millis(500),
            "capture Drop closeout exceeded 500ms: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn serial_capture_cancel_after_writer_preserves_committed_bytes_and_joins() {
        let root = tempfile::tempdir().expect("serial capture tempdir");
        let (fifo, log, dump) = capture_paths(root.path(), "after-writer");
        create_fifo(&fifo);
        let capture =
            start_serial_capture(fifo.clone(), log.clone(), dump.clone()).expect("start capture");
        let payload = b"writer-connected-before-cancel\n";
        let mut writer = OpenOptions::new()
            .write(true)
            .open(&fifo)
            .expect("open FIFO writer");
        writer.write_all(payload).expect("write FIFO payload");
        writer.flush().expect("flush FIFO payload");
        drop(writer);

        let started = Instant::now();
        drop(capture);
        assert!(
            started.elapsed() <= Duration::from_millis(500),
            "capture Drop closeout exceeded 500ms: {:?}",
            started.elapsed()
        );
        assert_eq!(fs::read(log).expect("read serial log"), payload);
        assert_eq!(fs::read(dump).expect("read FIFO dump"), payload);
    }

    #[test]
    fn serial_capture_recreated_path_has_no_stale_reader_from_previous_session() {
        let root = tempfile::tempdir().expect("serial capture tempdir");
        let fifo = root.path().join("session.out");
        let first_log = root.path().join("first.serial.log");
        let first_dump = root.path().join("first.fifo.log");
        create_fifo(&fifo);
        let first = start_serial_capture(fifo.clone(), first_log.clone(), first_dump.clone())
            .expect("start first capture");
        first.finish().expect("join first capture");

        fs::remove_file(&fifo).expect("remove first FIFO inode");
        create_fifo(&fifo);
        let second_log = root.path().join("second.serial.log");
        let second_dump = root.path().join("second.fifo.log");
        let second = start_serial_capture(fifo.clone(), second_log.clone(), second_dump.clone())
            .expect("start second capture");
        let payload = b"second-session-only\n";
        let mut writer = OpenOptions::new()
            .write(true)
            .open(&fifo)
            .expect("open second FIFO writer");
        writer
            .write_all(payload)
            .expect("write second-session payload");
        writer.flush().expect("flush second-session payload");
        drop(writer);
        second.finish().expect("join second capture");

        assert_eq!(fs::read(first_log).expect("read first log"), b"");
        assert_eq!(fs::read(first_dump).expect("read first dump"), b"");
        assert_eq!(fs::read(second_log).expect("read second log"), payload);
        assert_eq!(fs::read(second_dump).expect("read second dump"), payload);
    }
}

pub fn print_displayos_features_banner() {
    match std::env::var("DISPLAYOS_FEATURES") {
        Ok(s) if !s.trim().is_empty() => println!("✨ displayos features: {}", s),
        _ => println!("✨ displayos features: (none)"),
    }
}

#[cfg(test)]
mod tests {
    use super::{ensure_virtio_keyboard_arg, resolve_smp_value};
    use std::env;

    static ENV_TEST_GUARD: crate::env::mutation::TestEnvLock =
        crate::env::mutation::TestEnvLock::new();

    struct EnvGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvGuard {
        fn new(key: &'static str) -> Self {
            Self {
                key,
                prev: env::var(key).ok(),
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            if let Some(v) = &self.prev {
                crate::env::mutation::set_var(self.key, v);
            } else {
                crate::env::mutation::remove_var(self.key);
            }
        }
    }

    #[test]
    fn resolve_smp_value_prefers_cli_then_env() {
        let _lock = ENV_TEST_GUARD.lock().expect("process environment lock");
        let _guard = EnvGuard::new("KAGIROI_QEMU_SMP");
        crate::env::mutation::set_var("KAGIROI_QEMU_SMP", "4");
        assert_eq!(resolve_smp_value(None), Some(4));
        assert_eq!(resolve_smp_value(Some(8)), Some(8));
        crate::env::mutation::remove_var("KAGIROI_QEMU_SMP");
        assert_eq!(resolve_smp_value(None), Some(2));
    }

    #[test]
    fn ensure_virtio_keyboard_arg_adds_once() {
        let mut args = vec![
            "-device".to_string(),
            "virtio-keyboard-pci,id=virtio-kbd0".to_string(),
        ];
        ensure_virtio_keyboard_arg(&mut args, "test");
        assert_eq!(
            args.iter()
                .filter(|s| s.contains("virtio-keyboard-pci"))
                .count(),
            1
        );

        let mut args2: Vec<String> = Vec::new();
        ensure_virtio_keyboard_arg(&mut args2, "test");
        assert!(args2.windows(2).any(
            |w| matches!(w, [flag, val] if flag == "-device" && val.contains("virtio-keyboard-pci"))
        ));
    }

    #[test]
    fn ensure_virtio_keyboard_arg_skips_when_present_in_multiples() {
        let mut args = vec![
            "-device".to_string(),
            "virtio-keyboard-pci,id=kb0".to_string(),
            "-device".to_string(),
            "virtio-keyboard-pci,id=kb1".to_string(),
        ];
        ensure_virtio_keyboard_arg(&mut args, "test");
        assert_eq!(
            args.iter()
                .filter(|s| s.contains("virtio-keyboard-pci"))
                .count(),
            2
        );
    }
}
