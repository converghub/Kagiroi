use super::super::{
    ContextRequest, ControllerCheckout, ErrorCode, SourceContext, SourceContextError, SourceRole,
    TestSourceView, ViewKind, ViewRequest, descriptor, executable_digest, launch_grant,
};
use super::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// The probe this test executable runs in a child to read its own handoff.
const INHERITED_PROBE: &str = "source_context::launch::tests::inherited_probe";
/// Tests that attach hold fd 196/197 of this process while their command
/// lives; they take this lock so that two of them do not hold a slot at once
/// (a second holder is refused by design).
static LAUNCHES: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn launches() -> std::sync::MutexGuard<'static, ()> {
    LAUNCHES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "kagiroi-source-context-launch-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(path.join("private")).unwrap();
        let path = fs::canonicalize(path).unwrap();
        fs::set_permissions(path.join("private"), fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
    fn private(&self) -> PathBuf {
        self.0.join("private")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tree(root: &Path) -> PathBuf {
    fs::create_dir_all(root.join("xtask")).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    fs::write(root.join("xtask/Cargo.toml"), "name = \"xtask\"\n").unwrap();
    fs::canonicalize(root).unwrap()
}

fn request(role: SourceRole, root: &Path) -> ContextRequest<'_> {
    ContextRequest {
        role,
        root,
        view: ViewRequest::Walk,
        attempt_id: "launch-test",
        attempt_nonce: "n1",
        read: &["."],
        write: &["out"],
        write_external: &[],
    }
}

/// The refusal code; a panic points at the caller (the case that was
/// accepted).
#[track_caller]
fn code<T: std::fmt::Debug>(result: Result<T, SourceContextError>) -> ErrorCode {
    result.unwrap_err().code()
}

/// A sealed descriptor is a read-only descriptor of a `0400` file with no
/// name left; the private directory holds nothing afterwards. The
/// directory must be canonical and closed to group and others.
#[test]
fn sealing_leaves_a_read_only_descriptor_and_no_name() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"));
    let digest = format!("sha256:{}", "e".repeat(64));
    let value = descriptor(&request(SourceRole::TestSourceView, &root), &digest).unwrap();
    let sealed = seal(&value, &scratch.private()).unwrap();
    let metadata = sealed.file().metadata().unwrap();
    assert!(metadata.is_file());
    assert_eq!(metadata.nlink(), 0);
    assert_eq!(metadata.mode() & 0o7777, 0o400);
    assert_eq!(sealed.slot(), Slot::Descriptor);
    assert_eq!(
        sealed.sha256(),
        format!(
            "sha256:{}",
            super::super::hex(&Sha256::digest(serde_json::to_vec(&value).unwrap()))
        )
    );
    assert_eq!(sealed.env_value(), format!("fd:197,{}", sealed.sha256()));
    assert_eq!(fs::read_dir(scratch.private()).unwrap().count(), 0);

    let open = scratch.path().join("open");
    fs::create_dir(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(code(seal(&value, &open)), ErrorCode::SealFailed);
    let link = scratch.path().join("link");
    std::os::unix::fs::symlink(scratch.private(), &link).unwrap();
    assert_eq!(code(seal(&value, &link)), ErrorCode::SealFailed);
    assert_eq!(
        code(seal(
            &json!({"schema": "kagiroi.other.v1"}),
            &scratch.private()
        )),
        ErrorCode::SealFailed
    );
}

fn run(command: &mut Command) -> Output {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

/// `attach` hands the child exactly the sealed bytes at 197 and the handoff
/// variable, removes the other handoff and cargo's package metadata, and
/// refuses a second handoff on the same command. The child reads the
/// descriptor under a Seatbelt profile that denies the directory it was
/// written in (an inherited descriptor is not a path read). `cat` reads at
/// the shared file offset, so each run gets a seal of its own; a consumer
/// reads by position (`pread`) and is not affected by the offset.
#[test]
fn attach_hands_the_child_the_sealed_bytes_at_its_number() {
    let _launches = launches();
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"));
    let digest = format!("sha256:{}", "e".repeat(64));
    let value = descriptor(&request(SourceRole::TestSourceView, &root), &digest).unwrap();
    // A package variable set on the command only: not in this process's
    // environment, so only the command's own keys can name it.
    let only_on_command = format!("CARGO_PKG_K3_2A_ONLY_ON_THE_COMMAND_{}", std::process::id());
    assert!(std::env::var_os(&only_on_command).is_none());
    let script = format!(
        "/bin/cat <&197; printf '\\n%s\\n%s\\n%s\\n%s\\n' \"$KAGIROI_SOURCE_CONTEXT\" \"${{KAGIROI_SOURCE_CONTEXT_GRANT-unset}}\" \"${{CARGO_MANIFEST_DIR-unset}}\" \"${{{only_on_command}-unset}}\""
    );
    let script = script.as_str();
    let deny = format!(
        "(version 1)\n(allow default)\n(deny file-read* file-write* (subpath {:?}))\n",
        scratch.private().to_str().unwrap()
    );
    // Bash, because a POSIX shell need not take a descriptor above nine. Seatbelt is macOS only.
    for sandboxed in [false, true] {
        if sandboxed && !cfg!(target_os = "macos") {
            continue;
        }
        let sealed = seal(&value, &scratch.private()).unwrap();
        let expected = format!(
            "{}\n{}\nunset\nunset\nunset\n",
            serde_json::to_string(&value).unwrap(),
            sealed.env_value()
        );
        let mut command = if sandboxed {
            let mut command = Command::new("/usr/bin/sandbox-exec");
            command.args(["-p", &deny, "/bin/bash", "-c", script]);
            command
        } else {
            let mut command = Command::new("/bin/bash");
            command.args(["-c", script]);
            command
        };
        command
            .env("CARGO_MANIFEST_DIR", "/outer/package")
            .env("CARGO_PKG_NAME", "outer")
            .env(&only_on_command, "outer");
        sealed.attach(&mut command).unwrap();
        let output = run(&mut command);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    }

    let sealed = seal(&value, &scratch.private()).unwrap();
    let mut twice = Command::new("/usr/bin/true");
    sealed.attach(&mut twice).unwrap();
    assert_eq!(code(sealed.attach(&mut twice)), ErrorCode::SealFailed);
    let mut granted = Command::new("/usr/bin/true");
    granted.env(GRANT_ENV, "fd:196,x");
    assert_eq!(code(sealed.attach(&mut granted)), ErrorCode::SealFailed);
}

/// A launch grant names no executable; the descriptor made from it for an
/// executable verifies in that executable's role, and in no other. A grant
/// is not a descriptor and a descriptor is not a grant.
#[test]
fn a_launch_grant_becomes_the_descriptor_of_one_executable() {
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"));
    let exe = scratch.path().join("exe");
    fs::write(&exe, b"the executable").unwrap();
    let grant_value = launch_grant(&request(SourceRole::TestSourceView, &root)).unwrap();
    assert!(grant_value.get("compile_inputs").is_none());
    let sealed_grant = seal(&grant_value, &scratch.private()).unwrap();
    assert_eq!(sealed_grant.slot(), Slot::Grant);
    assert_eq!(
        sealed_grant.env_value(),
        format!("fd:196,{}", sealed_grant.sha256())
    );
    let grant = LaunchGrant::from_file(sealed_grant.file(), sealed_grant.sha256()).unwrap();
    assert_eq!(grant.role(), SourceRole::TestSourceView);
    let made = grant.descriptor_for(&exe).unwrap();
    assert_eq!(
        made["compile_inputs"]["executable_sha256"],
        executable_digest(&exe).unwrap()
    );
    let sealed = seal(&made, &scratch.private()).unwrap();
    let context =
        SourceContext::<TestSourceView>::from_descriptor_file(sealed.file(), sealed.sha256(), &exe)
            .unwrap();
    assert_eq!(context.root(), root);
    // The wrong role for the descriptor made from the grant.
    assert_eq!(
        code(SourceContext::<ControllerCheckout>::from_descriptor_file(
            sealed.file(),
            sealed.sha256(),
            &exe
        )),
        ErrorCode::WrongRole
    );
    // A grant read as a descriptor, a descriptor read as a grant.
    assert_eq!(
        code(SourceContext::<TestSourceView>::from_descriptor_file(
            sealed_grant.file(),
            sealed_grant.sha256(),
            &exe
        )),
        ErrorCode::DescriptorInvalid
    );
    assert_eq!(
        code(LaunchGrant::from_file(sealed.file(), sealed.sha256())),
        ErrorCode::DescriptorInvalid
    );
    // A grant whose view kind is not issued for its role: the issuer
    // refuses it, and a consumer refuses one sealed anyway.
    let mut attested = request(SourceRole::TestSourceView, &root);
    attested.view = ViewRequest::Attested {
        kind: ViewKind::GitGeneration,
        digest: "sha256:6767676767676767676767676767676767676767676767676767676767676767",
    };
    assert_eq!(code(launch_grant(&attested)), ErrorCode::DescriptorInvalid);
    let mut wrong = grant_value.clone();
    wrong["view"]["kind"] = json!(ViewKind::GitGeneration.as_str());
    let sealed_wrong = seal(&wrong, &scratch.private()).unwrap();
    assert_eq!(
        code(LaunchGrant::from_file(
            sealed_wrong.file(),
            sealed_wrong.sha256()
        )),
        ErrorCode::DescriptorInvalid
    );
    // A controller checkout grant still needs `.git`.
    let mut controller = grant_value;
    controller["role"] = json!(SourceRole::ControllerCheckout.as_str());
    controller["view"] = json!({
        "kind": ViewKind::GitGeneration.as_str(),
        "digest": format!("sha256:{}", "6".repeat(64)),
    });
    let sealed_controller = seal(&controller, &scratch.private()).unwrap();
    assert_eq!(
        code(LaunchGrant::from_file(
            sealed_controller.file(),
            sealed_controller.sha256()
        )),
        ErrorCode::NotASourceTree
    );
}

/// Run only by [`a_child_resolves_its_handoff_and_does_not_pass_it_on`]
/// in a child of this executable: resolves the inherited handoff at the
/// process entry (#239 K3-2b, [`super::super::entry`]) and reports the
/// result, then shows what a grandchild inherits: descriptor 197 and the
/// handoff variable.
#[test]
#[ignore = "run by a_child_resolves_its_handoff_and_does_not_pass_it_on"]
fn inherited_probe() {
    let exe = std::env::current_exe().unwrap();
    let verify = |file: &std::fs::File, digest: &str| {
        SourceContext::<TestSourceView>::from_descriptor_file(file, digest, &exe)
    };
    let resolved = if std::env::var_os("KAGIROI_TEST_REAL_ENTRY").is_some() {
        assert!(super::super::entry::thread_count().unwrap() > 1);
        // SAFETY: this subprocess received the reserved descriptor from attach;
        // no Rust handle in the test harness owns it.
        unsafe { super::super::entry::resolve_at_process_entry(verify) }
    } else {
        super::super::entry::resolve_in_test_probe(verify)
    };
    // SAFETY: F_GETFD only inspects the reserved descriptor number.
    let closed_here =
        unsafe { super::super::sys::fcntl(DESCRIPTOR_FD, super::super::sys::F_GETFD) } < 0
            && std::io::Error::last_os_error().raw_os_error() == Some(9); // EBADF
    let report = match resolved {
        Ok(super::super::entry::Entry::Handed(context)) => json!({"ok": context.summary()}),
        Ok(super::super::entry::Entry::NoHandoff) => json!({"no_handoff": true}),
        Err(error) => json!({"refused": error.code().as_str()}),
    };
    let grandchild = |script: &str| {
        Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    println!(
        "K3_2A_PROBE {}",
        json!({
            "report": report,
            "closed_here": closed_here,
            "grandchild_read_197": grandchild("/bin/cat <&197"),
            "grandchild_sees_descriptor_variable":
                grandchild(&format!("test -n \"${{{DESCRIPTOR_ENV}+set}}\"")),
            "grandchild_sees_grant_variable":
                grandchild(&format!("test -n \"${{{GRANT_ENV}+set}}\"")),
        })
    );
}

fn probe(command: &mut Command) -> Value {
    probe_named(command, INHERITED_PROBE)
}

fn probe_named(command: &mut Command, name: &str) -> Value {
    command.args([
        name,
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads",
        "1",
    ]);
    let output = run(command);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let line = stdout
        .lines()
        .find_map(|line| line.split_once("K3_2A_PROBE ").map(|(_, report)| report))
        .unwrap_or_else(|| panic!("no probe report: {stdout}"));
    serde_json::from_str(line).unwrap()
}

/// The consumer side through a real handoff: a child of this executable
/// resolves the descriptor at 197 at its entry (its summary names the sealed
/// digest); a grandchild then sees neither the descriptor nor the handoff
/// variable (#239 K3-2b: the entry removes it). Without the descriptor,
/// with a digest that does not match, or with a launch grant next to it, the
/// entry refuses (its caller stops the process) and keeps the variable; 197
/// is retired first in every case, so a grandchild never reads it.
#[test]
fn a_child_resolves_its_handoff_and_does_not_pass_it_on() {
    let _launches = launches();
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"));
    let exe = std::env::current_exe().unwrap();
    let digest = executable_digest(&exe).unwrap();
    let sealed = seal(
        &descriptor(&request(SourceRole::TestSourceView, &root), &digest).unwrap(),
        &scratch.private(),
    )
    .unwrap();
    let child = || {
        let mut command = Command::new(&exe);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir(scratch.path());
        command
    };

    let report = {
        let mut command = child();
        sealed.attach(&mut command).unwrap();
        probe(&mut command)
    };
    assert_eq!(report["report"]["ok"]["root"], root.to_str().unwrap());
    assert_eq!(
        report["report"]["ok"]["descriptor"]["sha256"],
        sealed.sha256()
    );
    assert_eq!(report["grandchild_read_197"], false);
    assert_eq!(report["grandchild_sees_descriptor_variable"], false);
    assert_eq!(report["grandchild_sees_grant_variable"], false);

    assert_eq!(report["closed_here"], true);
    let refused = |report: Value, code: &str| {
        assert_eq!(report["closed_here"], true);
        assert_eq!(report["report"]["refused"], code);
        assert_eq!(report["grandchild_read_197"], false);
        assert_eq!(report["grandchild_sees_descriptor_variable"], true);
    };
    let multithreaded = {
        let mut command = child();
        sealed.attach(&mut command).unwrap();
        command.env("KAGIROI_TEST_REAL_ENTRY", "1");
        probe(&mut command)
    };
    refused(multithreaded, "source_context_entry_not_single_threaded");

    let mut missing = child();
    missing.env(DESCRIPTOR_ENV, sealed.env_value());
    refused(probe(&mut missing), "source_context_descriptor_unreadable");

    let mismatched = {
        let mut mismatched = child();
        sealed.attach(&mut mismatched).unwrap();
        mismatched.env(DESCRIPTOR_ENV, format!("fd:197,sha256:{}", "0".repeat(64)));
        probe(&mut mismatched)
    };
    refused(mismatched, "source_context_descriptor_digest_mismatch");

    // A launch grant at a consumer (Cargo started it without the runner):
    // refused, never resolved through its own declaration; 197 is retired
    // first, so a grandchild cannot read it.
    let granted = {
        let mut granted = child();
        sealed.attach(&mut granted).unwrap();
        granted.env(GRANT_ENV, format!("fd:196,sha256:{}", "0".repeat(64)));
        probe(&mut granted)
    };
    refused(granted, "source_context_launch_grant_at_consumer");

    let mut path_form = child();
    path_form.env(DESCRIPTOR_ENV, scratch.path().join("descriptor.json"));
    refused(probe(&mut path_form), "source_context_descriptor_invalid");
}

/// A launch holds its slot in this process: a second attach of the same
/// slot while the first command lives is refused, and works once it is
/// dropped; a slot number this process already uses for another file is
/// refused and left as it was.
#[test]
fn a_slot_is_held_by_one_launch_and_never_replaced() {
    use super::super::sys;
    use std::os::fd::{AsRawFd, FromRawFd};
    let _launches = launches();
    let scratch = Scratch::new();
    let root = tree(&scratch.path().join("b"));
    let digest = format!("sha256:{}", "e".repeat(64));
    let value = descriptor(&request(SourceRole::TestSourceView, &root), &digest).unwrap();
    let sealed = seal(&value, &scratch.private()).unwrap();
    let mut first = Command::new("/usr/bin/true");
    sealed.attach(&mut first).unwrap();
    let mut second = Command::new("/usr/bin/true");
    let refused = sealed.attach(&mut second).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::SealFailed);
    assert!(refused.detail().contains("already open"), "{refused}");
    assert!(
        second.get_envs().next().is_none(),
        "a refused attach set nothing"
    );
    assert!(run(&mut first).status.success());
    drop(first);
    sealed.attach(&mut second).unwrap();
    assert!(run(&mut second).status.success());
    drop(second);

    for slot in [DESCRIPTOR_FD, GRANT_FD] {
        let other = fs::File::open("/dev/null").unwrap();
        // SAFETY: F_DUPFD_CLOEXEC on an open descriptor; the result is owned below.
        let at_slot = unsafe { sys::fcntl(other.as_raw_fd(), sys::F_DUPFD_CLOEXEC, slot) };
        assert_eq!(at_slot, slot, "fd {slot} was not free for the fixture");
        // SAFETY: just returned by fcntl, owned here.
        let occupant = unsafe { fs::File::from_raw_fd(at_slot) };
        let before = occupant.metadata().unwrap();
        let sealed = if slot == DESCRIPTOR_FD {
            seal(&value, &scratch.private()).unwrap()
        } else {
            seal(
                &launch_grant(&request(SourceRole::TestSourceView, &root)).unwrap(),
                &scratch.private(),
            )
            .unwrap()
        };
        let mut command = Command::new("/usr/bin/true");
        assert_eq!(code(sealed.attach(&mut command)), ErrorCode::SealFailed);
        let after = occupant.metadata().unwrap();
        assert_eq!(
            (before.dev(), before.ino(), before.rdev()),
            (after.dev(), after.ino(), after.rdev())
        );
        assert_eq!(occupant.as_raw_fd(), slot);
    }
}
