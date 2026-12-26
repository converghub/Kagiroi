//! Child process supervision (design §4.7): the wrapped command starts as
//! the leader of a new session and process group (`setsid`), so the broker
//! can bound, signal and drain everything it started, exactly what the bash
//! chain does with the Python custodian session, the singleflight
//! background job group and its watchdog:
//!
//! * with `--timeout-secs`: wait until the whole process group is gone or
//!   the deadline passes, then TERM the group, KILL it after 2 s;
//! * without it: wait for the leader only;
//! * afterwards (custodian cleanup): remaining session members get 1 s to
//!   exit, are KILLed, and get 2 s more; members that still survive leave the
//!   supervision record `terminal_blocked`.
//!
//! The wait loop looks again at least every 100 ms; on macOS the leader's
//! kqueue `NOTE_EXIT` wakes it earlier (`wake`). The exit itself is only ever
//! the `waitid` observation of the unreaped leader.
//!
//! The exit status is not hidden: a signal death is 128+signal as in bash.

use crate::envscan::Env;
use crate::hostproc;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(100);
const TERM_GRACE_MS: u64 = 2000;
const SESSION_GRACE_MS: u64 = 1000;
const SESSION_KILL_GRACE_MS: u64 = 2000;

mod captured_output;
mod launch;
mod wake;
pub use captured_output::CapturedOutputObservation;
pub const LAUNCH_TIMEOUT_MS: u64 = launch::TIMEOUT_MS;

/// What to run.
pub struct Spawn {
    pub argv: Vec<Vec<u8>>,
    pub env: Env,
    pub cwd: PathBuf,
    pub timeout_secs: Option<u64>,
    /// Parent-opened output; never reopen an untrusted child-supplied path.
    pub stdout: Option<File>,
}

/// Clock sample `(wall unix ms, monotonic ms)`.
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub wall_ms: u64,
    pub mono_ms: u64,
}

impl Sample {
    pub fn now() -> Self {
        Sample {
            wall_ms: hostproc::epoch_ms(),
            mono_ms: hostproc::monotonic_ms(),
        }
    }
}

/// Result of one supervised execution.
#[derive(Debug, Clone)]
pub struct Supervised {
    pub pid: i32,
    pub start_token: String,
    pub spawned: bool,
    pub spawn_error: Option<String>,
    /// bash `$?` of the wrapped command.
    pub exit_code: i32,
    pub timed_out: bool,
    pub interrupted_by: Option<i32>,
    pub started: Sample,
    /// When the exactly granted workload had executed (`launch::spawn`
    /// returned). Diagnostic only (`execution.phase_timing_v1`).
    pub launched: Option<Sample>,
    /// When the leader's exit was observed (`waitid` with `WNOWAIT`), before
    /// its session was drained and before it was reaped. Diagnostic only: the
    /// DevelopmentCycle process exit is sampled after the drain and the reap.
    pub exited: Option<Sample>,
    pub finished: Sample,
    pub started_epoch_secs: i64,
    pub finished_epoch_secs: i64,
    pub session_members_terminated: usize,
    pub surviving_members: Vec<i32>,
    pub cleanup_error: Option<String>,
    /// Present only for the explicit captured/limited entry. Actual exit and
    /// cleanup retain their meaning even when an output limit stopped work.
    pub output: Option<CapturedOutputObservation>,
}

impl Supervised {
    pub fn cleanup_complete(&self) -> bool {
        self.surviving_members.is_empty() && self.cleanup_error.is_none()
    }
}

fn exit_code_of(status: libc::c_int) -> i32 {
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else if libc::WIFSIGNALED(status) {
        128 + libc::WTERMSIG(status)
    } else {
        128
    }
}

/// The leader stopped being our unreaped child (reaped elsewhere, or the
/// kernel auto-reaped it): the session and group id prove nothing any more.
#[derive(Debug)]
struct Unpinned;
impl std::fmt::Display for Unpinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("supervise_session_owner_unpinned")
    }
}
impl std::error::Error for Unpinned {}

fn unpinned() -> io::Error {
    io::Error::other(Unpinned)
}

fn is_unpinned(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.downcast_ref::<Unpinned>().is_some())
}

/// The supervised session leader, kept unreaped until its session has been
/// drained. Until we wait for it, its pid stays allocated (a running process
/// or a zombie), so no other process can hold that pid and no new session or
/// process group can take its id (the POSIX process lifetime). Every numeric
/// use of the session / group id goes through `pinned` first.
struct Leader {
    pid: i32,
}

#[cfg(target_os = "macos")]
fn siginfo_fields(info: &libc::siginfo_t) -> (i32, i32, i32) {
    (info.si_pid, info.si_code, info.si_status)
}

#[cfg(not(target_os = "macos"))]
fn siginfo_fields(info: &libc::siginfo_t) -> (i32, i32, i32) {
    // SAFETY: waitid filled a SIGCHLD record, whose pid/status union arm
    // is the one these accessors read.
    unsafe { (info.si_pid(), info.si_code, info.si_status()) }
}

impl Leader {
    /// `waitid(P_PID, WEXITED | WNOHANG | WNOWAIT)`: `Ok(None)` while the
    /// leader runs, `Ok(Some(exit_code))` once it has exited (still
    /// unreaped), and `UNPINNED` when it is no longer our unreaped child.
    fn exited(&self) -> io::Result<Option<i32>> {
        loop {
            // SAFETY: `siginfo_t` is plain old data; waitid writes into it.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer; WNOWAIT leaves the child unreaped.
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    self.pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if rc != 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(unpinned());
            }
            let (pid, code, status) = siginfo_fields(&info);
            if pid == 0 {
                return Ok(None);
            }
            if pid != self.pid {
                return Err(unpinned());
            }
            return Ok(match code {
                libc::CLD_EXITED => Some(status),
                libc::CLD_KILLED | libc::CLD_DUMPED => Some(128 + status),
                _ => None,
            });
        }
    }

    fn pinned(&self) -> io::Result<()> {
        self.exited().map(|_| ())
    }

    /// Reap after the drain. Only an already-exited leader is reaped, so
    /// this never blocks.
    fn reap(self) -> io::Result<i32> {
        loop {
            let mut status: libc::c_int = 0;
            // SAFETY: waitpid on our own exited child with a valid pointer.
            let reaped = unsafe { libc::waitpid(self.pid, &mut status, 0) };
            if reaped == self.pid {
                return Ok(exit_code_of(status));
            }
            if reaped < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(io::Error::other("supervise_leader_reap_failed"));
        }
    }
}

/// Members of the pinned leader's session, observed only while it is pinned.
/// The leader itself is never a member: it is ours to reap, and a zombie
/// leader still reports its session where `getsid` answers for zombies.
fn pinned_members(
    leader: &Leader,
    members_of: &mut dyn FnMut(i32) -> io::Result<Vec<hostproc::Observation>>,
) -> io::Result<Vec<hostproc::Observation>> {
    leader.pinned()?;
    let mut members = members_of(leader.pid)?;
    members.retain(|member| member.pid != leader.pid);
    Ok(members)
}

/// `Ok(None)` for a typed transient observation inside a polling window:
/// the next poll observes again. Every other error, and any error once the
/// window's existing deadline has passed, keeps its original meaning.
fn transient_poll<T>(result: io::Result<T>, deadline: u64) -> io::Result<Option<T>> {
    match result {
        Err(error)
            if hostproc::transient_pid(&error).is_some() && hostproc::monotonic_ms() < deadline =>
        {
            Ok(None)
        }
        other => other.map(Some),
    }
}

/// Session cleanup after the wrapped command (the custodian's `cleanup`).
/// Every enumeration and every signal happens while the leader is pinned;
/// once it is not, nothing more is enumerated or signaled.
fn drain_session_with(
    leader: &Leader,
    members_of: &mut dyn FnMut(i32) -> io::Result<Vec<hostproc::Observation>>,
) -> io::Result<(usize, Vec<i32>)> {
    let mut members = pinned_members(leader, members_of)?;
    if members.is_empty() {
        return Ok((0, Vec::new()));
    }
    let initial = members.len();
    let deadline = hostproc::monotonic_ms() + SESSION_GRACE_MS;
    while hostproc::monotonic_ms() < deadline {
        if let Some(observed) = transient_poll(pinned_members(leader, members_of), deadline)? {
            members = observed;
            if members.is_empty() {
                return Ok((initial, Vec::new()));
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let deadline = hostproc::monotonic_ms() + SESSION_KILL_GRACE_MS;
    let kill = |member: &hostproc::Observation| {
        leader.pinned()?;
        hostproc::signal_observed(member, libc::SIGKILL)
    };
    // A KILL whose identity check was transiently unobservable is sent again
    // inside the existing kill window; the final attempt is strict.
    let mut pending: Vec<&hostproc::Observation> = Vec::new();
    for member in &members {
        if transient_poll(kill(member), deadline)?.is_none() {
            pending.push(member);
        }
    }
    while hostproc::monotonic_ms() < deadline {
        let mut retry = Vec::new();
        for member in pending {
            if transient_poll(kill(member), deadline)?.is_none() {
                retry.push(member);
            }
        }
        pending = retry;
        if transient_poll(pinned_members(leader, members_of), deadline)?
            .is_some_and(|current| current.is_empty())
        {
            return Ok((initial, Vec::new()));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    for member in pending {
        kill(member)?;
    }
    Ok((
        initial,
        pinned_members(leader, members_of)?
            .into_iter()
            .map(|member| member.pid)
            .collect(),
    ))
}

/// Runs `spawn` to completion.  `interrupt` holds a pending broker signal
/// (0 when none); it TERMs the group exactly like the timeout path.
pub fn run(
    spawn: &Spawn,
    interrupt: &AtomicI32,
    record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
) -> Supervised {
    run_with(
        spawn,
        interrupt,
        record,
        &mut |sid| hostproc::session_members(sid, &[]),
        &mut wake::for_leader,
        POLL,
    )
}

/// Fixed resource handoff descriptor. This is not a generic authority-FD API.
/// The receiver must still validate the capability against the current owner
/// and common ledger before it can borrow any reservation.
pub const ADMISSION_FD: i32 = 201;

struct AdmissionFd {
    file: File,
    identity: crate::protected_data::Identity,
}
impl AdmissionFd {
    fn checked(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        let status = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o7777 != 0o600
            || metadata.len() > 64 * 1024
            || status < 0
            || status & libc::O_ACCMODE != libc::O_RDONLY
            || flags < 0
            || flags & libc::FD_CLOEXEC == 0
        {
            return Err(crate::protected_data::invalid(
                "host_admission_handoff_fd_invalid",
            ));
        }
        Ok(Self {
            file: file.try_clone()?,
            identity: crate::protected_data::Identity::from(&metadata),
        })
    }
    // pre_exec: fstat/fcntl/dup2 only. No heap allocation or path lookup.
    fn install(&self) -> io::Result<()> {
        if crate::protected_data::Identity::from(&self.file.metadata()?) != self.identity {
            return Err(io::Error::from_raw_os_error(libc::ESTALE));
        }
        if unsafe { libc::dup2(self.file.as_raw_fd(), ADMISSION_FD) } < 0
            || unsafe { libc::fcntl(ADMISSION_FD, libc::F_SETFD, 0) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Same native launch/supervision, adding only the fixed readonly resource FD
/// in the child's pre_exec. The plain run() passes None.
pub fn run_with_admission_fd(
    spawn: &Spawn,
    interrupt: &AtomicI32,
    fd: &File,
    record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
) -> io::Result<Supervised> {
    let admission = AdmissionFd::checked(fd)?;
    Ok(run_configured(
        spawn,
        interrupt,
        record,
        &mut |sid| hostproc::session_members(sid, &[]),
        &mut wake::for_leader,
        POLL,
        Some(admission),
        None,
        None,
        None,
    ))
}

/// The flight child's launch (#239 K3-2b): [`run`], or
/// [`run_with_admission_fd`] when `admission` is given, with the source
/// context handoff `context` attached to the command
/// (`Sealed::attach`: its variable, and its descriptor at 197 or 196, held
/// by this process from before the spawn until the command is dropped, so
/// the spawn's own descriptors never take that number; the child's
/// `pre_exec` only clears close-on-exec on it). The admission descriptor
/// stays at 201 (installed after the handoff; the two never share a
/// number).
pub fn run_flight_child(
    spawn: &Spawn,
    interrupt: &AtomicI32,
    admission: Option<&File>,
    context: Option<&autogenesis_core::source_context::launch::Sealed>,
    record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
) -> io::Result<Supervised> {
    let admission = admission.map(AdmissionFd::checked).transpose()?;
    Ok(run_configured(
        spawn,
        interrupt,
        record,
        &mut |sid| hostproc::session_members(sid, &[]),
        &mut wake::for_leader,
        POLL,
        admission,
        None,
        None,
        context,
    ))
}

/// Admission handoff with an already-opened caller-owned diagnostic stderr
/// artifact. The old Spawn struct and inherited-stderr entry stay unchanged.
pub fn run_with_admission_fd_captured(
    spawn: &Spawn,
    interrupt: &AtomicI32,
    fd: &File,
    stderr: &File,
    record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
) -> io::Result<Supervised> {
    let admission = AdmissionFd::checked(fd)?;
    Ok(run_configured(
        spawn,
        interrupt,
        record,
        &mut |sid| hostproc::session_members(sid, &[]),
        &mut wake::for_leader,
        POLL,
        Some(admission),
        Some(stderr),
        None,
        None,
    ))
}

pub(crate) fn validate_captured_output(spawn: &Spawn, stderr: &File, limit: u64) -> io::Result<()> {
    captured_output::Watch::new(spawn.stdout.as_ref(), stderr, limit).map(|_| ())
}
/// Same original launch/wait/drain with a periodic spool observation. The
/// caller must reject output.limit_exceeded/io_error even when exit_code is 0.
pub fn run_with_admission_fd_captured_limited(
    spawn: &Spawn,
    interrupt: &AtomicI32,
    fd: &File,
    stderr: &File,
    limit: u64,
    record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
) -> io::Result<Supervised> {
    let admission = AdmissionFd::checked(fd)?;
    let output = captured_output::Watch::new(spawn.stdout.as_ref(), stderr, limit)?;
    Ok(run_configured(
        spawn,
        interrupt,
        record,
        &mut |sid| hostproc::session_members(sid, &[]),
        &mut wake::for_leader,
        POLL,
        Some(admission),
        Some(stderr),
        Some(output),
        None,
    ))
}

/// `run` with the session enumeration, the loop's wait (created for the
/// granted leader, after the exec grant) and its bound as test seams.
fn run_with(
    spawn: &Spawn,
    interrupt: &AtomicI32,
    record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
    members_of: &mut dyn FnMut(i32) -> io::Result<Vec<hostproc::Observation>>,
    wake_for: &mut dyn FnMut(i32) -> Box<dyn wake::Wake>,
    poll: Duration,
) -> Supervised {
    run_configured(
        spawn, interrupt, record, members_of, wake_for, poll, None, None, None, None,
    )
}

fn run_configured(
    spawn: &Spawn,
    interrupt: &AtomicI32,
    record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
    members_of: &mut dyn FnMut(i32) -> io::Result<Vec<hostproc::Observation>>,
    wake_for: &mut dyn FnMut(i32) -> Box<dyn wake::Wake>,
    poll: Duration,
    admission: Option<AdmissionFd>,
    captured_stderr: Option<&File>,
    mut output: Option<captured_output::Watch>,
    context: Option<&autogenesis_core::source_context::launch::Sealed>,
) -> Supervised {
    let started = Sample::now();
    let started_epoch_secs = hostproc::epoch_secs();
    let mut outcome = Supervised {
        pid: 0,
        start_token: String::new(),
        spawned: false,
        spawn_error: None,
        exit_code: 127,
        timed_out: false,
        interrupted_by: None,
        started,
        launched: None,
        exited: None,
        finished: started,
        started_epoch_secs,
        finished_epoch_secs: started_epoch_secs,
        session_members_terminated: 0,
        surviving_members: Vec::new(),
        cleanup_error: None,
        output: output.as_ref().map(captured_output::Watch::record),
    };
    let Some((program, args)) = spawn.argv.split_first() else {
        outcome.exit_code = 0;
        return outcome;
    };
    // A SIGCHLD SIG_IGN / SA_NOCLDWAIT disposition can make the kernel reap
    // the leader at exit (always when set in this process; for an inherited
    // SIG_IGN it is platform-defined), and the unreaped leader is the only
    // proof that its session id still names our session. Refuse before any
    // child exists.
    if hostproc::sigchld_auto_reaps() {
        outcome.exit_code = 126;
        outcome.spawn_error = Some("supervise_sigchld_auto_reap_disposition".into());
        outcome.finished = Sample::now();
        outcome.finished_epoch_secs = hostproc::epoch_secs();
        return outcome;
    }
    let mut command = Command::new(OsString::from_vec(program.clone()));
    command
        .args(args.iter().map(|arg| OsString::from_vec(arg.clone())))
        .env_clear()
        .current_dir(&spawn.cwd)
        .stdin(Stdio::null());
    if let Some(file) = &spawn.stdout {
        match file.try_clone() {
            Ok(file) => {
                command.stdout(Stdio::from(file));
            }
            Err(error) => {
                outcome.spawn_error = Some(error.to_string());
                return outcome;
            }
        }
    }
    if let Some(file) = captured_stderr {
        match file.try_clone() {
            Ok(file) => {
                command.stderr(Stdio::from(file));
            }
            Err(error) => {
                outcome.spawn_error = Some(error.to_string());
                return outcome;
            }
        }
    }
    for (name, value) in &spawn.env {
        command.env(
            OsString::from_vec(name.clone()),
            OsString::from_vec(value.clone()),
        );
    }
    if let Some(sealed) = context
        && let Err(error) = sealed.attach(&mut command)
    {
        // The handoff is refused before any child exists (a number held by
        // another launch of this process, or a handoff variable already in
        // the environment); nothing is replaced.
        outcome.exit_code = 126;
        outcome.spawn_error = Some(format!("source_context_handoff_refused:{error}"));
        outcome.finished = Sample::now();
        outcome.finished_epoch_secs = hostproc::epoch_secs();
        return outcome;
    }
    if let Some(admission) = admission {
        // Only the child changes descriptor 201. The source is CLOEXEC in the
        // parent; concurrent launches cannot replace each other's capability.
        unsafe {
            command.pre_exec(move || admission.install());
        }
    }
    let deadline = spawn
        .timeout_secs
        .map(|secs| started.mono_ms.saturating_add(secs.saturating_mul(1000)));
    let launch_deadline = deadline
        .unwrap_or(u64::MAX)
        .min(started.mono_ms.saturating_add(LAUNCH_TIMEOUT_MS));
    let record_checked = |birth: &hostproc::Observation| {
        if let Some(output) = &output {
            output.before_exec()?;
        }
        record(birth)
    };
    let (child, birth) = match launch::spawn(command, launch_deadline, interrupt, record_checked) {
        Ok(value) => value,
        Err(failure) => {
            outcome.exit_code = match failure.error.kind() {
                std::io::ErrorKind::NotFound => 127,
                std::io::ErrorKind::PermissionDenied => 126,
                std::io::ErrorKind::TimedOut => {
                    outcome.timed_out = true;
                    124
                }
                std::io::ErrorKind::Interrupted => {
                    let signal = interrupt.load(Ordering::SeqCst);
                    outcome.interrupted_by = Some(signal);
                    128 + signal
                }
                _ => 126,
            };
            if let Some(birth) = failure.birth {
                outcome.pid = birth.pid;
                outcome.start_token = birth.start_token;
            }
            if !failure.cleanup_observed {
                outcome.cleanup_error = Some("native_launch_cleanup_unobserved".into());
            }
            outcome.spawn_error = Some(failure.error.to_string());
            outcome.finished = Sample::now();
            outcome.finished_epoch_secs = hostproc::epoch_secs();
            return outcome;
        }
    };
    outcome.launched = Some(Sample::now());
    let pid = child.id() as i32;
    // The Child handle is never waited through std: this module observes the
    // exact pid with waitid and reaps it only after the session drain.
    std::mem::forget(child);
    // Only after the exact exec grant. The wake decides nothing: the exit is
    // observed by `leader.exited()` alone, and each wait is bounded by `poll`.
    let mut wake = wake_for(pid);
    outcome.pid = pid;
    outcome.spawned = true;
    outcome.start_token = birth.start_token;
    let leader = Leader { pid };
    let mut exit: Option<(i32, Sample)> = None;
    let mut lost: Option<io::Error> = None;
    let mut kill_at: Option<u64> = None;
    let mut killed_at: Option<u64> = None;
    loop {
        if let Some(output) = &mut output {
            output.sample();
        }
        if exit.is_none() {
            match leader.exited() {
                Ok(Some(code)) => exit = Some((code, Sample::now())),
                Ok(None) => {}
                Err(error) => {
                    lost = Some(error);
                    break;
                }
            }
        }
        if exit.is_some() {
            if spawn.timeout_secs.is_none() {
                break;
            }
            // The zombie leader pins the group id, so its live members can
            // be enumerated by number. An unobservable group counts as live
            // until the group KILL has had its grace; the drain then applies
            // its own rules to whatever remains.
            match pinned_members(&leader, members_of) {
                Ok(members) if !members.iter().any(|m| m.process_group_id == pid) => break,
                Err(error) if is_unpinned(&error) => {
                    lost = Some(error);
                    break;
                }
                Err(_)
                    if killed_at.is_some_and(|at| {
                        hostproc::monotonic_ms() >= at.saturating_add(TERM_GRACE_MS)
                    }) =>
                {
                    break;
                }
                _ => {}
            }
        }
        let now = hostproc::monotonic_ms();
        let signal = interrupt.load(Ordering::SeqCst);
        let mut group_signal = None;
        if kill_at.is_none() {
            if output
                .as_ref()
                .is_some_and(captured_output::Watch::stop_requested)
            {
                group_signal = Some(libc::SIGTERM);
                kill_at = Some(now + TERM_GRACE_MS);
            } else if let Some(deadline) = deadline
                && now >= deadline
            {
                outcome.timed_out = true;
                group_signal = Some(libc::SIGTERM);
                kill_at = Some(now + TERM_GRACE_MS);
            } else if signal != 0 {
                outcome.interrupted_by = Some(signal);
                group_signal = Some(libc::SIGTERM);
                kill_at = Some(now + TERM_GRACE_MS);
            }
        } else if let Some(at) = kill_at
            && now >= at
        {
            group_signal = Some(libc::SIGKILL);
            kill_at = Some(u64::MAX);
            killed_at = Some(now);
        }
        if let Some(signal) = group_signal {
            if let Err(error) = leader.pinned() {
                lost = Some(error);
                break;
            }
            hostproc::signal_group(pid, signal);
        }
        wake.wait(poll);
    }
    outcome.exit_code = exit.map_or(128, |(code, _)| code);
    outcome.exited = exit.map(|(_, observed)| observed);
    if let Some(error) = lost {
        // Not our unreaped child any more: no enumeration, signal or reap.
        outcome.cleanup_error = Some(error.to_string());
    } else {
        match drain_session_with(&leader, members_of) {
            Ok((terminated, surviving)) => {
                outcome.session_members_terminated = terminated;
                outcome.surviving_members = surviving;
            }
            Err(error) => outcome.cleanup_error = Some(error.to_string()),
        }
        match leader.reap() {
            Ok(code) if code == outcome.exit_code => {}
            Ok(_) => {
                outcome
                    .cleanup_error
                    .get_or_insert_with(|| "supervise_leader_status_changed".into());
            }
            Err(error) => {
                outcome
                    .cleanup_error
                    .get_or_insert_with(|| error.to_string());
            }
        }
    }
    if let Some(output) = &mut output {
        output.sample();
        outcome.output = Some(output.record());
    }
    outcome.finished = Sample::now();
    outcome.finished_epoch_secs = hostproc::epoch_secs();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;
    use std::time::Instant;

    fn spawn(argv: &[&str], timeout: Option<u64>) -> Spawn {
        Spawn {
            argv: argv.iter().map(|item| item.as_bytes().to_vec()).collect(),
            env: vec![(b"PATH".to_vec(), b"/usr/bin:/bin".to_vec())],
            cwd: std::env::temp_dir(),
            timeout_secs: timeout,
            stdout: None,
        }
    }

    /// A new session whose leader exits at once and leaves one
    /// `/bin/sleep 30` member. The leader stays our unreaped child (pinned);
    /// `orphan_session` reaps it first.
    fn pinned_session() -> (std::process::Child, hostproc::Observation) {
        use std::io::BufRead;
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "/bin/sleep 30 & echo $!"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // SAFETY: setsid() is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut leader = command.spawn().unwrap();
        let sid = leader.id() as i32;
        let mut line = String::new();
        std::io::BufReader::new(leader.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let pid: i32 = line.trim().parse().unwrap();
        // Observe the member once the leader has exited (still unreaped), so
        // the observation never straddles the member's reparent.
        let pinned = Leader { pid: sid };
        let deadline = Instant::now() + Duration::from_secs(10);
        while pinned.exited().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the fixture leader did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
        let member = hostproc::observe(pid).unwrap();
        assert_eq!(member.session_id, sid);
        (leader, member)
    }

    /// `pinned_session` whose leader was already reaped by its parent.
    fn orphan_session() -> (i32, hostproc::Observation) {
        let (mut leader, member) = pinned_session();
        leader.wait().unwrap();
        (leader.id() as i32, member)
    }

    /// Whether `pid` is still our unreaped child (running or a zombie).
    fn unreaped(pid: i32) -> bool {
        Leader { pid }.pinned().is_ok()
    }

    fn transient(pid: i32) -> io::Error {
        io::Error::other(hostproc::TransientIndeterminate {
            pid,
            reason: "session_member_identity_unavailable",
        })
    }

    fn gone(member: &hostproc::Observation) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if hostproc::observe(member.pid)
                .is_none_or(|o| o.terminal_state || o.start_token != member.start_token)
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn drain_observes_a_typed_transient_member_again_within_its_window() {
        let (mut child, member) = pinned_session();
        let leader = Leader {
            pid: child.id() as i32,
        };
        let mut calls = 0;
        let drained = drain_session_with(&leader, &mut |sid| {
            calls += 1;
            if calls == 2 {
                return Err(transient(sid));
            }
            hostproc::session_members(sid, &[])
        })
        .unwrap();
        assert_eq!(drained, (1, Vec::new()));
        assert!(gone(&member));
        child.wait().unwrap();
    }

    #[test]
    fn drain_stops_at_once_on_an_untyped_failure() {
        let (mut child, member) = pinned_session();
        let leader = Leader {
            pid: child.id() as i32,
        };
        let mut calls = 0;
        let error = drain_session_with(&leader, &mut |sid| {
            calls += 1;
            if calls == 2 {
                return Err(io::Error::other("session_member_identity_unavailable"));
            }
            hostproc::session_members(sid, &[])
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "session_member_identity_unavailable");
        assert!(hostproc::transient_pid(&error).is_none());
        assert_eq!(calls, 2);
        assert!(!gone_now(&member), "an untyped failure must not reach KILL");
        hostproc::signal_observed(&member, libc::SIGKILL).unwrap();
        assert!(gone(&member));
        child.wait().unwrap();
    }

    #[test]
    fn drain_keeps_a_transient_that_outlives_its_window() {
        let (mut child, member) = pinned_session();
        let sid = child.id() as i32;
        let leader = Leader { pid: sid };
        let mut calls = 0;
        let error = drain_session_with(&leader, &mut |sid| {
            calls += 1;
            if calls == 1 {
                return hostproc::session_members(sid, &[]);
            }
            Err(transient(sid))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "session_member_identity_unavailable");
        assert_eq!(hostproc::transient_pid(&error), Some(sid));
        assert!(
            gone(&member),
            "the observed member was still killed exactly"
        );
        child.wait().unwrap();
    }

    /// Every enumeration of the leader's session happens while the leader
    /// is still unreaped: its pid, and with it the session id, cannot have
    /// been reused by an unrelated process.
    #[test]
    fn every_session_enumeration_happens_while_the_leader_is_unreaped() {
        let none = AtomicI32::new(0);
        let mut checks = Vec::new();
        let outcome = run_with(
            &spawn(&["/bin/sh", "-c", "/bin/sleep 30 & exit 7"], None),
            &none,
            |_| Ok(()),
            &mut |sid| {
                checks.push(unreaped(sid));
                hostproc::session_members(sid, &[])
            },
            &mut wake::for_leader,
            POLL,
        );
        assert!(!checks.is_empty());
        assert!(checks.iter().all(|pinned| *pinned), "{checks:?}");
        assert_eq!(outcome.exit_code, 7);
        assert_eq!(outcome.session_members_terminated, 1);
        assert!(outcome.cleanup_complete(), "{outcome:?}");
        assert!(!unreaped(outcome.pid), "no zombie is left behind");
    }

    /// The same invariant on the timeout path: every group decision and
    /// every TERM / KILL to the group is made while the leader is unreaped.
    #[test]
    fn timeout_group_signals_happen_while_the_leader_is_unreaped() {
        let none = AtomicI32::new(0);
        let mut checks = Vec::new();
        let outcome = run_with(
            &spawn(
                &["/bin/sh", "-c", "trap '' TERM; /bin/sleep 30 & exit 0"],
                Some(1),
            ),
            &none,
            |_| Ok(()),
            &mut |sid| {
                checks.push(unreaped(sid));
                hostproc::session_members(sid, &[])
            },
            &mut wake::for_leader,
            POLL,
        );
        assert!(!checks.is_empty());
        assert!(checks.iter().all(|pinned| *pinned), "{checks:?}");
        assert!(outcome.timed_out);
        assert_eq!(outcome.exit_code, 0);
        assert!(outcome.cleanup_complete(), "{outcome:?}");
        assert!(!unreaped(outcome.pid));
    }

    /// A session whose leader was already reaped elsewhere has no proof of
    /// ownership left: nothing is enumerated or signaled, and its member
    /// survives (fail-closed).
    #[test]
    fn a_session_whose_leader_was_reaped_elsewhere_is_never_drained() {
        let (sid, member) = orphan_session();
        assert!(
            !unreaped(sid),
            "the fixture leader was reaped by its parent"
        );
        let mut enumerations = 0;
        let result = drain_unpinned(sid, &mut |sid| {
            enumerations += 1;
            hostproc::session_members(sid, &[])
        });
        assert!(result.is_err(), "{result:?}");
        assert!(is_unpinned(&result.unwrap_err()));
        assert_eq!(enumerations, 0);
        assert!(!gone_now(&member), "an unowned member was signaled");
        hostproc::signal_observed(&member, libc::SIGKILL).unwrap();
        assert!(gone(&member));
    }

    fn drain_unpinned(
        sid: i32,
        members_of: &mut dyn FnMut(i32) -> io::Result<Vec<hostproc::Observation>>,
    ) -> io::Result<(usize, Vec<i32>)> {
        drain_session_with(&Leader { pid: sid }, members_of)
    }

    /// The process-exit instant is the `waitid` observation of the leader's
    /// exit. It does not move with how long the session drain (and so the
    /// delayed reap) takes.
    #[test]
    fn the_exit_instant_is_observed_before_the_drain_and_the_reap() {
        let none = AtomicI32::new(0);
        let quick = run(
            &spawn(&["/bin/sh", "-c", "exit 3"], None),
            &none,
            |_| Ok(()),
        );
        let drained = run(
            &spawn(&["/bin/sh", "-c", "/bin/sleep 30 & exit 3"], None),
            &none,
            |_| Ok(()),
        );
        for outcome in [&quick, &drained] {
            assert_eq!(outcome.exit_code, 3);
            assert!(outcome.cleanup_complete(), "{outcome:?}");
            let exited = outcome.exited.expect("exit observed");
            assert!(exited.mono_ms >= outcome.started.mono_ms);
            assert!(exited.mono_ms <= outcome.finished.mono_ms);
            assert!(
                exited.mono_ms - outcome.started.mono_ms < SESSION_GRACE_MS,
                "{outcome:?}"
            );
            assert!(!unreaped(outcome.pid));
        }
        let drain_ms = |o: &Supervised| o.finished.mono_ms - o.exited.unwrap().mono_ms;
        assert!(drain_ms(&drained) >= SESSION_GRACE_MS, "{drained:?}");
        assert!(drain_ms(&quick) < SESSION_GRACE_MS, "{quick:?}");
    }

    #[test]
    fn auto_reaping_sigchld_dispositions_are_recognized() {
        // SAFETY: `sigaction` is plain old data.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        assert!(!hostproc::auto_reaps(&action), "SIG_DFL keeps zombies");
        action.sa_sigaction = libc::SIG_IGN;
        assert!(hostproc::auto_reaps(&action));
        action.sa_sigaction = libc::SIG_DFL;
        action.sa_flags = libc::SA_NOCLDWAIT;
        assert!(hostproc::auto_reaps(&action));
        action.sa_flags = libc::SA_RESTART;
        assert!(!hostproc::auto_reaps(&action));
    }

    const SIGCHLD_PROBE: &str = "KAGIROI_BROKER_TEST_SIGCHLD_IGNORED_PROBE";

    /// A library caller whose SIGCHLD disposition is `SIG_IGN` is refused
    /// with a typed reason before any child exists, in bounded time, both
    /// when the disposition is inherited (macOS then does not reap, Linux
    /// does) and when it is set in the process itself (the kernel reaps, and
    /// the leader's exit is never observable by its pid). Each mode runs in a
    /// fresh process: the test harness's own disposition is never changed.
    #[test]
    fn library_run_refuses_an_auto_reaping_sigchld_disposition() {
        if let Some(mode) = std::env::var_os(SIGCHLD_PROBE) {
            if mode == "in-process" {
                // SAFETY: the probe process is single-purpose; signal() only
                // replaces its SIGCHLD disposition.
                unsafe {
                    libc::signal(libc::SIGCHLD, libc::SIG_IGN);
                }
                // The kernel now reaps children at exit: nothing to wait for.
                assert!(Command::new("/usr/bin/true").status().is_err());
            }
            assert!(hostproc::sigchld_auto_reaps());
            let none = AtomicI32::new(0);
            let mut spawned = false;
            let outcome = run(&spawn(&["/bin/sh", "-c", "exit 0"], None), &none, |_| {
                spawned = true;
                Ok(())
            });
            assert!(!spawned && !outcome.spawned, "{outcome:?}");
            assert_eq!(outcome.exit_code, 126);
            assert_eq!(
                outcome.spawn_error.as_deref(),
                Some("supervise_sigchld_auto_reap_disposition")
            );
            return;
        }
        use std::os::unix::process::CommandExt;
        for mode in ["inherited", "in-process"] {
            let mut probe = Command::new(std::env::current_exe().unwrap());
            probe
                .args([
                    "--exact",
                    "supervise::tests::library_run_refuses_an_auto_reaping_sigchld_disposition",
                    "--test-threads=1",
                ])
                .env(SIGCHLD_PROBE, mode)
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if mode == "inherited" {
                // SAFETY: signal() is async-signal-safe; the ignored
                // disposition is inherited across exec, as from a careless
                // parent.
                unsafe {
                    probe.pre_exec(|| {
                        libc::signal(libc::SIGCHLD, libc::SIG_IGN);
                        Ok(())
                    });
                }
            }
            let mut probe = probe.spawn().unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            let status = loop {
                if let Some(status) = probe.try_wait().unwrap() {
                    break status;
                }
                if Instant::now() >= deadline {
                    let _ = probe.kill();
                    let _ = probe.wait();
                    panic!("{mode}: a library run did not finish");
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            assert!(status.success(), "{mode}: {status:?}");
        }
    }

    /// No code in the crate (library or tests: libtest runs tests as
    /// threads of one process) may reap a child it did not name, or make the
    /// kernel reap children: either would let the leader's pid, and with it
    /// the session id, be reused while the drain still trusts it. Only this
    /// module waits through libc; the SIGCHLD disposition is read in
    /// `hostproc`, reset in `signals`, and set to SIG_IGN only by the probes
    /// of this module's tests and of the flight tests, each in a child
    /// process.
    #[test]
    fn the_crate_never_reaps_an_unnamed_child_or_ignores_sigchld() {
        fn sources(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    out.push((path.display().to_string(), text));
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        sources(&root.join("src"), &mut files);
        let library = files.len();
        sources(&root.join("tests"), &mut files);
        assert!(library > 20 && files.len() > library);
        // Spelled in pieces so that this test does not match itself.
        let unnamed = [
            concat!("waitpid", "(-1"),
            concat!("waitpid", "(0,"),
            concat!("libc::", "wait("),
            concat!("libc::", "wait3("),
            concat!("libc::", "wait4("),
            concat!("libc::", "P_ALL"),
            concat!("libc::", "P_PGID"),
        ];
        let module = |path: &str, name: &str| path.ends_with(name);
        for (index, (path, text)) in files.iter().enumerate() {
            for pattern in unnamed {
                assert!(!text.contains(pattern), "{path}: {pattern}");
            }
            if index < library && !module(path, "src/supervise.rs") {
                for pattern in [concat!("libc::", "waitpid("), concat!("libc::", "waitid(")] {
                    assert!(!text.contains(pattern), "{path}: {pattern}");
                }
            }
            let sigchld = [
                "src/hostproc.rs",
                "src/signals.rs",
                "src/supervise.rs",
                "tests/flight.rs",
            ]
            .iter()
            .any(|name| module(path, name));
            assert!(
                sigchld || !text.contains(concat!("SIG", "CHLD")),
                "{path} touches the SIGCHLD disposition"
            );
        }
    }

    fn gone_now(member: &hostproc::Observation) -> bool {
        hostproc::observe(member.pid)
            .is_none_or(|o| o.terminal_state || o.start_token != member.start_token)
    }

    #[test]
    fn exit_status_is_not_hidden() {
        let none = AtomicI32::new(0);
        let ok = run(
            &spawn(&["/bin/sh", "-c", "exit 0"], Some(10)),
            &none,
            |_| Ok(()),
        );
        assert_eq!(ok.exit_code, 0);
        assert!(!ok.timed_out && ok.cleanup_complete());
        let failed = run(
            &spawn(&["/bin/sh", "-c", "exit 7"], None),
            &none,
            |_| Ok(()),
        );
        assert_eq!(failed.exit_code, 7);
        let missing = run(
            &spawn(&["/nonexistent/kagiroi-broker-test"], None),
            &none,
            |_| Ok(()),
        );
        assert_eq!(missing.exit_code, 127);
        assert!(!missing.spawned);
    }

    #[test]
    fn timeout_terms_the_group_and_reports_143() {
        let none = AtomicI32::new(0);
        let timed = run(&spawn(&["/bin/sleep", "8"], Some(1)), &none, |_| Ok(()));
        assert!(timed.timed_out);
        assert_eq!(timed.exit_code, 128 + libc::SIGTERM);
    }

    #[test]
    fn a_surviving_group_member_holds_the_flight_until_the_deadline() {
        let none = AtomicI32::new(0);
        let outcome = run(
            &spawn(&["/bin/sh", "-c", "/bin/sleep 30 & exit 0"], Some(1)),
            &none,
            |_| Ok(()),
        );
        assert!(outcome.timed_out);
        assert_eq!(outcome.exit_code, 0);
        assert!(outcome.cleanup_complete());
    }

    #[test]
    fn without_timeout_session_survivors_are_reaped_after_grace() {
        let none = AtomicI32::new(0);
        let outcome = run(
            &spawn(&["/bin/sh", "-c", "/bin/sleep 30 & exit 0"], None),
            &none,
            |_| Ok(()),
        );
        assert_eq!(outcome.exit_code, 0);
        assert!(!outcome.timed_out);
        assert_eq!(outcome.session_members_terminated, 1);
        assert!(outcome.cleanup_complete());
    }

    fn marker_spawn(root: &std::path::Path) -> Spawn {
        let mut request = spawn(
            &["/bin/sh", "-c", "printf executed > \"$1\"", "fixture"],
            Some(10),
        );
        request
            .argv
            .push(root.join("executed").as_os_str().as_bytes().to_vec());
        request
    }

    #[test]
    fn execution_waits_for_the_exact_birth_record() {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        let record_path = root.path().join("record.json");
        let mut request = marker_spawn(root.path());
        request.argv[2] = b"test -s \"$2\" && printf executed > \"$1\"".to_vec();
        request
            .argv
            .push(record_path.as_os_str().as_bytes().to_vec());
        let mut recorded = None;
        let result = run(&request, &AtomicI32::new(0), |birth| {
            assert!(!root.path().join("executed").exists());
            assert_eq!(birth.parent_pid, std::process::id() as i32);
            assert_eq!(birth.session_id, birth.pid);
            let mut file = File::create(&record_path)?;
            file.write_all(format!("{}\n", birth.pid).as_bytes())?;
            file.sync_all()?;
            crate::fsio::fsync_dir(root.path())?;
            recorded = Some(birth.clone());
            Ok(())
        });
        assert_eq!(result.exit_code, 0);
        assert!(result.spawned && result.cleanup_complete(), "{result:?}");
        let birth = recorded.unwrap();
        assert_eq!(result.pid, birth.pid);
        assert_eq!(result.start_token, birth.start_token);
        assert_eq!(
            std::fs::read(root.path().join("executed")).unwrap(),
            b"executed"
        );
    }

    #[test]
    fn failed_record_and_pregrant_interrupt_never_execute() {
        for interrupted in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let interrupt = AtomicI32::new(0);
            let result = run(&marker_spawn(root.path()), &interrupt, |_| {
                if interrupted {
                    interrupt.store(libc::SIGTERM, Ordering::SeqCst);
                    Ok(())
                } else {
                    Err(io::Error::other("record publication refused"))
                }
            });
            assert!(!result.spawned && result.cleanup_complete(), "{result:?}");
            assert_ne!(result.exit_code, 0);
            assert!(!root.path().join("executed").exists());
            assert!(hostproc::observe(result.pid).is_none());
            if interrupted {
                assert_eq!(result.interrupted_by, Some(libc::SIGTERM));
            }
        }
    }

    #[test]
    fn record_time_does_not_extend_the_command_deadline() {
        let root = tempfile::tempdir().unwrap();
        let mut request = marker_spawn(root.path());
        request.timeout_secs = Some(1);
        let result = run(&request, &AtomicI32::new(0), |_| {
            std::thread::sleep(Duration::from_millis(1100));
            Ok(())
        });
        assert!(!result.spawned && result.cleanup_complete(), "{result:?}");
        assert!(result.timed_out);
        assert_eq!(result.exit_code, 124);
        assert!(!root.path().join("executed").exists());
    }

    #[test]
    fn parent_death_before_grant_cannot_execute_the_workload() {
        const CHILD_ENV: &str = "KAGIROI_BROKER_LAUNCH_DEATH_FIXTURE";
        if let Some(root) = std::env::var_os(CHILD_ENV) {
            let root = PathBuf::from(root);
            let _ = run(&marker_spawn(&root), &AtomicI32::new(0), |birth| {
                let value = serde_json::json!({"pid":birth.pid,"start_token":birth.start_token,"process_group_id":birth.process_group_id,"session_id":birth.session_id,"parent_pid":birth.parent_pid,"terminal_state":birth.terminal_state});
                crate::fsio::publish_fixed(
                    &root.join("ready.json"),
                    &root.join("ready.stage"),
                    &root.join("ready.write"),
                    &crate::protected_data::encode(&value),
                )?;
                // This actor is killed by the parent test at this exact edge.
                // The bound prevents a failed test from leaving a hung actor.
                std::thread::sleep(Duration::from_secs(6));
                Err(io::Error::other(
                    "test owner was not killed before deadline",
                ))
            });
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut owner = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "supervise::tests::parent_death_before_grant_cannot_execute_the_workload",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, root.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = hostproc::monotonic_ms() + 4000;
        let birth = loop {
            if let Ok(bytes) = std::fs::read(root.path().join("ready.json")) {
                break serde_json::from_slice::<serde_json::Value>(&bytes).unwrap();
            }
            if hostproc::monotonic_ms() >= deadline {
                let _ = owner.kill();
                let _ = owner.wait();
                panic!("test owner did not reach the durable-record edge");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let observed = hostproc::Observation {
            pid: birth["pid"].as_i64().unwrap() as i32,
            start_token: birth["start_token"].as_str().unwrap().into(),
            process_group_id: birth["process_group_id"].as_i64().unwrap() as i32,
            session_id: birth["session_id"].as_i64().unwrap() as i32,
            parent_pid: birth["parent_pid"].as_i64().unwrap() as i32,
            terminal_state: false,
        };
        owner.kill().unwrap();
        owner.wait().unwrap();
        let deadline = hostproc::monotonic_ms() + 3000;
        while hostproc::observe(observed.pid).is_some_and(|p| !p.terminal_state) {
            if hostproc::monotonic_ms() >= deadline {
                let _ = hostproc::signal_observed(&observed, libc::SIGKILL);
                panic!("ungranted child survived owner death");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!root.path().join("executed").exists());
    }

    /// The wait is created for the exact leader only after its exec grant,
    /// once; a refused grant creates none.
    #[test]
    fn the_wake_is_created_after_the_exact_exec_grant() {
        let none = AtomicI32::new(0);
        let granted = std::cell::Cell::new(None);
        let mut created = Vec::new();
        let outcome = run_with(
            &spawn(&["/bin/sh", "-c", "exit 6"], Some(10)),
            &none,
            |birth| {
                granted.set(Some(birth.pid));
                Ok(())
            },
            &mut |sid| hostproc::session_members(sid, &[]),
            &mut |pid| {
                created.push((pid, granted.get()));
                wake::for_leader(pid)
            },
            POLL,
        );
        assert_eq!(outcome.exit_code, 6);
        assert!(outcome.cleanup_complete(), "{outcome:?}");
        assert_eq!(created, vec![(outcome.pid, Some(outcome.pid))]);
        let mut refused_created = 0;
        let refused = run_with(
            &spawn(&["/bin/sh", "-c", "exit 6"], Some(10)),
            &none,
            |_| Err(io::Error::other("refused before the grant")),
            &mut |sid| hostproc::session_members(sid, &[]),
            &mut |pid| {
                refused_created += 1;
                wake::for_leader(pid)
            },
            POLL,
        );
        assert!(!refused.spawned, "{refused:?}");
        assert_eq!(refused_created, 0);
    }

    /// A wake is only a hint to look again. One that returns at once, again
    /// and again, decides nothing: the exit is the leader's own `waitid`
    /// observation with its own status, after it really exited. The plain
    /// sleep (the wait when no exit event is registered) gives the same.
    #[test]
    fn a_wake_is_never_the_exit_observation() {
        use std::rc::Rc;
        struct Eager(Rc<std::cell::Cell<usize>>);
        impl wake::Wake for Eager {
            fn wait(&mut self, _limit: Duration) {
                self.0.set(self.0.get() + 1);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let none = AtomicI32::new(0);
        for eager in [true, false] {
            let calls = Rc::new(std::cell::Cell::new(0));
            let outcome = run_with(
                &spawn(&["/bin/sh", "-c", "/bin/sleep 0.3; exit 5"], Some(10)),
                &none,
                |_| Ok(()),
                &mut |sid| hostproc::session_members(sid, &[]),
                &mut |_| -> Box<dyn wake::Wake> {
                    if eager {
                        Box::new(Eager(Rc::clone(&calls)))
                    } else {
                        Box::new(wake::Sleep)
                    }
                },
                POLL,
            );
            assert_eq!(outcome.exit_code, 5, "{outcome:?}");
            assert!(
                !outcome.timed_out && outcome.cleanup_complete(),
                "{outcome:?}"
            );
            let ran = outcome.exited.unwrap().mono_ms - outcome.launched.unwrap().mono_ms;
            assert!(
                ran >= 250,
                "exit concluded before the leader exited: {ran} ms"
            );
            assert!(!unreaped(outcome.pid));
            if eager {
                assert!(calls.get() > 10, "{}", calls.get());
            }
        }
    }

    /// The loop observes the exit through the exit event, not at the end of
    /// its bounded wait: with the bound raised to 30 s, a leader that exits
    /// at once is finished well under 10 s. Both margins are far above any
    /// host-load delay, so the test does not get flaky under load; a wait
    /// without the event would take the full 30 s.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_loop_wakes_on_the_exit_event_not_at_its_bound() {
        let none = AtomicI32::new(0);
        for timeout in [None, Some(60)] {
            let outcome = run_with(
                &spawn(&["/bin/sh", "-c", "exit 4"], timeout),
                &none,
                |_| Ok(()),
                &mut |sid| hostproc::session_members(sid, &[]),
                &mut wake::for_leader,
                Duration::from_secs(30),
            );
            assert_eq!(outcome.exit_code, 4, "{outcome:?}");
            assert!(outcome.cleanup_complete(), "{outcome:?}");
            let waited = outcome.finished.mono_ms - outcome.launched.unwrap().mono_ms;
            assert!(waited < 10_000, "{waited} ms: {outcome:?}");
        }
    }

    /// Once the exit is near (the event was delivered, or registration
    /// found the process gone), the waits that follow back off from 1 ms,
    /// doubling, up to the bound they are given: never a spin (each wait
    /// sleeps at least its step) and back to the plain bounded sleep after a
    /// bounded number of waits. Steps already taken are passed as `taken`.
    #[cfg(target_os = "macos")]
    fn assert_backs_off_to_the_bound(wake: &mut dyn wake::Wake, taken: u32) {
        let bound = Duration::from_millis(100);
        let mut step = Duration::from_millis(1 << taken);
        for _ in taken..12 {
            let started = Instant::now();
            wake.wait(bound);
            let elapsed = started.elapsed();
            assert!(elapsed >= step.min(bound), "{elapsed:?} < {step:?}");
            step = step.saturating_mul(2);
        }
        assert!(step > bound, "never reached the bound");
    }

    /// The exit event ends a wait once the process exits and never reaps
    /// it. It is delivered once, and `waitid` may not see the exit yet when
    /// it arrives (measured on Darwin 27.2.0), so the next wait does not
    /// sleep the whole bound: with a 30 s bound it returns well under 1 s,
    /// and the waits after it back off to the bound.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_exit_event_ends_one_wait_and_never_reaps() {
        use wake::Wake as _;
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let leader = Leader { pid };
        let mut wake = wake::ExitWake::register(pid);
        assert!(wake.descriptor().is_some());
        assert_eq!(leader.exited().unwrap(), None);
        let started = Instant::now();
        drop(child.stdin.take());
        wake.wait(Duration::from_secs(30));
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(unreaped(pid), "the wake reaped the leader");
        assert!(wake.descriptor().is_none(), "NOTE_EXIT is delivered once");
        let again = Instant::now();
        wake.wait(Duration::from_secs(30));
        assert!(
            again.elapsed() < Duration::from_secs(1),
            "the wait after the event slept {:?}",
            again.elapsed()
        );
        assert_backs_off_to_the_bound(&mut wake, 1);
        // NOTE_EXIT can arrive before waitid exposes the status on Darwin.
        // Require the real exit code before the parent reaps its child.
        loop {
            if let Some(code) = leader.exited().unwrap() {
                assert_eq!(code, 0);
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "exit not observable"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(unreaped(pid), "the wake reaped the leader");
        assert!(child.wait().unwrap().success());
    }

    /// A leader that already exited (an unreaped zombie) cannot be
    /// registered (`ESRCH`, which measured on Darwin 27.2.0 can also come
    /// while `waitid` does not see the exit yet). No wait after it sleeps
    /// the whole bound at once: with a 30 s bound the first two return well
    /// under 1 s, and the waits after them back off to the bound.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_exited_leader_is_looked_at_soon_then_backed_off() {
        use wake::Wake as _;
        let mut child = Command::new("/usr/bin/true")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let deadline = Instant::now() + Duration::from_secs(10);
        let leader = Leader { pid };
        while leader.exited().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the fixture did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut wake = wake::ExitWake::register(pid);
        assert!(wake.descriptor().is_none());
        for _ in 0..2 {
            let started = Instant::now();
            wake.wait(Duration::from_secs(30));
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "a wait after ESRCH slept {:?}",
                started.elapsed()
            );
        }
        assert_backs_off_to_the_bound(&mut wake, 2);
        assert!(unreaped(pid));
        assert!(child.wait().unwrap().success());
    }

    /// The kqueue descriptor is close-on-exec, and a process started while
    /// it exists does not hold it (kqueues are not inherited across fork
    /// either). The supervised workload cannot hold it: it is created only
    /// after the workload's exec.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_wake_descriptor_is_close_on_exec_and_never_inherited() {
        let mut leader = Command::new("/bin/sleep")
            .arg("5")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let wake = wake::ExitWake::register(leader.id() as i32);
        let fd = wake.descriptor().expect("registered");
        // SAFETY: F_GETFD on a descriptor `wake` owns.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0, "{flags}");
        let status = Command::new("/bin/test")
            .args(["-e", &format!("/dev/fd/{fd}")])
            .stdin(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(1), "a child holds the wake descriptor");
        drop(wake);
        leader.kill().unwrap();
        leader.wait().unwrap();
    }
}
