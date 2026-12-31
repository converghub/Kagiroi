//! One QEMU child process, owned until it has been waited for.
use super::QemuChildLifecycleObservation;
use anyhow::Context as _;
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_WAIT: Duration = Duration::from_secs(3);
const CLEANUP_INCOMPLETE: &str = "QEMU_CHILD_CLEANUP_INCOMPLETE";

#[cfg(test)]
std::thread_local! {
    static FORCE_CLEANUP_TIMEOUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) struct QemuChildCommand {
    command: Command,
    require_process_start_identity: bool,
    lifecycle_observation: Option<Arc<QemuChildLifecycleObservation>>,
}

// A covered Cocoa window can otherwise put the guest to sleep halfway
// through a desktop operation. Keep the assertion bound to this child,
// including on QMP shutdown and on early returns from the runner.
#[cfg(target_os = "macos")]
struct DesktopActivity(Child);

#[cfg(target_os = "macos")]
impl Drop for DesktopActivity {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub(super) struct QemuChild {
    child: Child,
    #[cfg(target_os = "macos")]
    activity: Option<DesktopActivity>,
    process_id: u32,
    process_start_identity: Option<String>,
    terminal_status: Option<ExitStatus>,
    lifecycle_observation: Option<Arc<QemuChildLifecycleObservation>>,
}

impl QemuChildCommand {
    pub(super) fn new(command: Command) -> Self {
        Self {
            command,
            require_process_start_identity: false,
            lifecycle_observation: None,
        }
    }

    /// Reads the start time of the process from the OS, so that a later check
    /// cannot mistake a reused process id for this child.
    pub(super) fn require_process_start_identity(mut self) -> Self {
        self.require_process_start_identity = true;
        self
    }

    pub(super) fn with_lifecycle_observation(
        mut self,
        observation: Arc<QemuChildLifecycleObservation>,
    ) -> Self {
        self.lifecycle_observation = Some(observation);
        self
    }

    pub(super) fn spawn(mut self) -> anyhow::Result<QemuChild> {
        let child = self.command.spawn()?;
        if let Some(observation) = self.lifecycle_observation.as_ref() {
            observation.mark_spawned();
        }
        let process_id = child.id();
        let mut child = QemuChild {
            child,
            #[cfg(target_os = "macos")]
            activity: None,
            process_id,
            process_start_identity: None,
            terminal_status: None,
            lifecycle_observation: self.lifecycle_observation,
        };
        if self.require_process_start_identity {
            // On failure the child is dropped here, which stops and reaps it.
            child.process_start_identity = Some(process_start_identity(process_id)?);
        }
        Ok(child)
    }
}

impl QemuChild {
    #[cfg(target_os = "macos")]
    pub(super) fn keep_desktop_active(&mut self) {
        use std::process::Stdio;
        if self.activity.is_some() || self.terminal_status.is_some() {
            return;
        }
        // -w targets just the unreaped process we spawned. -i allows the
        // display to sleep. Do not change global defaults or wrap QEMU.
        match Command::new("/usr/bin/caffeinate")
            .env_clear()
            .args(["-i", "-w", &self.process_id.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
        {
            Ok(guard) => self.activity = Some(DesktopActivity(guard)),
            Err(err) => eprintln!("desktop: macOS の App Nap を抑制できませんでした ({err})"),
        }
    }

    pub(super) fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if let Some(status) = self.terminal_status {
            return Ok(Some(status));
        }
        let observed = self.child.try_wait()?;
        if let Some(status) = observed {
            self.terminal_status = Some(status);
            #[cfg(target_os = "macos")]
            drop(self.activity.take());
            if let Some(observation) = self.lifecycle_observation.as_ref() {
                observation.mark_terminal_observed();
            }
        }
        Ok(observed)
    }

    pub(super) fn kill(&mut self) -> std::io::Result<()> {
        if self.terminal_status.is_some() {
            return Ok(());
        }
        self.child.kill()
    }

    pub(super) fn exact_process_start_identity(&self) -> anyhow::Result<(u32, &str)> {
        let identity = self
            .process_start_identity
            .as_deref()
            .ok_or_else(|| start_identity_unavailable(self.process_id.to_string()))?;
        Ok((self.process_id, identity))
    }

    pub(super) fn terminate_and_wait_bounded(
        &mut self,
        timeout: Duration,
    ) -> std::io::Result<Option<ExitStatus>> {
        if let Some(status) = self.try_wait()? {
            return Ok(Some(status));
        }
        #[cfg(test)]
        if FORCE_CLEANUP_TIMEOUT.with(std::cell::Cell::get) {
            return Ok(None);
        }
        if let Err(kill_error) = self.kill() {
            if let Ok(Some(status)) = self.try_wait() {
                return Ok(Some(status));
            }
            return Err(kill_error);
        }
        self.wait_bounded(timeout)
    }

    pub(super) fn wait_bounded(
        &mut self,
        timeout: Duration,
    ) -> std::io::Result<Option<ExitStatus>> {
        let deadline = Instant::now() + timeout.min(MAX_WAIT);
        loop {
            if let Some(status) = self.try_wait()? {
                return Ok(Some(status));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) fn finish(mut self) -> anyhow::Result<ExitStatus> {
        if self.terminal_status.is_none()
            && !matches!(
                self.terminate_and_wait_bounded(Duration::from_secs(3)),
                Ok(Some(_))
            )
        {
            self.force_terminate_and_reap()?;
            anyhow::bail!(CLEANUP_INCOMPLETE);
        }
        self.terminal_status
            .context("QEMU child finished without a status")
    }

    fn force_terminate_and_reap(&mut self) -> std::io::Result<ExitStatus> {
        if let Some(status) = self.terminal_status {
            return Ok(status);
        }

        // This is the non-detaching rollback anchor after bounded cleanup
        // fails: signal once through the owned Child, then keep that same
        // ownership until wait confirms terminal/reaped state. The loop only
        // retries an interrupted owned wait; it never polls or re-signals by a
        // reusable PID.
        let child = &mut self.child;
        let _ = child.kill();
        let status = loop {
            match child.wait() {
                Ok(status) => break status,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        };
        self.terminal_status = Some(status);
        if let Some(observation) = self.lifecycle_observation.as_ref() {
            observation.mark_terminal_observed();
        }
        Ok(status)
    }
}

impl Drop for QemuChild {
    fn drop(&mut self) {
        if self.terminal_status.is_none()
            && !matches!(
                self.terminate_and_wait_bounded(Duration::from_secs(3)),
                Ok(Some(_))
            )
        {
            let _ = self.force_terminate_and_reap();
        }
    }
}

fn start_identity_unavailable(detail: String) -> anyhow::Error {
    anyhow::anyhow!("QEMU_PROCESS_START_IDENTITY_UNAVAILABLE:{detail}")
}

#[cfg(target_vendor = "apple")]
fn process_start_identity(process_id: u32) -> anyhow::Result<String> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let expected_size = std::mem::size_of::<libc::proc_bsdinfo>();
    let pid = i32::try_from(process_id)
        .map_err(|_| start_identity_unavailable(process_id.to_string()))?;
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            i32::try_from(expected_size).expect("proc_bsdinfo size fits i32"),
        )
    };
    if usize::try_from(read).ok() != Some(expected_size) {
        return Err(start_identity_unavailable(format!(
            "{process_id}:proc_pidinfo={read}"
        )));
    }
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != process_id {
        return Err(start_identity_unavailable(format!(
            "{process_id}:observed={}",
            info.pbi_pid
        )));
    }
    Ok(format!(
        "macos_proc_bsdinfo:{process_id}:{}:{}",
        info.pbi_start_tvsec, info.pbi_start_tvusec
    ))
}

#[cfg(target_os = "linux")]
fn process_start_identity(process_id: u32) -> anyhow::Result<String> {
    let stat = std::fs::read_to_string(format!("/proc/{process_id}/stat"))
        .map_err(|error| start_identity_unavailable(format!("{process_id}:{error}")))?;
    let command_end = stat.rfind(')').ok_or_else(|| {
        start_identity_unavailable(format!("{process_id}:missing-command-terminator"))
    })?;
    let fields = stat
        .get(command_end + 1..)
        .ok_or_else(|| start_identity_unavailable(format!("{process_id}:missing-fields")))?
        .split_whitespace()
        .collect::<Vec<_>>();
    let start_ticks = fields
        .get(19)
        .ok_or_else(|| start_identity_unavailable(format!("{process_id}:missing-starttime")))?;
    let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map_err(|error| start_identity_unavailable(format!("{process_id}:boot-id:{error}")))?;
    Ok(format!(
        "linux_proc_stat:{process_id}:{}:{start_ticks}",
        boot_id.trim()
    ))
}

#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "linux"))))]
fn process_start_identity(process_id: u32) -> anyhow::Result<String> {
    Err(start_identity_unavailable(format!(
        "{process_id}:unsupported-unix"
    )))
}

#[cfg(not(unix))]
fn process_start_identity(process_id: u32) -> anyhow::Result<String> {
    Err(start_identity_unavailable(format!(
        "{process_id}:unsupported-host"
    )))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sleeping_child() -> (QemuChild, Arc<QemuChildLifecycleObservation>) {
        let mut command = Command::new("/bin/sleep");
        command.arg("30");
        let observation = Arc::new(QemuChildLifecycleObservation::default());
        let child = QemuChildCommand::new(command)
            .with_lifecycle_observation(observation.clone())
            .require_process_start_identity()
            .spawn()
            .unwrap();
        (child, observation)
    }

    fn assert_reaped(process_id: u32, identity: &str) {
        assert_ne!(
            process_start_identity(process_id).ok().as_deref(),
            Some(identity)
        );
    }

    #[test]
    fn a_child_that_ends_keeps_its_status_and_has_no_start_identity_unless_asked() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 3"]);
        let mut child = QemuChildCommand::new(command).spawn().unwrap();
        assert!(child.exact_process_start_identity().is_err());
        let status = child.wait_bounded(Duration::from_secs(2)).unwrap().unwrap();
        assert_eq!(status.code(), Some(3));
        assert_eq!(child.finish().unwrap().code(), Some(3));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn desktop_activity_follows_only_the_owned_child_and_ends_with_it() {
        for normal_stop in [true, false] {
            let (mut child, _) = sleeping_child();
            assert!(child.activity.is_none());
            child.keep_desktop_active();
            let id = child.activity.as_ref().unwrap().0.id();
            let identity = process_start_identity(id).unwrap();
            child.keep_desktop_active();
            assert_eq!(child.activity.as_ref().unwrap().0.id(), id);
            if normal_stop {
                child.kill().unwrap();
                assert!(child.wait_bounded(MAX_WAIT).unwrap().is_some());
                child.keep_desktop_active();
                assert!(child.activity.is_none());
            }
            drop(child);
            assert_reaped(id, &identity);
        }
    }

    #[test]
    fn a_failed_start_and_an_unfinished_child_leave_no_process_behind() {
        let error = QemuChildCommand::new(Command::new("/nonexistent/qemu")).spawn();
        assert!(error.is_err());

        let (child, observation) = sleeping_child();
        let (process_id, identity) = child.exact_process_start_identity().unwrap();
        let identity = identity.to_string();
        assert_eq!(process_start_identity(process_id).unwrap(), identity);
        drop(child);
        assert_reaped(process_id, &identity);
        assert_eq!(observation.snapshot(), (true, true));
    }

    #[test]
    fn a_child_that_misses_the_time_limit_is_still_reaped_before_the_error() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FORCE_CLEANUP_TIMEOUT.with(|force| force.set(false));
            }
        }
        FORCE_CLEANUP_TIMEOUT.with(|force| force.set(true));
        let _reset = Reset;
        for finish in [true, false] {
            let (child, observation) = sleeping_child();
            let (process_id, identity) = child.exact_process_start_identity().unwrap();
            let identity = identity.to_string();
            if finish {
                let error = child.finish().unwrap_err();
                assert_eq!(error.to_string(), CLEANUP_INCOMPLETE);
            } else {
                drop(child);
            }
            assert_reaped(process_id, &identity);
            assert_eq!(observation.snapshot(), (true, true));
        }
    }
}
