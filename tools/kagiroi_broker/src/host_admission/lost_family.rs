//! Whether the flight of a broker root in the host RAM ledger is gone for
//! good, from fresh OS observations only (no record, name or age of the
//! root decides it). Every admission asks this about each root of this boot
//! (`admission::Host::managed_family_lost`), so a flight killed in a
//! checkout nobody uses again stops holding its bytes until a restart.
//!
//! A root is lost when all of these hold:
//!
//! * its owner (the broker) and the process of each child grant no longer
//!   exist: the number is free, names an exited process, or names another
//!   birth;
//! * no live process is in a session led by one of those processes (a gate
//!   that outlived them stays in its leader's session);
//! * no live process that was born after the root was admitted has its
//!   working directory in the root's checkout (whatever the flight started
//!   was born after its admission; an agent's long-lived shell was not).
//!
//! Anything that cannot be observed keeps the root. `scripts/
//! kagiroi_host_ram_release.py` applies the same rule for an operator.
use super::*;

/// A process born this much before the admission still counts as possibly
/// the flight's: the two times come from clocks that may be stepped.
const BIRTH_SLACK_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Process {
    Live,
    /// No such process, or the recorded birth in its exited state.
    Gone,
    /// The number names another birth: the recorded one is gone and so is
    /// any session it led (a number is not reused while it names a session).
    Reused,
    Unknown,
}

/// One live process of the host.
pub(super) struct Seen {
    pub session: Option<i32>,
    pub cwd: Option<PathBuf>,
    pub started_unix_ms: Option<u64>,
}

fn process(owner: &Owner) -> Process {
    let Ok(pid) = i32::try_from(owner.pid) else {
        return Process::Unknown;
    };
    match hostproc::identity_status(pid, &owner.process_birth) {
        hostproc::IDENTITY_MATCHED => Process::Live,
        hostproc::IDENTITY_STALE => match hostproc::observe(pid) {
            Some(observed) if observed.start_token != format!("sha256:{}", owner.process_birth) => {
                Process::Reused
            }
            _ => Process::Gone,
        },
        _ => Process::Unknown,
    }
}

fn host_processes() -> io::Result<Vec<Seen>> {
    let mut seen = Vec::new();
    for pid in hostproc::all_pids()? {
        // SAFETY: getsid only queries this PID's session.
        let session = unsafe { libc::getsid(pid) };
        if session < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            continue;
        }
        seen.push(Seen {
            session: (session >= 0).then_some(session),
            cwd: hostproc::process_cwd(pid),
            started_unix_ms: hostproc::started_unix_ms(pid),
        });
    }
    Ok(seen)
}

pub(super) fn judged_lost(
    root: &managed::RootGrant,
    children: &[&managed::ChildGrant],
    process: impl Fn(&Owner) -> Process,
    host: impl FnOnce() -> io::Result<Vec<Seen>>,
) -> bool {
    let mut sessions = Vec::new();
    for owner in std::iter::once(&root.owner).chain(children.iter().map(|child| &child.owner)) {
        match process(owner) {
            Process::Gone => sessions.extend(i32::try_from(owner.pid)),
            Process::Reused => {}
            Process::Live | Process::Unknown => return false,
        }
    }
    // The host is listed only for a root whose own processes are all gone.
    let Ok(seen) = host() else {
        return false;
    };
    let checkout = Path::new(&root.owner.checkout);
    let earliest = root.admitted_unix_ms.saturating_sub(BIRTH_SLACK_MS);
    !seen.iter().any(|seen| {
        seen.session
            .is_none_or(|session| sessions.contains(&session))
            || seen
                .cwd
                .as_deref()
                .is_some_and(|cwd| cwd.starts_with(checkout))
                && seen
                    .started_unix_ms
                    .is_none_or(|started| started >= earliest)
    })
}

pub(super) fn lost(root: &managed::RootGrant, children: &[&managed::ChildGrant]) -> bool {
    judged_lost(root, children, process, host_processes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADMITTED: u64 = 1_000_000_000;

    fn owner(pid: u32) -> Owner {
        Owner {
            checkout: "/lanes/lost".into(),
            checkout_identity: (1, 2),
            action_digest: "a".repeat(64),
            source_generation: "b".repeat(64),
            epoch: 1,
            nonce: "c".repeat(64),
            pid,
            process_birth: "d".repeat(64),
            boot_session: "boot".into(),
            scope: "broker-test".into(),
            phase: Phase::HostGate,
            execution_class: ExecutionClass::AuthorityFreeLocalDiagnostic,
        }
    }

    fn family() -> (managed::RootGrant, managed::ChildGrant) {
        let root: managed::RootGrant = serde_json::from_value(json!({
            "grant_id": "root", "owner": owner(10), "bytes": 12u64 << 30,
            "resident_bytes": 4u64 << 30, "work": {"kind": "heavy"}, "ticket": 1,
            "state": {"state": "started"}, "admitted_unix_ms": ADMITTED,
            "max_execution_ms": null,
        }))
        .unwrap();
        let child: managed::ChildGrant = serde_json::from_value(json!({
            "grant_id": "child", "root_id": "root", "parent_id": "root", "owner": owner(20),
            "bytes": 8u64 << 30, "resident_bytes": 1u64 << 30, "state": {"state": "started"},
        }))
        .unwrap();
        (root, child)
    }

    fn seen(session: Option<i32>, cwd: Option<&str>, started: Option<u64>) -> Seen {
        Seen {
            session,
            cwd: cwd.map(PathBuf::from),
            started_unix_ms: started,
        }
    }

    fn judge(states: [Process; 2], host: Vec<Seen>) -> bool {
        let (root, child) = family();
        judged_lost(
            &root,
            &[&child],
            |owner| states[usize::from(owner.pid == 20)],
            || Ok(host),
        )
    }

    #[test]
    fn a_family_is_lost_only_when_every_process_of_it_is_gone() {
        use Process::{Gone, Live, Reused, Unknown};
        let unrelated = || {
            vec![
                seen(Some(1), Some("/"), Some(1)),
                seen(Some(30), None, None),
                // A long-lived shell of the checkout's agent.
                seen(Some(40), Some("/lanes/lost"), Some(ADMITTED - 3_600_000)),
                seen(Some(50), Some("/lanes/lost-and-found"), Some(ADMITTED + 1)),
            ]
        };
        assert!(judge([Gone, Gone], unrelated()));
        assert!(judge([Reused, Gone], unrelated()));
        for states in [[Live, Gone], [Gone, Live], [Unknown, Gone], [Gone, Unknown]] {
            assert!(!judge(states, unrelated()), "{states:?}");
        }
    }

    #[test]
    fn the_host_is_listed_only_after_the_family_is_gone_and_must_be_readable() {
        let (root, child) = family();
        let listed = std::cell::Cell::new(false);
        assert!(!judged_lost(
            &root,
            &[&child],
            |_| Process::Live,
            || {
                listed.set(true);
                Ok(Vec::new())
            }
        ));
        assert!(!listed.get());
        assert!(!judged_lost(
            &root,
            &[&child],
            |_| Process::Gone,
            || { Err(io::Error::other("unreadable")) }
        ));
    }

    #[test]
    fn survivors_keep_the_family() {
        use Process::{Gone, Reused};
        // A member of a session one of the gone processes led.
        assert!(!judge(
            [Gone, Gone],
            vec![seen(Some(20), Some("/"), Some(1))]
        ));
        assert!(!judge([Gone, Gone], vec![seen(Some(10), None, None)]));
        // A reused number no longer names the old session.
        assert!(judge(
            [Gone, Reused],
            vec![seen(Some(20), Some("/"), Some(1))]
        ));
        // A session that cannot be read may be one of them.
        assert!(!judge([Gone, Gone], vec![seen(None, Some("/"), Some(1))]));
        // Born after the admission (or within the slack, or at an unknown
        // time) in the checkout or below it.
        for started in [Some(ADMITTED + 5), Some(ADMITTED - BIRTH_SLACK_MS), None] {
            for cwd in ["/lanes/lost", "/lanes/lost/out/cargo"] {
                assert!(
                    !judge([Gone, Gone], vec![seen(Some(60), Some(cwd), started)]),
                    "{cwd} {started:?}"
                );
            }
        }
        assert!(judge(
            [Gone, Gone],
            vec![seen(
                Some(60),
                Some("/lanes/lost"),
                Some(ADMITTED - BIRTH_SLACK_MS - 1)
            )]
        ));
    }

    #[test]
    fn real_processes_are_observed() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("/bin/sleep");
        child.arg("600").process_group(0);
        let mut child = child.spawn().unwrap();
        let pid = child.id() as i32;
        let mut live = owner(child.id());
        live.process_birth = (0..500)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                hostproc::pid_identity(pid)
            })
            .unwrap();
        assert_eq!(process(&live), Process::Live);
        assert_eq!(process(&owner(child.id())), Process::Reused);
        let started = hostproc::started_unix_ms(pid);
        let listed = host_processes().unwrap();
        assert!(listed.iter().any(|seen| seen.session.is_some()
            && seen.cwd.is_some()
            && seen.started_unix_ms == started));
        if cfg!(target_os = "macos") {
            let now = hostproc::epoch_ms();
            assert!(started.is_some_and(|started| now.abs_diff(started) < 600_000));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(process(&live), Process::Gone);
    }
}
