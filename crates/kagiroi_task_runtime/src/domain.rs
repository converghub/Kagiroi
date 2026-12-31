//! Bounded host diagnostics. Seatbelt is deliberately not a broker execution class.
use crate::{TaskError, TaskSnapshotV1};
use kagiroi_host_admission::process_observation::{OwnedChild, WaitObservation};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

pub(crate) const SEATBELT_DOMAIN: &str = "host-sandbox-seatbelt-diagnostic";
pub(crate) const SUPERVISOR_SCHEMA: &str = "kagiroi.task.supervisor.v1";

pub(crate) fn rejected(reason: impl Into<String>) -> TaskError {
    TaskError::Rejected(reason.into())
}

fn bounded_cpu_seconds(requested: libc::rlim_t, inherited: libc::rlimit) -> libc::rlim_t {
    [inherited.rlim_cur, inherited.rlim_max]
        .into_iter()
        .filter(|limit| *limit != libc::RLIM_INFINITY)
        .fold(requested, |limit, inherited| limit.min(inherited))
}

#[derive(Clone, Serialize)]
pub(crate) struct CommandReceipt {
    pub argv: Vec<String>,
    pub exit_code: Option<i32>,
    pub outcome: String,
    pub elapsed_ms: u64,
    pub child_reaped: bool,
    pub child_started: bool,
    #[serde(skip)]
    pub stdout: Vec<u8>,
    #[serde(skip)]
    pub stderr: Vec<u8>,
    pub output_bytes_observed: u64,
    /// Which operation made the outcome `output_read_failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_failure: Option<String>,
    pub execution_domain: String,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub guest_actual: bool,
    pub supervisor: Option<Value>,
    /// Only the actual spawn/wait owner can construct this observation.
    /// Serialized receipt bytes never create a new release authority.
    #[serde(skip)]
    pub supervisor_wait: Option<WaitObservation>,
}

/// Parent-process ownership. Forked pre-exec descriptors must not prolong a
/// normally completed owner scope, or unlock the parent's lease from a child.
#[derive(Debug)]
pub(crate) struct RunLease {
    file: File,
    owner_pid: libc::pid_t,
}
impl Drop for RunLease {
    fn drop(&mut self) {
        if unsafe { libc::getpid() } == self.owner_pid {
            unsafe {
                libc::flock(std::os::fd::AsRawFd::as_raw_fd(&self.file), libc::LOCK_UN);
            }
        }
    }
}

/// This lease is not termination evidence. Unknown-effect receipts and holds
/// remain required even after owner scope exit. Abrupt process death can leave
/// a forked descriptor holding the lock until that child closes or execs.
pub(crate) fn run_lock(dir: &Path) -> Result<RunLease, TaskError> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join("run.lock"))
        .map_err(|e| rejected(e.to_string()))?;
    let metadata = f.metadata().map_err(|e| rejected(e.to_string()))?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(rejected("run_lock_identity_invalid"));
    }
    if unsafe {
        libc::flock(
            std::os::fd::AsRawFd::as_raw_fd(&f),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    } != 0
    {
        let error = std::io::Error::last_os_error();
        return Err(if error.kind() == std::io::ErrorKind::WouldBlock {
            TaskError::Busy
        } else {
            error.into()
        });
    }
    Ok(RunLease {
        file: f,
        owner_pid: unsafe { libc::getpid() },
    })
}

pub(crate) fn interpreter(program: &str) -> Result<(PathBuf, PathBuf), TaskError> {
    if !cfg!(target_os = "macos") {
        return Err(rejected("host_sandbox_platform_unsupported"));
    }
    if ![
        "/Library/Developer/CommandLineTools/usr/bin/python3",
        "/Applications/Xcode.app/Contents/Developer/usr/bin/python3",
    ]
    .contains(&program)
    {
        return Err(rejected("verification_program_not_permitted"));
    }
    let launcher = fs::canonicalize(program).map_err(|e| rejected(e.to_string()))?;
    let root = launcher
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "3.9"))
        .ok_or_else(|| rejected("python_framework_identity_invalid"))?
        .to_path_buf();
    // Apple's bin/python3.9 is a posix_spawn launcher. Bind the actual OS-owned
    // interpreter so the verifier never needs a process-fork allowance.
    let executable = fs::canonicalize(root.join("Resources/Python.app/Contents/MacOS/Python"))?;
    let meta = fs::metadata(&executable).map_err(|e| rejected(e.to_string()))?;
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(rejected("python_executable_not_os_owned"));
    }
    Ok((executable, root))
}

pub(crate) fn literal(path: &Path) -> Result<String, TaskError> {
    let s = path.to_str().ok_or_else(|| rejected("non_utf8_path"))?;
    if s.chars().any(char::is_control) {
        return Err(rejected("path_control_character"));
    }
    Ok(format!(
        "\"{}\"",
        s.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

pub(crate) fn verifier_command(
    snapshot: &TaskSnapshotV1,
    workspace: &Path,
    profile: &Path,
    deadline: Instant,
) -> Result<Command, TaskError> {
    let crate::TaskWorkV1::ExplicitPatch { verification, .. } = &snapshot.request.work else {
        return Err(rejected("python_verifier_requires_explicit_patch"));
    };
    let (exe, root) = interpreter(&verification.program)?;
    let args = &verification.args;
    if args.len() != 4
        || args[..3] != ["-I", "-S", "-B"]
        || !crate::patch::host_path_is_safe(&args[3])
    {
        return Err(rejected("verification_argv_not_permitted"));
    }
    let program = workspace.join(&args[3]);
    regular(&program, 1024 * 1024)?;
    let roots = [
        "/System/Library",
        "/usr/lib",
        "/System/Volumes/Preboot/Cryptexes/OS/System/Library",
        "/System/Volumes/Preboot/Cryptexes/OS/usr/lib",
    ];
    let mut sb = format!(
        "(version 1)\n(deny default)\n(allow process-exec (literal {}))\n(allow file-read* (subpath {}) (subpath {}) (literal \"/\") (literal \"/dev/null\") (literal \"/dev/urandom\")",
        literal(&exe)?,
        literal(&root)?,
        literal(workspace)?
    );
    for p in roots {
        sb.push_str(&format!(" (subpath {})", literal(Path::new(p))?));
    }
    sb.push_str(")\n(allow file-read-metadata");
    for p in root.ancestors().chain(workspace.ancestors()) {
        sb.push_str(&format!(" (literal {})", literal(p)?));
    }
    sb.push_str(")\n(allow sysctl-read (sysctl-name \"security.mac.lockdown_mode_state\") (sysctl-name \"kern.bootargs\"))\n");
    // No file write, fork, network, Mach lookup, other process exec or home access.
    write_new(profile, sb.as_bytes())?;
    let mut argv = vec![
        "/usr/bin/sandbox-exec".to_string(),
        "-f".to_string(),
        profile.to_string_lossy().into_owned(),
        exe.to_string_lossy().into_owned(),
    ];
    argv.extend(args.clone());
    let spec = json!({"argv":argv,"timeout_ms":deadline.saturating_duration_since(Instant::now()).as_millis() as u64,"receipt":profile.with_extension("supervisor.json")});
    let mut cmd = Command::new(exe);
    cmd.args(["-I", "-S", "-B", "-c", include_str!("supervisor.py")])
        .arg(spec.to_string())
        .current_dir(workspace);
    clean_env(&mut cmd);
    Ok(cmd)
}

pub(crate) fn clean_env(cmd: &mut Command) {
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/var/empty")
        .env("LC_ALL", "C")
        .env("TMPDIR", "/var/empty")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ATTR_NOSYSTEM", "1");
}

pub(crate) fn git_command(cwd: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("/usr/bin/git");
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "init.templateDir=",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.attributesFile=/dev/null",
    ])
    .args(args)
    .current_dir(cwd);
    clean_env(&mut cmd);
    cmd
}

/// `/bin/sh -c <script> sh /usr/bin/git <args>...`: a fixed script of the
/// runtime over the fixed git, with the clean environment of
/// [`git_command`]. The script gives each git it runs the same configuration
/// as [`git_command`] (`crate::tree_clone::CHECK_CLONE_SCRIPT`).
pub(crate) fn git_script_command(cwd: &Path, script: &str, args: &[&str]) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", script, "sh", "/usr/bin/git"])
        .args(args)
        .current_dir(cwd);
    clean_env(&mut cmd);
    cmd
}

pub(crate) fn execute(
    cmd: Command,
    deadline: Instant,
    cap: u64,
    cancel: impl Fn() -> bool,
    domain: &str,
) -> Result<CommandReceipt, TaskError> {
    execute_with_live(cmd, deadline, cap, cancel, domain, None)
}

/// Resource-owner check at the actual launch frontier, after cancellation,
/// deadline and output preparation. The hook carries no completion proof.
pub(crate) fn execute_with_start(
    cmd: Command,
    deadline: Instant,
    cap: u64,
    cancel: impl Fn() -> bool,
    domain: &str,
    before_spawn: &mut dyn FnMut(&Command) -> Result<(), TaskError>,
) -> Result<CommandReceipt, TaskError> {
    execute_transport_started(
        cmd,
        deadline,
        cap,
        cancel,
        domain,
        None,
        |_, _, _| Ok(()),
        Some(before_spawn),
    )
}

/// Owns every resource that can outlive command execution. Unwinding or a
/// reader-spawn failure must not detach the child/readers from the runner lease.
/// Waiting the direct child is not a claim of descendant containment.
struct ChildOwner {
    child: OwnedChild,
    parent_liveness: Option<ChildStdin>,
    supervised: bool,
    reaped: bool,
    finished: Arc<AtomicBool>,
    stdout: Option<std::thread::JoinHandle<Vec<u8>>>,
    stderr: Option<std::thread::JoinHandle<Vec<u8>>>,
}

impl ChildOwner {
    fn new(mut child: OwnedChild, supervised: bool, finished: Arc<AtomicBool>) -> Self {
        Self {
            parent_liveness: child.take_stdin(),
            child,
            supervised,
            reaped: false,
            finished,
            stdout: None,
            stderr: None,
        }
    }

    fn stop_and_wait(&mut self) -> std::io::Result<ExitStatus> {
        drop(self.parent_liveness.take());
        if self.supervised {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match self.child.try_wait() {
                    Ok(Some(status)) => {
                        self.reaped = true;
                        return Ok(status.status());
                    }
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Ok(None) | Err(_) => break,
                }
            }
        }
        let _ = self.child.kill();
        let status = self.child.wait();
        self.reaped = status.is_ok();
        status.map(|observation| observation.status())
    }

    fn drain_readers(&mut self) -> (Result<Vec<u8>, ()>, Result<Vec<u8>, ()>) {
        fn join(handle: Option<std::thread::JoinHandle<Vec<u8>>>) -> Result<Vec<u8>, ()> {
            match handle.map(|handle| handle.join()) {
                None => Ok(Vec::new()),
                Some(Ok(bytes)) => Ok(bytes),
                Some(Err(payload)) => {
                    // A panic payload can itself have a panicking destructor.
                    // Cleanup during unwind must not run it and double-panic.
                    std::mem::forget(payload);
                    Err(())
                }
            }
        }
        self.finished.store(true, Ordering::SeqCst);
        // Join BOTH before propagating either panic. No handle escapes the owner.
        let stdout = join(self.stdout.take());
        let stderr = join(self.stderr.take());
        (stdout, stderr)
    }

    fn join_readers(&mut self) -> Result<(Vec<u8>, Vec<u8>), TaskError> {
        let (stdout, stderr) = self.drain_readers();
        Ok((
            stdout.map_err(|_| rejected("stdout_reader_failed"))?,
            stderr.map_err(|_| rejected("stderr_reader_failed"))?,
        ))
    }
}

impl Drop for ChildOwner {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.stop_and_wait();
        }
        drop(self.parent_liveness.take());
        // No error formatting or panic-payload destructor runs during Drop.
        let _ = self.drain_readers();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReaderSetup {
    Stdout,
    Stderr,
    Ready,
}

/// As [`execute`], and while the child runs its stdout is also appended to
/// `live` (a Task-private file, display only: not an artifact, not verified,
/// removed by the caller once the receipt and artifacts are recorded).
pub(crate) fn execute_with_live(
    cmd: Command,
    deadline: Instant,
    cap: u64,
    cancel: impl Fn() -> bool,
    domain: &str,
    live: Option<&Path>,
) -> Result<CommandReceipt, TaskError> {
    execute_with_live_setup(cmd, deadline, cap, cancel, domain, live, |_, _| Ok(()))
}

/// Record the supervisor's identity after spawn. A gated payload lifecycle
/// receives its single start byte only once the record and both readers are
/// ready. Dropping the owner before that closes the pipe without releasing it.
pub(crate) fn execute_with_spawn_record(
    cmd: Command,
    deadline: Instant,
    cap: u64,
    cancel: impl Fn() -> bool,
    mut on_spawn: impl FnMut(u32) -> std::io::Result<()>,
) -> Result<CommandReceipt, TaskError> {
    execute_transport(
        cmd,
        deadline,
        cap,
        cancel,
        crate::cargo_domain::TREE_DOMAIN,
        None,
        |stage, pid, release| match (stage, release) {
            (ReaderSetup::Stdout, _) => on_spawn(pid),
            (ReaderSetup::Ready, Some(pipe)) => std::io::Write::write_all(pipe, b"1"),
            _ => Ok(()),
        },
    )
}

fn execute_with_live_setup(
    cmd: Command,
    deadline: Instant,
    cap: u64,
    cancel: impl Fn() -> bool,
    domain: &str,
    live: Option<&Path>,
    mut setup: impl FnMut(ReaderSetup, u32) -> std::io::Result<()>,
) -> Result<CommandReceipt, TaskError> {
    execute_transport(cmd, deadline, cap, cancel, domain, live, |stage, pid, _| {
        setup(stage, pid)
    })
}

/// The first reason an output stream could not be read to its end (the
/// outcome `output_read_failed`).
#[derive(Default)]
struct OutputFailure(std::sync::Mutex<Option<String>>);

impl OutputFailure {
    fn set(&self, cause: String) {
        let mut slot = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot.get_or_insert(cause);
    }

    fn get(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn is_set(&self) -> bool {
        self.get().is_some()
    }
}

fn io_cause(operation: &str, error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(errno) => format!("{operation}:errno={errno}"),
        None => format!("{operation}:{:?}", error.kind()),
    }
}

/// The same drain runs in command reader threads and deterministic stream tests.
struct OutputReader {
    cap: u64,
    observed: Arc<AtomicU64>,
    exceeded: Arc<AtomicBool>,
    failed: Arc<OutputFailure>,
    finished: Arc<AtomicBool>,
}

impl OutputReader {
    fn drain(self, mut input: impl Read, mut mirror: Option<File>) -> Vec<u8> {
        let Self {
            cap,
            observed,
            exceeded,
            failed,
            finished,
        } = self;
        let mut bytes = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            // An EAGAIN obtained before child completion cannot prove that
            // the finished stream still lacks EOF. Observe completion before
            // this read, so a concurrent transition gets a fresh read without
            // extending the deadline or waiting for an escaped writer.
            let finished_before_read = finished.load(Ordering::SeqCst);
            match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    let before = observed.fetch_add(n as u64, Ordering::SeqCst);
                    let keep = cap.saturating_sub(before).min(n as u64) as usize;
                    bytes.extend_from_slice(&buffer[..keep]);
                    if let Some(file) = mirror.as_mut() {
                        // Best effort: a failed mirror write only stops the live view.
                        if std::io::Write::write_all(file, &buffer[..keep]).is_err() {
                            mirror = None;
                        }
                    }
                    if before.saturating_add(n as u64) > cap {
                        exceeded.store(true, Ordering::SeqCst);
                        if finished.load(Ordering::SeqCst) {
                            break;
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if finished_before_read {
                        break;
                    }
                    if !finished.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                Err(error) => {
                    failed.set(io_cause("pipe_read", &error));
                    break;
                }
            }
        }
        bytes
    }
}

fn execute_transport(
    cmd: Command,
    deadline: Instant,
    cap: u64,
    cancel: impl Fn() -> bool,
    domain: &str,
    live: Option<&Path>,
    setup: impl FnMut(ReaderSetup, u32, Option<&mut ChildStdin>) -> std::io::Result<()>,
) -> Result<CommandReceipt, TaskError> {
    execute_transport_started(cmd, deadline, cap, cancel, domain, live, setup, None)
}

fn execute_transport_started(
    mut cmd: Command,
    deadline: Instant,
    cap: u64,
    cancel: impl Fn() -> bool,
    domain: &str,
    live: Option<&Path>,
    mut setup: impl FnMut(ReaderSetup, u32, Option<&mut ChildStdin>) -> std::io::Result<()>,
    launch_check: Option<&mut dyn FnMut(&Command) -> Result<(), TaskError>>,
) -> Result<CommandReceipt, TaskError> {
    let tree_supervised = crate::cargo_domain::tree_supervised_domain(domain);
    let supervised = domain == SEATBELT_DOMAIN || tree_supervised;
    let supervisor_schema = if tree_supervised {
        crate::cargo_domain::TREE_SUPERVISOR_SCHEMA
    } else {
        SUPERVISOR_SCHEMA
    };
    let supervisor_spec: Option<Value> = if supervised {
        Some(
            serde_json::from_str(
                &cmd.get_args()
                    .last()
                    .ok_or_else(|| rejected("supervisor_spec_missing"))?
                    .to_string_lossy(),
            )
            .map_err(|e| rejected(e.to_string()))?,
        )
    } else {
        None
    };
    let argv: Vec<String> = std::iter::once(cmd.get_program().to_string_lossy().into_owned())
        .chain(cmd.get_args().map(|a| a.to_string_lossy().into_owned()))
        .collect();
    let before_spawn = if cancel() {
        Some("cancelled")
    } else if Instant::now() >= deadline {
        Some("timed_out")
    } else {
        None
    };
    if let Some(outcome) = before_spawn {
        return Ok(CommandReceipt {
            argv,
            exit_code: None,
            outcome: outcome.into(),
            elapsed_ms: 0,
            child_reaped: true,
            child_started: false,
            stdout: Vec::new(),
            stderr: Vec::new(),
            output_bytes_observed: 0,
            output_failure: None,
            execution_domain: domain.into(),
            acceptance_eligible: false,
            release_proof: false,
            guest_actual: false,
            supervisor: None,
            supervisor_wait: None,
        });
    }
    cmd.stdin(if supervised {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    // A finite RLIMIT_CPU inherited through exec prevents HVF from
    // leaving the first guest instruction on Apple silicon. The embedded
    // owner supervisor measures per-process CPU on its tree samples instead.
    let watch_cpu = supervisor_spec
        .as_ref()
        .is_some_and(|s| s["owner_boot_cpu_watch"] == true);
    if watch_cpu
        && (domain != crate::cargo_domain::TREE_DOMAIN
            || !cfg!(all(target_os = "macos", target_arch = "aarch64"))
            || cmd.get_args().nth(4)
                != Some(std::ffi::OsStr::new(include_str!("supervisor_tree.py"))))
    {
        return Err(rejected("owner_boot_supervisor_invalid"));
    }
    let cpu_seconds = deadline
        .saturating_duration_since(Instant::now())
        .as_secs()
        .saturating_add(1);
    unsafe {
        cmd.pre_exec(move || {
            let mut inherited = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::getrlimit(libc::RLIMIT_CPU, &mut inherited) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if watch_cpu {
                // Never lift an existing restriction or launch a guest
                // known to be unable to progress under it.
                if inherited.rlim_cur != libc::RLIM_INFINITY
                    || inherited.rlim_max != libc::RLIM_INFINITY
                {
                    return Err(std::io::Error::from_raw_os_error(libc::ENOTSUP));
                }
                return Ok(());
            }
            // Never raise either inherited limit. Nested bootstrap workers
            // can request a later deadline than their enclosing supervisor.
            let seconds = bounded_cpu_seconds(cpu_seconds, inherited);
            let cpu = libc::rlimit {
                rlim_cur: seconds,
                rlim_max: seconds,
            };
            if libc::setrlimit(libc::RLIMIT_CPU, &cpu) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // Opened before the child exists: a failure here leaves nothing running.
    let mirror = match live {
        Some(path) => Some(
            OpenOptions::new()
                .append(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(path)
                .map_err(|e| rejected(format!("live_output_unavailable:{e}")))?,
        ),
        None => None,
    };
    // Allocate shared reader state before a child exists.
    let observed = Arc::new(AtomicU64::new(0));
    let exceeded = Arc::new(AtomicBool::new(false));
    let read_failed = Arc::new(OutputFailure::default());
    let finished = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    if let Some(before_spawn) = launch_check {
        before_spawn(&cmd)?;
    }
    let child =
        OwnedChild::spawn(&mut cmd).map_err(|e| rejected(format!("command_spawn_failed:{e}")))?;
    // Spawn has projected the command's descriptors. Release their parent slots before waiting.
    drop(cmd);
    let mut owner = ChildOwner::new(child, supervised, finished.clone());
    let reader = |input: Box<dyn Read + Send>, mirror: Option<File>| {
        let reader = OutputReader {
            cap,
            observed: observed.clone(),
            exceeded: exceeded.clone(),
            failed: read_failed.clone(),
            finished: finished.clone(),
        };
        std::thread::Builder::new().spawn(move || reader.drain(input, mirror))
    };
    let stdout_pipe = owner
        .child
        .take_stdout()
        .ok_or_else(|| rejected("stdout_pipe_missing"))?;
    let stderr_pipe = owner
        .child
        .take_stderr()
        .ok_or_else(|| rejected("stderr_pipe_missing"))?;
    for fd in [
        std::os::fd::AsRawFd::as_raw_fd(&stdout_pipe),
        std::os::fd::AsRawFd::as_raw_fd(&stderr_pipe),
    ] {
        if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(rejected("output_nonblocking_failed"));
        }
    }
    setup(ReaderSetup::Stdout, owner.child.id(), None)
        .map_err(|e| rejected(format!("stdout_reader_spawn_failed:{e}")))?;
    owner.stdout = Some(
        reader(Box::new(stdout_pipe), mirror)
            .map_err(|e| rejected(format!("stdout_reader_spawn_failed:{e}")))?,
    );
    setup(ReaderSetup::Stderr, owner.child.id(), None)
        .map_err(|e| rejected(format!("stderr_reader_spawn_failed:{e}")))?;
    owner.stderr = Some(
        reader(Box::new(stderr_pipe), None)
            .map_err(|e| rejected(format!("stderr_reader_spawn_failed:{e}")))?,
    );
    let release = if supervisor_spec
        .as_ref()
        .is_some_and(|spec| spec["wait_for_spawn_record"] == true)
    {
        Some(
            owner
                .parent_liveness
                .as_mut()
                .ok_or_else(|| rejected("spawn_record_pipe_missing"))?,
        )
    } else {
        None
    };
    setup(ReaderSetup::Ready, owner.child.id(), release)
        .map_err(|e| rejected(format!("reader_setup_failed:{e}")))?;
    let mut outcome = "exited";
    let status = loop {
        let abort = if cancel() {
            Some("cancelled")
        } else if read_failed.is_set() {
            Some("output_read_failed")
        } else if exceeded.load(Ordering::SeqCst) {
            Some("output_budget_exceeded")
        } else if Instant::now() >= deadline {
            Some("timed_out")
        } else {
            None
        };
        if let Some(reason) = abort {
            outcome = reason;
            break owner.stop_and_wait();
        }
        match owner.child.try_wait() {
            Ok(Some(status)) => {
                owner.reaped = true;
                break Ok(status.status());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => {
                let _ = owner.stop_and_wait();
                break Err(e);
            }
        }
    };
    let (stdout, stderr) = owner.join_readers()?;
    let status = status.map_err(|e| rejected(e.to_string()))?;
    if exceeded.load(Ordering::SeqCst) {
        outcome = "output_budget_exceeded";
    }
    let output_failure = read_failed.get();
    if output_failure.is_some() {
        outcome = "output_read_failed";
    }
    let mut child_reaped = true;
    let expected_argv = supervisor_spec.as_ref().map(|spec| spec["argv"].clone());
    let supervisor = if let Some(spec) = supervisor_spec {
        let path = spec["receipt"]
            .as_str()
            .ok_or_else(|| rejected("supervisor_receipt_path"))?;
        let result = regular(Path::new(path), 65536).and_then(|bytes| {
            serde_json::from_slice::<Value>(&bytes).map_err(|e| rejected(e.to_string()))
        });
        match result {
            Ok(receipt) => {
                child_reaped = status.success()
                    && (receipt.get("cpu_watch").is_some() == watch_cpu)
                    && (!watch_cpu
                        || receipt["limits"]["cpu_seconds"].as_u64()
                            == spec["timeout_ms"]
                                .as_u64()
                                .map(|ms| ms.div_ceil(1000).max(1)))
                    && supervisor_termination_confirmed(&receipt, supervisor_schema, &spec["argv"]);
                if !child_reaped {
                    outcome = "outcome_unknown";
                }
                // Preserve the producer's evidence, including invalid/legacy fields.
                Some(receipt)
            }
            Err(_) => {
                child_reaped = false;
                outcome = "outcome_unknown";
                Some(json!({"argv":spec["argv"],"child_reaped":false,
                    "error":"supervisor_cleanup_unknown"}))
            }
        }
    } else {
        None
    };
    let exit_code = if !child_reaped {
        None
    } else if let Some(ref receipt) = supervisor {
        receipt["exit_code"]
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
    } else {
        status.code()
    };
    if outcome == "exited" {
        if let Some(ref result) = supervisor {
            outcome = result["outcome"].as_str().unwrap_or("outcome_unknown");
        }
    }
    // Bind the command identity to the launch spec, never unvalidated raw output.
    let argv = expected_argv
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| rejected(e.to_string()))?
        .unwrap_or(argv);
    Ok(CommandReceipt {
        argv,
        exit_code,
        outcome: outcome.into(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        child_reaped,
        child_started: true,
        stdout,
        stderr,
        output_bytes_observed: observed.load(Ordering::SeqCst),
        output_failure,
        execution_domain: domain.into(),
        acceptance_eligible: false,
        release_proof: false,
        guest_actual: false,
        supervisor,
        supervisor_wait: owner.child.observation().cloned(),
    })
}

/// Validate current producer evidence without upgrading legacy observations.
/// This confirms only the producer's stated scope and is not containment proof.
pub(crate) use kagiroi_host_admission::termination::supervisor_termination_confirmed;

pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), TaskError> {
    use std::io::Write;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| rejected(e.to_string()))?;
    f.write_all(bytes)
        .and_then(|()| crate::durable::sync(&f))
        .map_err(|e| rejected(e.to_string()))?;
    File::open(path.parent().ok_or_else(|| rejected("missing_parent"))?)
        .and_then(|f| crate::durable::sync(&f))
        .map_err(|e| rejected(e.to_string()))
}

/// Reads a regular file, bounded. The open never follows a symlink and never
/// blocks (`O_NONBLOCK`: a FIFO left by an agent or a test opens at once and is
/// then refused as not a regular file); reads of a regular file are unaffected.
pub(crate) fn regular(path: &Path, max: u64) -> Result<Vec<u8>, TaskError> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| rejected(e.to_string()))?;
    let meta = f.metadata().map_err(|e| rejected(e.to_string()))?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > max {
        return Err(rejected("artifact_file_identity_invalid"));
    }
    let mut bytes = Vec::new();
    f.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| rejected(e.to_string()))?;
    if bytes.len() as u64 > max {
        return Err(rejected("artifact_size_exceeded"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod output_reader_tests {
    use super::*;

    enum ReadStep {
        Bytes(&'static [u8]),
        FinishWouldBlock,
        WouldBlock,
        Error(i32),
        Eof,
    }

    struct ScriptedRead {
        steps: std::vec::IntoIter<ReadStep>,
        finished: Arc<AtomicBool>,
        reads: Arc<AtomicU64>,
    }

    impl Read for ScriptedRead {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            match self.steps.next().expect("unexpected extra stream read") {
                ReadStep::Bytes(bytes) => {
                    assert!(bytes.len() <= buffer.len());
                    buffer[..bytes.len()].copy_from_slice(bytes);
                    Ok(bytes.len())
                }
                ReadStep::FinishWouldBlock => {
                    // Reproduce the exact interleaving without timing: this
                    // read began before completion but returns its old EAGAIN
                    // after the owner has published completion.
                    assert!(!self.finished.swap(true, Ordering::SeqCst));
                    Err(std::io::Error::from_raw_os_error(libc::EAGAIN))
                }
                ReadStep::WouldBlock => Err(std::io::Error::from_raw_os_error(libc::EAGAIN)),
                ReadStep::Error(errno) => Err(std::io::Error::from_raw_os_error(errno)),
                ReadStep::Eof => Ok(0),
            }
        }
    }

    struct DrainResult {
        bytes: Vec<u8>,
        observed: u64,
        exceeded: bool,
        failed: Option<String>,
        reads: u64,
    }

    fn drain(steps: Vec<ReadStep>, cap: u64) -> DrainResult {
        let observed = Arc::new(AtomicU64::new(0));
        let exceeded = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(OutputFailure::default());
        let finished = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicU64::new(0));
        let reader = OutputReader {
            cap,
            observed: observed.clone(),
            exceeded: exceeded.clone(),
            failed: failed.clone(),
            finished: finished.clone(),
        };
        let input = ScriptedRead {
            steps: steps.into_iter(),
            finished,
            reads: reads.clone(),
        };
        DrainResult {
            bytes: reader.drain(input, None),
            observed: observed.load(Ordering::SeqCst),
            exceeded: exceeded.load(Ordering::SeqCst),
            failed: failed.get(),
            reads: reads.load(Ordering::SeqCst),
        }
    }

    /// The end of the child is not the end of its output: what it wrote before
    /// it ended is read, up to the cap, and a read error is kept.
    #[test]
    fn output_written_before_the_child_ended_is_read_up_to_the_cap() {
        let result = drain(
            vec![
                ReadStep::FinishWouldBlock,
                ReadStep::Bytes(b"last"),
                ReadStep::WouldBlock,
            ],
            16,
        );
        assert_eq!((result.bytes.as_slice(), result.reads), (&b"last"[..], 3));
        assert_eq!((result.exceeded, result.failed), (false, None));
        let result = drain(
            vec![ReadStep::FinishWouldBlock, ReadStep::Bytes(b"too-large")],
            3,
        );
        assert_eq!((result.bytes.as_slice(), result.reads), (&b"too"[..], 2));
        assert_eq!((result.exceeded, result.observed), (true, 9));
        let result = drain(
            vec![ReadStep::FinishWouldBlock, ReadStep::Error(libc::EIO)],
            16,
        );
        assert!(result.failed.is_some());
        assert!(drain(vec![ReadStep::Eof], 16).failed.is_none());
    }
}

/// A receipt of a supervised tree that ended well.
#[cfg(test)]
pub(crate) fn valid_tree_receipt() -> Value {
    json!({
        "schema":crate::cargo_domain::TREE_SUPERVISOR_SCHEMA, "argv":["/usr/bin/true"],
        "pid":100, "pgid":100, "child_reaped":true, "outcome":"exited",
        "exit_code":0, "signal":null, "acceptance_eligible":false, "release_proof":false,
        "hard_memory_limit_claim":false, "host_descendant_containment_claim":false,
        "containment":"process_group_plus_sampled_descendants",
        "observation_complete":true, "observation_errors":[],
        "survivors_after_stop":[], "survivors_after_stop_count":0,
        "unknown_after_stop":[], "unknown_after_stop_count":0,
        "descendants_observed":0, "resident_memory_stop_threshold_bytes":1024,
        "peak_observed_tree_resident_bytes":0, "sampling_interval_ms":20,
        "stopped_descendants":[], "stopped_descendants_count":0,
        "descendants_alive_after_exit":[], "descendants_alive_after_exit_count":0,
        "escaped_descendants_killed":0,
        "limits":{"cpu_seconds":1,"fsize_bytes":1024,"core_bytes":0,"nofile":128}
    })
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn cpu_limit_preserves_inherited_bounds() {
        for (requested, soft, hard, expected) in [
            (30, 29, 29, 29),
            (30, 2, 5, 2),
            (1, 2, 5, 1),
            (30, 0, 5, 0),
            (30, libc::RLIM_INFINITY, 5, 5),
            (30, 2, libc::RLIM_INFINITY, 2),
            (30, libc::RLIM_INFINITY, libc::RLIM_INFINITY, 30),
        ] {
            assert_eq!(
                bounded_cpu_seconds(
                    requested,
                    libc::rlimit {
                        rlim_cur: soft,
                        rlim_max: hard,
                    }
                ),
                expected
            );
        }
    }

    // Called only after fork; use async-signal-safe libc operations, no panic.
    unsafe fn child_pipe_byte(fd: i32, write: bool) {
        let mut byte = 1u8;
        loop {
            let count = if write {
                unsafe { libc::write(fd, (&byte as *const u8).cast(), 1) }
            } else {
                unsafe { libc::read(fd, (&mut byte as *mut u8).cast(), 1) }
            };
            if count == 1 {
                return;
            }
            if count < 0 && unsafe { *libc::__error() } == libc::EINTR {
                continue;
            }
            unsafe {
                libc::_exit(2);
            }
        }
    }

    fn reap_fork_fixture(pid: libc::pid_t) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut status = 0;
            let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if result == pid {
                assert_eq!(status, 0);
                return;
            }
            if result < 0 {
                assert_eq!(
                    std::io::Error::last_os_error().kind(),
                    std::io::ErrorKind::Interrupted
                );
            }
            if Instant::now() >= deadline {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                    loop {
                        let result = libc::waitpid(pid, &mut status, 0);
                        if result == pid {
                            break;
                        }
                        if result < 0
                            && std::io::Error::last_os_error().kind()
                                != std::io::ErrorKind::Interrupted
                        {
                            break;
                        }
                    }
                }
                panic!("fork fixture exceeded cleanup deadline");
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn owner_drop_releases_run_lease_despite_inherited_pre_exec_descriptor() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let lease = run_lock(&root).unwrap();
        assert!(matches!(run_lock(&root), Err(TaskError::Busy)));
        let mut pipe = [-1; 2];
        assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            // A forked child before exec retains every open-file description.
            // Only async-signal-safe libc operations occur on this side.
            unsafe {
                libc::close(pipe[1]);
                child_pipe_byte(pipe[0], false);
                libc::_exit(0);
            }
        }
        unsafe {
            libc::close(pipe[0]);
        }
        drop(lease);
        let next = run_lock(&root);
        // Reap before asserting so a red regression never strands the child.
        unsafe {
            let byte = 1u8;
            libc::write(pipe[1], (&byte as *const u8).cast(), 1);
            libc::close(pipe[1]);
        }
        reap_fork_fixture(pid);
        assert!(
            next.is_ok(),
            "parent scope ended but inherited FD retained lease: {next:?}"
        );
        assert!(
            matches!(run_lock(&root), Err(TaskError::Busy)),
            "old child exit released new owner"
        );
        drop(next);
        assert!(run_lock(&root).is_ok());
    }

    #[test]
    fn inherited_child_drop_cannot_unlock_parent_run_lease() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let lease = run_lock(&root).unwrap();
        let mut ready = [-1; 2];
        let mut finish = [-1; 2];
        assert_eq!(unsafe { libc::pipe(ready.as_mut_ptr()) }, 0);
        assert_eq!(unsafe { libc::pipe(finish.as_mut_ptr()) }, 0);
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            // RunLease/File drop performs getpid/close only in this child.
            drop(lease);
            unsafe {
                libc::close(ready[0]);
                libc::close(finish[1]);
                child_pipe_byte(ready[1], true);
                child_pipe_byte(finish[0], false);
                libc::_exit(0);
            }
        }
        unsafe {
            libc::close(ready[1]);
            libc::close(finish[0]);
        }
        let mut poll = libc::pollfd {
            fd: ready[0],
            events: libc::POLLIN,
            revents: 0,
        };
        let observed = unsafe { libc::poll(&mut poll, 1, 2000) } == 1;
        let still_owned = matches!(run_lock(&root), Err(TaskError::Busy));
        unsafe {
            let byte = 1u8;
            libc::write(finish[1], (&byte as *const u8).cast(), 1);
            libc::close(finish[1]);
            libc::close(ready[0]);
        }
        reap_fork_fixture(pid);
        assert!(observed, "child drop acknowledgement missing");
        assert!(still_owned, "child drop unlocked parent");
        assert!(matches!(run_lock(&root), Err(TaskError::Busy)));
        drop(lease);
        assert!(run_lock(&root).is_ok());
    }

    #[test]
    fn invalid_raw_supervisor_receipt_is_preserved_without_exit_code_normalization() {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = valid_tree_receipt();
        raw["schema"] = json!("kagiroi.task.supervisor.v1");
        raw["exit_code"] = json!(4_294_967_296_u64);
        raw["outcome"] = json!("unrecognized");
        let expected = raw.clone();
        let spec = json!({"argv":["/usr/bin/true"],"receipt":dir.path().join("raw.json")});
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.args(["-I", "-S", "-B", "-c",
            "import json,sys; spec=json.loads(sys.argv[-1]); open(spec['receipt'],'x').write(sys.argv[-2])"])
            .arg(raw.to_string()).arg(spec.to_string());
        clean_env(&mut cmd);
        let result = execute(
            cmd,
            Instant::now() + Duration::from_secs(5),
            4096,
            || false,
            "host-sandbox-seatbelt-diagnostic",
        )
        .unwrap();
        assert!(!result.child_reaped);
        assert_eq!(result.exit_code, None);
        assert_eq!(result.outcome, "outcome_unknown");
        assert_eq!(result.supervisor, Some(expected));
        // A supervisor that ends without a receipt proves nothing either.
        let spec = json!({"argv":["/usr/bin/true"],"receipt":dir.path().join("none.json")});
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.args(["-I", "-S", "-B", "-c", "pass"])
            .arg(spec.to_string());
        clean_env(&mut cmd);
        let result = execute(
            cmd,
            Instant::now() + Duration::from_secs(5),
            4096,
            || false,
            "host-sandbox-seatbelt-diagnostic",
        )
        .unwrap();
        assert!(!result.child_reaped);
        assert_eq!(result.outcome, "outcome_unknown");
    }

    // #141 review: a FIFO left in a copy must be refused, not block the worker.
    #[test]
    fn regular_refuses_a_fifo_without_blocking() {
        let temp = tempfile::tempdir().unwrap();
        let fifo = temp.path().join("left.fifo");
        let c_path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(regular(&fifo, 1024).is_err());
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(true),
            "regular() must refuse a FIFO at once"
        );
    }

    // The spec deadline is fixed when the
    // verifier command is built, but execute() derives the supervisor's hard
    // CPU limit later from a smaller remainder. The child limit must fit under
    // the inherited hard limit instead of failing to launch the verifier.
    #[test]
    fn supervisor_fits_child_cpu_limit_under_the_inherited_hard_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let spec = json!({
            "argv": ["/usr/bin/true"],
            "timeout_ms": 5_000,
            "receipt": root.join("child.supervisor.json"),
        });
        let mut command = Command::new("/usr/bin/python3");
        command
            .args(["-I", "-S", "-B", "-c", include_str!("supervisor.py")])
            .arg(spec.to_string())
            .current_dir(&root);
        clean_env(&mut command);
        // floor(1.5 s) + 1 = 2 s hard CPU limit for the supervisor, while the
        // spec asks for ceil(5000 ms) = 5 s for its child.
        let receipt = execute(
            command,
            Instant::now() + Duration::from_millis(1_500),
            4096,
            || false,
            "host-sandbox-seatbelt-diagnostic",
        )
        .unwrap();
        assert!(receipt.child_reaped, "{:?}", receipt.supervisor);
        assert_eq!(receipt.outcome, "exited", "{:?}", receipt.supervisor);
        assert_eq!(receipt.exit_code, Some(0));
    }
}

#[cfg(test)]
mod child_owner_tests {
    use super::*;
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn eof_child(marker: &Path) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "printf alive > \"$1.alive\"; IFS= read -r ignored; printf stopped > \"$1\"",
                "owner-fixture",
            ])
            .arg(marker)
            .arg(
                json!({"argv": ["fixture"], "receipt": marker.with_extension("receipt")})
                    .to_string(),
            );
        command
    }

    fn await_alive(marker: &Path) {
        let alive = PathBuf::from(format!("{}.alive", marker.display()));
        let until = Instant::now() + Duration::from_secs(5);
        while fs::read(&alive).ok().as_deref() != Some(b"alive") {
            assert!(
                Instant::now() < until,
                "supervised fixture did not reach stdin barrier"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn assert_reaped(pid: u32) {
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid as i32, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn child_owner_reader_setup_failures_wait_for_supervisor_eof() {
        for fail_at in [ReaderSetup::Stdout, ReaderSetup::Stderr, ReaderSetup::Ready] {
            let temporary = tempfile::tempdir().unwrap();
            let marker = temporary.path().join("stopped");
            let pid = Cell::new(0);
            let result = execute_with_live_setup(
                eof_child(&marker),
                Instant::now() + Duration::from_secs(10),
                4096,
                || false,
                "host-sandbox-seatbelt-diagnostic",
                None,
                |stage, child_pid| {
                    pid.set(child_pid);
                    await_alive(&marker);
                    if stage == fail_at {
                        Err(std::io::Error::from_raw_os_error(libc::EAGAIN))
                    } else {
                        Ok(())
                    }
                },
            );
            assert!(result.is_err(), "{fail_at:?}");
            assert_eq!(fs::read(&marker).unwrap(), b"stopped");
            assert_reaped(pid.get());
        }
    }

    #[test]
    fn child_owner_drop_during_unwind_joins_both_even_if_reader_panics() {
        struct PanickingPayload;
        impl Drop for PanickingPayload {
            fn drop(&mut self) {
                panic!("panic payload destructor must not run in cleanup");
            }
        }
        let temporary = tempfile::tempdir().unwrap();
        let marker = temporary.path().join("stopped");
        let second_done = Arc::new(AtomicBool::new(false));
        let pid = Cell::new(0);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut command = eof_child(&marker);
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let finished = Arc::new(AtomicBool::new(false));
            let child = OwnedChild::spawn(&mut command).unwrap();
            pid.set(child.id());
            let mut owner = ChildOwner::new(child, true, finished.clone());
            await_alive(&marker);
            owner.stdout = Some(
                std::thread::Builder::new()
                    .spawn(|| std::panic::panic_any(PanickingPayload))
                    .unwrap(),
            );
            let done = second_done.clone();
            owner.stderr = Some(
                std::thread::Builder::new()
                    .spawn(move || {
                        let limit = Instant::now() + Duration::from_secs(5);
                        while !finished.load(Ordering::SeqCst) {
                            assert!(Instant::now() < limit, "reader was not stopped");
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        done.store(true, Ordering::SeqCst);
                        Vec::new()
                    })
                    .unwrap(),
            );
            panic!("owner unwind");
        }));
        assert!(result.is_err());
        assert!(second_done.load(Ordering::SeqCst));
        assert_eq!(fs::read(marker).unwrap(), b"stopped");
        assert_reaped(pid.get());
    }
}
