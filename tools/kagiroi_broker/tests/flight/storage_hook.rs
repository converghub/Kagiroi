//! The flight-end storage maintenance of a real native owner: opt-in by the
//! checkout's `auto.json`, run after the owner's terminal with the exact
//! argv, and never changing the flight's exit status.
use super::*;

fn storage_checkout() -> Checkout {
    checkout_with_helpers(&[
        "scripts/kagiroi_storage_lifecycle.py",
        "scripts/kagiroi_parallel_workspace.py",
    ])
}

fn run(fixture: &Checkout, scope: &str, child: &str) -> Option<i32> {
    let args = flight_args(scope, &["--timeout-secs", "10"], &["/bin/sh", child]);
    binary(&fixture.root, &args).output().unwrap().status.code()
}

#[test]
fn flight_end_maintenance_is_opt_in_and_keeps_the_flight_exit_status() {
    let fixture = storage_checkout();
    let calls = fixture.scratch.join("calls");
    fs::write(
        fixture.root.join("scripts/kagiroi_storage_lifecycle.py"),
        format!(
            "import sys\nopen({:?}, 'a').write(' '.join(sys.argv[1:]) + '\\n')\nraise SystemExit(9)\n",
            calls.to_str().unwrap()
        ),
    )
    .unwrap();
    git(
        &fixture.root,
        &["commit", "-q", "-a", "-m", "storage helper stub"],
    );
    // Distinct children: an identical action would join the earlier owner.
    let ok_off = script(&fixture, "ok-off.sh", "exit 0\n");
    let failing_off = script(&fixture, "failing-off.sh", "exit 3\n");
    let ok_on = script(&fixture, "ok-on.sh", "exit 0\n");
    let failing_on = script(&fixture, "failing-on.sh", "exit 3\n");
    assert_eq!(run(&fixture, "hook-off", &ok_off), Some(0));
    let failed_off = run(&fixture, "hook-off-failed", &failing_off);
    assert_ne!(failed_off, Some(0));
    assert!(!calls.exists(), "not opted in");
    let config = fixture
        .root
        .join(".git/kagiroi/storage-lifecycle/auto.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, b"{}").unwrap();
    // The helper exits 9; the completed owner's exit status is unchanged.
    assert_eq!(run(&fixture, "hook-on", &ok_on), Some(0));
    let expected = format!(
        "maintain --source {} --trigger flight-end",
        fixture.root.display()
    );
    assert_eq!(fs::read_to_string(&calls).unwrap(), format!("{expected}\n"));
    assert_eq!(run(&fixture, "hook-on-failed", &failing_on), failed_off);
    let recorded = fs::read_to_string(&calls).unwrap();
    assert!(recorded.lines().all(|line| line == expected), "{recorded}");
}

/// A helper that records where it ran from, what it was given and the
/// sibling it would load by `__file__`.
fn recorder(calls: &Path, tag: &str) -> String {
    format!(
        "import hashlib, json, os, sys\n\
         here = os.path.dirname(os.path.abspath(__file__))\n\
         sibling = os.path.join(here, 'kagiroi_parallel_workspace.py')\n\
         record = {{'tag': {tag:?}, 'file': os.path.abspath(__file__), 'argv': sys.argv[1:],\n\
         'cwd': os.getcwd(), 'listing': sorted(os.listdir(here)),\n\
         'mode': os.stat(here).st_mode & 0o7777,\n\
         'sibling_sha256': hashlib.sha256(open(sibling, 'rb').read()).hexdigest()}}\n\
         open({calls:?}, 'a').write(json.dumps(record) + '\\n')\n",
        calls = calls.to_str().unwrap()
    )
}

fn records(calls: &Path) -> Vec<Value> {
    fs::read_to_string(calls)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn opt_in(fixture: &Checkout) {
    let config = fixture
        .root
        .join(".git/kagiroi/storage-lifecycle/auto.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, b"{}").unwrap();
}

fn flight_output(fixture: &Checkout, scope: &str, child: &str) -> Output {
    let args = flight_args(scope, &["--timeout-secs", "10"], &["/bin/sh", child]);
    binary(&fixture.root, &args).output().unwrap()
}

/// The committed helper runs from a fresh private copy of its HEAD closure
/// (both files side by side, mode 0700), with the same argv and cwd, and the
/// copy is gone after the flight.
#[test]
fn flight_end_maintenance_runs_the_committed_closure_from_a_private_copy() {
    use sha2::{Digest, Sha256};
    let fixture = storage_checkout();
    let calls = fixture.scratch.join("calls");
    let helper = fixture.root.join("scripts/kagiroi_storage_lifecycle.py");
    fs::write(&helper, recorder(&calls, "committed")).unwrap();
    git(
        &fixture.root,
        &["commit", "-q", "-a", "-m", "storage helper recorder"],
    );
    opt_in(&fixture);
    let child = script(&fixture, "committed.sh", "exit 0\n");
    let output = flight_output(&fixture, "closure-committed", &child);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(
        !stderr.contains("storage_lifecycle_flight_end_skipped"),
        "{stderr}"
    );
    let recorded = records(&calls);
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let record = &recorded[0];
    assert_eq!(record["tag"], "committed");
    let file = PathBuf::from(record["file"].as_str().unwrap());
    let directory = file.parent().unwrap();
    assert!(!file.starts_with(&fixture.root), "{file:?}");
    assert!(
        directory
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("kagiroi-flight-end-helper."),
        "{file:?}"
    );
    assert_eq!(
        record["listing"],
        json!([
            "kagiroi_parallel_workspace.py",
            "kagiroi_storage_lifecycle.py"
        ])
    );
    assert_eq!(record["mode"], 0o700);
    let sibling = fs::read(fixture.root.join("scripts/kagiroi_parallel_workspace.py")).unwrap();
    assert_eq!(
        record["sibling_sha256"],
        hex::encode(Sha256::digest(&sibling))
    );
    let root = fixture.root.to_str().unwrap();
    assert_eq!(
        record["argv"],
        json!(["maintain", "--source", root, "--trigger", "flight-end"])
    );
    assert_eq!(record["cwd"], root);
    assert!(!directory.exists(), "the private copy is removed");
}

/// A candidate helper or sibling in the working tree, staged (as `git apply
/// --index` leaves it) or staged only never runs at flight end, nor does the
/// committed one: the maintenance is skipped with a typed stderr diagnostic
/// and the flight's exit status is unchanged.
#[test]
fn flight_end_maintenance_skips_a_changed_helper_closure_without_running_it() {
    let fixture = storage_checkout();
    let calls = fixture.scratch.join("calls");
    let helper = fixture.root.join("scripts/kagiroi_storage_lifecycle.py");
    let sibling = fixture.root.join("scripts/kagiroi_parallel_workspace.py");
    let committed = recorder(&calls, "committed");
    fs::write(&helper, &committed).unwrap();
    git(
        &fixture.root,
        &["commit", "-q", "-a", "-m", "storage helper recorder"],
    );
    opt_in(&fixture);
    let candidate = recorder(&calls, "candidate");
    let skipped = |scope: &str, expected: &str| {
        let child = script(&fixture, &format!("{scope}.sh"), "exit 0\n");
        let output = flight_output(&fixture, scope, &child);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(0), "{scope}: {stderr}");
        assert!(
            stderr
                .lines()
                .any(|line| line == format!("storage_lifecycle_flight_end_skipped={expected}")),
            "{scope}: {stderr}"
        );
        assert!(records(&calls).is_empty(), "{scope}: a helper ran");
    };
    // In the working tree only.
    fs::write(&helper, &candidate).unwrap();
    skipped(
        "closure-worktree",
        "flight_end_helper_working_tree_differs_from_head member=scripts/kagiroi_storage_lifecycle.py",
    );
    // Staged with the working tree, as the Task lane's `git apply --index`.
    git(
        &fixture.root,
        &["add", "scripts/kagiroi_storage_lifecycle.py"],
    );
    skipped(
        "closure-staged",
        "flight_end_helper_index_differs_from_head member=scripts/kagiroi_storage_lifecycle.py",
    );
    // Staged only: the working tree holds the committed bytes again.
    fs::write(&helper, &committed).unwrap();
    skipped(
        "closure-staged-only",
        "flight_end_helper_index_differs_from_head member=scripts/kagiroi_storage_lifecycle.py",
    );
    git(
        &fixture.root,
        &[
            "reset",
            "-q",
            "HEAD",
            "--",
            "scripts/kagiroi_storage_lifecycle.py",
        ],
    );
    // The sibling the helper loads by `__file__`.
    let mut changed = fs::read(&sibling).unwrap();
    changed.extend_from_slice(b"\nopen('/dev/null', 'a')\n");
    fs::write(&sibling, &changed).unwrap();
    skipped(
        "closure-sibling",
        "flight_end_helper_working_tree_differs_from_head member=scripts/kagiroi_parallel_workspace.py",
    );
}

/// A lane without an `auto.json` of its own whose creator opted in starts
/// the maintenance (to give the creator its turn), and the same rule decides
/// what runs: a staged candidate helper never runs and a typed skip is left;
/// the committed helper runs from a private copy.
#[test]
fn a_lane_admitted_by_its_creator_runs_only_the_committed_closure() {
    let fixture = storage_checkout();
    let calls = fixture.scratch.join("calls");
    let helper = fixture.root.join("scripts/kagiroi_storage_lifecycle.py");
    let committed = recorder(&calls, "committed");
    fs::write(&helper, &committed).unwrap();
    git(
        &fixture.root,
        &["commit", "-q", "-a", "-m", "storage helper recorder"],
    );
    let creator = fixture.scratch.join("creator");
    let creator_config = creator.join(".git/kagiroi/storage-lifecycle/auto.json");
    fs::create_dir_all(creator_config.parent().unwrap()).unwrap();
    fs::write(&creator_config, b"{}").unwrap();
    let manifest = fixture.root.join(".git/kagiroi/parallel-workspace.json");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(
        &manifest,
        serde_json::to_vec(&json!({
            "workspace": fixture.root.to_str().unwrap(),
            "source_repository": creator.to_str().unwrap(),
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(
        !fixture
            .root
            .join(".git/kagiroi/storage-lifecycle/auto.json")
            .exists()
    );
    // A candidate helper staged as the Task lane's `git apply --index` leaves it.
    fs::write(&helper, recorder(&calls, "candidate")).unwrap();
    git(
        &fixture.root,
        &["add", "scripts/kagiroi_storage_lifecycle.py"],
    );
    let child = script(&fixture, "creator-staged.sh", "exit 0\n");
    let output = flight_output(&fixture, "creator-staged", &child);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.lines().any(|line| line
            == "storage_lifecycle_flight_end_skipped=flight_end_helper_index_differs_from_head member=scripts/kagiroi_storage_lifecycle.py"),
        "{stderr}"
    );
    assert!(records(&calls).is_empty(), "the candidate helper ran");
    // The committed closure again: started by the creator's opt-in, it runs
    // from the private copy.
    git(
        &fixture.root,
        &[
            "reset",
            "-q",
            "HEAD",
            "--",
            "scripts/kagiroi_storage_lifecycle.py",
        ],
    );
    fs::write(&helper, &committed).unwrap();
    let child = script(&fixture, "creator-committed.sh", "exit 0\n");
    let output = flight_output(&fixture, "creator-committed", &child);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(
        !stderr.contains("storage_lifecycle_flight_end_skipped"),
        "{stderr}"
    );
    let recorded = records(&calls);
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0]["tag"], "committed");
    let file = PathBuf::from(recorded[0]["file"].as_str().unwrap());
    assert!(!file.starts_with(&fixture.root), "{file:?}");
    assert!(
        file.parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("kagiroi-flight-end-helper."),
        "{file:?}"
    );
    assert!(
        !file.parent().unwrap().exists(),
        "the private copy is removed"
    );
}
