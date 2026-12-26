//! The readiness request and its one enrollment per full thread identifier.

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
#[path = "descriptor_wait_active.rs"]
pub(crate) mod active;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// What one arming enrolls: every object of the caller's table it names
/// (negative numbers name nothing), each for what is wanted of it; an edge
/// object that wants nothing is enrolled for reading (its next ring or byte
/// wakes the thread whatever it holds already). Entries are `(descriptor,
/// wanted facts)` in the Kernel's readiness bits.
pub(crate) fn enrollment(objects: &[abi::poll_arm::ObjectV1]) -> Vec<(i32, u32)> {
    use abi::poll_arm::{READY_READ_V1, WANT_EDGE_V1, WANTS_V1};
    objects
        .iter()
        .filter(|object| object.fd >= 0)
        .map(|object| {
            let want = object.want & WANTS_V1;
            let want = if object.want & WANT_EDGE_V1 != 0 && want == 0 {
                READY_READ_V1
            } else {
                want
            };
            (object.fd, u32::from(want))
        })
        .collect()
}

/// The result of one arming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Something judged is ready: the count is returned.
    Ready(usize),
    /// A scan found nothing (zero is returned; a scan enrolls nothing).
    Nothing,
    /// A deliverable signal ended the arming (EINTR).
    Interrupted,
    /// Nothing ready: the thread waits, with the arming's signal mask.
    Enrolled,
}

/// `interrupted` is asked only when nothing is ready and the call may sleep,
/// as ppoll asks it after its scan: readiness wins over a signal.
pub(crate) fn outcome(
    ready: usize,
    scan_only: bool,
    signal: bool,
    interrupted: impl FnOnce() -> bool,
) -> Outcome {
    if ready != 0 {
        Outcome::Ready(ready)
    } else if scan_only {
        Outcome::Nothing
    } else if signal && interrupted() {
        Outcome::Interrupted
    } else {
        Outcome::Enrolled
    }
}

/// Enrollments by thread (full PID). A thread holds at most one, from its
/// last arming until the next one, DISARM or its retirement: an arming first
/// takes the previous one out and keeps what it enrolls again.
pub(crate) struct Enrolled<T> {
    by_thread: BTreeMap<u32, T>,
}

impl<T> Enrolled<T> {
    pub(crate) const fn new() -> Self {
        Self {
            by_thread: BTreeMap::new(),
        }
    }

    /// Take the thread's enrollment out (DISARM, retirement, a new arming).
    pub(crate) fn take(&mut self, thread: u32) -> Option<T> {
        self.by_thread.remove(&thread)
    }

    /// Record the thread's enrollment. The thread took its previous one out
    /// in the same call; one found here is returned to be withdrawn too.
    pub(crate) fn put(&mut self, thread: u32, enrollment: T) -> Option<T> {
        self.by_thread.insert(thread, enrollment)
    }
}
