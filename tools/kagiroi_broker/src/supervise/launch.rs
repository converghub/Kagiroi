//! The workload cannot exec until its parent durably records the exact OS
//! birth. EOF or a missing grant fails closed inside pre_exec. The spawn thread
//! only avoids Command::spawn's wait-for-exec deadlock; it is not a custodian.
use crate::hostproc::{self, Observation};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
    mpsc,
};
use std::thread;
use std::time::Duration;

pub const TIMEOUT_MS: u64 = 5000;
const GRANT: u8 = 0xa7;
const POLL: Duration = Duration::from_millis(10);
/// How long the launch thread may take to finish after the grant or a
/// failure, measured from the parent's shutdown.
const CLEANUP_MS: u64 = 2000;

/// Waits until `finished` reports the launch thread done (it sends as its
/// last statement, after releasing every launch resource), or until the
/// monotonic `deadline`. `false` is the unobserved cleanup. The deadline
/// keeps its meaning; the report only ends the wait as soon as the thread
/// is done instead of at the next 10 ms check.
fn finished_by(finished: &mpsc::Receiver<()>, deadline: u64) -> bool {
    loop {
        let now = hostproc::monotonic_ms();
        if now >= deadline {
            return matches!(finished.try_recv(), Ok(()));
        }
        match finished.recv_timeout(Duration::from_millis(deadline - now)) {
            Ok(()) => return true,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            // The thread ended without its report: it panicked, which the
            // join below observes and reports as before.
            Err(mpsc::RecvTimeoutError::Disconnected) => return true,
        }
    }
}

pub(super) struct Failure {
    pub error: io::Error,
    pub birth: Option<Observation>,
    pub cleanup_observed: bool,
}

fn permitted(deadline: u64, interrupt: &AtomicI32) -> io::Result<()> {
    if interrupt.load(Ordering::SeqCst) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "native_launch_interrupted",
        ));
    }
    if hostproc::monotonic_ms() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "native_launch_deadline",
        ));
    }
    Ok(())
}

pub(super) fn spawn(
    mut command: Command,
    deadline: u64,
    interrupt: &AtomicI32,
    record: impl FnOnce(&Observation) -> io::Result<()>,
) -> Result<(Child, Observation), Failure> {
    let simple_error = |error| Failure {
        error,
        birth: None,
        cleanup_observed: true,
    };
    let (parent, child) = UnixStream::pair().map_err(simple_error)?;
    parent.set_read_timeout(Some(POLL)).map_err(simple_error)?;
    child
        .set_read_timeout(Some(Duration::from_millis(TIMEOUT_MS)))
        .map_err(simple_error)?;
    child
        .set_write_timeout(Some(Duration::from_millis(TIMEOUT_MS)))
        .map_err(simple_error)?;
    let parent = Arc::new(parent);
    let parent_fd = parent.as_raw_fd();
    let child_fd = child.as_raw_fd();
    for fd in [parent_fd, child_fd] {
        // SAFETY: the descriptors are live UnixStreams owned above.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 || flags & libc::FD_CLOEXEC == 0 {
            return Err(simple_error(io::Error::other(
                "native_launch_socket_not_cloexec",
            )));
        }
    }
    // SAFETY: after fork this callback performs only close/setsid/getpid,
    // read/write, errno queries and stack-only byte operations. All owned
    // descriptors stay alive in the spawn thread until spawn returns.
    unsafe {
        command.pre_exec(move || {
            libc::close(parent_fd);
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            let bytes = libc::getpid().to_ne_bytes();
            let mut offset = 0;
            while offset < bytes.len() {
                let count = libc::write(
                    child_fd,
                    bytes[offset..].as_ptr().cast(),
                    bytes.len() - offset,
                );
                if count > 0 {
                    offset += count as usize;
                    continue;
                }
                let error = io::Error::last_os_error();
                if count < 0 && error.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            let mut permit = 0u8;
            loop {
                let count = libc::read(child_fd, (&mut permit as *mut u8).cast(), 1);
                if count == 1 && permit == GRANT {
                    break;
                }
                if count < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            libc::close(child_fd);
            Ok(())
        });
    }
    let keep_parent = Arc::clone(&parent);
    let (report, finished) = mpsc::sync_channel::<()>(1);
    let worker = thread::Builder::new()
        .name("broker-launch".into())
        .spawn(move || {
            // Keep both descriptor numbers reserved even during cancellation.
            // shutdown(Write), rather than an early close, makes the peer see EOF.
            let endpoints = (keep_parent, child);
            let spawned = command.spawn();
            drop(command);
            drop(endpoints);
            let _ = report.send(());
            spawned
        })
        .map_err(simple_error)?;
    let mut birth = None;
    let ready = (|| -> io::Result<Observation> {
        let mut bytes = [0u8; std::mem::size_of::<libc::pid_t>()];
        let mut offset = 0;
        while offset < bytes.len() {
            permitted(deadline, interrupt)?;
            if worker.is_finished() {
                return Err(io::Error::other("native_launch_ended_before_ready"));
            }
            match (&*parent).read(&mut bytes[offset..]) {
                Ok(0) => return Err(io::Error::other("native_launch_ready_eof")),
                Ok(count) => offset += count,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        let pid = libc::pid_t::from_ne_bytes(bytes);
        let observed = hostproc::observe(pid)
            .ok_or_else(|| io::Error::other("native_launch_identity_unavailable"))?;
        if observed.pid <= 1
            || observed.parent_pid != std::process::id() as i32
            || observed.session_id != pid
            || observed.process_group_id != pid
            || observed.terminal_state
        {
            return Err(io::Error::other("native_launch_identity_invalid"));
        }
        birth = Some(observed.clone());
        permitted(deadline, interrupt)?;
        record(&observed)?;
        permitted(deadline, interrupt)?;
        if hostproc::observe(pid).as_ref() != Some(&observed) {
            return Err(io::Error::other(
                "native_launch_identity_changed_before_grant",
            ));
        }
        (&*parent).write_all(&[GRANT])?;
        Ok(observed)
    })();
    // On every failure the ungranted child exits without executing. Keeping
    // the socket allocated prevents a delayed fork from closing a reused FD.
    let _ = parent.shutdown(Shutdown::Write);
    let cleanup_deadline = hostproc::monotonic_ms().saturating_add(CLEANUP_MS);
    if !finished_by(&finished, cleanup_deadline) {
        return Err(Failure {
            error: io::Error::other("native_launch_cleanup_unobserved"),
            birth,
            cleanup_observed: false,
        });
    }
    let spawned = worker.join().map_err(|_| Failure {
        error: io::Error::other("native_launch_thread_panicked"),
        birth: birth.clone(),
        cleanup_observed: false,
    })?;
    match (ready, spawned) {
        (Ok(observed), Ok(child)) if child.id() as i32 == observed.pid => Ok((child, observed)),
        (Ok(_), Err(error)) => Err(Failure {
            error,
            birth,
            cleanup_observed: true,
        }),
        (Err(error), Err(spawn_error)) => Err(Failure {
            error: if birth.is_none() { spawn_error } else { error },
            birth,
            cleanup_observed: true,
        }),
        (_, Ok(mut child)) => {
            // An exec without our exact grant is an integrity failure. This
            // handle is still our unreaped child; retain a failed cleanup fact.
            let _ = child.kill();
            let _ = child.try_wait();
            Err(Failure {
                error: io::Error::other("native_launch_result_inconsistent"),
                birth,
                cleanup_observed: false,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cleanup deadline keeps its meaning: a report ends the wait at
    /// once, a missing report is the unobserved cleanup exactly at the
    /// deadline (never earlier), and a thread that ended without reporting
    /// (a panic) is left to the join, which reports it.
    #[test]
    fn the_cleanup_wait_ends_at_the_report_or_exactly_at_its_deadline() {
        let (report, finished) = mpsc::sync_channel::<()>(1);
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            report.send(()).unwrap();
        });
        let started = hostproc::monotonic_ms();
        assert!(finished_by(&finished, started + 30_000));
        let waited = hostproc::monotonic_ms() - started;
        assert!((40..10_000).contains(&waited), "{waited} ms");
        sender.join().unwrap();

        let (report, finished) = mpsc::sync_channel::<()>(1);
        let started = hostproc::monotonic_ms();
        assert!(!finished_by(&finished, started + 200));
        let waited = hostproc::monotonic_ms() - started;
        assert!((200..10_000).contains(&waited), "{waited} ms");
        drop(report);

        let (report, finished) = mpsc::sync_channel::<()>(1);
        drop(report);
        assert!(finished_by(&finished, hostproc::monotonic_ms() + 30_000));
    }
}
