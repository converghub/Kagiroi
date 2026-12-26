//! End-to-end checks of the `kagiroi-broker` binary in throw-away checkouts.
//!
//! These run the binary itself (broker self-regression).  They never reach a
//! wrapped command: every flight here must stop with a typed block before a
//! child.  Flights that do start a child are in `tests/flight.rs`.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const POLICY: &str = "xtask/support/broker-policy.v1.json";
const SCHEMA: &str = "xtask/support/broker-policy.v1.schema.json";
const CONTRACT: &str = "xtask/support/execution-input-contract-v1.json";

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf()
}

fn scratch() -> tempfile::TempDir {
    let directory = tempfile::Builder::new()
        .prefix("kagiroi-broker-cli.")
        .tempdir_in("/tmp")
        .expect("scratch directory");
    assert!(
        kagiroi_broker::policy::checkout_root(directory.path()).is_none(),
        "scratch directory must not live inside a checkout"
    );
    directory
}

fn copy_from_workspace(root: &Path, relative: &str) {
    let destination = root.join(relative);
    fs::create_dir_all(destination.parent().unwrap()).unwrap();
    fs::copy(workspace().join(relative), destination).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("/usr/bin/git")
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/var/empty")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "cli")
        .env("GIT_AUTHOR_EMAIL", "cli@example.invalid")
        .env("GIT_COMMITTER_NAME", "cli")
        .env("GIT_COMMITTER_EMAIL", "cli@example.invalid")
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

/// A committed git checkout with the policy, its schema, the singleflight
/// script and execution input contract required by the pre-exec stage.
fn checkout(root: &Path) {
    for relative in [POLICY, SCHEMA, CONTRACT] {
        copy_from_workspace(root, relative);
    }
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "cli fixture"]);
}

fn run(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kagiroi-broker"));
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/var/empty");
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().expect("run kagiroi-broker")
}

fn stdout_json(output: &Output) -> Value {
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    let line = text.lines().last().unwrap_or_default();
    serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {text:?}"))
}

fn runtime_unavailable(output: &Output) -> bool {
    String::from_utf8_lossy(&output.stdout).contains("os_owned_governance_runtime_unavailable")
}

const FREE: &str = "authority-free-local-diagnostic";

#[test]
fn outside_a_checkout_the_policy_is_unavailable() {
    let directory = scratch();
    let output = run(
        directory.path(),
        &["--scope", "x", "--execution-class", FREE],
        &[],
    );
    assert_eq!(output.status.code(), Some(78));
    let block = stdout_json(&output);
    assert_eq!(block["schema"], "kagiroi.build_broker.rust_typed_block.v1");
    assert_eq!(block["blocking_reason"], "broker_policy_unavailable");
    assert_eq!(block["child_started"], false);
    assert_eq!(block["helper_started"], false);
    assert_eq!(block["acceptance_eligible"], false);
    assert_eq!(block["release_proof"], false);
}

#[test]
fn an_invalid_policy_is_a_typed_block_with_its_digest() {
    let directory = scratch();
    let root = directory.path();
    fs::create_dir(root.join(".git")).unwrap();
    copy_from_workspace(root, SCHEMA);
    fs::write(root.join(POLICY), b"{\"schema\": \"forged\"}").unwrap();
    let output = run(root, &["--help"], &[]);
    assert_eq!(output.status.code(), Some(78));
    let block = stdout_json(&output);
    assert_eq!(block["blocking_reason"], "broker_policy_invalid");
    assert_eq!(block["policy"]["schema_valid"], false);
    assert!(
        block["policy"]["sha256"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
}

#[test]
fn print_source_generation_is_a_pure_query() {
    let directory = scratch();
    let root = directory.path().join("repo");
    fs::create_dir(&root).unwrap();
    checkout(&root);
    let query = |root: &Path| {
        let output = run(root, &["--print-source-generation"], &[]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        stdout_json(&output)
    };
    let first = query(&root);
    assert_eq!(first["schema"], "kagiroi.build_source_generation.v1");
    assert_eq!(first["internal_key"].as_str().unwrap().len(), 64);
    assert_eq!(query(&root), first, "an unchanged tree has one generation");
    fs::write(root.join("untracked.txt"), "x\n").unwrap();
    let second = query(&root);
    assert_ne!(second["digest"], first["digest"]);
    assert!(!root.join("out").exists(), "the query writes no evidence");
    assert!(
        !root.join(".git/kagiroi").exists(),
        "the query takes no lock"
    );
}

#[test]
fn argv_rejections_print_the_policy_usage() {
    let directory = scratch();
    checkout(directory.path());
    let output = run(directory.path(), &["--frobnicate"], &[]);
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable on this host");
        return;
    }
    assert_eq!(output.status.code(), Some(64));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("unknown broker option before --: --frobnicate\nusage: "));
    assert!(output.stdout.is_empty());
}

/// The reason is in the record; a person reads it on stderr. stdout stays the
/// line that programs read.
#[test]
fn a_stopped_flight_says_why_and_what_to_do() {
    let directory = scratch();
    checkout(directory.path());
    let request = |command: &[&str]| {
        let mut args = vec!["--scope", "cli", "--execution-class", FREE, "--"];
        args.extend(command);
        run(directory.path(), &args, &[])
    };
    let output = request(&["cargo", "xtask", "docgen"]);
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable on this host");
        return;
    }
    assert_eq!(output.status.code(), Some(64), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let path = stdout.strip_prefix("evidence=").unwrap();
    let path = path.strip_suffix('\n').unwrap();
    let record: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let reason = record["verdict"]["blocking_reason"].as_str().unwrap();
    assert_eq!(reason, "direct_cargo_subcommand_unsupported");
    let stderr = String::from_utf8(output.stderr).unwrap();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines.len(), 2, "{stderr}");
    assert!(lines[0].starts_with(&format!("kagiroi-broker: {reason}: ")));
    assert!(lines[1].starts_with("kagiroi-broker: next: "));
    assert!(lines[1].contains("cargo run --package xtask -- "));

    let output = run(directory.path(), &["--scope", "cli", "--", "true"], &[]);
    assert_eq!(output.status.code(), Some(64), "{output:?}");
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("execution_class_missing\nkagiroi-broker: "));
}

#[test]
fn ambient_secrets_block_and_are_never_echoed() {
    let directory = scratch();
    checkout(directory.path());
    let secret = "cli-do-not-persist-0123456789";
    let output = run(
        directory.path(),
        &[
            "--scope",
            "cli",
            "--execution-class",
            FREE,
            "--",
            "/usr/bin/true",
        ],
        &[("1CLI_API_TOKEN", secret)],
    );
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable on this host");
        return;
    }
    assert_eq!(output.status.code(), Some(78));
    let rejection = stdout_json(&output);
    assert_eq!(
        rejection["blocking_reason"],
        "native_execution_domain_required_for_secret_bearing_execution"
    );
    for stream in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(stream).contains(secret));
    }
    // The person learns which variable to leave out.
    assert!(String::from_utf8_lossy(&output.stderr).contains("(1CLI_API_TOKEN)"));
}

/// Pairing row `assert_secret_prefix_collision_rejected` through the real
/// binary: a name that collides by prefix or case with an exempt internal
/// name is an ambient secret. The flight stops before any helper, child or
/// action identity, and the value never reaches its output.
#[test]
fn secret_names_colliding_with_exempt_internal_names_are_rejected() {
    for (name, secret) in [
        ("REMOTE_OPS_SECRET", "cli-do-not-persist-prefix"),
        ("AmBiEnT_SeCrEt_ToKeN", "cli-do-not-persist-case-mix"),
        ("AMBIENT_SECRET_CANDIDATE", "cli-do-not-persist-upper"),
        (
            "remote_ops_token_file_reference_",
            "cli-do-not-persist-suffix",
        ),
    ] {
        let directory = scratch();
        let root = directory.path().join("repo");
        fs::create_dir(&root).unwrap();
        checkout(&root);
        let marker = directory.path().join("child-started");
        let output = run(
            &root,
            &[
                "--scope",
                "cli-secret-collision",
                "--execution-class",
                FREE,
                "--broker-wait-secs",
                "10",
                "--",
                "/usr/bin/touch",
                marker.to_str().unwrap(),
            ],
            &[(name, secret)],
        );
        if runtime_unavailable(&output) {
            eprintln!("skipped: OS-owned governance runtime unavailable on this host");
            return;
        }
        assert_eq!(output.status.code(), Some(78), "{name}: {output:?}");
        let rejection = stdout_json(&output);
        assert_eq!(
            rejection["blocking_reason"],
            "native_execution_domain_required_for_secret_bearing_execution",
            "{name}"
        );
        assert_eq!(rejection["child_started"], false, "{name}");
        assert_eq!(rejection["execution_class"], FREE, "{name}");
        assert!(!marker.exists(), "{name}: the child ran");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            !text.contains("evidence="),
            "{name}: reached action identity"
        );
        assert!(!root.join("out/run").exists(), "{name}: wrote evidence");
        for stream in [&output.stdout, &output.stderr] {
            assert!(
                !String::from_utf8_lossy(stream).contains(secret),
                "{name}: the value was echoed"
            );
        }
    }
}

#[test]
fn a_sealed_guest_capture_outside_qemu_stops_at_its_route_rejection() {
    let directory = scratch();
    let root = directory.path().join("repo");
    fs::create_dir(&root).unwrap();
    checkout(&root);
    let marker = directory.path().join("child-started");
    let output = run(
        &root,
        &[
            "--scope",
            "cli",
            "--execution-class",
            FREE,
            "--",
            "/usr/bin/touch",
            marker.to_str().unwrap(),
            "x",
            "dawn-virgl-shared",
            "capture",
        ],
        &[],
    );
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable on this host");
        return;
    }
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    assert_eq!(
        text.lines().count(),
        1,
        "exactly one rejection record: {text:?}"
    );
    let rejection = stdout_json(&output);
    assert_eq!(
        rejection["blocking_reason"],
        "mac_graphics_requires_qemu_guest_contained"
    );
    assert_eq!(rejection["execution_class"], FREE);
    assert_eq!(rejection["child_started"], false);
    assert!(!marker.exists(), "the wrapped command must never start");
    assert!(!root.join("out").exists(), "no evidence may be written");
}

#[test]
fn the_policy_must_come_from_the_git_toplevel() {
    let directory = scratch();
    let outer = directory.path();
    checkout(outer);
    let inner = outer.join("nested");
    fs::create_dir_all(inner.join(".git")).unwrap();
    copy_from_workspace(&inner, POLICY);
    copy_from_workspace(&inner, SCHEMA);
    let output = run(
        &inner,
        &[
            "--scope",
            "cli",
            "--execution-class",
            FREE,
            "--",
            "/usr/bin/true",
        ],
        &[],
    );
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable on this host");
        return;
    }
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    let block = stdout_json(&output);
    assert_eq!(block["blocking_reason"], "broker_policy_root_mismatch");
}
