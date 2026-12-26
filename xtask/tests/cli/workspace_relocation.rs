//! #195: an xtask built in checkout A, placed into checkouts B and C, works on
//! the checkout its source context names (#239 K3-1/K3-2a: the sealed
//! descriptor handed over at descriptor 197 with `KAGIROI_SOURCE_CONTEXT`, or
//! the exact start directory on the retained legacy route) and never reads or
//! writes A. A is made
//! unreadable to the relocated binary with a Seatbelt profile; the
//! checkout itself is not deleted. The build of the binary records no path of
//! A either (the condition for one build to serve several checkouts). A module
//! of the CLI test target, not a test target of its own (each target is one
//! more executable to build).

use autogenesis_core::source_context::launch::Sealed;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The build checkout A, which the relocated binary must not touch.
fn build_checkout() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()).unwrap()
}

/// A scratch directory outside A (a flight may point TMPDIR into A).
fn scratch() -> tempfile::TempDir {
    let base = std::env::temp_dir();
    let outside = fs::canonicalize(&base).is_ok_and(|base| !base.starts_with(build_checkout()));
    if outside {
        tempfile::tempdir().unwrap()
    } else {
        tempfile::tempdir_in("/private/tmp").unwrap()
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// A checkout with the workspace shape, one commit, a broker whose
/// source-generation probe answers `generation`, the entry lock naming
/// `lock_owner`, and the relocated xtask at its canonical local path.
fn checkout(root: &Path, generation: char, lock_owner: Option<&Path>) -> (PathBuf, String) {
    fs::create_dir_all(root.join("xtask")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"xtask\"]\n",
    )
    .unwrap();
    fs::write(
        root.join("xtask/Cargo.toml"),
        "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/out\n/.cargo-local\n").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "fixture"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    let root = fs::canonicalize(root).unwrap();
    let broker = root.join("out/broker/bin/kagiroi-broker");
    fs::create_dir_all(broker.parent().unwrap()).unwrap();
    let digest: String = std::iter::repeat_n(generation, 64).collect();
    fs::write(
        &broker,
        format!(
            "#!/bin/sh\nprintf '{{\"schema\":\"kagiroi.build_source_generation.v1\",\"digest\":\"sha256:{digest}\"}}'\n"
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&broker, fs::Permissions::from_mode(0o755)).unwrap();
    let owner = lock_owner
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.clone());
    fs::write(
        root.join("out/broker/entry-lock.v1.json"),
        serde_json::json!({"checkout_root": owner}).to_string(),
    )
    .unwrap();
    let xtask = root.join("out/cargo/debug/xtask");
    fs::create_dir_all(xtask.parent().unwrap()).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_xtask"), &xtask).unwrap();
    (root, head)
}

/// Runs the relocated binary of `checkout` from `cwd` with A denied.
fn run(checkout: &Path, cwd: &Path, flight: bool, scratch: &Path) -> Output {
    run_args(
        checkout,
        cwd,
        flight,
        scratch,
        &["autogenesis", "workspace-context"],
    )
}

fn run_args(checkout: &Path, cwd: &Path, flight: bool, scratch: &Path, args: &[&str]) -> Output {
    run_with(checkout, cwd, flight, scratch, args, None)
}

fn run_with(
    checkout: &Path,
    cwd: &Path,
    flight: bool,
    scratch: &Path,
    args: &[&str],
    descriptor: Option<&Sealed>,
) -> Output {
    run_configured(checkout, cwd, flight, scratch, args, descriptor, None)
}

/// [`run_with`] outside a flight, with `KAGIROI_SOURCE_CONTEXT` set to
/// `value` after the descriptor (if any) is attached.
fn run_with_env(
    checkout: &Path,
    cwd: &Path,
    scratch: &Path,
    args: &[&str],
    descriptor: Option<&Sealed>,
    value: Option<String>,
) -> Output {
    run_configured(checkout, cwd, false, scratch, args, descriptor, value)
}

fn run_configured(
    checkout: &Path,
    cwd: &Path,
    flight: bool,
    scratch: &Path,
    args: &[&str],
    descriptor: Option<&Sealed>,
    value: Option<String>,
) -> Output {
    let profile = format!(
        "(version 1)\n(allow default)\n(deny file-read* file-write* (subpath {:?}))\n",
        build_checkout().to_str().unwrap()
    );
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .args(["-p", &profile])
        .arg(checkout.join("out/cargo/debug/xtask"))
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", scratch)
        .env("TMPDIR", scratch);
    if flight {
        command.env("KAGIROI_BUILD_BROKER_ACTION_ID", "sha256:fixture");
    }
    // A command with a descriptor holds fd 197 of this process until it is
    // dropped; tests of this module run in parallel, so one launch at a time.
    let _launch = descriptor.map(|_| {
        LAUNCHES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    });
    if let Some(descriptor) = descriptor {
        descriptor.attach(&mut command).unwrap();
    }
    if let Some(value) = value {
        command.env("KAGIROI_SOURCE_CONTEXT", value);
    }
    let output = command.output().unwrap();
    // The command (and the fd 197 it holds) goes before the lock does:
    // locals drop in reverse order, so without this the next launch could
    // take the lock while 197 is still open here.
    drop(command);
    output
}

/// Serializes the launches that hold fd 197 of this test process.
static LAUNCHES: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn report(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout.clone()).unwrap();
    serde_json::from_str(stdout.lines().last().unwrap()).unwrap()
}

#[test]
fn a_relocated_xtask_works_only_on_the_checkout_it_starts_in() {
    let temp = scratch();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let (b, b_head) = checkout(&temp.path().join("b"), 'b', None);
    let (c, c_head) = checkout(&temp.path().join("c"), 'c', None);
    let a = build_checkout().to_str().unwrap().to_string();

    for (root, head, generation, flight) in [(&b, &b_head, 'b', true), (&c, &c_head, 'c', false)] {
        let output = run(root, root, flight, &home);
        let value = report(&output);
        let digest: String = std::iter::repeat_n(generation, 64).collect();
        assert_eq!(value["root"], root.to_str().unwrap());
        assert_eq!(
            value["cargo_target_dir"],
            root.join("out/cargo").to_str().unwrap()
        );
        assert_eq!(
            value["cargo_home"],
            root.join(".cargo-local").to_str().unwrap()
        );
        assert_eq!(value["source_generation"], format!("sha256:{digest}"));
        assert_eq!(value["git_head"], head.as_str());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains(&a), "{stdout}");
    }
    // Each run wrote only into its own checkout.
    assert!(b.join(".cargo-local").is_dir() && c.join(".cargo-local").is_dir());

    // The legacy route takes the exact start directory: from inside B its
    // ancestors are not searched, in a flight or not.
    for flight in [false, true] {
        let output = run(&b, &b.join("xtask"), flight, &home);
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("source_context_legacy_start_directory_not_checkout"),
            "{stderr}"
        );
    }
}

/// A private directory (`0700`) under `base` to seal descriptors in.
fn private_dir(base: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let private = base.join("private");
    fs::create_dir_all(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    fs::canonicalize(private).unwrap()
}

/// The sealed descriptor of `root` in `role` for `executable`, as
/// `autogenesis_core` issues it: a controller checkout bound by an attested
/// source generation, a view walked.
fn descriptor(private: &Path, nonce: &str, role: &str, root: &Path, executable: &Path) -> Sealed {
    use autogenesis_core::source_context as context;
    let digest = context::executable_digest(executable).unwrap();
    let role = context::SourceRole::parse(role).unwrap();
    let request = context::ContextRequest {
        role,
        root,
        view: match role {
            context::SourceRole::ControllerCheckout => context::ViewRequest::Attested {
                kind: context::ViewKind::GitGeneration,
                digest: "sha256:6363636363636363636363636363636363636363636363636363636363636363",
            },
            _ => context::ViewRequest::Walk,
        },
        attempt_id: "relocation",
        attempt_nonce: nonce,
        read: &["."],
        write: &["out", ".cargo-local"],
        write_external: &[],
    };
    context::launch::seal_descriptor(&request, &digest, private).unwrap()
}

/// #239 K3-1/K3-2a: with a sealed descriptor the relocated binary works on
/// the checkout it names wherever it is started, and refuses a descriptor of
/// another role or of another executable, the K3-1 path form of the
/// variable and a handoff without its descriptor, creating nothing.
#[test]
fn a_descriptor_names_the_checkout_independently_of_the_start_directory() {
    let temp = scratch();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let (c, c_head) = checkout(&temp.path().join("c"), 'c', None);
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let private = private_dir(temp.path());
    let binary = c.join("out/cargo/debug/xtask");
    let good = descriptor(&private, "c", "controller_checkout", &c, &binary);
    let value = report(&run_with(
        &c,
        &outside,
        false,
        &home,
        &["autogenesis", "workspace-context"],
        Some(&good),
    ));
    assert_eq!(value["root"], c.to_str().unwrap());
    assert_eq!(value["git_head"], c_head.as_str());
    assert!(!outside.join(".cargo-local").exists());

    let wrong_role = descriptor(&private, "c-test", "test_source_view", &c, &binary);
    let other_binary = temp.path().join("other-binary");
    fs::write(&other_binary, b"another executable").unwrap();
    let other = descriptor(
        &private,
        "c-other",
        "controller_checkout",
        &c,
        &other_binary,
    );
    let refused = |descriptor: Option<&Sealed>, value: Option<String>, reason: &str| {
        let before = tree(temp.path());
        let output = run_with_env(
            &c,
            &outside,
            &home,
            &["autogenesis", "workspace-context"],
            descriptor,
            value,
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
        assert_eq!(tree(temp.path()), before);
    };
    refused(Some(&wrong_role), None, "source_context_wrong_role");
    refused(Some(&other), None, "source_context_compile_input_mismatch");
    // The K3-1 form (a path) is not read: the variable is refused, not
    // ignored in favour of the start directory.
    let path_form = temp.path().join("c.json");
    fs::write(&path_form, b"{}").unwrap();
    refused(
        None,
        Some(path_form.to_str().unwrap().to_string()),
        "source_context_descriptor_invalid",
    );
    // The variable without the descriptor at 197.
    refused(
        None,
        Some(good.env_value()),
        "source_context_descriptor_unreadable",
    );
}

/// #239 K3-2b: the relocated binary resolves its descriptor at its entry and
/// removes the handoff, so the process it starts (the checkout's broker,
/// asked for the source generation) sees neither the variable nor
/// descriptor 197; the same as on the legacy route. Before K3-2b that child
/// inherited the variable without the descriptor, and a descendant that
/// resolves a context refused (`source_context_descriptor_unreadable`).
#[test]
fn a_process_xtask_starts_inherits_no_handoff() {
    let temp = scratch();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let (c, _) = checkout(&temp.path().join("c"), 'c', None);
    let record = temp.path().join("child-handoff.txt");
    let digest: String = std::iter::repeat_n('c', 64).collect();
    fs::write(
        c.join("out/broker/bin/kagiroi-broker"),
        format!(
            r#"#!/bin/sh
{{
  if [ -n "${{KAGIROI_SOURCE_CONTEXT+set}}" ]; then echo descriptor_variable=set; else echo descriptor_variable=unset; fi
  if [ -n "${{KAGIROI_SOURCE_CONTEXT_GRANT+set}}" ]; then echo grant_variable=set; else echo grant_variable=unset; fi
  if /bin/cat <&197 >/dev/null 2>&1; then echo fd197=open; else echo fd197=closed; fi
}} > {record:?}
printf '{{"schema":"kagiroi.build_source_generation.v1","digest":"sha256:{digest}"}}'
"#
        ),
    )
    .unwrap();
    let private = private_dir(temp.path());
    let binary = c.join("out/cargo/debug/xtask");
    let good = descriptor(&private, "c", "controller_checkout", &c, &binary);
    let inherited = || fs::read_to_string(&record).unwrap();
    let expected = "descriptor_variable=unset\ngrant_variable=unset\nfd197=closed\n";
    for descriptor in [Some(&good), None] {
        let _ = fs::remove_file(&record);
        let value = report(&run_with(
            &c,
            &c,
            false,
            &home,
            &["autogenesis", "workspace-context"],
            descriptor,
        ));
        assert_eq!(value["root"], c.to_str().unwrap());
        assert_eq!(value["source_generation"], format!("sha256:{digest}"));
        assert_eq!(inherited(), expected, "descriptor {}", descriptor.is_some());
    }
}

/// A handoff refusal stops the process at its entry,
/// before any command is dispatched. Every branch of `main` is covered: the
/// clap parse (`--help`), the pre-runtime `check compat-rootfs` and
/// `mac-vz-execution-domain`, the early `remote-ops`, `app run` and
/// `run` of `run_main`, and a command after its checkout
/// resolution. Refused: a descriptor variable without its descriptor, and a
/// launch grant at the consumer (Cargo started it without the runner). Each
/// exits 78 with the typed reason, prints nothing on stdout and creates
/// nothing; without a handoff the same argv is dispatched as before.
#[test]
fn a_handoff_refusal_stops_every_command_before_dispatch() {
    let temp = scratch();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let (c, _) = checkout(&temp.path().join("c"), 'c', None);
    let binary = c.join("out/cargo/debug/xtask");
    let rootfs_out = temp.path().join("rootfs-check.json");
    let rootfs = rootfs_out.to_str().unwrap();
    let branches: [&[&str]; 7] = [
        &["--help"],
        &["check", "compat-rootfs", "--out", rootfs],
        &["mac-vz-execution-domain", "--help"],
        &["remote-ops", "--help"],
        &["app", "run", "--help"],
        &["run", "--help"],
        &["autogenesis", "workspace-context"],
    ];
    let digest = "0".repeat(64);
    let handoffs = [
        (
            "KAGIROI_SOURCE_CONTEXT",
            format!("fd:197,sha256:{digest}"),
            "source_context_descriptor_unreadable",
        ),
        (
            "KAGIROI_SOURCE_CONTEXT_GRANT",
            format!("fd:196,sha256:{digest}"),
            "source_context_launch_grant_at_consumer",
        ),
    ];
    let command = |argv: &[&str]| {
        let mut command = Command::new(&binary);
        command
            .args(argv)
            .current_dir(&c)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .env("TMPDIR", &home);
        command
    };
    for argv in branches {
        for (name, value, reason) in &handoffs {
            let before = tree(temp.path());
            let output = command(argv).env(name, value).output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(78), "{argv:?} {name}: {stderr}");
            assert!(
                stderr.contains(&format!("XTASK_SOURCE_CONTEXT_REFUSED: {reason}:")),
                "{argv:?} {name}: {stderr}"
            );
            assert!(output.stdout.is_empty(), "{argv:?} {name}");
            assert_eq!(tree(temp.path()), before, "{argv:?} {name}");
            assert!(!rootfs_out.exists());
        }
    }
    // Without a handoff the same argv reaches its dispatch (clap prints help).
    for argv in [&["--help"][..], &["run", "--help"][..]] {
        let output = command(argv).output().unwrap();
        assert!(output.status.success(), "{argv:?}");
        assert!(!output.stdout.is_empty(), "{argv:?}");
    }
}

#[test]
fn a_spoofed_or_replaced_root_is_refused_without_writing_anywhere() {
    let temp = scratch();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let (c, _) = checkout(&temp.path().join("c"), 'c', None);
    // B carries C's entry lock, as a copied `out/` would.
    let (b, _) = checkout(&temp.path().join("b"), 'b', Some(&c));
    let output = run(&b, &b, true, &home);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("workspace_entry_lock_names_another_checkout"),
        "{stderr}"
    );
    assert!(!b.join(".cargo-local").exists() && !c.join(".cargo-local").exists());

    // The start directory must be the checkout itself.
    let (d, _) = checkout(&temp.path().join("d"), 'd', None);
    let output = run(&d, &d.join("xtask"), true, &home);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("source_context_legacy_start_directory_not_checkout"),
        "{stderr}"
    );
    assert!(!d.join(".cargo-local").exists());

    // Outside any checkout nothing resolves and nothing is created.
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let output = run(&d, &outside, false, &home);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("source_context_legacy_start_directory_not_checkout"),
        "{stderr}"
    );
    assert!(!outside.join(".cargo-local").exists());
}

/// Every path below `root`.
fn tree(root: &Path) -> std::collections::BTreeSet<PathBuf> {
    let mut paths = std::collections::BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                pending.push(path.clone());
            }
            paths.insert(path);
        }
    }
    paths
}

/// A real command that reads its checkout and writes artifacts (`goal audit`
/// with an artifact directory) creates nothing anywhere when its checkout is
/// refused (another checkout's entry lock), when a flight starts it outside
/// its checkout, or when there is no checkout at all.
#[test]
fn a_real_read_write_command_creates_nothing_without_its_checkout() {
    let temp = scratch();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let (c, _) = checkout(&temp.path().join("c"), 'c', None);
    let (b, _) = checkout(&temp.path().join("b"), 'b', Some(&c));
    let (d, _) = checkout(&temp.path().join("d"), 'd', None);
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let plan = [
        "autogenesis",
        "gate-plan",
        "--base",
        "HEAD",
        "--artifact-dir",
        "out/gate-plan-195",
    ];
    for (binary, cwd, flight, reason) in [
        (
            &b,
            b.clone(),
            false,
            "workspace_entry_lock_names_another_checkout",
        ),
        (
            &b,
            b.clone(),
            true,
            "workspace_entry_lock_names_another_checkout",
        ),
        (
            &d,
            d.join("xtask"),
            true,
            "source_context_legacy_start_directory_not_checkout",
        ),
        (
            &d,
            outside.clone(),
            false,
            "source_context_legacy_start_directory_not_checkout",
        ),
    ] {
        let before = tree(temp.path());
        let output = run_args(binary, &cwd, flight, &home, &plan);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{}: {stderr}", cwd.display());
        assert!(stderr.contains(reason), "{}: {stderr}", cwd.display());
        assert_eq!(tree(temp.path()), before, "{} created files", cwd.display());
    }
}

/// An entry lock that cannot be inspected (a symlink loop on the way to it, or
/// an unsearchable `out/broker`) is not an absent lock: the relocated binary
/// refuses the checkout for a diagnostic and for a real read/write command,
/// and creates nothing.
#[test]
fn an_uninspectable_entry_lock_refuses_the_checkout_without_writing() {
    use std::os::unix::fs::PermissionsExt;
    let temp = scratch();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let (b, _) = checkout(&temp.path().join("b"), 'b', None);
    let broker = b.join("out/broker");
    let plan = [
        "autogenesis",
        "gate-plan",
        "--base",
        "HEAD",
        "--artifact-dir",
        "out/gate-plan-195",
    ];
    let refused = |args: &[&str]| {
        let output = run_args(&b, &b, true, &home, args);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(!output.status.success(), "{stderr}");
        assert!(
            stderr.contains("workspace_entry_lock_unreadable"),
            "{stderr}"
        );
    };

    // A symlink loop where the lock's parent should be.
    fs::rename(&broker, b.join("out/broker-real")).unwrap();
    std::os::unix::fs::symlink("broker", &broker).unwrap();
    let before = tree(temp.path());
    refused(&["autogenesis", "workspace-context"]);
    refused(&plan);
    assert_eq!(
        tree(temp.path()),
        before,
        "created files under a looped lock"
    );
    fs::remove_file(&broker).unwrap();
    fs::rename(b.join("out/broker-real"), &broker).unwrap();

    // An unsearchable `out/broker`.
    let before = tree(temp.path());
    fs::set_permissions(&broker, fs::Permissions::from_mode(0o000)).unwrap();
    refused(&["autogenesis", "workspace-context"]);
    refused(&plan);
    fs::set_permissions(&broker, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        tree(temp.path()),
        before,
        "created files under an unreadable lock"
    );
}

/// The location variables a shared xtask origin refuses (#195 PR2c): a unit
/// whose rustc dep-info records one (`# env-dep:NAME=<path>`) read the path of
/// the checkout it was built in, which a placed executable could then reach.
const LOCATION_ENV: [&str; 2] = ["CARGO_MANIFEST_DIR", "CARGO_MANIFEST_PATH"];

/// A rustc dep-info (`deps/<crate>-<hash>.d`): the outputs of its rules, the
/// sources of its first rule (the crate root first) and the names of the
/// environment variables rustc recorded as read. Paths are absolute.
struct DepInfo {
    outputs: Vec<PathBuf>,
    sources: Vec<PathBuf>,
    env: Vec<String>,
}

/// The space-separated paths of a dep-info rule, `\ ` being a space, relative
/// ones (Cargo passes workspace members to rustc relative to the workspace
/// root, its working directory) joined to `base`.
fn depinfo_paths(text: &str, base: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&' ') => {
                current.push(' ');
                chars.next();
            }
            ' ' => {
                if !current.is_empty() {
                    paths.push(base.join(std::mem::take(&mut current)));
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        paths.push(base.join(current));
    }
    paths
}

fn read_depinfo(path: &Path, base: &Path) -> DepInfo {
    let text = fs::read_to_string(path).unwrap();
    let mut info = DepInfo {
        outputs: Vec::new(),
        sources: Vec::new(),
        env: Vec::new(),
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# env-dep:") {
            info.env
                .push(rest.split('=').next().unwrap_or_default().to_string());
        } else if let Some((output, sources)) = line.split_once(": ")
            && !line.starts_with('#')
        {
            if info.sources.is_empty() {
                info.sources = depinfo_paths(sources, base);
            }
            info.outputs.push(base.join(output));
        }
    }
    info
}

/// Whether rustc wrote `depinfo` after the last change of every source it
/// lists. An older one is left from an earlier build (another configuration
/// or an earlier source) that Cargo would rebuild before using it.
fn written_after_sources(depinfo: &Path, info: &DepInfo) -> bool {
    let modified = |path: &Path| fs::metadata(path).and_then(|m| m.modified());
    let written = modified(depinfo).unwrap();
    info.sources
        .iter()
        .all(|source| modified(source).is_ok_and(|changed| changed <= written))
}

/// The nearest directory at or above `file` that holds a `Cargo.toml`.
fn package_of(file: &Path) -> Option<PathBuf> {
    let file = fs::canonicalize(file).ok()?;
    file.ancestors()
        .skip(1)
        .find(|dir| dir.join("Cargo.toml").is_file())
        .map(Path::to_path_buf)
}

/// The package directories the xtask executable is built from: xtask and,
/// transitively, the normal and build dependencies that have a `path`
/// (dev-dependencies are not part of the executable; optional ones are
/// included). Also the direct ones of xtask, each of which every build of the
/// executable compiles.
fn executable_packages(root: &Path) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
    let manifest = |dir: &Path| -> toml::Table {
        fs::read_to_string(dir.join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap()
    };
    let shared = manifest(root)
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .cloned();
    let xtask = root.join("xtask");
    let mut all = BTreeSet::new();
    let mut direct = BTreeSet::new();
    let mut pending = vec![xtask.clone()];
    while let Some(dir) = pending.pop() {
        if !all.insert(dir.clone()) {
            continue;
        }
        let package = manifest(&dir);
        let mut tables = Vec::new();
        for key in ["dependencies", "build-dependencies"] {
            tables.extend(package.get(key));
            let platforms = package.get("target").and_then(toml::Value::as_table);
            for platform in platforms.into_iter().flat_map(|t| t.values()) {
                tables.extend(platform.get(key));
            }
        }
        let specs = tables.into_iter().filter_map(toml::Value::as_table);
        for (name, spec) in specs.flat_map(|table| table.iter()) {
            let path = if spec.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                shared
                    .as_ref()
                    .and_then(|shared| shared.get(name))
                    .and_then(|spec| spec.get("path"))
                    .and_then(toml::Value::as_str)
                    .map(|path| root.join(path))
            } else {
                spec.get("path")
                    .and_then(toml::Value::as_str)
                    .map(|path| dir.join(path))
            };
            if let Some(path) = path {
                let path = fs::canonicalize(path).unwrap();
                if dir == xtask {
                    direct.insert(path.clone());
                }
                pending.push(path);
            }
        }
    }
    (all, direct)
}

/// #195: a shared xtask origin refuses a build whose units recorded a
/// location variable (`location_dependent_env:`, PR2c). This test reads the
/// dep-info rustc wrote for the non-test units of the xtask executable this
/// test run built: the executable's own unit (the file Cargo uplifted as
/// `CARGO_BIN_EXE_xtask`) and the library units of the workspace packages in
/// its normal and build dependency graph. Library units are taken only when
/// written after their sources (see [`written_after_sources`]). Registry
/// packages are not read here; the producer's own refusal covers them.
#[test]
fn the_xtask_executable_build_records_no_checkout_location() {
    use std::os::unix::fs::MetadataExt;
    let root = build_checkout();
    let (packages, direct) = executable_packages(&root);
    let executable = fs::canonicalize(env!("CARGO_BIN_EXE_xtask")).unwrap();
    let executable_metadata = fs::metadata(&executable).unwrap();
    let executable_bytes = std::cell::OnceCell::new();
    // Cargo hard-links the executable to its unit's output, or copies it.
    let is_executable = |output: &Path| {
        fs::metadata(output).is_ok_and(|metadata| {
            let same_inode = (metadata.dev(), metadata.ino())
                == (executable_metadata.dev(), executable_metadata.ino());
            same_inode
                || (metadata.len() == executable_metadata.len()
                    && fs::read(output).ok().as_ref()
                        == Some(executable_bytes.get_or_init(|| fs::read(&executable).unwrap())))
        })
    };
    let parent = executable.parent().unwrap();
    let deps = if parent.ends_with("deps") {
        parent.to_path_buf()
    } else {
        parent.join("deps")
    };
    let mut read: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    let mut executable_unit = false;
    let mut location = Vec::new();
    for entry in fs::read_dir(&deps).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("d") {
            continue;
        }
        let info = read_depinfo(&path, &root);
        let Some(package) = info.sources.first().and_then(|root| package_of(root)) else {
            continue;
        };
        if !packages.contains(&package) {
            continue;
        }
        let library = info.outputs.iter().any(|output| {
            matches!(
                output.extension().and_then(|e| e.to_str()),
                Some("rlib" | "dylib" | "so")
            )
        });
        let unit_of_executable = !library
            && info
                .outputs
                .iter()
                .any(|output| output.extension().is_none() && is_executable(output));
        if !(unit_of_executable || (library && written_after_sources(&path, &info))) {
            continue;
        }
        executable_unit |= unit_of_executable;
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        for variable in info
            .env
            .iter()
            .filter(|v| LOCATION_ENV.contains(&v.as_str()))
        {
            location.push(format!("{name}: {variable}"));
        }
        read.entry(package).or_default().push(name);
    }
    assert!(
        location.is_empty(),
        "non-test units of the xtask executable read the build checkout's location; include \
         files by a path relative to the including source file and resolve the checkout at \
         run time: {location:#?}"
    );
    // The check read this build: the executable's own unit and a unit of
    // every package xtask depends on directly.
    assert!(
        executable_unit,
        "no dep-info in {} is the unit of {}",
        deps.display(),
        executable.display()
    );
    let unread: Vec<_> = direct
        .iter()
        .filter(|dir| !read.contains_key(*dir))
        .collect();
    assert!(
        unread.is_empty(),
        "no current library unit read for {unread:?}"
    );
}
