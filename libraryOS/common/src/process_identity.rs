//! Linux process identity facade backed by kernel proc-stats snapshots.
//!
//! This is intentionally not procfs-backed. The current substrate is a
//! non-blocking snapshot facade, not a full lifetime registry: exited or
//! released tasks are represented as missing identities until a typed exit
//! lifecycle source is wired in.

use core::cmp::min;

use crate::{proc, query_proc_stats};

const PROC_STATS_IDENTITY_CAPACITY: usize = 256;
pub const THREAD_GROUP_SNAPSHOT_CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxTaskState {
    Runnable,
    Sleeping,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxIdentity {
    pub kagiroi_pid: u32,
    pub linux_pid: u32,
    pub linux_tgid: u32,
    pub state: LinuxTaskState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadGroupSnapshot {
    pub linux_tgid: u32,
    pub pids: [u32; THREAD_GROUP_SNAPSHOT_CAPACITY],
    pub len: usize,
    pub truncated: bool,
}

pub fn identity(pid: u32) -> Option<LinuxIdentity> {
    if pid == 0 {
        return None;
    }
    with_recent_entries(Some(pid), |entries| {
        entries
            .iter()
            .find(|entry| entry.pid == pid)
            .and_then(|entry| identity_from_entry(*entry))
    })?
}

pub fn tgid_of(pid: u32) -> Option<u32> {
    identity(pid)
        .map(|identity| identity.linux_tgid)
        .filter(|tgid| *tgid != 0)
}

pub fn tgid_from_proc_stat_entry(entry: proc::ProcStatEntryV1) -> Option<u32> {
    identity_from_entry(entry).map(|identity| identity.linux_tgid)
}

pub fn pid_live(pid: u32) -> bool {
    identity(pid).is_some()
}

pub fn thread_group(pid: u32) -> Option<ThreadGroupSnapshot> {
    let tgid = tgid_of(pid)?;
    with_recent_entries(None, |entries| {
        let mut snapshot = ThreadGroupSnapshot {
            linux_tgid: tgid,
            pids: [0; THREAD_GROUP_SNAPSHOT_CAPACITY],
            len: 0,
            truncated: false,
        };
        for entry in entries {
            if entry.pid == 0 || entry.linux_tgid != tgid {
                continue;
            }
            if snapshot.len >= snapshot.pids.len() {
                snapshot.truncated = true;
                continue;
            }
            snapshot.pids[snapshot.len] = entry.pid;
            snapshot.len += 1;
        }
        snapshot
    })
}

/// One kernel snapshot answers the lookups of the next few milliseconds.
///
/// A desktop pass asks for the identity of many PIDs, and each answer used to
/// be a walk of the kernel's whole process table. A snapshot is already a past
/// observation when it returns; reusing it only bounds how far in the past.
/// A PID that is absent from a reused snapshot is looked up afresh, so a
/// process that started since is found, and "absent" is never a reused answer.
/// Without the in-place virtual counter there is no cheap clock and every
/// lookup takes its own snapshot.
struct RecentSnapshot {
    taken: Option<u64>,
    used: usize,
    entries: [proc::ProcStatEntryV1; PROC_STATS_IDENTITY_CAPACITY],
}

const NO_ENTRY: proc::ProcStatEntryV1 = proc::ProcStatEntryV1 {
    pid: 0,
    state: proc::ProcStateV1::Unknown,
    current_core: 0,
    reserved0: 0,
    linux_tgid: 0,
    total_ticks: 0,
    last_run_tick: 0,
    cr3_phys: 0,
    entry_point: 0,
};

static RECENT: spin::Mutex<RecentSnapshot> = spin::Mutex::new(RecentSnapshot {
    taken: None,
    used: 0,
    entries: [NO_ENTRY; PROC_STATS_IDENTITY_CAPACITY],
});

/// 5 ms: shorter than a scheduler slice of three ticks.
#[cfg_attr(
    not(all(target_arch = "aarch64", target_os = "none", not(test))),
    allow(dead_code)
)]
const RECENT_SNAPSHOT_DIVISOR: u64 = 200;

/// The virtual counter and how many of its ticks a snapshot stays usable.
fn snapshot_clock() -> Option<(u64, u64)> {
    #[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
    {
        if kagiroi_rt::aarch64_el0_features()
            & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK
            == 0
        {
            return None;
        }
        let sample = crate::control_retirement_probe::sample_virtual_counter()?;
        Some((sample.counter, sample.frequency / RECENT_SNAPSHOT_DIVISOR))
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none", not(test))))]
    {
        None
    }
}

fn snapshot_usable(
    recent: &RecentSnapshot,
    clock: Option<(u64, u64)>,
    wanted: Option<u32>,
) -> bool {
    let (Some(taken), Some((now, ticks))) = (recent.taken, clock) else {
        return false;
    };
    now.wrapping_sub(taken) < ticks
        && wanted.is_none_or(|pid| recent.entries[..recent.used].iter().any(|e| e.pid == pid))
}

fn with_recent_entries<R>(
    wanted: Option<u32>,
    read: impl FnOnce(&[proc::ProcStatEntryV1]) -> R,
) -> Option<R> {
    let clock = snapshot_clock();
    let mut recent = RECENT.lock();
    if !snapshot_usable(&recent, clock, wanted) {
        recent.taken = None;
        let mut header = proc::ProcStatsSnapshotV1::default();
        let used = query_proc_stats(&mut header, &mut recent.entries).ok()?;
        recent.used = min(used, PROC_STATS_IDENTITY_CAPACITY);
        recent.taken = clock.map(|(now, _)| now);
    }
    Some(read(&recent.entries[..recent.used]))
}

fn identity_from_entry(entry: proc::ProcStatEntryV1) -> Option<LinuxIdentity> {
    if entry.pid == 0 || entry.linux_tgid == 0 {
        return None;
    }
    Some(LinuxIdentity {
        kagiroi_pid: entry.pid,
        linux_pid: entry.pid,
        linux_tgid: entry.linux_tgid,
        state: task_state_from_proc(entry.state),
    })
}

fn task_state_from_proc(state: proc::ProcStateV1) -> LinuxTaskState {
    match state {
        proc::ProcStateV1::Running | proc::ProcStateV1::Runnable => LinuxTaskState::Runnable,
        proc::ProcStateV1::Dormant => LinuxTaskState::Sleeping,
        proc::ProcStateV1::Unknown => LinuxTaskState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_is_reused_only_while_recent_and_only_for_a_pid_it_holds() {
        let mut recent = RecentSnapshot {
            taken: Some(1_000),
            used: 2,
            entries: [NO_ENTRY; PROC_STATS_IDENTITY_CAPACITY],
        };
        recent.entries[0].pid = 42;
        recent.entries[1].pid = 43;
        // A stale row beyond `used` is not part of the snapshot.
        recent.entries[2].pid = 44;
        assert!(snapshot_usable(&recent, Some((1_099, 100)), Some(42)));
        assert!(snapshot_usable(&recent, Some((1_099, 100)), None));
        assert!(!snapshot_usable(&recent, Some((1_100, 100)), Some(42)));
        assert!(!snapshot_usable(&recent, Some((1_050, 100)), Some(44)));
        assert!(!snapshot_usable(&recent, Some((1_050, 100)), Some(99)));
        // No clock, or no snapshot yet: always a fresh observation.
        assert!(!snapshot_usable(&recent, None, Some(42)));
        recent.taken = None;
        assert!(!snapshot_usable(&recent, Some((1_050, 100)), Some(42)));
    }

    use crate::{Error, Result, set_query_proc_stats_hook};
    use std::sync::Mutex;

    static HOOK_LOCK: Mutex<()> = Mutex::new(());

    fn identity_hook(
        header: &mut proc::ProcStatsSnapshotV1,
        entries: &mut [proc::ProcStatEntryV1],
    ) -> Result<usize> {
        header.version = proc::SNAPSHOT_VERSION_V1;
        entries[0] = proc::ProcStatEntryV1 {
            pid: 42,
            linux_tgid: 40,
            state: proc::ProcStateV1::Running,
            ..proc::ProcStatEntryV1::default()
        };
        entries[1] = proc::ProcStatEntryV1 {
            pid: 43,
            linux_tgid: 40,
            state: proc::ProcStateV1::Dormant,
            ..proc::ProcStatEntryV1::default()
        };
        entries[2] = proc::ProcStatEntryV1 {
            pid: 50,
            linux_tgid: 50,
            state: proc::ProcStateV1::Runnable,
            ..proc::ProcStatEntryV1::default()
        };
        Ok(3)
    }

    fn dead_pid_hook(
        header: &mut proc::ProcStatsSnapshotV1,
        entries: &mut [proc::ProcStatEntryV1],
    ) -> Result<usize> {
        header.version = proc::SNAPSHOT_VERSION_V1;
        entries[0] = proc::ProcStatEntryV1 {
            pid: 60,
            linux_tgid: 60,
            state: proc::ProcStateV1::Unknown,
            ..proc::ProcStatEntryV1::default()
        };
        Ok(1)
    }

    fn failing_hook(
        _header: &mut proc::ProcStatsSnapshotV1,
        _entries: &mut [proc::ProcStatEntryV1],
    ) -> Result<usize> {
        Err(Error::IOError)
    }

    #[test]
    fn registry_returns_tgid_without_procfs_read() {
        let _guard = HOOK_LOCK.lock().expect("process identity hook lock");
        set_query_proc_stats_hook(Some(identity_hook));
        assert_eq!(tgid_of(42), Some(40));
        assert_eq!(tgid_of(50), Some(50));
        assert_eq!(tgid_of(999), None);
        assert_eq!(
            tgid_from_proc_stat_entry(proc::ProcStatEntryV1 {
                pid: 44,
                linux_tgid: 40,
                ..proc::ProcStatEntryV1::default()
            }),
            Some(40)
        );
        set_query_proc_stats_hook(None);
    }

    #[test]
    fn registry_thread_group_snapshot_lists_helper_thread() {
        let _guard = HOOK_LOCK.lock().expect("process identity hook lock");
        set_query_proc_stats_hook(Some(identity_hook));
        let group = thread_group(42).expect("thread group");
        assert_eq!(group.linux_tgid, 40);
        assert_eq!(group.len, 2);
        assert_eq!(&group.pids[..group.len], &[42, 43]);
        assert!(!group.truncated);
        set_query_proc_stats_hook(None);
    }

    #[test]
    fn registry_identity_maps_proc_state() {
        let _guard = HOOK_LOCK.lock().expect("process identity hook lock");
        set_query_proc_stats_hook(Some(identity_hook));
        let task = identity(43).expect("identity");
        assert_eq!(task.kagiroi_pid, 43);
        assert_eq!(task.linux_tgid, 40);
        assert_eq!(task.state, LinuxTaskState::Sleeping);
        set_query_proc_stats_hook(None);
    }

    #[test]
    fn registry_pid_live_tracks_proc_stats_membership() {
        let _guard = HOOK_LOCK.lock().expect("process identity hook lock");
        set_query_proc_stats_hook(Some(identity_hook));
        assert!(pid_live(42));
        assert!(pid_live(43));
        assert!(!pid_live(44));
        set_query_proc_stats_hook(None);
    }

    #[test]
    fn registry_dead_pid_fails_closed_without_synthesized_tgid() {
        let _guard = HOOK_LOCK.lock().expect("process identity hook lock");
        set_query_proc_stats_hook(Some(identity_hook));
        assert_eq!(identity(999), None);
        assert_eq!(tgid_of(999), None);
        assert_eq!(thread_group(999), None);
        assert!(!pid_live(999));
        set_query_proc_stats_hook(None);
    }

    #[test]
    fn registry_exit_state_is_not_synthesized_by_proc_stats_facade() {
        let _guard = HOOK_LOCK.lock().expect("process identity hook lock");
        set_query_proc_stats_hook(Some(dead_pid_hook));
        let unknown = identity(60).expect("live unknown identity");
        assert_eq!(unknown.state, LinuxTaskState::Unknown);

        // Exit/zombie state is not present in the proc-stats substrate. Once a
        // task leaves the snapshot, the facade must fail closed instead of
        // inventing an exited identity or stale tgid.
        assert_eq!(identity(61), None);
        assert_eq!(tgid_of(61), None);
        assert!(!pid_live(61));
        set_query_proc_stats_hook(None);
    }

    #[test]
    fn registry_query_failure_fails_closed_to_none() {
        let _guard = HOOK_LOCK.lock().expect("process identity hook lock");
        set_query_proc_stats_hook(Some(failing_hook));
        assert_eq!(identity(91), None);
        assert_eq!(tgid_of(91), None);
        assert_eq!(thread_group(91), None);
        assert!(!pid_live(91));
        set_query_proc_stats_hook(None);
    }
}
