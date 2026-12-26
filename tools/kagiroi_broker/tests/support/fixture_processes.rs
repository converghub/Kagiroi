//! Fixture process hygiene of the flight tests.
//!
//! Every process a fixture test starts (the broker owner, queued or joining
//! requests, the wrapped leader and its descendants) runs with its working
//! directory inside that fixture's private 0700 temporary directory, which
//! no other process enters. The fixture's `Drop` therefore closes exactly
//! those processes, by their exact observed birth, on every exit path of the
//! test: success, assertion panic and unwinding. A stopped process is killed
//! as well (SIGKILL needs no SIGCONT). A test process killed from outside
//! runs no `Drop`; the bounded wait scripts (`HELD_LOOP`) cover that path.
use kagiroi_broker::hostproc;
use std::path::Path;
use std::time::{Duration, Instant};

/// A shell wait for `release` that gives up on its own after about two
/// minutes, so a child orphaned by a killed test process cannot run for
/// hours. No test holds a child that long.
pub const HELD_LOOP: &str = "i=0; while [ ! -e '{release}' ] && [ \"$i\" -lt 2400 ]; do /bin/sleep 0.05; i=$((i+1)); done\n";

pub fn held_loop(release: &Path) -> String {
    HELD_LOOP.replace("{release}", &release.display().to_string())
}

/// Live processes whose working directory is inside `base`.
pub fn fixture_processes(base: &Path) -> Vec<hostproc::Observation> {
    let own = std::process::id() as i32;
    hostproc::all_pids()
        .unwrap_or_default()
        .into_iter()
        .filter(|pid| *pid != own)
        .filter(|pid| hostproc::process_cwd(*pid).is_some_and(|cwd| cwd.starts_with(base)))
        .filter_map(hostproc::observe)
        .filter(|birth| !birth.terminal_state)
        .collect()
}

/// SIGKILL every live fixture process by its exact birth until none is left
/// (bounded). Returns the number of processes that were signalled.
pub fn close_fixture_processes(base: &Path) -> usize {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut signalled = 0;
    loop {
        let live = fixture_processes(base);
        if live.is_empty() {
            return signalled;
        }
        for birth in &live {
            if hostproc::signal_observed(birth, libc::SIGKILL).unwrap_or(false) {
                signalled += 1;
            }
        }
        if Instant::now() >= deadline {
            eprintln!(
                "fixture processes still live below {}: {:?}",
                base.display(),
                live.iter().map(|b| b.pid).collect::<Vec<_>>()
            );
            return signalled;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
