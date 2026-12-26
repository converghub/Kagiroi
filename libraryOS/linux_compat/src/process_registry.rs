//! Linux process identity registry facade.
//!
//! The current substrate is backed by the kernel proc-stats snapshot exposed
//! through `libos_common`; procfs remains a compatibility view, not the source
//! of identity truth. This is a facade, not yet a full process-lifetime
//! registry: exited tasks are observed as absent until the typed exit lifecycle
//! is surfaced here. In particular, this module has no API that can mint the
//! private `process_lifecycle` module's `LiveOwned` registration authority.

pub use libos_common::process_identity::{
    LinuxIdentity, LinuxTaskState, THREAD_GROUP_SNAPSHOT_CAPACITY, ThreadGroupSnapshot,
};

pub fn identity(pid: u32) -> Option<LinuxIdentity> {
    libos_common::process_identity::identity(pid)
}

pub fn tgid_of(pid: u32) -> Option<u32> {
    libos_common::process_identity::tgid_of(pid)
}

pub fn pid_live(pid: u32) -> bool {
    libos_common::process_identity::pid_live(pid)
}

pub fn thread_group(pid: u32) -> Option<ThreadGroupSnapshot> {
    libos_common::process_identity::thread_group(pid)
}
