use std::ffi::OsStr;

#[cfg(test)]
static PROCESS_ENV_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
std::thread_local! {
    static PROCESS_ENV_TEST_LOCK_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Zero-sized aliases in separate test modules all acquire the same process-wide lock.
///
/// Rust tests share one process environment even when their module-local state is
/// otherwise isolated. A module-local mutex therefore cannot protect `set_var` from
/// a concurrent test in another module.
#[cfg(test)]
pub(crate) struct TestEnvLock;

#[cfg(test)]
pub(crate) struct TestEnvGuard {
    _guard: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl TestEnvGuard {
    fn new(guard: std::sync::MutexGuard<'static, ()>) -> Self {
        PROCESS_ENV_TEST_LOCK_HELD.with(|held| {
            assert!(
                !held.replace(true),
                "process environment test lock is not reentrant"
            );
        });
        Self { _guard: guard }
    }
}

#[cfg(test)]
impl Drop for TestEnvGuard {
    fn drop(&mut self) {
        PROCESS_ENV_TEST_LOCK_HELD.with(|held| {
            assert!(
                held.replace(false),
                "process environment test lock ownership was lost"
            );
        });
    }
}

#[cfg(test)]
impl TestEnvLock {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) fn lock(&self) -> std::sync::LockResult<TestEnvGuard> {
        assert!(
            !PROCESS_ENV_TEST_LOCK_HELD.with(std::cell::Cell::get),
            "process environment test lock is not reentrant"
        );
        match PROCESS_ENV_TEST_LOCK.lock() {
            Ok(guard) => Ok(TestEnvGuard::new(guard)),
            // A failed test must not cascade into unrelated environment tests.
            // The mutex still provides exclusion after recovering its guard.
            Err(poison) => Ok(TestEnvGuard::new(poison.into_inner())),
        }
    }

    pub(crate) fn try_lock(&self) -> std::sync::TryLockResult<TestEnvGuard> {
        if PROCESS_ENV_TEST_LOCK_HELD.with(std::cell::Cell::get) {
            return Err(std::sync::TryLockError::WouldBlock);
        }
        match PROCESS_ENV_TEST_LOCK.try_lock() {
            Ok(guard) => Ok(TestEnvGuard::new(guard)),
            Err(std::sync::TryLockError::WouldBlock) => Err(std::sync::TryLockError::WouldBlock),
            Err(std::sync::TryLockError::Poisoned(poison)) => {
                Ok(TestEnvGuard::new(poison.into_inner()))
            }
        }
    }
}

#[cfg(test)]
fn assert_process_env_test_lock_held() {
    assert!(
        PROCESS_ENV_TEST_LOCK_HELD.with(std::cell::Cell::get),
        "process environment mutation in a test requires TestEnvLock"
    );
}

pub(crate) fn set_var<K, V>(key: K, value: V)
where
    K: AsRef<OsStr>,
    V: AsRef<OsStr>,
{
    #[cfg(test)]
    assert_process_env_test_lock_held();
    // xtask mutates process environment only during single-process command
    // setup and test guards. Keep the Rust 2024 unsafe boundary centralized.
    unsafe {
        std::env::set_var(key, value);
    }
}

pub(crate) fn remove_var<K>(key: K)
where
    K: AsRef<OsStr>,
{
    #[cfg(test)]
    assert_process_env_test_lock_held();
    // See set_var: all process environment mutation flows through this module.
    unsafe {
        std::env::remove_var(key);
    }
}

#[cfg(test)]
mod tests {
    use super::TestEnvLock;
    use std::path::Path;

    fn visit_rust_sources(root: &Path, check: &mut impl FnMut(&Path, &str)) {
        for entry in std::fs::read_dir(root).expect("read source directory") {
            let entry = entry.expect("source directory entry");
            let path = entry.path();
            if path.is_dir() {
                visit_rust_sources(&path, check);
            } else if path.extension().and_then(|value| value.to_str()) == Some("rs") {
                let source = std::fs::read_to_string(&path).expect("read Rust source");
                check(&path, &source);
            }
        }
    }

    #[test]
    fn aliases_share_one_process_environment_lock() {
        static FIRST: TestEnvLock = TestEnvLock::new();
        static SECOND: TestEnvLock = TestEnvLock::new();

        let _first = FIRST.lock().expect("first process environment lock");
        assert!(
            matches!(SECOND.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
            "second alias must not acquire independently"
        );
    }

    #[test]
    fn repository_has_no_module_local_process_environment_mutex() {
        let root = crate::env::workspace_context::test_source_root().join("xtask/src");
        visit_rust_sources(&root, &mut |path, source| {
            for (index, line) in source.lines().enumerate() {
                let compact = line.split_whitespace().collect::<String>();
                let module_local_env_mutex = compact.starts_with("static")
                    && compact.contains("ENV")
                    && compact.contains("Mutex<")
                    && !compact.contains("PROCESS_ENV_TEST_LOCK");
                assert!(
                    !module_local_env_mutex,
                    "module-local process environment mutex at {}:{}; use TestEnvLock",
                    path.display(),
                    index + 1
                );
            }
        });
    }

    #[test]
    fn unlocked_process_environment_mutation_is_rejected() {
        let panic = std::panic::catch_unwind(|| super::set_var("KAGIROI_TEST_UNLOCKED_ENV", "1"));
        assert!(panic.is_err());
        assert!(std::env::var_os("KAGIROI_TEST_UNLOCKED_ENV").is_none());
    }
}
