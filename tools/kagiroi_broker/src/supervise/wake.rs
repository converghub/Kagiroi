//! The wait between two observations of the supervision loop (plan §12.29).
//!
//! A wait only decides when the loop looks again. The leader's exit is
//! observed solely by `Leader::exited` (`waitid` with `WNOWAIT`), every
//! timeout, signal and group decision stays in the loop, and no wait ever
//! reaps. Each wait lasts at most the loop's existing `POLL`.
//!
//! On macOS the wait is a kqueue that reports the leader's `NOTE_EXIT`,
//! registered after the exact exec grant. Where the event is unavailable
//! (registration failed) the wait is the same bounded sleep as before the
//! event existed. That is the same wait, not a fallback to another contract.
//! Elsewhere the wait is that sleep.
//!
//! The event is a hint that the exit is near, not that `waitid` can already
//! see it: measured on Darwin 27.2.0, `NOTE_EXIT` can be delivered, and
//! registration can fail with `ESRCH`, while `waitid(WNOHANG | WNOWAIT)`
//! still reports the leader as running (by up to a few milliseconds; the
//! order inside xnu's exit path is not confirmed from its source). So after
//! either one the waits do not jump back to the full bound: they start at
//! `NEAR_FIRST` and double up to the bound the loop passes.

use std::time::Duration;

/// The first wait once the exit is near (see the module comment).
#[cfg(target_os = "macos")]
const NEAR_FIRST: Duration = Duration::from_millis(1);

/// One bounded wait of the supervision loop.
pub(super) trait Wake {
    /// Returns after at most `limit`, possibly earlier.
    fn wait(&mut self, limit: Duration);
}

/// The plain bounded sleep.
pub(super) struct Sleep;

impl Wake for Sleep {
    fn wait(&mut self, limit: Duration) {
        std::thread::sleep(limit);
    }
}

/// The production wait for the granted leader `pid`.
#[cfg(target_os = "macos")]
pub(super) fn for_leader(pid: i32) -> Box<dyn Wake> {
    Box::new(ExitWake::register(pid))
}

/// The production wait for the granted leader `pid`.
#[cfg(not(target_os = "macos"))]
pub(super) fn for_leader(_pid: i32) -> Box<dyn Wake> {
    Box::new(Sleep)
}

/// A kqueue reporting `NOTE_EXIT` of one process. The descriptor is
/// close-on-exec (kqueues are also never inherited across fork), so no
/// child of this process, supervised or not, holds it.
#[cfg(target_os = "macos")]
pub(super) struct ExitWake {
    queue: Option<std::os::fd::OwnedFd>,
    /// The next wait once the exit is near: set when `NOTE_EXIT` was
    /// delivered or registration found the process exiting or exited
    /// (`ESRCH`). The queue is gone by then; this remembers that the exit is
    /// imminent although `waitid` may not see it yet.
    ///
    /// Bounded: each wait sleeps this step (at least `NEAR_FIRST`, so the
    /// loop never spins) and doubles it, never past the loop's bound. With
    /// the production bound of 100 ms the step reaches the bound after 7
    /// waits (1+2+…+64 = 127 ms in all) and from then on every wait is the
    /// plain bounded sleep again. The loop's own deadline and signal checks
    /// run between waits as before.
    near: Option<Duration>,
}

#[cfg(target_os = "macos")]
impl ExitWake {
    pub(super) fn register(pid: i32) -> Self {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let mut wake = ExitWake {
            queue: None,
            near: None,
        };
        // SAFETY: kqueue() takes no arguments and returns a descriptor or -1.
        let raw = unsafe { libc::kqueue() };
        if raw < 0 {
            return wake;
        }
        // SAFETY: `raw` is a fresh descriptor owned only here.
        let queue = unsafe { OwnedFd::from_raw_fd(raw) };
        // SAFETY: fcntl on a descriptor this function owns.
        if unsafe { libc::fcntl(queue.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
            return wake;
        }
        // SAFETY: `kevent` is plain old data.
        let mut change: libc::kevent = unsafe { std::mem::zeroed() };
        change.ident = pid as libc::uintptr_t;
        change.filter = libc::EVFILT_PROC;
        change.flags = libc::EV_ADD | libc::EV_ENABLE;
        change.fflags = libc::NOTE_EXIT;
        let immediately = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: one valid change and no event slots.
        let registered = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                &immediately,
            )
        };
        if registered == 0 {
            wake.queue = Some(queue);
        } else if std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            wake.near = Some(NEAR_FIRST);
        }
        wake
    }

    #[cfg(test)]
    pub(super) fn descriptor(&self) -> Option<i32> {
        use std::os::fd::AsRawFd;
        self.queue.as_ref().map(AsRawFd::as_raw_fd)
    }
}

#[cfg(target_os = "macos")]
impl Wake for ExitWake {
    fn wait(&mut self, limit: Duration) {
        use std::os::fd::AsRawFd;
        if let Some(step) = self.near {
            let step = step.min(limit);
            std::thread::sleep(step);
            self.near = Some(step.saturating_mul(2).max(NEAR_FIRST));
            return;
        }
        let Some(queue) = &self.queue else {
            return Sleep.wait(limit);
        };
        let started = std::time::Instant::now();
        let timeout = libc::timespec {
            tv_sec: limit.as_secs() as libc::time_t,
            tv_nsec: limit.subsec_nanos() as libc::c_long,
        };
        // SAFETY: `kevent` is plain old data.
        let mut event: libc::kevent = unsafe { std::mem::zeroed() };
        // SAFETY: no changes and one valid event slot for the call.
        let count = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                std::ptr::null(),
                0,
                &mut event,
                1,
                &timeout,
            )
        };
        if count > 0 {
            // The registered NOTE_EXIT is delivered once. `waitid` may not
            // see the exit yet, so later waits back off from NEAR_FIRST up
            // to the bound instead of sleeping the whole bound at once.
            self.queue = None;
            self.near = Some(NEAR_FIRST);
        } else if count < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            self.queue = None;
            Sleep.wait(limit.saturating_sub(started.elapsed()));
        }
        // 0: the whole limit elapsed. EINTR: a managed signal; look again.
    }
}
