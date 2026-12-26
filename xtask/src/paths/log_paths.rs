use crate::paths::out_paths;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const DEFAULT_LOG_RETENTION: usize = 20;
const DEFAULT_LOG_RETENTION_BYTES: u64 = 64 * 1024 * 1024;

fn resolve_log_dir_raw() -> PathBuf {
    out_paths::resolve_logs_dir()
}

pub fn ensure_log_dir() -> PathBuf {
    let dir = resolve_log_dir_raw();
    if let Err(err) = fs::create_dir_all(&dir) {
        println!(
            "WARN: failed to create log dir: {} ({})",
            dir.display(),
            err
        );
    }
    dir
}

pub fn resolve_log_dir() -> PathBuf {
    resolve_log_dir_raw()
}

pub struct SerialLogPaths {
    pub active: PathBuf,
}

fn serial_log_base_name() -> &'static str {
    "serial.log"
}

fn resolve_log_retention_limit() -> usize {
    if let Ok(raw) = std::env::var("KAGIROI_LOG_RETENTION") {
        if let Ok(parsed) = raw.trim().parse::<usize>() {
            return parsed;
        }
    }
    DEFAULT_LOG_RETENTION
}

fn resolve_log_retention_bytes() -> Option<u64> {
    if let Ok(raw) = std::env::var("KAGIROI_LOG_RETENTION_BYTES") {
        if let Ok(parsed) = raw.trim().parse::<u64>() {
            return (parsed > 0).then_some(parsed);
        }
    }
    Some(DEFAULT_LOG_RETENTION_BYTES)
}

fn remove_retained_serial_log(path: &Path, reason: &str) {
    match fs::remove_file(path) {
        Ok(()) => println!("ℹ️ log retention removed {reason}: {}", path.display()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => println!(
            "WARN: log retention remove failed: {} ({})",
            path.display(),
            err
        ),
    }
}

fn prune_old_serial_logs(log_dir: &Path) {
    let limit = resolve_log_retention_limit();
    if limit == 0 {
        return;
    }
    let byte_limit = resolve_log_retention_bytes();
    let mut candidates: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
    if let Ok(entries) = fs::read_dir(log_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name == serial_log_base_name() {
                continue;
            }
            if !name.starts_with("serial") || !name.ends_with(".log") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.len() == 0 {
                    remove_retained_serial_log(&path, "empty");
                    continue;
                }
                if let Ok(modified) = meta.modified() {
                    candidates.push((modified, path, meta.len()));
                }
            }
        }
    }
    candidates.sort_by_key(|(ts, _, _)| *ts);
    if candidates.len() > limit {
        let remove_count = candidates.len().saturating_sub(limit);
        for (_, path, _) in candidates.drain(..remove_count) {
            remove_retained_serial_log(&path, "count");
        }
    }
    if let Some(byte_limit) = byte_limit {
        let mut total_bytes: u64 = candidates.iter().map(|(_, _, bytes)| *bytes).sum();
        while candidates.len() > 1 && total_bytes > byte_limit {
            let (_, path, bytes) = candidates.remove(0);
            total_bytes = total_bytes.saturating_sub(bytes);
            remove_retained_serial_log(&path, "bytes");
        }
    }
}

fn sync_current_serial_link(active: &Path, log_dir: &Path, tag: &str) {
    let current_dir = log_dir.join("current");
    if let Err(err) = fs::create_dir_all(&current_dir) {
        println!(
            "WARN: failed to create current log dir: {} ({})",
            current_dir.display(),
            err
        );
        return;
    }
    let current = current_dir.join(serial_log_base_name());
    let _ = fs::remove_file(&current);
    if let Err(err) = fs::hard_link(active, &current) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let _ = err;
            if let Err(symlink_err) = symlink(active, &current) {
                println!(
                    "WARN: current serial log link failed: {} ({})",
                    current.display(),
                    symlink_err
                );
                if let Err(copy_err) = fs::copy(active, &current) {
                    println!(
                        "WARN: current serial log copy failed: {} ({})",
                        current.display(),
                        copy_err
                    );
                } else {
                    println!("INFO: current serial log copied (tag={})", tag);
                }
            }
        }
        #[cfg(windows)]
        {
            println!(
                "WARN: current serial log hard link failed: {} ({})",
                current.display(),
                err
            );
            if let Err(copy_err) = fs::copy(active, &current) {
                println!(
                    "WARN: current serial log copy failed: {} ({})",
                    current.display(),
                    copy_err
                );
            } else {
                println!("INFO: current serial log copied (tag={})", tag);
            }
        }
    }
}

pub fn prepare_serial_log_paths(tag: &str) -> SerialLogPaths {
    let log_dir = ensure_log_dir();
    prune_old_serial_logs(&log_dir);

    let mut active = log_dir.join(serial_log_base_name());
    let root_serial = PathBuf::from(serial_log_base_name());

    let recreate = |path: &Path| {
        if let Err(err) = fs::remove_file(path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                println!("WARN: failed to remove {} ({})", path.display(), err);
            }
        }
        if let Err(err) = fs::File::create(path) {
            println!(
                "WARN: failed to create serial log {} ({})",
                path.display(),
                err
            );
        }
    };

    recreate(&active);

    let mut root_linked = true;
    let _ = fs::remove_file(&root_serial);
    if let Err(err) = fs::hard_link(&active, &root_serial) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let _ = err;
            if let Err(symlink_err) = symlink(&active, &root_serial) {
                println!(
                    "WARN: serial log link failed: {} ({})",
                    root_serial.display(),
                    symlink_err
                );
                root_linked = false;
            }
        }
        #[cfg(windows)]
        {
            println!(
                "WARN: serial log hard link failed: {} ({})",
                root_serial.display(),
                err
            );
            root_linked = false;
        }
    }

    if !root_linked {
        println!(
            "WARN: root serial.log could not be linked; fallback to root as active (tag={})",
            tag
        );
        let _ = fs::remove_file(&active);
        recreate(&root_serial);
        active = root_serial.clone();

        let legacy_active = log_dir.join(serial_log_base_name());
        let _ = fs::remove_file(&legacy_active);
        if let Err(err) = fs::hard_link(&active, &legacy_active) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::symlink;
                let _ = err;
                if let Err(symlink_err) = symlink(&active, &legacy_active) {
                    println!(
                        "WARN: legacy serial log link failed: {} ({})",
                        legacy_active.display(),
                        symlink_err
                    );
                    if let Err(copy_err) = fs::copy(&active, &legacy_active) {
                        println!(
                            "WARN: legacy serial log copy failed: {} ({})",
                            legacy_active.display(),
                            copy_err
                        );
                    } else {
                        println!("INFO: legacy serial log copied (tag={})", tag);
                    }
                }
            }
            #[cfg(windows)]
            {
                println!(
                    "WARN: legacy serial log hard link failed: {} ({})",
                    legacy_active.display(),
                    err
                );
                if let Err(copy_err) = fs::copy(&active, &legacy_active) {
                    println!(
                        "WARN: legacy serial log copy failed: {} ({})",
                        legacy_active.display(),
                        copy_err
                    );
                } else {
                    println!("INFO: legacy serial log copied (tag={})", tag);
                }
            }
        }
    }

    sync_current_serial_link(&active, &log_dir, tag);

    SerialLogPaths { active }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;

    static TEST_GUARD: crate::env::mutation::TestEnvLock = crate::env::mutation::TestEnvLock::new();

    #[test]
    fn resolve_log_dir_uses_env() {
        let _guard = TEST_GUARD.lock().expect("guard");
        let temp = tempdir().expect("tempdir");
        crate::env::mutation::set_var("KAGIROI_LOG_DIR", temp.path());
        let resolved = resolve_log_dir();
        assert_eq!(resolved, temp.path());
        crate::env::mutation::remove_var("KAGIROI_LOG_DIR");
    }

    #[test]
    fn prune_old_serial_logs_removes_empty_logs() {
        let _guard = TEST_GUARD.lock().expect("guard");
        let temp = tempdir().expect("tempdir");
        let log_dir = temp.path();
        let empty = log_dir.join("serial.fifo-empty.log");
        let non_empty = log_dir.join("serial.fifo-keep.log");
        fs::write(&empty, "").expect("write empty");
        fs::write(&non_empty, "keep").expect("write keep");

        prune_old_serial_logs(log_dir);

        assert!(!empty.exists());
        assert!(non_empty.exists());
    }

    #[test]
    fn prune_old_serial_logs_enforces_byte_budget() {
        let _guard = TEST_GUARD.lock().expect("guard");
        let prev_count = std::env::var("KAGIROI_LOG_RETENTION").ok();
        let prev_bytes = std::env::var("KAGIROI_LOG_RETENTION_BYTES").ok();
        crate::env::mutation::set_var("KAGIROI_LOG_RETENTION", "20");
        crate::env::mutation::set_var("KAGIROI_LOG_RETENTION_BYTES", "8");

        let temp = tempdir().expect("tempdir");
        let log_dir = temp.path();
        let first = log_dir.join("serial.fifo-1.log");
        let second = log_dir.join("serial.fifo-2.log");
        let third = log_dir.join("serial.fifo-3.log");
        fs::write(&first, "1234567").expect("write first");
        thread::sleep(Duration::from_millis(1100));
        fs::write(&second, "1234567").expect("write second");
        thread::sleep(Duration::from_millis(1100));
        fs::write(&third, "1234567").expect("write third");

        prune_old_serial_logs(log_dir);

        assert!(!first.exists());
        assert!(!second.exists());
        assert!(third.exists());

        if let Some(value) = prev_count {
            crate::env::mutation::set_var("KAGIROI_LOG_RETENTION", value);
        } else {
            crate::env::mutation::remove_var("KAGIROI_LOG_RETENTION");
        }
        if let Some(value) = prev_bytes {
            crate::env::mutation::set_var("KAGIROI_LOG_RETENTION_BYTES", value);
        } else {
            crate::env::mutation::remove_var("KAGIROI_LOG_RETENTION_BYTES");
        }
    }
}
