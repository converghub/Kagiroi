//! The process entry of a source context consumer (#239 K3-2b).
//!
//! A handoff is addressed to one process: the descriptor names the digest of
//! the executable it was sealed for, and a launch grant is read by the
//! launcher its issuer starts. A consumer verifies its descriptor and closes
//! descriptor 197, but the
//! handoff variables stay in its environment, and every process it starts
//! would inherit them without the descriptor: a descendant that resolves a
//! context of its own then refuses (`source_context_descriptor_unreadable`)
//! instead of resolving its own declaration.
//!
//! [`resolve_at_process_entry`] therefore resolves the handed-over context
//! and removes the handoff variable from the process environment in one
//! step, at the entry of the process, and its caller stops the process on a
//! refusal before it dispatches anything: a refusal kept for a later use
//! would not be seen by commands that never use a context.
//!
//! 1. Descriptors 197 and 196 are marked close-on-exec first, in every case
//!    (also when a later step refuses): neither number is inherited beyond
//!    this process. When a handoff is declared, this entry takes an owned
//!    duplicate of 197 and closes the reserved number before any refusal.
//! 2. A launch grant variable at a consumer's entry is refused
//!    (`source_context_launch_grant_at_consumer`): a grant is read by the
//!    launcher its issuer starts, which removes it and hands the executable
//!    a descriptor. A grant here means that launcher did not run (for
//!    example, Cargo started the executable without the runner), and the
//!    process must not fall back to its own declaration.
//! 3. No descriptor variable: [`Entry::NoHandoff`]; the caller resolves its
//!    own declaration (the retained legacy start directory). Nothing is
//!    refused and nothing is removed.
//! 4. A descriptor variable: removing a variable is sound only while no other
//!    thread can read the environment, so the number of threads of the task
//!    is observed (`proc_pidinfo` `PROC_PIDTASKINFO`) before the resolution
//!    and again right before the removal; anything but one thread refuses
//!    with `source_context_entry_not_single_threaded`. The resolution starts
//!    no thread. Resolved: the variable is removed ([`Entry::Handed`]); a
//!    descendant sees neither the variable nor the descriptor and resolves
//!    its own declaration (until its launcher issues one, #239 K3-2c).
//!    Refused: the variable is kept and the refusal is returned; the caller
//!    stops the process.
//!
//! What a descendant loses until its launcher issues a descriptor: the
//! guarantees the descriptor gives (the checkout named by the issuer, the
//! executable digest, the attested view, the attempt). It resolves through
//! the legacy start directory exactly as before #239 K3-2b; that route is
//! retained with its deletion condition (K3-2e) and is
//! `acceptance_eligible=false`.

use super::{
    DESCRIPTOR_ENV, DESCRIPTOR_FD, ErrorCode, GRANT_ENV, GRANT_FD, SourceContextError, refuse,
};
use std::ffi::OsString;
use std::fs::File;

/// What the entry found.
#[derive(Debug)]
pub enum Entry<T> {
    /// A descriptor was handed over and verified; its variable is removed.
    Handed(T),
    /// No handoff: the process resolves its own declaration.
    NoHandoff,
}

/// What the entry observes and changes in the process (a seam for tests;
/// [`Running`] is the process itself).
pub(super) trait Process {
    type Descriptor;
    fn take_descriptor(&mut self) -> Result<Self::Descriptor, SourceContextError>;
    /// The number of threads of this process.
    fn threads(&self) -> Result<usize, SourceContextError>;
    fn var(&self, name: &str) -> Option<OsString>;
    /// Removes `name` from the environment. Called only right after
    /// [`Process::threads`] observed one thread.
    fn remove(&mut self, name: &str);
    /// Marks descriptors 197 and 196 close-on-exec when they are open.
    fn retire_handoff_descriptors(&mut self);
}

/// Resolves the context handed to this process with `resolve` (given the
/// value of the descriptor variable) and removes the handoff variable (see
/// the module documentation). Call it once, as the first statement of
/// `main`, and stop the process on `Err` before anything else runs.
///
/// # Safety
/// Call once at process startup. When a handoff is declared, descriptor 197,
/// if open, must be the inherited slot with no other owner in this process.
pub unsafe fn resolve_at_process_entry<T>(
    resolve: impl FnOnce(&File, &str) -> Result<T, SourceContextError>,
) -> Result<Entry<T>, SourceContextError> {
    resolve_with(&mut Running, resolve)
}

pub(super) fn resolve_with<P: Process, T>(
    process: &mut P,
    resolve: impl FnOnce(&P::Descriptor, &str) -> Result<T, SourceContextError>,
) -> Result<Entry<T>, SourceContextError> {
    process.retire_handoff_descriptors();
    if process.var(GRANT_ENV).is_some() {
        drop(process.take_descriptor());
        return Err(refuse(
            ErrorCode::LaunchGrantAtConsumer,
            format!(
                "{GRANT_ENV} is set: a consumer is handed a descriptor ({DESCRIPTOR_ENV}), never a launch grant; the launcher that reads the grant did not run"
            ),
        ));
    }
    let Some(handoff) = process.var(DESCRIPTOR_ENV) else {
        return Ok(Entry::NoHandoff);
    };
    let descriptor = process.take_descriptor();
    single_threaded(process)?;
    let digest = super::parse_handoff(&handoff, DESCRIPTOR_ENV, DESCRIPTOR_FD)?;
    let resolved = resolve(&descriptor?, &digest)?;
    // Nothing in the resolution starts a thread; observed, not assumed.
    single_threaded(process)?;
    process.remove(DESCRIPTOR_ENV);
    Ok(Entry::Handed(resolved))
}

fn single_threaded(process: &impl Process) -> Result<(), SourceContextError> {
    match process.threads()? {
        1 => Ok(()),
        threads => Err(refuse(
            ErrorCode::EntryNotSingleThreaded,
            format!(
                "{threads} threads at the process entry; the handoff variable is removed only while one thread exists"
            ),
        )),
    }
}

/// The running process.
struct Running;

impl Process for Running {
    type Descriptor = File;

    fn take_descriptor(&mut self) -> Result<File, SourceContextError> {
        take_entry_descriptor()
    }

    fn threads(&self) -> Result<usize, SourceContextError> {
        thread_count()
    }
    fn var(&self, name: &str) -> Option<OsString> {
        std::env::var_os(name)
    }
    fn remove(&mut self, name: &str) {
        // SAFETY: `resolve_with` calls this only right after observing that
        // this process has one thread, and nothing between that observation
        // and this call starts one: no other thread can read or write the
        // environment concurrently.
        unsafe { std::env::remove_var(name) }
    }
    fn retire_handoff_descriptors(&mut self) {
        retire(DESCRIPTOR_FD);
        retire(GRANT_FD);
    }
}

/// The handoff slot belongs to this consumer at process entry. Duplicate it
/// with close-on-exec and drop the original before checking any declaration.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn take_entry_descriptor() -> Result<File, SourceContextError> {
    use std::os::fd::FromRawFd;
    let unreadable =
        |error: std::io::Error| refuse(ErrorCode::DescriptorUnreadable, error.to_string());
    // SAFETY: F_GETFD checks whether the reserved entry descriptor exists.
    if unsafe { super::sys::fcntl(DESCRIPTOR_FD, super::sys::F_GETFD) } < 0 {
        return Err(unreadable(std::io::Error::last_os_error()));
    }
    // SAFETY: the launcher transfers this reserved descriptor to this process.
    // The entry is its only owner and takes it once, before dispatch.
    let inherited = unsafe { File::from_raw_fd(DESCRIPTOR_FD) };
    inherited.try_clone().map_err(unreadable)
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn take_entry_descriptor() -> Result<File, SourceContextError> {
    Err(super::platform_unverified(
        "consuming the source context descriptor",
    ))
}

/// The number of threads of this process (the `Threads:` line of
/// `/proc/self/status`).
#[cfg(target_os = "linux")]
pub fn thread_count() -> Result<usize, SourceContextError> {
    let unobservable = |why: String| {
        refuse(
            ErrorCode::EntryNotSingleThreaded,
            format!("thread count unobservable (/proc/self/status): {why}"),
        )
    };
    let status = std::fs::read_to_string("/proc/self/status")
        .map_err(|error| unobservable(error.to_string()))?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"))
        .and_then(|count| count.trim().parse().ok())
        .filter(|count| *count >= 1)
        .ok_or_else(|| unobservable("no count".into()))
}

/// The number of threads of this process (`proc_pidinfo` with
/// `PROC_PIDTASKINFO`, `pti_threadnum`).
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn thread_count() -> Result<usize, SourceContextError> {
    use super::sys;
    let mut info = sys::ProcTaskInfo::default();
    let size = std::mem::size_of::<sys::ProcTaskInfo>() as i32;
    let pid = std::process::id() as i32;
    // SAFETY: the buffer is a `proc_taskinfo` of exactly `size` bytes owned
    // by this frame.
    let written = unsafe {
        sys::proc_pidinfo(
            pid,
            sys::PROC_PIDTASKINFO,
            0,
            (&mut info as *mut sys::ProcTaskInfo).cast(),
            size,
        )
    };
    if written != size || info.threadnum < 1 {
        return Err(refuse(
            ErrorCode::EntryNotSingleThreaded,
            format!(
                "thread count unobservable (proc_pidinfo returned {written}, threads {}): {}",
                info.threadnum,
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(info.threadnum as usize)
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
pub fn thread_count() -> Result<usize, SourceContextError> {
    Err(super::platform_unverified(
        "counting the threads of this process",
    ))
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn retire(fd: i32) {
    use super::sys;
    // SAFETY: fcntl reads and sets the flags of a descriptor number only.
    unsafe {
        let flags = sys::fcntl(fd, sys::F_GETFD);
        if flags >= 0 {
            sys::fcntl(fd, sys::F_SETFD, flags | sys::FD_CLOEXEC);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn retire(_: i32) {}

/// The entry with an observed thread count of one, for a probe child of a
/// test executable: the test harness runs each test on a thread of its own
/// while its main thread only waits for it (it reads no environment), so the
/// real count is two there. Never compiled outside tests.
#[cfg(all(test, any(target_os = "macos", target_os = "ios", target_os = "linux")))]
pub(super) fn resolve_in_test_probe<T>(
    resolve: impl FnOnce(&File, &str) -> Result<T, SourceContextError>,
) -> Result<Entry<T>, SourceContextError> {
    struct Probe(Running);
    impl Process for Probe {
        type Descriptor = File;
        fn take_descriptor(&mut self) -> Result<File, SourceContextError> {
            self.0.take_descriptor()
        }

        fn threads(&self) -> Result<usize, SourceContextError> {
            Ok(1)
        }
        fn var(&self, name: &str) -> Option<OsString> {
            self.0.var(name)
        }
        fn remove(&mut self, name: &str) {
            self.0.remove(name)
        }
        fn retire_handoff_descriptors(&mut self) {
            self.0.retire_handoff_descriptors()
        }
    }
    resolve_with(&mut Probe(Running), resolve)
}

#[cfg(all(test, any(target_os = "macos", target_os = "ios", target_os = "linux")))]
#[path = "entry_tests.rs"]
mod tests;
