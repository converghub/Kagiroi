//! Process-local custody of the persistent target QEMU children this run spawned.
//!
//! A target that `dev-loop --ensure-target` (or the cycle live phase) started in
//! this process is our child. Its exit must be observed through the retained
//! `Child` handle: `kill -0` keeps reporting an exited, unreaped child as live,
//! and a bare `waitpid` by PID could collect a different child after PID reuse.
//! The same custody record holds the run's serial input endpoint, so only the
//! run that owns the target can send it bounded input.
use super::*;
use anyhow::anyhow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Bounded serial input to the owned target. Implemented by the exact
/// socketpair session; the trait keeps this custody independent of QEMU code.
pub(super) trait OwnedTargetSerialInput: Send + Sync {
    fn write_bounded(&self, payload: &[u8], timeout: Duration) -> Result<()>;
    fn endpoint_binding_digest(&self) -> [u8; 32];
}

struct OwnedTargetProcess {
    run_id: String,
    process_start_identity: String,
    child: std::process::Child,
    exit: Option<String>,
    serial: Option<Arc<dyn OwnedTargetSerialInput>>,
}

fn registry() -> &'static Mutex<BTreeMap<u32, OwnedTargetProcess>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<u32, OwnedTargetProcess>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Exit observation for a PID this process owns, or `None` when it does not own it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OwnedTargetExit {
    Running,
    Exited(String),
}

fn lock_registry() -> std::sync::MutexGuard<'static, BTreeMap<u32, OwnedTargetProcess>> {
    // A panic elsewhere must not leave a spawned QEMU without custody: recover
    // the map instead of refusing to register, observe or kill.
    registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Take custody of a spawned target. A refused registration never leaves the
/// child running: it is killed and reaped before the error returns.
pub(super) fn register_owned_target_process(
    run_id: &str,
    process_start_identity: &str,
    mut child: std::process::Child,
    serial: Option<Arc<dyn OwnedTargetSerialInput>>,
) -> Result<()> {
    let pid = child.id();
    let mut registry = lock_registry();
    // An entry whose child this process already reaped only records a past
    // exit; the OS may hand the same PID to a new child, which replaces it.
    let still_owned = registry
        .get(&pid)
        .is_some_and(|existing| existing.exit.is_none());
    if still_owned {
        drop(registry);
        let _ = child.kill();
        let _ = child.wait();
        bail!("OWNED_TARGET_PROCESS_ALREADY_REGISTERED:{pid}");
    }
    registry.insert(
        pid,
        OwnedTargetProcess {
            run_id: run_id.to_string(),
            process_start_identity: process_start_identity.to_string(),
            child,
            exit: None,
            serial,
        },
    );
    Ok(())
}

/// Observe (and reap once) an owned child. The exit status is retained, so a
/// later observation of the same PID still reports the original exit.
pub(super) fn owned_target_exit(pid: u32) -> Option<OwnedTargetExit> {
    let mut registry = lock_registry();
    let owned = registry.get_mut(&pid)?;
    if let Some(exit) = owned.exit.as_ref() {
        return Some(OwnedTargetExit::Exited(exit.clone()));
    }
    match owned.child.try_wait() {
        Ok(Some(status)) => {
            let rendered = status.to_string();
            owned.exit = Some(rendered.clone());
            owned.serial = None;
            Some(OwnedTargetExit::Exited(rendered))
        }
        Ok(None) => Some(OwnedTargetExit::Running),
        Err(error) => {
            let rendered = format!("try_wait_failed:{error}");
            owned.exit = Some(rendered.clone());
            owned.serial = None;
            Some(OwnedTargetExit::Exited(rendered))
        }
    }
}

/// Failure cleanup for a target this run spawned: kill, reap and forget it.
pub(super) fn kill_and_reap_owned_target(pid: u32) {
    let owned = lock_registry().remove(&pid);
    if let Some(mut owned) = owned
        && owned.exit.is_none()
    {
        let _ = owned.child.kill();
        let _ = owned.child.wait();
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl OwnedTargetSerialInput
    for crate::qemu::run::persistent_target_serial::PersistentTargetSerialV1
{
    fn write_bounded(&self, payload: &[u8], timeout: Duration) -> Result<()> {
        crate::qemu::run::persistent_target_serial::PersistentTargetSerialV1::write_bounded(
            self, payload, timeout,
        )
    }
    fn endpoint_binding_digest(&self) -> [u8; 32] {
        crate::qemu::run::persistent_target_serial::PersistentTargetSerialV1::endpoint_binding_digest(self)
    }
}

/// Send bounded input to the serial endpoint of a target owned by `run_id`.
pub(super) fn owned_target_serial_write(
    run_id: &str,
    pid: u32,
    process_start_identity: &str,
    payload: &[u8],
    timeout: Duration,
) -> Result<()> {
    let serial = {
        let registry = lock_registry();
        let owned = registry
            .get(&pid)
            .ok_or_else(|| anyhow!("PERSISTENT_TARGET_SERIAL_INPUT_NOT_OWNED_BY_THIS_RUN"))?;
        if owned.run_id != run_id || owned.process_start_identity != process_start_identity {
            bail!("PERSISTENT_TARGET_SERIAL_INPUT_NOT_OWNED_BY_THIS_RUN");
        }
        if owned.exit.is_some() {
            bail!("PERSISTENT_TARGET_SERIAL_INPUT_PROCESS_EXITED");
        }
        owned
            .serial
            .clone()
            .ok_or_else(|| anyhow!("PERSISTENT_TARGET_SERIAL_INPUT_UNAVAILABLE"))?
    };
    serial.write_bounded(payload, timeout)
}

pub(super) fn owned_target_serial_endpoint_digest(pid: u32) -> Option<[u8; 32]> {
    let registry = lock_registry();
    registry
        .get(&pid)?
        .serial
        .as_ref()
        .map(|serial| serial.endpoint_binding_digest())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RecordingSerial(Mutex<Vec<u8>>);
    impl OwnedTargetSerialInput for RecordingSerial {
        fn write_bounded(&self, payload: &[u8], _timeout: Duration) -> Result<()> {
            self.0.lock().unwrap().extend_from_slice(payload);
            Ok(())
        }
        fn endpoint_binding_digest(&self) -> [u8; 32] {
            [7; 32]
        }
    }

    #[test]
    fn owned_child_exit_is_observed_without_zombie_and_serial_is_run_scoped() {
        let child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn child");
        let pid = child.id();
        let serial = Arc::new(RecordingSerial(Mutex::new(Vec::new())));
        register_owned_target_process("run-a", "start-a", child, Some(serial.clone()))
            .expect("register");
        assert_eq!(owned_target_exit(pid), Some(OwnedTargetExit::Running));
        assert_eq!(owned_target_serial_endpoint_digest(pid), Some([7; 32]));
        owned_target_serial_write(
            "run-a",
            pid,
            "start-a",
            b"route 0\n",
            Duration::from_secs(1),
        )
        .expect("owner write");
        assert_eq!(serial.0.lock().unwrap().as_slice(), b"route 0\n");
        // Another run, a restarted identity or an unknown PID never gets input.
        assert!(
            owned_target_serial_write("run-b", pid, "start-a", b"x", Duration::from_secs(1))
                .is_err()
        );
        assert!(
            owned_target_serial_write("run-a", pid, "start-b", b"x", Duration::from_secs(1))
                .is_err()
        );
        assert!(
            owned_target_serial_write("run-a", u32::MAX, "start-a", b"x", Duration::from_secs(1))
                .is_err()
        );
        assert_eq!(owned_target_exit(u32::MAX), None);
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let exit = loop {
            match owned_target_exit(pid) {
                Some(OwnedTargetExit::Exited(status)) => break status,
                _ if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                other => panic!("owned child did not exit: {other:?}"),
            }
        };
        assert!(exit.contains("signal"), "{exit}");
        // The retained status is stable and the serial endpoint is released.
        assert_eq!(owned_target_exit(pid), Some(OwnedTargetExit::Exited(exit)));
        assert!(
            owned_target_serial_write("run-a", pid, "start-a", b"x", Duration::from_secs(1))
                .is_err()
        );
    }

    #[test]
    fn registration_refusal_kills_the_child_and_a_reaped_entry_is_replaceable() {
        // Refusal: a PID this process still owns cannot be taken again. Model
        // the collision by keying a live holder under the newcomer's PID.
        let holder = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn holder");
        let newcomer = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn newcomer");
        let newcomer_pid = newcomer.id();
        lock_registry().insert(
            newcomer_pid,
            OwnedTargetProcess {
                run_id: "holder".to_string(),
                process_start_identity: "holder".to_string(),
                child: holder,
                exit: None,
                serial: None,
            },
        );
        let err = register_owned_target_process("run-d", "start-d", newcomer, None)
            .expect_err("a still-owned PID is refused");
        assert!(err.to_string().contains("ALREADY_REGISTERED"), "{err}");
        let newcomer_alive = unsafe { libc::kill(newcomer_pid as i32, 0) } == 0;
        assert!(
            !newcomer_alive,
            "a refused child is killed and reaped, not leaked"
        );
        kill_and_reap_owned_target(newcomer_pid);

        // Replacement: once the owned child exited and was reaped, the OS may
        // give its PID to a new child, which takes the entry over.
        let short = Command::new("true").spawn().expect("spawn short");
        let replacement = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn replacement");
        let replacement_pid = replacement.id();
        lock_registry().insert(
            replacement_pid,
            OwnedTargetProcess {
                run_id: "reaped".to_string(),
                process_start_identity: "reaped".to_string(),
                child: short,
                exit: None,
                serial: None,
            },
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while owned_target_exit(replacement_pid) == Some(OwnedTargetExit::Running) {
            assert!(Instant::now() < deadline, "short child did not exit");
            thread::sleep(Duration::from_millis(10));
        }
        register_owned_target_process("run-f", "start-f", replacement, None)
            .expect("a reaped entry is replaced by the new child");
        assert_eq!(
            owned_target_exit(replacement_pid),
            Some(OwnedTargetExit::Running)
        );
        kill_and_reap_owned_target(replacement_pid);
    }
}
