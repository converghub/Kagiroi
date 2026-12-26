use super::*;
use autogenesis_core::source_context::{ErrorCode, Origin, SourceRole, ViewBinding};
use serde_json::json;
use std::fs;
#[cfg(target_os = "macos")]
use {
    autogenesis_core::source_context::launch::{self, Sealed},
    autogenesis_core::source_context::{ContextRequest, TestSourceView, ViewKind, ViewRequest},
    serde_json::Value,
    std::process::{Command, Output, Stdio},
};

/// A fixture that this checkout holds with content [`PRODUCER_FIXTURE`] and
/// that each relocated tree holds with its own content.
const PROBE_FIXTURE: &str = "xtask/tests/fixtures/source_context/probe.txt";
#[cfg(target_os = "macos")]
const PRODUCER_FIXTURE: &str = "producer-checkout\n";
#[cfg(target_os = "macos")]
/// The probe test the relocation test runs inside a relocated copy of this
/// test executable.
const PROBE_TEST: &str = "env::workspace_context::tests::relocated_probe";

fn source_tree(root: &Path, fixture: &str, git: bool) -> PathBuf {
    let probe = root.join(PROBE_FIXTURE);
    fs::create_dir_all(probe.parent().unwrap()).unwrap();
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
    fs::write(probe, fixture).unwrap();
    if git {
        fs::create_dir_all(root.join(".git")).unwrap();
    }
    fs::canonicalize(root).unwrap()
}

/// A private directory (`0700`) under `base` to seal descriptors in.
#[cfg(target_os = "macos")]
fn private_dir(base: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let private = base.join("private");
    fs::create_dir_all(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    fs::canonicalize(private).unwrap()
}

/// The sealed descriptor of `role` for `root` and the executable `digest`:
/// a controller checkout bound by an attested source generation, a view
/// walked. Sealing and the handoff are macOS-only (#239 K3-2a).
#[cfg(target_os = "macos")]
fn sealed(private: &Path, nonce: &str, role: SourceRole, root: &Path, digest: &str) -> Sealed {
    let request = ContextRequest {
        role,
        root,
        view: match role {
            SourceRole::ControllerCheckout => ViewRequest::Attested {
                kind: ViewKind::GitGeneration,
                digest: "sha256:6767676767676767676767676767676767676767676767676767676767676767",
            },
            _ => ViewRequest::Walk,
        },
        attempt_id: "k3-2a-test",
        attempt_nonce: nonce,
        read: &["."],
        write: &["out"],
        write_external: &[],
    };
    launch::seal_descriptor(&request, digest, private).unwrap()
}

#[cfg(target_os = "macos")]
/// A scratch directory outside `checkout` (a flight may point TMPDIR into it).
fn scratch_outside(checkout: &Path) -> tempfile::TempDir {
    let outside =
        fs::canonicalize(std::env::temp_dir()).is_ok_and(|base| !base.starts_with(checkout));
    if outside {
        tempfile::tempdir().unwrap()
    } else {
        tempfile::tempdir_in("/private/tmp").unwrap()
    }
}

#[test]
fn this_test_executor_declared_its_source_tree() {
    let declared = test_source_context();
    assert_eq!(declared.role(), SourceRole::TestSourceView);
    assert!(context::is_source_tree(declared.root()).unwrap());
    match declared.origin() {
        Origin::CargoTestDeclaration => assert_eq!(declared.view(), &ViewBinding::Unbound),
        Origin::Descriptor { .. } => {
            assert!(matches!(declared.view(), ViewBinding::Observed { .. }))
        }
        Origin::LegacyStartDirectory => panic!("a test executor has no legacy route"),
    }
    assert_eq!(current().unwrap(), declared.root());
    assert_eq!(declared.summary()["acceptance_eligible"], false);
}

/// Two tests that need different contexts build them with the pure API and
/// do not switch the process's context or environment.
#[cfg(target_os = "macos")]
#[test]
fn concurrent_contexts_do_not_interfere() {
    let before = test_source_root().to_path_buf();
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let executable = base.join("exe");
    fs::write(&executable, b"stand-in executable").unwrap();
    let digest = context::executable_digest(&executable).unwrap();
    let private = private_dir(&base);
    let jobs: Vec<_> = ["one", "two"]
        .into_iter()
        .map(|name| {
            let root = source_tree(&base.join(name), name, false);
            let descriptor = sealed(&private, name, SourceRole::TestSourceView, &root, &digest);
            (descriptor, root, name)
        })
        .collect();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(jobs.len()));
    let handles: Vec<_> = jobs
        .into_iter()
        .map(|(descriptor, root, name)| {
            let barrier = barrier.clone();
            let executable = executable.clone();
            std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..16 {
                    let resolved = SourceContext::<TestSourceView>::from_descriptor_file(
                        descriptor.file(),
                        descriptor.sha256(),
                        &executable,
                    )
                    .unwrap();
                    assert_eq!(resolved.root(), root);
                    let fixture = resolved.check_read(PROBE_FIXTURE).unwrap();
                    assert_eq!(fs::read_to_string(fixture).unwrap(), name);
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(test_source_root(), before);
}

/// An entry lock that cannot be inspected is not an absent lock: an
/// unsearchable `out/broker` or a symlink loop refuses the checkout, and the
/// legacy route does not walk up from inside it either.
#[test]
fn an_entry_lock_that_cannot_be_inspected_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let b = source_tree(&temp.path().join("b"), "b", true);
    let broker = b.join("out/broker");
    fs::create_dir_all(&broker).unwrap();
    fs::write(
        broker.join("entry-lock.v1.json"),
        json!({"checkout_root": b}).to_string(),
    )
    .unwrap();
    assert_eq!(
        context::resolve_legacy_start_directory(&b).unwrap().root(),
        b
    );
    fs::set_permissions(&broker, fs::Permissions::from_mode(0o000)).unwrap();
    let unsearchable = context::resolve_legacy_start_directory(&b);
    fs::set_permissions(&broker, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        unsearchable.unwrap_err().code(),
        ErrorCode::EntryLockUnreadable
    );
    fs::remove_dir_all(&broker).unwrap();
    std::os::unix::fs::symlink("broker", &broker).unwrap();
    assert_eq!(
        context::resolve_legacy_start_directory(&b)
            .unwrap_err()
            .code(),
        ErrorCode::EntryLockUnreadable
    );
    assert_eq!(
        context::resolve_legacy_start_directory(&b.join("xtask"))
            .unwrap_err()
            .code(),
        ErrorCode::LegacyStartDirectoryNotCheckout
    );
    fs::remove_file(&broker).unwrap();
    context::resolve_legacy_start_directory(&b).unwrap();
}

#[test]
fn a_symlinked_manifest_does_not_make_a_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let real = source_tree(&temp.path().join("real"), "real", true);
    let fake = temp.path().join("fake");
    fs::create_dir_all(fake.join("xtask")).unwrap();
    fs::create_dir_all(fake.join(".git")).unwrap();
    std::os::unix::fs::symlink(real.join("Cargo.toml"), fake.join("Cargo.toml")).unwrap();
    std::os::unix::fs::symlink(real.join("xtask/Cargo.toml"), fake.join("xtask/Cargo.toml"))
        .unwrap();
    assert!(!context::is_controller_checkout(&fs::canonicalize(&fake).unwrap()).unwrap());
}

/// Run only inside a relocated copy of this executable (see
/// [`a_test_executable_built_here_reads_only_the_tree_its_context_names`]):
/// prints the tree its process context names and the fixture read there.
#[test]
#[ignore = "run by the relocation test in a relocated copy of this executable"]
fn relocated_probe() {
    let declared = test_source_context();
    let fixture = declared.check_read(PROBE_FIXTURE).unwrap();
    let report = json!({
        "root": declared.root(),
        "origin": declared.origin().as_str(),
        "fixture": fs::read_to_string(fixture).unwrap(),
        "summary": declared.summary(),
    });
    println!("K3_PROBE {report}");
}

#[cfg(target_os = "macos")]
/// The relocated executable at `binary`, running [`PROBE_TEST`] with a clean
/// environment (no cargo declaration), the sealed descriptor handed over
/// when given, and a Seatbelt profile when given.
fn probe(
    binary: &Path,
    descriptor: Option<&Sealed>,
    profile: Option<&str>,
    home: &Path,
    cwd: &Path,
) -> Command {
    probe_case(binary, descriptor, profile, home, cwd, PROBE_TEST)
}

#[cfg(target_os = "macos")]
fn probe_case(
    binary: &Path,
    descriptor: Option<&Sealed>,
    profile: Option<&str>,
    home: &Path,
    cwd: &Path,
    test: &str,
) -> Command {
    let mut command = match profile {
        Some(profile) => {
            let mut command = Command::new("/usr/bin/sandbox-exec");
            command.args(["-p", profile]).arg(binary);
            command
        }
        None => Command::new(binary),
    };
    command
        .args([
            test,
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("TMPDIR", home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(descriptor) = descriptor {
        descriptor.attach(&mut command).unwrap();
    }
    command
}

#[cfg(target_os = "macos")]
fn probe_report(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let line = stdout
        .lines()
        .find_map(|line| line.split_once("K3_PROBE ").map(|(_, report)| report))
        .unwrap_or_else(|| panic!("no probe report: {stdout}"));
    serde_json::from_str(line).unwrap()
}

#[cfg(target_os = "macos")]
fn probe_refused(output: &Output, code: ErrorCode) {
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{all}");
    assert!(!all.contains("K3_PROBE "), "{all}");
    assert!(all.contains(code.as_str()), "{}: {all}", code.as_str());
}

#[cfg(target_os = "macos")]
fn place(executable: &Path, tree: &Path) -> PathBuf {
    let placed = tree.join("out/bin/xtask-tests");
    fs::create_dir_all(placed.parent().unwrap()).unwrap();
    fs::copy(executable, &placed).unwrap();
    placed
}

/// #239 K3-1 acceptance, rerun over the K3-2a handoff (a sealed descriptor
/// at 197): this test executable, built in checkout A, placed in
/// trees B1 and B2 and run there with a descriptor each, checks only the tree
/// its descriptor names. B1 runs with A made unreadable and unwritable by a
/// Seatbelt profile (A is unreachable), B2 at the same time with A readable
/// (no path of A is used even where it could be). A, B1 and B2 hold
/// different fixture content. B1 is a gitless candidate inside another
/// repository; nothing resolves to that repository. Then the refusals of the
/// same relocated executable: no context, a wrong role, a changed view and a
/// replaced root.
#[cfg(target_os = "macos")]
#[test]
fn a_test_executable_built_here_reads_only_the_tree_its_context_names() {
    let a = test_source_root().to_path_buf();
    assert_eq!(
        fs::read_to_string(a.join(PROBE_FIXTURE)).unwrap(),
        PRODUCER_FIXTURE
    );
    let executable = std::env::current_exe().unwrap();
    let temp = scratch_outside(&a);
    let base = fs::canonicalize(temp.path()).unwrap();
    let home = base.join("home");
    fs::create_dir(&home).unwrap();
    let parent = source_tree(&base.join("parent"), "parent-repository\n", true);
    let b1 = source_tree(&parent.join("out/candidates/b1"), "relocated-b1\n", false);
    let b2 = source_tree(&base.join("b2"), "relocated-b2\n", false);
    let bin1 = place(&executable, &b1);
    let bin2 = place(&executable, &b2);
    let digest = context::executable_digest(&bin1).unwrap();
    assert_eq!(context::executable_digest(&bin2).unwrap(), digest);
    let private = private_dir(&base);
    let d1 = sealed(&private, "b1", SourceRole::TestSourceView, &b1, &digest);
    let d2 = sealed(&private, "b2", SourceRole::TestSourceView, &b2, &digest);
    let deny_a = format!(
        "(version 1)\n(allow default)\n(deny file-read* file-write* (subpath {:?}))\n",
        a.to_str().unwrap()
    );

    // Run the first with the producing checkout denied.
    let first = probe_case(&bin1, Some(&d1), Some(&deny_a), &home, &base, PROBE_TEST)
        .spawn()
        .unwrap();
    let second = probe(&bin2, Some(&d2), None, &home, &base).spawn().unwrap();
    let first = first.wait_with_output().unwrap();
    let second = second.wait_with_output().unwrap();
    for (output, root, fixture, descriptor) in [
        (&first, &b1, "relocated-b1\n", &d1),
        (&second, &b2, "relocated-b2\n", &d2),
    ] {
        let report = probe_report(output);
        assert_eq!(report["root"], root.to_str().unwrap());
        assert_eq!(report["fixture"], fixture);
        assert_eq!(report["origin"], "descriptor");
        assert_eq!(
            report["summary"]["descriptor"]["sha256"],
            descriptor.sha256()
        );
        assert_eq!(
            report["summary"]["view"]["verification"],
            "consumer_walk_at_verification"
        );
        assert_eq!(
            report["summary"]["compile_inputs"]["executable_sha256"],
            digest.as_str()
        );
        assert_eq!(report["summary"]["role"], "test_source_view");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains(a.to_str().unwrap()), "{stdout}");
    }

    // No descriptor and no cargo declaration: refused, even started inside
    // B1 (which sits in another repository).
    probe_refused(
        &probe(&bin1, None, Some(&deny_a), &home, &b1)
            .output()
            .unwrap(),
        ErrorCode::Missing,
    );
    // A descriptor for another role.
    let controller = sealed(
        &private,
        "b1-controller",
        SourceRole::ControllerCheckout,
        &b1,
        &digest,
    );
    probe_refused(
        &probe(&bin1, Some(&controller), Some(&deny_a), &home, &b1)
            .output()
            .unwrap(),
        ErrorCode::WrongRole,
    );
    // The view changed after the descriptor was written.
    fs::write(b1.join(PROBE_FIXTURE), "edited\n").unwrap();
    probe_refused(
        &probe(&bin1, Some(&d1), Some(&deny_a), &home, &b1)
            .output()
            .unwrap(),
        ErrorCode::ViewDigestMismatch,
    );
    fs::write(b1.join(PROBE_FIXTURE), "relocated-b1\n").unwrap();
    // The same path, the same content, another directory.
    fs::rename(&b1, parent.join("out/candidates/b1-replaced")).unwrap();
    source_tree(&b1, "relocated-b1\n", false);
    let bin1 = place(&executable, &b1);
    probe_refused(
        &probe(&bin1, Some(&d1), Some(&deny_a), &home, &b1)
            .output()
            .unwrap(),
        ErrorCode::RootReplaced,
    );
    // A cargo declaration that disagrees with the descriptor.
    let mut conflicting = probe(&bin2, Some(&d2), None, &home, &base);
    conflicting.env("CARGO_MANIFEST_DIR", b1.join("xtask"));
    probe_refused(
        &conflicting.output().unwrap(),
        ErrorCode::DeclarationsConflict,
    );
}

/// The lines of `text` that are exactly `signature` (an item at the top
/// level of the file: no indentation).
fn top_level<'a>(text: &'a str, signature: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| line.trim_end() == signature)
        .map(|(index, _)| index)
        .collect()
}

/// The first statement of the top-level item `signature` in `text`
/// (comments and attributes skipped).
fn first_statement<'a>(text: &'a str, signature: &str) -> Option<&'a str> {
    let line = *top_level(text, signature).first()?;
    text.lines()
        .skip(line + 1)
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("//") && !line.starts_with("#["))
}

/// #239 K3-2b: the shipped binaries resolve their context, and remove the
/// handoff variables, as the first statement of their entry (xtask: `main`,
/// before its runtime; the controller: `run`, which `main` calls first),
/// once. The entry itself refuses with more than one thread (a thread
/// started before it, by code put ahead of it, fails every command), and
/// this check keeps the call ahead of every other statement.
#[test]
fn entry_resolution_is_the_first_statement_of_main() {
    let root = test_source_root();
    let read = |file: &str| fs::read_to_string(root.join(file)).unwrap();
    let xtask = read("xtask/src/main.rs");
    let controller = read("tools/kagiroi_dev_controller/src/main.rs");
    for (text, signature, call) in [
        (
            &xtask,
            "fn main() -> std::process::ExitCode {",
            "if let Err(error) = crate::env::workspace_context::resolve_at_entry() {",
        ),
        (
            &controller,
            "fn run() -> Result<()> {",
            "env::env_utils::resolve_source_context_at_entry()?;",
        ),
        (&controller, "fn main() {", "if let Err(error) = run() {"),
    ] {
        assert_eq!(entry_guard(text, signature, call), Ok(()), "{signature}");
    }
    // Nothing else in xtask's entry file resolves at the entry, and a
    // refusal returns from `main` before the next statement: no command is
    // dispatched after a handoff refusal.
    assert_eq!(xtask.matches("resolve_at_entry").count(), 1);
    let refusal = xtask
        .split_once("if let Err(error) = crate::env::workspace_context::resolve_at_entry() {")
        .unwrap()
        .1
        .split_once("\n    }\n")
        .unwrap()
        .0;
    assert!(
        refusal.contains("return std::process::ExitCode::from(78);"),
        "{refusal}"
    );
}

/// The checks of [`entry_resolution_is_the_first_statement_of_main`] on one
/// entry: exactly one top-level `signature`, whose first statement is
/// `call`, and `call` exactly once in the file.
fn entry_guard(text: &str, signature: &str, call: &str) -> Result<(), String> {
    let items = top_level(text, signature).len();
    if items != 1 {
        return Err(format!("{items} top-level {signature}"));
    }
    match first_statement(text, signature) {
        Some(first) if first == call => {}
        first => return Err(format!("first statement {first:?}")),
    }
    match text.matches(call).count() {
        1 => Ok(()),
        calls => Err(format!("{calls} calls")),
    }
}

/// The guard's own negative cases: counting only top-level signatures drops
/// a signature quoted inside a test (indented), and still refuses a second
/// entry function, a statement (a thread start) ahead of the call, a second
/// resolution and a missing call.
#[test]
fn the_entry_guard_refuses_what_it_must() {
    const SIGNATURE: &str = "fn main() -> std::process::ExitCode {";
    const CALL: &str = "if let Err(error) = crate::env::workspace_context::resolve_at_entry() {";
    let main = |body: &str| format!("{SIGNATURE}\n{body}}}\n");
    let good = main(&format!(
        "    // first\n    #[cfg(not(test))]\n    {CALL}\n    run();\n"
    ));
    assert_eq!(entry_guard(&good, SIGNATURE, CALL), Ok(()));
    // A signature quoted inside a test module is not an entry.
    let quoted =
        format!("{good}#[cfg(test)]\nmod tests {{\n    const S: &str = \"{SIGNATURE}\";\n}}\n");
    assert_eq!(entry_guard(&quoted, SIGNATURE, CALL), Ok(()));
    let thread_first = main(&format!("    std::thread::spawn(|| {{}});\n    {CALL}\n"));
    assert!(entry_guard(&thread_first, SIGNATURE, CALL).is_err());
    let runtime_first = main(&format!(
        "    let runtime = tokio::runtime::Builder::new_multi_thread().build();\n    {CALL}\n"
    ));
    assert!(entry_guard(&runtime_first, SIGNATURE, CALL).is_err());
    let two_entries = format!("{good}{}", main(&format!("    {CALL}\n")));
    assert!(entry_guard(&two_entries, SIGNATURE, CALL).is_err());
    let twice = main(&format!("    {CALL}\n    {CALL}\n"));
    assert!(entry_guard(&twice, SIGNATURE, CALL).is_err());
    let missing = main("    run();\n");
    assert!(entry_guard(&missing, SIGNATURE, CALL).is_err());
}
