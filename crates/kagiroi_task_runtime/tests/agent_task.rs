//! Agent Task pipeline with a stand-in for the Codex CLI. The stand-in is not
//! an agent: it makes one fixed change (or a deliberately bad one) so that the
//! rest of the pipeline runs for real — dependency preparation from a registry
//! cache, the offline resolution check, private copy repositories, change
//! scope checks, the second copy with tree equality, `cargo test` in the
//! Rust/Cargo Seatbelt domain, review, exact approval and create-only
//! reflection bound to the verified tree. Nothing here is agent evidence.
//!
//! The repository depends on a crate (`fixdep`) that exists only in a
//! synthetic registry cache under a synthetic home, next to synthetic
//! credentials. The dependency's build script and the repository's own test
//! try to read those credentials and the cache and to write the cache and the
//! original repository; verification passes only when every attempt is
//! refused. The Task state directory lives under that home, so the home's
//! `.cargo/config.toml` (which would redirect crates.io) is on cargo's
//! config search path and must stay unread.
//!
//! A world sets HOME for its whole process, so this binary holds a single
//! test. Started without `KAGIROI_AGENT_TASK_GROUP` it starts itself once per
//! group, all at once; a group builds one world and runs its scenarios in
//! order. An unmet precondition is a failure, never a pass with nothing run.

#[cfg(target_os = "macos")]
mod agent_task_world;

#[cfg(target_os = "macos")]
mod macos {
    use crate::agent_task_world::{self as world, World, canonical, claude, codex};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    const TEST_PATH: &str =
        "macos::stand_in_agent_runs_the_whole_pipeline_and_bad_inputs_stop_early";
    const GROUP_ENV: &str = "KAGIROI_AGENT_TASK_GROUP";

    type Scenario = fn(&World);
    /// Within a group the scenarios share one world and depend on their order
    /// (the shared dependency area, the empty host RAM ledger).
    const GROUPS: [(&str, &[Scenario]); 3] = [
        (
            "plain",
            &[
                codex::pipeline_reaches_a_branch_with_an_external_dependency,
                codex::bad_changes_stop_early,
                claude::claude_adapter_runs_the_same_pipeline_and_names_its_failures,
                claude::claude_cancel_stops_the_sidecar_and_ends_its_reservation,
                codex::tampered_dependency_areas_are_not_inherited,
                codex::mode_changes_during_verification_are_caught,
            ],
        ),
        (
            "canonical",
            &[
                canonical::canonical_cycle_reaches_review_and_a_branch,
                canonical::canonical_lane_helper_spares_other_lanes,
            ],
        ),
        (
            "canonical-stops",
            &[canonical::canonical_cycle_stops_with_typed_reasons],
        ),
    ];

    fn run_group(name: &str) {
        let (_, scenarios) = GROUPS
            .iter()
            .find(|(group, _)| *group == name)
            .unwrap_or_else(|| panic!("no group {name}"));
        let directory = tempfile::tempdir().unwrap();
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let world = world::world(&root);
        for scenario in *scenarios {
            scenario(&world);
        }
        world::host_cache_credentials_and_records_untouched(&world);
    }

    #[test]
    fn stand_in_agent_runs_the_whole_pipeline_and_bad_inputs_stop_early() {
        if let Ok(group) = std::env::var(GROUP_ENV) {
            return run_group(&group);
        }
        let logs = tempfile::tempdir().unwrap();
        let children = GROUPS.map(|(group, _)| {
            let path = logs.path().join(group);
            let log = fs::File::create(&path).unwrap();
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST_PATH, "--nocapture"])
                .env(GROUP_ENV, group)
                .stdin(Stdio::null())
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap();
            (group, path, child)
        });
        let mut failed = Vec::new();
        for (group, path, mut child) in children {
            let status = child.wait().unwrap();
            let log = String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned();
            // A filter that matched nothing exits 0 too.
            if !status.success() || !log.contains("test result: ok. 1 passed") {
                eprintln!("--- {group}: {status}\n{log}");
                failed.push(group);
            }
        }
        assert!(failed.is_empty(), "failed groups: {failed:?}");
    }
}
