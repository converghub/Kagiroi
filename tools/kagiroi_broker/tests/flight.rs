//! Flight-level checks of the `kagiroi-broker` binary in throw-away
//! checkouts below /tmp (broker self-regression): owner evidence, same-input
//! join and retired-semantic adoption, different-input queueing, the bounded
//! `--broker-wait-secs` wait, managed signals, stale owners, transaction
//! recovery, and the repository guard on a single checkout.
//!
//! Every test owns its repository; the checkout running the tests is never
//! touched and no repo-global guard of it is taken.

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const FREE: &str = "authority-free-local-diagnostic";

#[macro_use]
#[path = "support/case_tests.rs"]
mod case_tests;
#[path = "flight/child_context.rs"]
mod child_context;
#[path = "flight/completed_owner.rs"]
mod completed_owner;
#[path = "flight/containerization.rs"]
mod containerization;
#[path = "flight/development_command.rs"]
mod development_command;
#[path = "flight/development_preparation.rs"]
mod development_preparation;
#[path = "support/fixture_processes.rs"]
mod fixture_processes;
#[path = "support/fixture_repo.rs"]
mod fixture_repo;
#[path = "flight/frontier_windows.rs"]
mod frontier_windows;
#[path = "flight/guest_custody.rs"]
mod guest_custody;
#[path = "flight/guest_producers.rs"]
mod guest_producers;
#[path = "flight/history_policy.rs"]
mod history_policy;
#[path = "flight/instruction_scanner.rs"]
mod instruction_scanner;
#[path = "flight/lane_recovery.rs"]
mod lane_recovery;
#[path = "flight/prelaunch_recovery.rs"]
mod prelaunch_recovery;
#[path = "flight/process_custody.rs"]
mod process_custody;
#[path = "flight/recovery_policy.rs"]
mod recovery_policy;
#[path = "flight/snapshot_witness.rs"]
mod snapshot_witness;
#[path = "flight/source_context.rs"]
mod source_context;
#[path = "flight/storage_hook.rs"]
mod storage_hook;
#[path = "flight/unknown_records.rs"]
mod unknown_records;
#[path = "flight/vm_command.rs"]
mod vm_command;

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf()
}

fn git(root: &Path, args: &[&str]) {
    let status = fixture_repo::git_command(root, "flight", "flight@example.invalid")
        .args(args)
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

struct Checkout {
    _directory: Option<tempfile::TempDir>,
    root: PathBuf,
    scratch: PathBuf,
}

impl Drop for Checkout {
    fn drop(&mut self) {
        // Close every process this fixture started on every exit path; a
        // retained failed fixture keeps its files, never its processes.
        if let Some(base) = self.root.parent() {
            fixture_processes::close_fixture_processes(base);
        }
        if std::thread::panicking() {
            if let Some(directory) = self._directory.take() {
                eprintln!(
                    "retained failed flight fixture={}",
                    directory.keep().display()
                );
            }
        }
    }
}

fn home(root: &Path) -> PathBuf {
    root.parent().expect("checkout parent").join("home")
}

/// The harness environment (`base_environment`): PATH, a private HOME,
/// LC_ALL and the caller's TMPDIR.
/// In a test build (`test-plain-fsync`, from the dev-dependency) the fixture
/// broker and this test process sync with a plain `fsync`, not `F_FULLFSYNC`
/// (`fsio::SyncStrength`, #239): no test removes power, and the
/// host-serialized drive-cache flush made parallel cases wait on each other.
/// Durability tests that inject or count syncs are unaffected. A build that
/// cannot select it (a test build of the standard entry, `--features
/// standard-entry`) would refuse the request, so it is not made there.
fn base_environment(command: &mut Command, root: &Path) {
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home(root))
        .env("LC_ALL", "C");
    if kagiroi_broker::fsio::PLAIN_FSYNC_SELECTABLE {
        kagiroi_broker::fsio::select_plain_fsync_for_tests(true);
        command.env(
            kagiroi_broker::fsio::TEST_DURABILITY_ENV,
            kagiroi_broker::fsio::TEST_DURABILITY_PLAIN,
        );
    }
    if let Some(tmpdir) = std::env::var_os("TMPDIR") {
        command.env("TMPDIR", tmpdir);
    }
}

fn checkout() -> Checkout {
    checkout_with_helpers(&[])
}

// Install workload-specific helpers before the first commit. In particular,
// the storage hook compares its files with both the index and HEAD.
fn checkout_with_helpers(helpers: &[&str]) -> Checkout {
    let fixture = checkout_inputs(helpers);
    commit_inputs(&fixture.root, "flight fixture");
    fixture
}

// The capture cases start with a committed library, before any broker
// operation. Do not publish an intermediate revision with no Cargo inputs.
fn capture_checkout(package: &str, with_serde: bool, label: &str) -> Checkout {
    let fixture = checkout_inputs(&[]);
    let root = &fixture.root;
    fs::create_dir(root.join("src")).unwrap();
    let dependencies = if with_serde {
        "[dependencies]\nserde=\"1.0\"\n"
    } else {
        ""
    };
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname=\"{package}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n{dependencies}"
        ),
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    fs::write(
        root.join("Cargo.lock"),
        format!("version = 4\n\n[[package]]\nname = \"{package}\"\nversion = \"0.1.0\"\n"),
    )
    .unwrap();
    commit_inputs(root, label);
    fixture
}

fn commit_inputs(root: &Path, label: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", label]);
}

// Build each disposable repository once, with the exact files that its first
// broker invocation will see. History mutations made by a test stay separate.
fn checkout_inputs(helpers: &[&str]) -> Checkout {
    let directory = tempfile::Builder::new()
        .prefix("kagiroi-broker-flight.")
        .tempdir_in("/tmp")
        .expect("scratch directory");
    let base = fs::canonicalize(directory.path()).unwrap();
    let root = base.join("repo");
    let scratch = base.join("scratch");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&scratch).unwrap();
    let source = workspace();
    for relative in fixture_repo::INPUTS
        .into_iter()
        .chain(helpers.iter().copied())
    {
        let destination = root.join(relative);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::copy(source.join(relative), destination).unwrap();
    }
    fs::write(root.join(".gitignore"), "/out/\n").unwrap();
    fs::write(
        root.join("AGENTS.md"),
        "# Flight fixture\n\nRun each broker command alone.\n",
    )
    .unwrap();
    fs::write(root.join("seed.txt"), "seed\n").unwrap();
    fs::create_dir_all(base.join("home")).unwrap();
    git(&root, &["init", "-q"]);
    Checkout {
        _directory: Some(directory),
        root,
        scratch,
    }
}

/// A child script in the scratch directory.  The wrapped command runs it as
/// `/bin/sh <path>`: a `sh -c <payload>` argv is redacted by the secret
/// posture and therefore blocked on a native class, in bash as here.
fn script(fixture: &Checkout, name: &str, body: &str) -> String {
    let path = fixture.scratch.join(name);
    fs::write(&path, body).unwrap();
    path.to_str().unwrap().to_string()
}

/// A wrapped command that keeps its owner's lease until the test creates
/// `release`. Owner overlap is then a state the test establishes, not a
/// sleep that has to outlast broker start-up on a loaded host.
fn held_until(fixture: &Checkout, name: &str, release: &Path) -> String {
    script(fixture, name, &fixture_processes::held_loop(release))
}

// The full macOS libtest process launches many independent fixture brokers.
// Prevent just its inherited admission handoff from crossing exec. At dyld
// initialization it still denotes the original descriptor or is absent;
// later an unrelated test could already have allocated that number. Keeping
// the descriptor open lets its owner continue using it in this process.
#[cfg(target_os = "macos")]
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static FIXTURE_ADMISSION_AT_START: extern "C" fn() = {
    extern "C" fn mark_inherited_admission() {
        const FD: i32 = kagiroi_broker::supervise::ADMISSION_FD;
        // SAFETY: single-threaded image initialization, before libtest or
        // any Rust-owned descriptors. No allocation, logging or unwinding.
        unsafe {
            let flags = libc::fcntl(FD, libc::F_GETFD);
            if flags < 0 {
                if *libc::__error() != libc::EBADF {
                    libc::_exit(70);
                }
            } else if libc::fcntl(FD, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0 {
                libc::_exit(70);
            }
        }
    }
    mark_inherited_admission
};

// A pre_exec hook forces fork in the multithreaded test runner. On macOS
// libSystem can abort in its atfork handler before the hook even runs.
// Set up only this new process, then exec in place to preserve its PID,
// descriptors and exit status. Undo Python's own ignored signals first.
fn fixture_exec(executable: &str, setup: &'static str) -> Command {
    if setup.is_empty() {
        return Command::new(executable);
    }
    let mut command = Command::new("/usr/bin/python3");
    let script = format!(
        "import os, resource, signal, sys\n\
         signal.signal(signal.SIGPIPE, signal.SIG_DFL)\n\
         signal.signal(signal.SIGXFSZ, signal.SIG_DFL)\n\
         {setup}\n\
         os.execv(sys.argv[1], sys.argv[1:])"
    );
    command.args(["-I", "-S", "-c", &script, executable]);
    command
}

/// The broker that Cargo built for this test. A flight that reads its own
/// executable requires a file with one name, as the installed broker is.
fn broker_program() -> &'static str {
    static PROGRAM: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    PROGRAM.get_or_init(|| {
        let program = env!("CARGO_BIN_EXE_kagiroi-broker");
        kagiroi_broker::cargo_artifact::detach_from_build(Path::new(program)).unwrap();
        // Linux does not execute a file that is open for writing, and a child
        // that another test forked during the copy holds it until its exec.
        if cfg!(target_os = "linux") {
            std::thread::sleep(Duration::from_millis(100));
        }
        program
    })
}

fn binary(root: &Path, args: &[&str]) -> Command {
    binary_with_setup(root, args, "")
}

fn binary_with_setup(root: &Path, args: &[&str], setup: &'static str) -> Command {
    let mut command = fixture_exec(broker_program(), setup);
    command.args(args).current_dir(root);
    base_environment(&mut command, root);
    // A managed gate runs this suite with its host-admission descriptor
    // (FD 201) inherited by Cargo and the test process. The fixture broker
    // is an unmanaged checkout's broker: it must not start with another
    // flight's admission handoff, so only this child drops it (the test
    // process keeps its descriptors). On macOS the inherited descriptor was
    // marked at startup. An unconditional pre_exec here would force fork
    // into a multithreaded process for even ordinary fixture launches.
    // SAFETY: close(2) on one fixed descriptor is async-signal-safe; a
    // descriptor that is not open is not an error for this child.
    #[cfg(not(target_os = "macos"))]
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut command, || {
            libc::close(201);
            Ok(())
        });
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn flight_args<'a>(scope: &'a str, extra: &[&'a str], command: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["--scope", scope, "--execution-class", FREE];
    args.extend_from_slice(extra);
    args.push("--");
    args.extend_from_slice(command);
    args
}

fn runtime_unavailable(output: &Output) -> bool {
    String::from_utf8_lossy(&output.stdout).contains("os_owned_governance_runtime_unavailable")
}

fn evidence(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("evidence="))
        .map(str::to_string)
        .collect()
}

fn json_at(root: &Path, path: &str) -> Value {
    let path = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        root.join(path)
    };
    serde_json::from_slice(&fs::read(&path).unwrap_or_else(|error| panic!("{path:?}: {error}")))
        .unwrap()
}

fn wait_until(what: &str, deadline: Duration, condition: impl Fn() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn finish(child: Child) -> Output {
    child.wait_with_output().expect("child output")
}

fn active(root: &Path) -> PathBuf {
    root.join(".git/kagiroi/build-broker/active.json")
}

fn validated_active(
    root: &Path,
) -> (
    kagiroi_broker::scheduler::StateRoots,
    kagiroi_broker::scheduler::Active,
) {
    use kagiroi_broker::{
        gitio::Git,
        policy,
        scheduler::{ActiveContext, ActiveKind, ActiveRead, StateRoots, read_active},
    };
    let loaded = policy::load_from(root).unwrap();
    let git = Git::new(&loaded.policy, Path::new("/usr/bin/git"));
    let roots = StateRoots::discover(&git, root, &Vec::new()).unwrap();
    let raw: Value = serde_json::from_slice(&fs::read(&roots.active).unwrap()).unwrap();
    let platform = raw["native_execution_diagnostic"]["platform"]
        .as_str()
        .unwrap();
    let context = ActiveContext {
        roots: &roots,
        native_platform: platform,
        replacement_contract: loaded
            .policy
            .flight
            .native_replacement_contracts
            .get(platform)
            .unwrap(),
        class_ids: &loaded.policy.execution_classes.ids,
    };
    let selected = match read_active(&context, &roots.active, ActiveKind::Active) {
        ActiveRead::Valid(active) => *active,
        _ => panic!("actual native ActiveV2 failed validation"),
    };
    (roots, selected)
}

// A fixture may be stopped during a large copy. A successful signal does not
// confirm exit. Only retry while this Child is still ours and unreaped.
fn stop_fixture_owner(
    owner: &mut Child,
    mut kill: impl FnMut(&mut Child) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while owner.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "fixture owner did not exit after SIGKILL",
            ));
        }
        if let Err(error) = kill(owner) {
            if error.kind() != std::io::ErrorKind::Interrupted && owner.try_wait()?.is_none() {
                return Err(error);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn fixture_owner_cleanup_retries_until_the_child_is_reaped() {
    use std::os::unix::process::ExitStatusExt;

    let mut owner = Command::new("/bin/sleep").arg("10").spawn().unwrap();
    let mut attempts = 0;
    stop_fixture_owner(&mut owner, |child| {
        attempts += 1;
        match attempts {
            1 => Err(std::io::ErrorKind::Interrupted.into()),
            2 => Ok(()), // Signal accepted but exit has not happened.
            _ => child.kill(),
        }
    })
    .unwrap();
    assert!(attempts >= 3);
    assert_eq!(
        owner.try_wait().unwrap().unwrap().signal(),
        Some(libc::SIGKILL)
    );
}

struct ProcessCleanup {
    owner: Option<Child>,
    birth: Option<kagiroi_broker::hostproc::Observation>,
}
impl ProcessCleanup {
    fn stop_owner(&mut self) {
        if let Some(mut owner) = self.owner.take() {
            if let Err(error) = stop_fixture_owner(&mut owner, Child::kill) {
                if std::thread::panicking() {
                    eprintln!("fixture owner {} cleanup failed: {error}", owner.id());
                } else {
                    panic!("fixture owner {} cleanup failed: {error}", owner.id());
                }
            }
        }
    }
}
impl Drop for ProcessCleanup {
    fn drop(&mut self) {
        self.stop_owner();
        if let Some(birth) = &self.birth {
            let _ = kagiroi_broker::hostproc::signal_observed(birth, libc::SIGKILL);
        }
    }
}

/// `(case, same_action)`: whether the recovery request repeats the stale
/// owner's action.
const STALE_CAPTURE_BEFORE_PUBLICATION_CASES: &[(&str, bool)] = &[
    ("same", true),
    ("different", false),
    ("partial_output", true),
    ("foreign_capsule", true),
    ("foreign_stage", true),
    ("extra_link", true),
];

case_tests!(
    stale_capture_before_publication_preserves_output_and_closes_signed_resources,
    stale_capture_before_publication_case,
    [
        same,
        different,
        partial_output,
        foreign_capsule,
        foreign_stage,
        extra_link
    ]
);
#[test]
fn stale_capture_before_publication_case_tests_declare_every_case_once() {
    let table: Vec<&str> = STALE_CAPTURE_BEFORE_PUBLICATION_CASES
        .iter()
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(
        stale_capture_before_publication_preserves_output_and_closes_signed_resources::CASES,
        table
    );
}

fn stale_capture_before_publication_case(case: &str) {
    use kagiroi_broker::{hostproc, native_launch, native_recovery};
    use std::os::fd::AsRawFd;
    let same_action = STALE_CAPTURE_BEFORE_PUBLICATION_CASES
        .iter()
        .find(|(name, _)| *name == case)
        .unwrap_or_else(|| panic!("{case}: not a declared case"))
        .1;
    let fixture = capture_checkout("capture-recovery-fixture", true, "capture recovery inputs");
    let root = &fixture.root;
    // Cargo's package-cache lock is private to this fixture. Holding it
    // keeps the real metadata process alive without changing production
    // argv, adding broker hooks or touching the account's Cargo cache.
    let cargo_home = fixture.scratch.join("cargo-home");
    fs::create_dir(&cargo_home).unwrap();
    let cache_lock = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(cargo_home.join(".package-cache"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(cache_lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    let capture_path = "out/review/capture-recovery/metadata.json";
    let canonical = root.join(capture_path);
    fs::create_dir_all(canonical.parent().unwrap()).unwrap();
    fs::write(&canonical, b"original metadata bytes\n").unwrap();
    fs::set_permissions(&canonical, fs::Permissions::from_mode(0o640)).unwrap();
    let original = kagiroi_broker::cargo_tool::entry_identity(&canonical).unwrap();
    let args = flight_args(
        "capture-recovery-owner",
        &["--timeout-secs", "30", "--capture-stdout", capture_path],
        &[
            "cargo",
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
        ],
    );
    let configured = |arguments: &[&str]| {
        let mut command = binary(root, arguments);
        command
            .env("HOME", &account)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
            )
            .env("CARGO_HOME", &cargo_home);
        command
    };
    let owner_log = fixture.scratch.join("capture-owner.log");
    let owner = configured(&args)
        .stdout(fs::File::create(&owner_log).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut processes = ProcessCleanup {
        owner: Some(owner),
        birth: None,
    };
    let active_path = root.join(".git/kagiroi/build-broker/active.json");
    wait_until("signed capture launch", Duration::from_secs(20), || {
        let Ok(bytes) = fs::read(&active_path) else {
            return false;
        };
        let Ok(active) = serde_json::from_slice::<Value>(&bytes) else {
            return false;
        };
        let Some(owner) = active["owner_evidence_root"].as_str() else {
            return false;
        };
        let owner = Path::new(owner);
        let Ok(prebound) = native_launch::read_prebound(
            owner,
            active["action_id"].as_str().unwrap_or(""),
            active["lease_epoch"].as_u64().unwrap_or(0),
            active["owner_nonce"].as_str().unwrap_or(""),
        ) else {
            return false;
        };
        native_launch::read_launch(owner, &prebound).is_ok()
    });
    let (roots, selected) = validated_active(root);
    let prebound = native_launch::read_prebound(
        &selected.owner_evidence_root,
        &selected.action,
        selected.epoch,
        &selected.nonce,
    )
    .unwrap();
    let launch = native_launch::read_launch(&selected.owner_evidence_root, &prebound).unwrap();
    processes.birth = Some(launch.birth.clone());
    assert!(hostproc::observe(launch.birth.pid).is_some());
    launch.resources.validate_active(&selected).unwrap();
    let stage = root.join(selected.value["capture"]["stage_path"].as_str().unwrap());
    let stage_entry = kagiroi_broker::cargo_tool::entry_identity(&stage).unwrap();
    assert!(
        selected
            .owner_evidence_root
            .join("native-cargo-capsule/cargo")
            .is_file()
    );
    processes.stop_owner();
    let capsule = selected
        .owner_evidence_root
        .join("native-cargo-capsule/cargo");
    match case {
        "partial_output" => {
            // Explicit fixture bytes model an interrupted write. They
            // remain failed diagnostic output, never Cargo metadata.
            fs::write(&stage, b"incomplete fixture output\n").unwrap();
        }
        "foreign_capsule" => {
            let original = fixture.scratch.join("original-cargo");
            fs::rename(&capsule, &original).unwrap();
            fs::copy(&original, &capsule).unwrap();
            fs::set_permissions(&capsule, fs::Permissions::from_mode(0o500)).unwrap();
        }
        "foreign_stage" => {
            fs::rename(&stage, fixture.scratch.join("original-stage")).unwrap();
            fs::write(&stage, b"foreign output\n").unwrap();
            fs::set_permissions(&stage, fs::Permissions::from_mode(0o600)).unwrap();
        }
        "extra_link" => {
            fs::hard_link(&capsule, fixture.scratch.join("linked-cargo")).unwrap();
        }
        _ => {}
    }
    let active_before = fs::read(&roots.active).unwrap();
    let stage_before = fs::read(&stage).unwrap();
    let result = if same_action {
        configured(&args).output().unwrap()
    } else {
        configured(&flight_args(
            "capture-recovery-successor",
            &["--timeout-secs", "10"],
            &["/usr/bin/true"],
        ))
        .output()
        .unwrap()
    };
    let rejection = matches!(case, "foreign_capsule" | "foreign_stage" | "extra_link");
    assert_eq!(
        result.status.code(),
        Some(if rejection {
            73
        } else if same_action {
            78
        } else {
            0
        }),
        "{case}: {result:?}"
    );
    assert!(hostproc::observe(launch.birth.pid).is_none());
    assert_eq!(fs::read(&canonical).unwrap(), b"original metadata bytes\n");
    assert_eq!(
        kagiroi_broker::cargo_tool::entry_identity(&canonical).unwrap(),
        original
    );
    assert_eq!(fs::read(&stage).unwrap(), stage_before);
    if rejection {
        assert_eq!(fs::read(&roots.active).unwrap(), active_before);
        assert!(capsule.is_file());
        assert!(!selected.result_path.exists());
        assert!(
            !selected
                .owner_evidence_root
                .join("capture-resource-recovery-plan.json")
                .exists()
        );
        return;
    }
    assert!(!roots.active.exists());
    assert!(!capsule.parent().unwrap().exists());
    if case != "partial_output" {
        assert_eq!(
            kagiroi_broker::cargo_tool::entry_identity(&stage).unwrap(),
            stage_entry
        );
    }
    let chain = native_recovery::owner::validate(&selected, None).unwrap();
    assert!(chain.unchanged());
    let result: Value = serde_json::from_slice(&fs::read(&selected.result_path).unwrap()).unwrap();
    assert_eq!(result["execution"]["wrapper_exit_code"], Value::Null);
    assert_eq!(result["blocking_reason"], "stale_owner_process_exit");
    assert_eq!(result["captured_stdout_v1"]["complete"], false);
    assert_eq!(result["acceptance_eligible"], false);
    drop(cache_lock);
}

case_tests!(
    stale_capture_precommit_journals_restore_without_replaying_the_producer,
    verify_capture_journal_case,
    [
        preparing,
        initial_write,
        prepared,
        published,
        foreign_payload,
        foreign_canonical,
        foreign_context,
    ]
);

/// The deleted shell suite's durable-rolled-back frontier: a successor that
/// finds a durable `rolled_back` journal and no owner result, publication or
/// terminal materializes the rolled-back failure (journal before result
/// before terminal) without replaying cargo and keeps the quarantined bytes.
#[test]
fn stale_capture_durable_rolled_back_journal_precedes_the_result_terminal() {
    verify_capture_journal_case("rolled_back");
}

case_tests!(
    stale_capture_provisional_records_are_preserved_before_failed_rollback,
    verify_capture_journal_case,
    [
        provisional,
        provisional_result_write,
        provisional_result_write_linked,
        provisional_result_stage,
        provisional_result_stage_linked,
        provisional_both,
        provisional_result_reservation_partial,
        provisional_result_reservation_linked,
        provisional_publication_reservation_partial,
        provisional_publication_reservation_linked,
        provisional_control_reservation_partial,
        provisional_control_reservation_linked,
        provisional_control_stage,
        foreign_provisional_control,
        provisional_publication_write,
        provisional_publication_write_linked,
        provisional_publication_stage,
        provisional_publication_stage_linked,
        foreign_provisional_result,
        foreign_provisional_publication,
        decided,
    ]
);

fn verify_capture_journal_case(case: &str) {
    use kagiroi_broker::{fsio, native_recovery, protected_data as data};
    use std::os::unix::fs::MetadataExt;
    let fixture = capture_checkout("capture-journal-fixture", false, "capture journal inputs");
    let root = &fixture.root;
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    let cargo_home = fixture.scratch.join("private-cargo");
    fs::create_dir(&cargo_home).unwrap();
    let relative = "out/review/capture-journal/metadata.json";
    let args = flight_args(
        "capture-journal",
        &["--timeout-secs", "30", "--capture-stdout", relative],
        &[
            "cargo",
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
        ],
    );
    let configured = || {
        let mut c = binary(root, &args);
        c.env("HOME", &account)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
            )
            .env("CARGO_HOME", &cargo_home);
        c
    };
    let output = configured().output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{case}: original {output:?}");
    let owner = owner_dirs(root).pop().unwrap();
    let terminal = json_at(root, owner.join("terminal.json").to_str().unwrap());
    let anchors = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(terminal["action_id"].as_str().unwrap());
    let anchor = fs::read_dir(&anchors)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let active_bytes = fs::read(&anchor).unwrap();
    let restore_active = || {
        assert_eq!(fs::read(&anchor).unwrap(), active_bytes);
        fs::remove_file(&anchor).unwrap();
        fsio::atomic_write(&active(root), &active_bytes, ".fixture-active-").unwrap();
    };
    let raw: Value = data::unique_json(&active_bytes).unwrap();
    let canonical = root.join(relative);
    let stage = root.join(raw["capture"]["stage_path"].as_str().unwrap());
    let quarantine = root.join(raw["capture"]["quarantine_path"].as_str().unwrap());
    let payload = owner.join("captured-stdout.bin");
    let journal = PathBuf::from(raw["capture"]["journal_path"].as_str().unwrap());
    let control = PathBuf::from(raw["capture"]["terminal_commit_path"].as_str().unwrap());
    let captured = fs::read(&canonical).unwrap();
    let captured_inode = fsio::device_inode(&canonical).unwrap();
    let launch_path = kagiroi_broker::native_launch::path(&owner);
    let launch_bytes = fs::read(&launch_path).unwrap();
    let mut original_result = fs::read(owner.join("result.json")).unwrap();
    let mut original_publication = fs::read(owner.join("publication.json")).unwrap();
    let original_control = fs::read(&control).unwrap();
    let original_control_inode = fsio::device_inode(&control).unwrap();
    let mut retained_control = Vec::new();
    let provisional = case.starts_with("provisional") || case.starts_with("foreign_provisional");
    let both =
        case == "provisional_both" || case.contains("publication") || case.contains("control");
    let original_result_inode = fsio::device_inode(&owner.join("result.json")).unwrap();
    let original_publication_inode = fsio::device_inode(&owner.join("publication.json")).unwrap();
    // This fixture restores legal crash prefixes from a real completed
    // capture. The original signed launch and supervision remain intact;
    // no fabricated successful workload or production mutation hook is used.
    let mut j = json_at(root, journal.to_str().unwrap());
    if case != "decided" {
        for key in [
            "transaction_digest",
            "result_digest",
            "publication_digest",
            "terminal_commit_file",
        ] {
            j.as_object_mut().unwrap().remove(key);
        }
        j["state"] = json!(if case == "preparing" || case == "initial_write" {
            "preparing"
        } else if case == "prepared" {
            "prepared"
        } else {
            "published"
        });
        j["complete"] = json!(false);
        j["terminal_commit_digest"] = json!("");
    }
    if case == "foreign_context" {
        j["owner_pid"] = json!(raw["pid"].as_i64().unwrap() + 1);
        let mut core = j.clone();
        for key in [
            "schema",
            "contract",
            "state",
            "transaction_identity",
            "terminal_commit_digest",
            "rollback_complete",
            "rollback_owner_evidence",
            "complete",
            "acceptance_eligible",
            "release_proof",
        ] {
            core.as_object_mut().unwrap().remove(key);
        }
        j["transaction_identity"] =
            json!(fsio::sha256_label(fsio::canonical_json(&core).as_bytes()));
    }
    if case == "rolled_back" {
        // The owner died after its rollback was durable (journal
        // `rolled_back`, canonical restored to its absent preimage, the
        // captured inode quarantined) and before any result,
        // publication or terminal existed.
        let custody = fsio::sha256_label(
            &fs::read(owner.join("native-process-supervision-v1/supervision-terminal.json"))
                .unwrap(),
        );
        let identity = j["rollback_owner_evidence_identity"].clone();
        j["state"] = json!("rolled_back");
        j["complete"] = json!(true);
        j["rollback_complete"] = json!(true);
        j["rollback_owner_evidence"] = json!({"contract":"BuildFlightBrokerV1.RollbackOwnerEvidenceV1",
            "state":"complete","process_custody_root":identity["process_custody_root"],
            "terminal_path":identity["terminal_path"],"terminal_digest":custody,
            "non_custody_cleanup_complete":true,"complete":true,
            "acceptance_eligible":false,"release_proof":false});
    }
    fs::write(&journal, data::encode(&j)).unwrap();
    let control_reservation = owner.join("native-publication-reservations/capture-control.bin");
    fs::rename(&control, &control_reservation).unwrap();
    fs::write(&control_reservation, b"").unwrap();
    for stem in [
        "result",
        "publication",
        "terminal",
        "native-same-posix-session-diagnostic",
    ] {
        if !(provisional && (stem == "result" || (both && stem == "publication"))) {
            let reservation = owner
                .join("native-publication-reservations")
                .join(format!("{stem}.bin"));
            fs::rename(owner.join(format!("{stem}.json")), &reservation).unwrap();
            fs::write(&reservation, b"").unwrap();
        }
    }
    if matches!(case, "preparing" | "initial_write" | "prepared") {
        fs::rename(&canonical, &stage).unwrap();
    }
    if case == "rolled_back" {
        fs::rename(&canonical, &quarantine).unwrap();
    }
    if case == "preparing" || case == "initial_write" {
        fs::write(&payload, &captured[..captured.len() / 2]).unwrap();
    }
    if case == "initial_write" {
        fs::rename(
            &journal,
            journal.with_file_name(format!(
                ".{}.write",
                journal.file_name().unwrap().to_str().unwrap()
            )),
        )
        .unwrap();
    }
    if case == "foreign_payload" {
        fs::rename(&payload, fixture.scratch.join("original-payload")).unwrap();
        fs::write(&payload, &captured).unwrap();
        fs::set_permissions(&payload, fs::Permissions::from_mode(0o600)).unwrap();
    }
    if case == "foreign_canonical" {
        fs::rename(&canonical, fixture.scratch.join("original-captured")).unwrap();
        fs::write(&canonical, &captured).unwrap();
        fs::set_permissions(&canonical, fs::Permissions::from_mode(0o600)).unwrap();
    }
    if provisional {
        let stem = if both { "publication" } else { "result" };
        let path = owner.join(format!("{stem}.json"));
        let write = owner.join(format!(".{stem}.write.json"));
        let staged = owner.join(format!(".{stem}.stage.json"));
        if case.contains("control") {
            let stage = PathBuf::from(j["terminal_stage_path"].as_str().unwrap());
            retained_control = original_control.clone();
            if case.ends_with("partial") {
                retained_control.truncate(retained_control.len() / 2);
            }
            if case == "foreign_provisional_control" {
                let mut value = data::unique_json(&original_control).unwrap();
                value["transaction_identity"] = json!("foreign");
                retained_control = data::encode(&value);
            }
            fs::write(&control_reservation, &retained_control).unwrap();
            if case.ends_with("linked") {
                fs::hard_link(&control_reservation, &stage).unwrap();
            } else if !case.ends_with("partial") {
                fs::rename(&control_reservation, &stage).unwrap();
            }
        } else if case.contains("reservation") {
            let reservation = owner
                .join("native-publication-reservations")
                .join(format!("{stem}.bin"));
            fs::rename(&path, &reservation).unwrap();
            if case.ends_with("partial") {
                let expected = if both {
                    &mut original_publication
                } else {
                    &mut original_result
                };
                expected.truncate(expected.len() / 2);
                fs::write(&reservation, expected).unwrap();
            } else {
                fs::hard_link(&reservation, &write).unwrap();
            }
        } else if case.ends_with("write_linked") {
            fs::rename(&path, &write).unwrap();
            fs::hard_link(&write, &staged).unwrap();
        } else if case.ends_with("write") {
            fs::rename(&path, &write).unwrap();
        } else if case.ends_with("stage_linked") {
            fs::hard_link(&path, &staged).unwrap();
        } else if case.ends_with("stage") {
            fs::rename(&path, &staged).unwrap();
        } else if case == "foreign_provisional_result" {
            let mut value = data::unique_json(&original_result).unwrap();
            value["lease"]["owner_nonce"] = json!("foreign");
            fs::write(&path, data::encode(&value)).unwrap();
        } else if case == "foreign_provisional_publication" {
            let mut value = data::unique_json(&original_publication).unwrap();
            value["result_digest"] = json!("sha256:foreign");
            fs::write(&path, data::encode(&value)).unwrap();
        }
    }
    restore_active();
    let (roots, selected) = validated_active(root);
    let payload_before = fs::read(&payload).unwrap();
    let output = configured().output().unwrap();
    let rejected = case.starts_with("foreign_") || case == "decided";
    assert_eq!(
        output.status.code(),
        Some(if rejected { 73 } else { 78 }),
        "{case}: {output:?}"
    );
    assert_eq!(fs::read(&payload).unwrap(), payload_before);
    assert_eq!(fs::read(&launch_path).unwrap(), launch_bytes);
    assert_eq!(
        owner_dirs(root).len(),
        1,
        "{case}: must not launch another producer"
    );
    if rejected {
        let request_terminal = json_at(root, evidence(&output).last().unwrap());
        assert_eq!(
            request_terminal["verdict"]["blocking_reason"],
            "owner_terminal_forward_recovery_failed"
        );
        assert_eq!(fs::read(&roots.active).unwrap(), active_bytes);
        assert_eq!(fs::read(&journal).unwrap(), data::encode(&j));
        assert!(!owner.join("capture-journal-recovery-plan.json").exists());
        assert!(!owner.join("terminal.json").exists());
        assert_eq!(fs::read(&canonical).unwrap(), captured);
        return;
    }
    if provisional {
        let retained_result = owner.join("native-original-result.bin");
        let observed = native_recovery::owner::validate(&selected, None).unwrap();
        fs::write(&retained_result, b"{\"foreign\":true}\n").unwrap();
        assert!(
            !observed.unchanged(),
            "a validated failure must notice later changes to its retained original"
        );
        fs::write(&retained_result, &original_result).unwrap();
        assert_eq!(fs::read(&retained_result).unwrap(), original_result);
        assert_eq!(
            fsio::device_inode(&retained_result).unwrap(),
            original_result_inode
        );
        if both {
            let retained_publication = owner.join("native-original-publication.bin");
            assert_eq!(
                fs::read(&retained_publication).unwrap(),
                original_publication
            );
            assert_eq!(
                fsio::device_inode(&retained_publication).unwrap(),
                original_publication_inode
            );
        }
    }
    let archived_control = owner.join("native-original-capture-control.bin");
    assert_eq!(fs::read(&archived_control).unwrap(), retained_control);
    assert_eq!(
        fsio::device_inode(&archived_control).unwrap(),
        original_control_inode
    );
    for stem in ["terminal", "native-same-posix-session-diagnostic"] {
        assert!(
            fs::read(owner.join(format!("native-original-{stem}.bin")))
                .unwrap()
                .is_empty()
        );
    }
    assert!(!roots.active.exists());
    assert!(!canonical.exists(), "original absence restored");
    let retained = if stage.exists() { &stage } else { &quarantine };
    assert_eq!(fs::read(retained).unwrap(), captured);
    assert_eq!(fsio::device_inode(retained).unwrap(), captured_inode);
    assert_eq!(fs::metadata(retained).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(
        json_at(root, journal.to_str().unwrap())["state"],
        "rolled_back"
    );
    assert!(
        native_recovery::owner::validate(&selected, None)
            .unwrap()
            .unchanged()
    );
    let result = json_at(root, owner.join("result.json").to_str().unwrap());
    assert!(result["execution"]["wrapper_exit_code"].is_null());
    assert_eq!(
        result["captured_stdout_transaction_v2"]["state"],
        "rolled_back"
    );
    assert_eq!(result["captured_stdout_v1"]["complete"], false);
    if case == "published" || case == "provisional_both" {
        let plan = owner.join("capture-journal-recovery-plan.json");
        let pbytes = fs::read(&plan).unwrap();
        let recovered = owner.join("capture-journal-recovery-terminal.json");
        let terminal_bytes = fs::read(&recovered).unwrap();
        // Re-enter both immutable plan publication and restored-file
        // frontiers. Every attempt retains the same failure and payload.
        for (path, mask) in [(&plan, 1), (&plan, 3), (&recovered, 2), (&recovered, 6)] {
            restore_active();
            for stem in ["result", "publication", "terminal"] {
                fs::remove_file(owner.join(format!("{stem}.json"))).unwrap();
            }
            let name = path.file_name().unwrap().to_str().unwrap();
            let write = path.with_file_name(format!(".{name}.write"));
            let stage = path.with_file_name(format!(".{name}.stage"));
            match mask {
                1 | 3 => {
                    fs::rename(path, &write).unwrap();
                    if mask == 3 {
                        fs::hard_link(&write, &stage).unwrap();
                    }
                }
                2 => fs::rename(path, &stage).unwrap(),
                6 => fs::hard_link(path, &stage).unwrap(),
                _ => unreachable!(),
            }
            let output = configured().output().unwrap();
            assert_eq!(
                output.status.code(),
                Some(78),
                "reentry {name}/{mask}: {output:?}"
            );
            assert!(!roots.active.exists());
            assert_eq!(fs::read(&plan).unwrap(), pbytes);
            assert_eq!(fs::read(&recovered).unwrap(), terminal_bytes);
            assert!(!write.exists() && !stage.exists());
            assert_eq!(fsio::device_inode(&quarantine).unwrap(), captured_inode);
            if provisional {
                assert_eq!(
                    fs::read(owner.join("native-original-result.bin")).unwrap(),
                    original_result
                );
                assert_eq!(
                    fs::read(owner.join("native-original-publication.bin")).unwrap(),
                    original_publication
                );
                assert_eq!(
                    fsio::device_inode(&owner.join("native-original-result.bin")).unwrap(),
                    original_result_inode
                );
            }
        }
    }
}

#[test]
fn native_recovery_uses_the_frozen_signed_birth_and_never_invents_exit_status() {
    use kagiroi_broker::{
        hostproc, native_launch, native_recovery,
        scheduler::{self, LockOutcome},
    };
    use std::sync::atomic::AtomicI32;
    let fixture = checkout();
    let root = &fixture.root;
    let pidfile = fixture.scratch.join("recovery-child.pid");
    let child_script = script(
        &fixture,
        "recovery-hold.sh",
        &format!("echo $$ > {}\nexec sleep 30\n", pidfile.display()),
    );
    let owner = binary(
        root,
        &flight_args(
            "recovery-owner",
            &["--timeout-secs", "60"],
            &["/bin/sh", &child_script],
        ),
    )
    .spawn()
    .unwrap();
    let mut cleanup = ProcessCleanup {
        owner: Some(owner),
        birth: None,
    };
    wait_until("recovery child", Duration::from_secs(20), || {
        fs::read_to_string(&pidfile).is_ok_and(|s| s.ends_with('\n'))
    });
    let pid: i32 = fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    cleanup.birth = Some(hostproc::observe(pid).unwrap());
    let (roots, selected) = validated_active(root);
    let LockOutcome::Acquired(_lock) =
        scheduler::acquire_scheduler_interruptibly(&roots, hostproc::monotonic_ms() + 5000)
    else {
        panic!("scheduler lock");
    };
    let none = AtomicI32::new(0);
    assert!(
        native_recovery::recover(&roots.active, &selected, &none).is_err(),
        "a live owner cannot be recovered"
    );
    cleanup.stop_owner();
    let original_active = fs::read(&roots.active).unwrap();
    let launch_path = native_launch::path(&selected.owner_evidence_root);
    let original_launch = fs::read(&launch_path).unwrap();
    let prebound_path = launch_path
        .parent()
        .unwrap()
        .join("supervision-prebound.json");
    let original_prebound = fs::read(&prebound_path).unwrap();

    // A foreign process has a real birth token and its own session. Rebinding
    // every launch PID/group/session field still cannot forge the owner's seal.
    let foreign = fixture_exec("/bin/sleep", "os.setsid()")
        .arg("30")
        .spawn()
        .unwrap();
    let foreign_pid = foreign.id() as i32;
    let _foreign_cleanup = ProcessCleanup {
        owner: Some(foreign),
        birth: None,
    };
    wait_until("foreign session leader", Duration::from_secs(10), || {
        hostproc::observe(foreign_pid)
            .is_some_and(|p| !p.terminal_state && p.session_id == foreign_pid)
    });
    let foreign_birth = hostproc::observe(foreign_pid).unwrap();
    let mut forged: Value = serde_json::from_slice(&original_launch).unwrap();
    forged["pid"] = json!(foreign_pid);
    forged["session_id"] = json!(foreign_pid);
    forged["process_group_id"] = json!(foreign_pid);
    forged["start_token"] = json!(foreign_birth.start_token);
    let forged_bytes = kagiroi_broker::protected_data::encode(&forged);
    fs::write(&launch_path, &forged_bytes).unwrap();
    assert!(native_recovery::recover(&roots.active, &selected, &none).is_err());
    assert_eq!(fs::read(&launch_path).unwrap(), forged_bytes);
    assert_eq!(fs::read(&roots.active).unwrap(), original_active);
    assert!(hostproc::observe(foreign_pid).is_some_and(|p| !p.terminal_state));
    assert!(hostproc::observe(pid).is_some_and(|p| !p.terminal_state));
    assert!(
        !launch_path
            .parent()
            .unwrap()
            .join("recovery-intent.json")
            .exists()
    );
    fs::write(&launch_path, &original_launch).unwrap();

    let mut forged: Value = serde_json::from_slice(&original_prebound).unwrap();
    forged["policy_sha256"] = json!(format!("sha256:{}", "0".repeat(64)));
    let forged_bytes = kagiroi_broker::protected_data::encode(&forged);
    fs::write(&prebound_path, &forged_bytes).unwrap();
    assert!(native_recovery::recover(&roots.active, &selected, &none).is_err());
    assert_eq!(fs::read(&prebound_path).unwrap(), forged_bytes);
    assert!(hostproc::observe(pid).is_some_and(|p| !p.terminal_state));
    fs::write(&prebound_path, &original_prebound).unwrap();

    // A structurally valid saved cleanup record is still not permission to
    // retire a currently live session. Construct that replay attack explicitly.
    let recovery_root = launch_path.parent().unwrap();
    let intent_path = recovery_root.join("recovery-intent.json");
    let forged_terminal_path = native_recovery::terminal_path(&selected.owner_evidence_root);
    let reference = |path: &Path, bytes: &[u8]| json!({"path":path,"digest":kagiroi_broker::fsio::sha256_label(bytes)});
    // A journal of the retired v1 contract is not resumed or reinterpreted:
    // the binary has no v1 reader, so re-entry fails closed and keeps it.
    let legacy = json!({"schema":"kagiroi.build_broker.native_recovery_intent.v1","contract":"NativeRecoveryV1",
        "role":"diagnostic_fallback","execution_class":"authority-free-local-diagnostic",
        "active_record":selected.value,"active_digest":selected.digest,
        "prebound":reference(&prebound_path,&original_prebound),"launch":reference(&launch_path,&original_launch),
        "signal":"SIGKILL","signal_reentry":"same_birth_termination_only","deadline_ms":10000,"max_signal_intents":1024,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    let legacy_bytes = kagiroi_broker::protected_data::encode(&legacy);
    kagiroi_broker::fsio::atomic_write(&intent_path, &legacy_bytes, ".fixture-").unwrap();
    let legacy_reentry = native_recovery::recover(&roots.active, &selected, &none);
    assert_eq!(
        legacy_reentry.err().map(|e| e.to_string()).as_deref(),
        Some("native_recovery_foreign_publication")
    );
    assert_eq!(fs::read(&intent_path).unwrap(), legacy_bytes);
    assert!(hostproc::observe(pid).is_some_and(|p| !p.terminal_state));
    assert!(
        native_recovery::validate(&selected, None).is_err(),
        "a v1 intent never validates"
    );
    fs::remove_file(&intent_path).unwrap();

    let intent = json!({"schema":"kagiroi.build_broker.native_recovery_intent.v2","contract":"NativeRecoveryV1",
        "role":"diagnostic_fallback","execution_class":"authority-free-local-diagnostic",
        "active_record":selected.value,"active_digest":selected.digest,
        "prebound":reference(&prebound_path,&original_prebound),"launch":reference(&launch_path,&original_launch),
        "signals":[{"signal":"SIGSTOP","effect_class":"exact_birth_process_suspension","target":"live_session_anchor"},
            {"signal":"SIGKILL","effect_class":"exact_birth_process_termination","target":"recorded_session_member"}],
        "signal_reentry":"same_birth_recorded_signals_only","suspension_release":"sigkill_after_anchor_only_closure",
        "deadline_ms":10000,"max_signal_intents":1024,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    let intent_bytes = kagiroi_broker::protected_data::encode(&intent);
    kagiroi_broker::fsio::atomic_write(&intent_path, &intent_bytes, ".fixture-").unwrap();
    let observer = hostproc::observe(std::process::id() as i32).unwrap();
    let fabricated = json!({"schema":"kagiroi.build_broker.native_recovery_terminal.v1","contract":"NativeRecoveryV1",
        "role":"diagnostic_fallback","execution_class":"authority-free-local-diagnostic","containment_scope":"same_posix_session",
        "intent":reference(&intent_path,&intent_bytes),"active_digest":selected.digest,"action_id":selected.action,
        "lease_epoch":selected.epoch,"owner_nonce":selected.nonce,"cleanup_complete":true,"observed_members_after":[],
        "exit_status_observed":false,"exit_code":null,"signal_intents":[],"observer":{"pid":observer.pid,"start_token":observer.start_token},
        "observed_at":hostproc::now_utc(),"acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    let fabricated_bytes = kagiroi_broker::protected_data::encode(&fabricated);
    kagiroi_broker::fsio::atomic_write(&forged_terminal_path, &fabricated_bytes, ".fixture-")
        .unwrap();
    assert!(
        native_recovery::validate(&selected, None).is_ok(),
        "attack fixture must reach the live-state decision"
    );
    let replay = native_recovery::recover(&roots.active, &selected, &none);
    let live = hostproc::observe(pid).is_some_and(|p| !p.terminal_state);
    fs::write(fixture.scratch.join("false-cleanup-replay.json"),kagiroi_broker::protected_data::encode(&json!({
        "schema":"kagiroi.test.native_recovery_live_replay.v1","recovery_returned_success":replay.is_ok(),"child_pid":pid,
        "child_observed_live_after_replay":live,"active_digest":selected.digest,"role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false
    }))).unwrap();
    assert!(
        replay.is_err(),
        "a saved empty-session claim bypassed the current live child"
    );
    assert!(live);
    assert_eq!(fs::read(&forged_terminal_path).unwrap(), fabricated_bytes);
    fs::remove_file(&forged_terminal_path).unwrap();
    fs::remove_file(&intent_path).unwrap();

    let closed = native_recovery::recover(&roots.active, &selected, &none).unwrap();
    let terminal = closed.terminal.json().unwrap();
    assert_eq!(terminal["cleanup_complete"], true);
    assert_eq!(terminal["exit_status_observed"], false);
    assert!(terminal["exit_code"].is_null());
    assert_eq!(terminal["acceptance_eligible"], false);
    assert_eq!(terminal["release_proof"], false);
    // The anchor is suspended and then terminated: one record per signal.
    let records = terminal["signal_intents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| json_at(root, r["path"].as_str().unwrap()))
        .collect::<Vec<_>>();
    let mut signals = records
        .iter()
        .map(|r| {
            assert_eq!(
                r["schema"],
                "kagiroi.build_broker.native_recovery_signal.v2"
            );
            assert_eq!(r["target"]["pid"], pid);
            assert_eq!(r["anchor"]["pid"], pid);
            (
                r["signal"].as_str().unwrap().to_string(),
                r["effect_class"].as_str().unwrap().to_string(),
            )
        })
        .collect::<Vec<_>>();
    signals.sort();
    assert_eq!(
        signals,
        [
            ("SIGKILL".into(), "exact_birth_process_termination".into()),
            ("SIGSTOP".into(), "exact_birth_process_suspension".into())
        ]
    );
    assert!(hostproc::observe(pid).is_none_or(|p| p.terminal_state));
    assert!(hostproc::observe(foreign_pid).is_some_and(|p| !p.terminal_state));
    assert_eq!(fs::read(&roots.active).unwrap(), original_active);
    assert_eq!(fs::read(&launch_path).unwrap(), original_launch);
    let again = native_recovery::recover(&roots.active, &selected, &none).unwrap();
    assert_eq!(again.terminal.bytes, closed.terminal.bytes);
    let mut overclaim = terminal.clone();
    overclaim["exit_status_observed"] = json!(true);
    overclaim["exit_code"] = json!(0);
    fs::write(
        &closed.terminal.path,
        kagiroi_broker::protected_data::encode(&overclaim),
    )
    .unwrap();
    assert!(
        native_recovery::validate(&selected, None).is_err(),
        "cleanup cannot fabricate command success"
    );
    fs::write(&closed.terminal.path, &closed.terminal.bytes).unwrap();
    assert!(native_recovery::validate(&selected, Some(&closed.terminal.digest)).is_ok());

    let closed = native_recovery::validate(&selected, None).unwrap();
    let published = native_recovery::owner::materialize_failure(
        &roots.active,
        &selected,
        &closed,
        &selected.generation,
        &none,
    )
    .unwrap();
    let owner_terminal = published.terminal.bytes.clone();
    let result = json_at(root, selected.result_path.to_str().unwrap());
    assert_eq!(result["blocking_reason"], "stale_owner_process_exit");
    assert_eq!(result["execution"]["exit_code"], 78);
    assert!(result["execution"]["wrapper_exit_code"].is_null());
    assert_eq!(result["child_receipt"]["verified"], false);
    assert_eq!(result["stale_owner_recovered"], true);
    assert_eq!(result["source_generation"]["after"], selected.generation);
    assert_eq!(fs::read(&roots.active).unwrap(), original_active);
    assert!(native_recovery::recheck_current(&roots.active, &selected, &closed, &none).is_ok());

    // Every original owner slot can be interrupted at each link frontier.
    // Recovery keeps the already frozen source and timestamp, never redraws it.
    for stem in ["result", "publication", "terminal"] {
        let destination = selected.owner_evidence_root.join(format!("{stem}.json"));
        let stage = selected
            .owner_evidence_root
            .join(format!(".{stem}.stage.json"));
        let write = selected
            .owner_evidence_root
            .join(format!(".{stem}.write.json"));
        let expected = fs::read(&destination).unwrap();
        for mask in [1, 3, 2, 6] {
            if mask == 1 || mask == 3 {
                fs::rename(&destination, &write).unwrap();
                if mask == 3 {
                    fs::hard_link(&write, &stage).unwrap();
                }
            } else if mask == 2 {
                fs::rename(&destination, &stage).unwrap();
            } else {
                fs::hard_link(&destination, &stage).unwrap();
            }
            let resumed = native_recovery::owner::materialize_failure(
                &roots.active,
                &selected,
                &closed,
                &"0".repeat(64),
                &none,
            )
            .unwrap();
            assert_eq!(resumed.terminal.bytes, owner_terminal);
            assert_eq!(fs::read(&destination).unwrap(), expected);
            assert!(!stage.exists() && !write.exists());
        }
    }
    let result_bytes = fs::read(&selected.result_path).unwrap();
    fs::write(&selected.result_path, b"{\"partial\":").unwrap();
    let failure = native_recovery::owner::materialize_failure(
        &roots.active,
        &selected,
        &closed,
        &selected.generation,
        &none,
    );
    assert!(failure.is_err());
    assert_eq!(fs::read(&selected.result_path).unwrap(), b"{\"partial\":");
    assert_eq!(fs::read(&selected.terminal_path).unwrap(), owner_terminal);
    assert_eq!(fs::read(&roots.active).unwrap(), original_active);
    fs::write(&selected.result_path, result_bytes).unwrap();
    assert!(native_recovery::owner::validate(&selected, Some(&published.terminal.digest)).is_ok());
}

fn owner_dirs(root: &Path) -> Vec<PathBuf> {
    let base = root.join("out/run/build-broker/owner-artifacts-v2");
    let mut found = Vec::new();
    if let Ok(actions) = fs::read_dir(base) {
        for action in actions.flatten() {
            for owner in fs::read_dir(action.path()).unwrap().flatten() {
                found.push(owner.path());
            }
        }
    }
    found.sort();
    found
}

/// Every entry the entry test starts: (target kind, target name, arguments,
/// whether its answer is a fixed record). The set of (kind, name) must be
/// exactly the `bin` and `example` targets Cargo builds for this package
/// (`the_entry_table_names_every_bin_and_example_target`), and every row is
/// started; a new binary target needs a row here before this suite passes.
/// The broker checks the instructions, and `issue195_broker_entry`
/// without arguments reads the account's home directory (getpwuid_r) and
/// exits 64 with its usage.
const ENTRY_TABLE: [(&str, &str, &[&str], bool); 2] = [
    ("bin", "kagiroi-broker", &["--check-instructions"], false),
    ("example", "issue195_broker_entry", &[], true),
];

/// The `bin` and `example` targets of this package as Cargo itself
/// recognizes them (`cargo metadata --offline --no-deps`, run by the cargo
/// that runs this test), with their source paths.
fn binary_targets() -> std::collections::BTreeMap<(String, String), PathBuf> {
    let manifest =
        fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    let cargo = std::env::var_os("CARGO").expect("CARGO: run under cargo test");
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--offline",
            "--no-deps",
            "--format-version",
            "1",
        ])
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let package = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["manifest_path"].as_str() == manifest.to_str())
        .expect("this package in the metadata");
    let mut targets = std::collections::BTreeMap::new();
    for target in package["targets"].as_array().unwrap() {
        for kind in target["kind"].as_array().unwrap() {
            let kind = kind.as_str().unwrap();
            if kind == "bin" || kind == "example" {
                targets.insert(
                    (
                        kind.to_string(),
                        target["name"].as_str().unwrap().to_string(),
                    ),
                    PathBuf::from(target["src_path"].as_str().unwrap()),
                );
            }
        }
    }
    targets
}

/// Whether `table` names exactly the `bin` and `example` targets of this
/// package (no missing target, no extra row).
fn table_names_every_binary_target(table: &[(&str, &str, &[&str], bool)]) -> Result<(), String> {
    let targets: std::collections::BTreeSet<(String, String)> =
        binary_targets().into_keys().collect();
    let named: std::collections::BTreeSet<(String, String)> = table
        .iter()
        .map(|(kind, name, _, _)| (kind.to_string(), name.to_string()))
        .collect();
    if targets == named {
        Ok(())
    } else {
        Err(format!(
            "Cargo's bin/example targets {targets:?} are not the entry table's {named:?}"
        ))
    }
}

/// The entry table is the set of binaries Cargo builds for this package;
/// leaving any one of them out of the table fails.
#[test]
fn the_entry_table_names_every_bin_and_example_target() {
    table_names_every_binary_target(&ENTRY_TABLE).unwrap();
    let named: std::collections::BTreeSet<_> =
        ENTRY_TABLE.iter().map(|row| (row.0, row.1)).collect();
    assert_eq!(
        named,
        std::collections::BTreeSet::from([
            ("bin", "kagiroi-broker"),
            ("example", "issue195_broker_entry"),
        ])
    );
    for left_out in named {
        let reduced: Vec<_> = ENTRY_TABLE
            .iter()
            .filter(|row| (row.0, row.1) != left_out)
            .cloned()
            .collect();
        let error = table_names_every_binary_target(&reduced).unwrap_err();
        assert!(
            error.contains("are not the entry table's"),
            "{left_out:?}: {error}"
        );
    }
}

/// The executable of one table row. A `bin` is Cargo's `CARGO_BIN_EXE_*`;
/// an `example` has no such variable, so it is found where Cargo puts the
/// examples it builds for `cargo test --package kagiroi_broker` (the
/// `examples` directory next to this test's `deps` directory). A missing
/// example fails (it is not skipped), and so does one older than any input
/// Cargo recorded for it (`<name>.d`, which must list its own source and
/// this package's library): Cargo relinks a binary whose inputs changed, so
/// an older file was not rebuilt for this tree.
fn entry_program(kind: &str, name: &str, source: &Path) -> PathBuf {
    match (kind, name) {
        ("bin", "kagiroi-broker") => PathBuf::from(env!("CARGO_BIN_EXE_kagiroi-broker")),
        ("example", _) => {
            let test = std::env::current_exe().unwrap();
            let profile = test
                .parent()
                .and_then(Path::parent)
                .expect("this test runs from <profile>/deps");
            let program = profile.join("examples").join(name);
            let built = fs::metadata(&program)
                .unwrap_or_else(|error| {
                    panic!(
                        "{program:?}: {error}; the example is built by the canonical gate \
                         `cargo test --package kagiroi_broker`"
                    )
                })
                .modified()
                .unwrap();
            // Cargo's own record of the inputs this example was built from
            // (`<name>.d` next to it): every one of them must be at least as
            // old as the binary, and they must include its own source and
            // this package's library (`src/lib.rs`, `src/fsio.rs`).
            let record = program.with_extension("d");
            let text =
                fs::read_to_string(&record).unwrap_or_else(|error| panic!("{record:?}: {error}"));
            let first = text.lines().next().unwrap_or_default();
            let (target, inputs) = first
                .split_once(": ")
                .unwrap_or_else(|| panic!("{record:?}: no rule"));
            assert_eq!(Path::new(target), program, "{record:?}");
            let inputs: Vec<&Path> = inputs.split_whitespace().map(Path::new).collect();
            let package = fs::canonicalize(env!("CARGO_MANIFEST_DIR")).unwrap();
            for required in [
                source.to_path_buf(),
                package.join("src/lib.rs"),
                package.join("src/fsio.rs"),
            ] {
                assert!(
                    inputs.iter().any(|input| *input == required),
                    "{record:?} does not list {required:?}"
                );
            }
            for input in inputs {
                let changed = fs::metadata(input)
                    .unwrap_or_else(|error| panic!("{input:?}: {error}"))
                    .modified()
                    .unwrap();
                assert!(
                    built >= changed,
                    "{program:?} is older than its input {input:?}: not rebuilt for this tree"
                );
            }
            program
        }
        other => panic!("{other:?}: no executable for this target; add it to entry_program"),
    }
}

/// Every binary this package builds takes the test durability decision
/// before anything else, observed by running it:
/// each row of `ENTRY_TABLE` (the broker and the entry example) is
/// started with and without the request. A build that
/// cannot select plain `fsync` (a test build of the standard entry) refuses
/// the request, whatever its value, with exit 64, the refusal line and
/// nothing on standard output. A test build consumes it: each entry answers
/// exactly as without it.
#[test]
fn every_entry_takes_the_test_durability_decision_before_its_branch() {
    use kagiroi_broker::fsio::{
        PLAIN_FSYNC_SELECTABLE, TEST_DURABILITY_ENV, TEST_DURABILITY_PLAIN,
        TEST_DURABILITY_REFUSED_EXIT,
    };
    table_names_every_binary_target(&ENTRY_TABLE).unwrap();
    let targets = binary_targets();
    let scratch = tempfile::Builder::new()
        .prefix("kagiroi-broker-durability.")
        .tempdir_in("/tmp")
        .unwrap();
    let scratch = fs::canonicalize(scratch.path()).unwrap();
    let run = |program: &Path, args: &[&str], value: Option<&str>| {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&scratch)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &scratch)
            .env("LC_ALL", "C");
        if let Some(value) = value {
            command.env(TEST_DURABILITY_ENV, value);
        }
        command.output().unwrap()
    };
    for (kind, name, args, fixed) in ENTRY_TABLE {
        let source = &targets[&(kind.to_string(), name.to_string())];
        let program = entry_program(kind, name, source);
        let without = run(&program, args, None);
        assert!(
            !String::from_utf8_lossy(&without.stderr).contains(TEST_DURABILITY_ENV),
            "{name} {args:?}: {without:?}"
        );
        for value in [TEST_DURABILITY_PLAIN, "1"] {
            let with = run(&program, args, Some(value));
            let refusal = String::from_utf8_lossy(&with.stderr).contains(&format!(
                "{TEST_DURABILITY_ENV} is accepted only by a test build"
            ));
            if PLAIN_FSYNC_SELECTABLE {
                assert!(!refusal, "{name} {args:?} {value}: {with:?}");
                assert_eq!(
                    with.status.code(),
                    without.status.code(),
                    "{name} {args:?} {value}"
                );
                if fixed {
                    assert_eq!(with.stdout, without.stdout, "{name} {args:?} {value}");
                }
            } else {
                assert!(refusal, "{name} {args:?} {value}: {with:?}");
                assert_eq!(
                    with.status.code(),
                    Some(TEST_DURABILITY_REFUSED_EXIT),
                    "{name} {args:?} {value}: {with:?}"
                );
                assert!(with.stdout.is_empty(), "{name} {args:?} {value}: {with:?}");
            }
        }
    }
}

/// The harness's plain-fsync request reaches only the fixture broker of a
/// test build: the entry consumes it (the wrapped command never sees it),
/// and the owner result says its syncs were plain. Without the exact request
/// (absent, or another value) the owner keeps `F_FULLFSYNC` and renders no
/// marker.
#[cfg(all(feature = "test-plain-fsync", not(feature = "standard-entry")))]
#[test]
fn test_durability_is_consumed_by_the_entry_and_marked_in_the_owner_result() {
    use kagiroi_broker::fsio::{TEST_DURABILITY_ENV, TEST_DURABILITY_PLAIN};
    let fixture = checkout();
    let root = &fixture.root;
    let mut runs = Vec::new();
    for (name, value) in [
        ("plain", Some(TEST_DURABILITY_PLAIN)),
        ("absent", None),
        ("other", Some("1")),
    ] {
        let seen = fixture.scratch.join(format!("{name}.env"));
        let child = script(
            &fixture,
            &format!("{name}.sh"),
            &format!("/usr/bin/env > '{}'\n", seen.display()),
        );
        let args = flight_args(name, &["--timeout-secs", "30"], &["/bin/sh", &child]);
        let mut command = binary(root, &args);
        match value {
            Some(value) => command.env(TEST_DURABILITY_ENV, value),
            None => command.env_remove(TEST_DURABILITY_ENV),
        };
        let output = command.output().unwrap();
        if runtime_unavailable(&output) {
            eprintln!("skipped: OS-owned governance runtime unavailable");
            return;
        }
        assert_eq!(output.status.code(), Some(0), "{name}: {output:?}");
        let lines = evidence(&output);
        let terminal = json_at(root, lines.last().unwrap());
        assert_eq!(terminal["role"], "owner", "{name}");
        let result = json_at(
            root,
            terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
        );
        let phase = result["execution"]["phase_timing_v1"].clone();
        assert!(phase["durable_sync_count"].as_u64().unwrap() > 0, "{phase}");
        let child_environment = fs::read_to_string(&seen).unwrap();
        assert!(
            !child_environment.contains(TEST_DURABILITY_ENV),
            "{name}: {child_environment}"
        );
        runs.push((name, phase.get("durable_sync").cloned()));
    }
    assert_eq!(
        runs,
        [
            ("plain", Some(json!("plain_fsync_test_only"))),
            ("absent", None),
            ("other", None),
        ]
    );
}

#[test]
fn owner_flight_writes_the_bash_layout_and_a_replay_adopts_it() {
    let fixture = checkout();
    let root = &fixture.root;
    let child = script(&fixture, "owner.sh", "echo child-output\n");
    let args = flight_args(
        "flight-owner",
        &["--timeout-secs", "30"],
        &["/bin/sh", &child],
    );
    let output = binary(root, &args).output().unwrap();
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("child-output\n"));
    let lines = evidence(&output);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("out/run/build-singleflight/"));
    let child = json_at(root, &lines[0]);
    assert_eq!(child["schema"], "kagiroi.build_singleflight.v1");
    assert_eq!(child["status"], "done");
    assert_eq!(child["shared_repository_lock_acquired"], true);
    let terminal = json_at(root, &lines[1]);
    assert_eq!(
        terminal["schema"],
        "kagiroi.build_flight_broker.terminal.v2"
    );
    assert_eq!(terminal["role"], "owner");
    assert_eq!(terminal["verdict"]["status"], "done");
    assert_eq!(terminal["acceptance_eligible"], false);
    assert_eq!(terminal["release_proof"], false);
    let result = json_at(
        root,
        terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
    );
    assert_eq!(result["schema"], "kagiroi.build_flight_broker.v1");
    assert_eq!(result["execution"]["role"], "owner");
    assert_eq!(result["source_generation"]["stable"], true);
    assert_eq!(result["child_receipt"]["verified"], true);
    let custody = json_at(
        root,
        terminal["process_custody"]["terminal_path"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(
        custody["schema"],
        "kagiroi.build_broker.native_process_supervision_terminal.v1"
    );
    assert_eq!(custody["status"], "terminal_clean");
    assert_eq!(custody["role"], "diagnostic_fallback");
    assert!(!active(root).exists(), "ActiveV2 must be retired");
    assert!(
        !root
            .join(".git/kagiroi/build-singleflight/repository.lock")
            .exists()
    );
    let replay = binary(root, &args).output().unwrap();
    assert_eq!(replay.status.code(), Some(0), "{replay:?}");
    assert!(
        !String::from_utf8_lossy(&replay.stdout).contains("child-output"),
        "a replay must not rerun the child"
    );
    let replay_lines = evidence(&replay);
    assert_eq!(replay_lines.len(), 1, "{replay_lines:?}");
    assert!(replay_lines[0].contains("/out/run/build-broker/receipts/BuildFlightBrokerV1-"));
    let joiner = json_at(root, &replay_lines[0]);
    assert_eq!(joiner["role"], "joiner");
    assert_eq!(joiner["adopted_owner_terminal"]["required"], true);
    assert_eq!(joiner["adopted_owner_terminal"]["path"], lines[1].as_str());
    assert_eq!(joiner["verdict"]["exit_code"], 0);
    assert_eq!(
        owner_dirs(root).len(),
        1,
        "a replay must not lease a new owner"
    );
}

/// Issue #89: a second identical `cargo clean` must reclaim the cache that
/// was created after the first one. The action identity does not bind the
/// target directory, so adopting the first success would leave that cache.
#[test]
fn a_repeated_cargo_clean_runs_again_and_reclaims_cache_created_after_the_first() {
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    let clean = |label: &str| {
        let mut command = binary(
            root,
            &flight_args(
                label,
                &["--timeout-secs", "120"],
                &["cargo", "clean", "--target-dir", "out/cargo"],
            ),
        );
        command.env("HOME", &account).env(
            "PATH",
            format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
        );
        command.output().unwrap()
    };
    let stale = root.join("out/cargo/debug/stale-cache");
    let cache = |content: &[u8]| {
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        // Cargo cleans only a directory that carries its tag.
        fs::write(
            root.join("out/cargo/CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        fs::write(&stale, content).unwrap();
    };
    cache(b"cache before the first clean\n");
    let first = clean("clean-first");
    if runtime_unavailable(&first) {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        return;
    }
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    assert!(!stale.exists(), "the first clean must reclaim the cache");
    let first_terminal = json_at(root, evidence(&first).last().unwrap());
    assert_eq!(first_terminal["role"], "owner");
    // A later build recreates cache under the same source identity.
    cache(b"cache created after the first clean\n");
    let second = clean("clean-second");
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    let second_terminal = json_at(root, evidence(&second).last().unwrap());
    assert_eq!(
        second_terminal["role"], "owner",
        "a completed clean must not answer a later clean: {second_terminal}"
    );
    assert_eq!(second_terminal["adopted_owner_terminal"]["required"], false);
    assert!(
        !stale.exists(),
        "the second clean must reclaim the newer cache"
    );
    assert_eq!(owner_dirs(root).len(), 2, "each clean leases its own owner");
}

/// A broker started under an inherited `SIGCHLD SIG_IGN` (a careless
/// parent) restores the default disposition before any child exists, so the
/// wrapped leader stays unreaped until its session is drained: the survivor
/// is killed, the exit code is kept and the custody terminal is clean. macOS
/// clears the effect of an inherited `SIG_IGN` at exec, so here this guards
/// the reset and the flight under that disposition (Linux keeps it).
#[test]
fn an_inherited_ignored_sigchld_still_drains_the_owned_session() {
    let fixture = checkout();
    let root = &fixture.root;
    let marker = fixture.scratch.join("survivor.pid");
    let child = script(
        &fixture,
        "survivor.sh",
        &format!("/bin/sleep 30 &\necho $! > {}\nexit 7\n", marker.display()),
    );
    let args = flight_args("flight-sigchld-ignored", &[], &["/bin/sh", &child]);
    let mut broker =
        binary_with_setup(root, &args, "signal.signal(signal.SIGCHLD, signal.SIG_IGN)")
            .spawn()
            .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while broker.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = broker.kill();
            let _ = broker.wait();
            panic!("the broker did not finish under an inherited SIGCHLD SIG_IGN");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = finish(broker);
    let survivor: i32 = fs::read_to_string(&marker)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0);
    // SAFETY: signal 0 only checks that the pid exists.
    let alive = |pid: i32| pid > 0 && unsafe { libc::kill(pid, 0) } == 0;
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        if alive(survivor) {
            // SAFETY: the survivor is this test's own background sleep.
            unsafe { libc::kill(survivor, libc::SIGKILL) };
        }
        return;
    }
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(survivor > 0, "{output:?}");
    let lines = evidence(&output);
    assert_eq!(lines.len(), 2, "{lines:?}");
    let terminal = json_at(root, &lines[1]);
    let custody = json_at(
        root,
        terminal["process_custody"]["terminal_path"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(custody["status"], "terminal_clean", "{custody}");
    assert_eq!(custody["members_terminated"], 1, "{custody}");
    assert_eq!(custody["observation_error"], Value::Null, "{custody}");
    wait_until(
        "the killed survivor is gone",
        Duration::from_secs(10),
        || !alive(survivor),
    );
}

#[test]
fn a_flight_binds_policy_to_the_checkout_when_evidence_root_is_configured() {
    let fixture = checkout();
    let root = &fixture.root;
    let evidence_root = fixture.scratch.join("configured-evidence");
    let run = || {
        let mut command = binary(
            root,
            &flight_args("configured-evidence", &[], &["/usr/bin/true"]),
        );
        command.env("KAGIROI_BUILD_BROKER_EVIDENCE_DIR", &evidence_root);
        command.output().unwrap()
    };
    let first = run();
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let terminal = json_at(root, evidence(&first).last().unwrap());
    assert_eq!(terminal["role"], "owner");
    assert!(
        Path::new(terminal["owner_artifacts"]["result_path"].as_str().unwrap())
            .starts_with(&evidence_root)
    );
    let second = run();
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    assert_eq!(
        json_at(root, evidence(&second).last().unwrap())["role"],
        "joiner"
    );
}

#[test]
fn guard_only_request_keeps_no_wrapped_process_or_acceptance_claim() {
    let fixture = checkout();
    let root = &fixture.root;
    let output = binary(root, &flight_args("guard-only", &[], &[]))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let terminal = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(terminal["acceptance_eligible"], false);
    assert_eq!(terminal["release_proof"], false);
    let custody = json_at(
        root,
        terminal["process_custody"]["terminal_path"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(custody["lanes"], json!([]));
    assert_eq!(custody["leader_pid"], 0);
    assert!(!root.join(".git/kagiroi/build-broker/active.json").exists());
}

/// What a run said on stderr while it waited.
fn notices(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter_map(|line| line.strip_prefix("kagiroi-broker: waiting for "))
        .map(str::to_string)
        .collect()
}

#[test]
fn concurrent_same_input_joins_the_live_owner() {
    let fixture = checkout();
    let root = &fixture.root;
    let child = script(&fixture, "join.sh", "sleep 5\necho joined-child\n");
    let args = flight_args(
        "flight-join",
        &["--timeout-secs", "30"],
        &["/bin/sh", &child],
    );
    let owner = binary(root, &args).spawn().unwrap();
    wait_until("owner ActiveV2", Duration::from_secs(20), || {
        active(root).exists()
    });
    let joiner = binary(root, &args).spawn().unwrap();
    let owner_pid = owner.id();
    let owner = finish(owner);
    let joiner = finish(joiner);
    if runtime_unavailable(&owner) {
        return;
    }
    assert_eq!(owner.status.code(), Some(0), "{owner:?}");
    assert_eq!(joiner.status.code(), Some(0), "{joiner:?}");
    assert_eq!(notices(&owner), Vec::<String>::new());
    assert_eq!(
        notices(&joiner),
        [format!(
            "the result of the same command, which is already running: \
             process {owner_pid}, `/bin/sh {child}`; it gives up after 15 minutes"
        )]
    );
    assert_eq!(
        String::from_utf8_lossy(&joiner.stdout)
            .matches("joined-child")
            .count(),
        0
    );
    let joined = json_at(root, &evidence(&joiner)[0]);
    assert_eq!(joined["role"], "joiner");
    let receipt = json_at(root, joined["diagnostics"][0]["path"].as_str().unwrap());
    assert_eq!(receipt["execution"]["role"], "joiner");
    assert!(receipt["execution"]["join_wait_ms"].as_u64().is_some());
    assert_eq!(owner_dirs(root).len(), 1);
}

#[test]
fn different_inputs_queue_and_a_bounded_wait_times_out() {
    let fixture = checkout();
    let root = &fixture.root;
    let first = binary(
        root,
        &flight_args(
            "flight-queue-a",
            &["--timeout-secs", "30"],
            &["/bin/sleep", "6"],
        ),
    )
    .spawn()
    .unwrap();
    wait_until("owner ActiveV2", Duration::from_secs(20), || {
        active(root).exists()
    });
    let timed_out = binary(
        root,
        &flight_args(
            "flight-queue-b",
            &["--broker-wait-secs", "1"],
            &["/bin/echo", "b"],
        ),
    )
    .output()
    .unwrap();
    let queued = binary(
        root,
        &flight_args(
            "flight-queue-c",
            &["--timeout-secs", "30"],
            &["/bin/echo", "c"],
        ),
    )
    .spawn()
    .unwrap();
    let first_pid = first.id();
    let first = finish(first);
    let queued = finish(queued);
    if runtime_unavailable(&first) {
        return;
    }
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    assert_eq!(timed_out.status.code(), Some(75), "{timed_out:?}");
    let terminal = json_at(root, &evidence(&timed_out)[0]);
    assert_eq!(terminal["role"], "queued");
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "broker_queue_timeout"
    );
    assert_eq!(queued.status.code(), Some(0), "{queued:?}");
    // A person reads what a long wait is for; a short one stays silent.
    assert_eq!(notices(&timed_out), Vec::<String>::new());
    assert_eq!(
        notices(&queued),
        [format!(
            "another run in this folder to end: \
             process {first_pid}, `/bin/sleep 6`; it gives up after 15 minutes"
        )]
    );
    let queued_terminal = json_at(root, evidence(&queued).last().unwrap());
    assert_eq!(queued_terminal["role"], "owner");
    assert_eq!(queued_terminal["lease_epoch"], 2);
}

#[test]
fn a_managed_signal_closes_the_owner_with_broker_interrupted() {
    let fixture = checkout();
    let root = &fixture.root;
    let pidfile = fixture.scratch.join("child.pid");
    let child = script(
        &fixture,
        "hold.sh",
        &format!("echo $$ > {}\nexec sleep 30\n", pidfile.display()),
    );
    let owner = binary(
        root,
        &flight_args(
            "flight-signal",
            &["--timeout-secs", "60"],
            &["/bin/sh", &child],
        ),
    )
    .spawn()
    .unwrap();
    wait_until("child pid", Duration::from_secs(20), || {
        fs::read_to_string(&pidfile).is_ok_and(|text| text.ends_with('\n'))
    });
    let child_pid: i32 = fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // SAFETY: plain signal delivery to the spawned broker.
    unsafe {
        libc::kill(owner.id() as i32, libc::SIGTERM);
    }
    let output = finish(owner);
    assert_eq!(output.status.code(), Some(143), "{output:?}");
    let terminal = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(terminal["role"], "owner");
    assert_eq!(terminal["verdict"]["blocking_reason"], "broker_interrupted");
    assert_eq!(terminal["verdict"]["exit_code"], 143);
    // SAFETY: signal 0 only probes the pid.
    assert_ne!(
        unsafe { libc::kill(child_pid, 0) },
        0,
        "the child must be gone"
    );
    assert!(!active(root).exists());
    // A stopped owner can seal these records while a separately admitted gate
    // still holds its grant. Restore its pre-retirement frontier in the fixture.
    let (anchor, original_active) = lane_recovery::unretire(root, &terminal);
    let owner_dir = owner_dirs(root).pop().unwrap();
    let original_records = || {
        ["result.json", "publication.json", "terminal.json"].map(|name| {
            let path = owner_dir.join(name);
            (fs::metadata(&path).unwrap().ino(), fs::read(path).unwrap())
        })
    };
    let before = original_records();
    let saved_result: Value = serde_json::from_slice(&before[0].1).unwrap();
    assert_eq!(saved_result["execution"]["wrapper_exit_code"], Value::Null);
    assert_eq!(saved_result["child_receipt"]["verified"], false);
    let next = flight_args(
        "after-signal",
        &["--timeout-secs", "60"],
        &["/usr/bin/true"],
    );
    // A substituted result on the reserved inode must not release the slot.
    let result_path = owner_dir.join("result.json");
    let mut foreign = saved_result.clone();
    foreign["child_receipt"]["verified"] = json!(true);
    let foreign_bytes = kagiroi_broker::protected_data::encode(&foreign);
    fs::write(&result_path, foreign_bytes).unwrap();
    let refused = binary(root, &next).output().unwrap();
    assert_eq!(refused.status.code(), Some(73), "{refused:?}");
    assert_eq!(fs::read(active(root)).unwrap(), original_active);
    assert!(!anchor.exists());
    fs::write(&result_path, &before[0].1).unwrap();

    let resumed = binary(root, &next).output().unwrap();
    assert_eq!(resumed.status.code(), Some(0), "{resumed:?}");
    assert_eq!(fs::read(anchor).unwrap(), original_active);
    assert_eq!(original_records(), before);
    assert!(!active(root).exists());
}

#[test]
fn stale_ordinary_owners_recover_under_the_scheduler_lock_without_workload_replay() {
    use kagiroi_broker::{hostproc, native_launch, protected_data as data};
    for (same_action, already_waiting) in
        [(true, false), (false, false), (true, true), (false, true)]
    {
        let fixture = checkout();
        let root = &fixture.root;
        let pidfile = fixture.scratch.join("child.pid");
        let executions = fixture.scratch.join("executions");
        let child = script(
            &fixture,
            "hold.sh",
            &format!(
                "echo run >> {}\necho $$ > {}\nexec sleep 30\n",
                executions.display(),
                pidfile.display(),
            ),
        );
        let owner = binary(
            root,
            &flight_args(
                "flight-stale",
                &["--timeout-secs", "60"],
                &["/bin/sh", &child],
            ),
        )
        .spawn()
        .unwrap();
        let mut cleanup = ProcessCleanup {
            owner: Some(owner),
            birth: None,
        };
        wait_until("child pid", Duration::from_secs(20), || {
            fs::read_to_string(&pidfile).is_ok_and(|s| s.ends_with('\n'))
        });
        let child_pid = fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        cleanup.birth = Some(hostproc::observe(child_pid).unwrap());
        let (roots, selected) = validated_active(root);
        let active_before = fs::read(&roots.active).unwrap();
        let launch_path = native_launch::path(&selected.owner_evidence_root);
        let launch_bytes = fs::read(&launch_path).unwrap();
        let request_command = if same_action {
            vec!["/bin/sh", child.as_str()]
        } else {
            vec!["/usr/bin/true"]
        };
        let request = flight_args(
            "flight-stale-next",
            &["--timeout-secs", "60", "--broker-wait-secs", "15"],
            &request_command,
        );
        let waiter = if already_waiting {
            let child = binary(root, &request).spawn().unwrap();
            std::thread::sleep(Duration::from_millis(1200));
            Some(child)
        } else {
            None
        };
        cleanup.stop_owner();

        if same_action && !already_waiting {
            // Corruption at the real scheduler entry must retain the exact
            // lease and running child, not just fail an isolated validator.
            let mut bad: Value = serde_json::from_slice(&launch_bytes).unwrap();
            bad["signature"] = json!("0".repeat(128));
            let bad_bytes = data::encode(&bad);
            fs::write(&launch_path, &bad_bytes).unwrap();
            let blocked = binary(root, &request).output().unwrap();
            assert_eq!(blocked.status.code(), Some(73), "{blocked:?}");
            let terminal = json_at(root, evidence(&blocked).last().unwrap());
            assert_eq!(
                terminal["verdict"]["blocking_reason"],
                "process_custody_stale_recovery_failed"
            );
            assert_eq!(fs::read(&roots.active).unwrap(), active_before);
            assert_eq!(fs::read(&launch_path).unwrap(), bad_bytes);
            assert!(hostproc::observe(child_pid).is_some_and(|p| !p.terminal_state));
            fs::write(&launch_path, &launch_bytes).unwrap();
        }
        let output = waiter
            .map(finish)
            .unwrap_or_else(|| binary(root, &request).output().unwrap());
        assert_eq!(
            output.status.code(),
            Some(if same_action { 78 } else { 0 }),
            "{output:?}"
        );
        assert!(!roots.active.exists());
        assert!(hostproc::observe(child_pid).is_none_or(|p| p.terminal_state));
        assert_eq!(fs::read_to_string(&executions).unwrap(), "run\n");
        assert_eq!(fs::read(&launch_path).unwrap(), launch_bytes);
        let terminal = json_at(root, evidence(&output).last().unwrap());
        assert_eq!(
            terminal["role"],
            if same_action { "joiner" } else { "owner" }
        );
        let recovered = json_at(root, selected.terminal_path.to_str().unwrap());
        assert_eq!(
            recovered["verdict"]["blocking_reason"],
            "stale_owner_process_exit"
        );
        assert_eq!(recovered["verdict"]["exit_code"], 78);
        let result = json_at(root, selected.result_path.to_str().unwrap());
        assert!(result["execution"]["wrapper_exit_code"].is_null());
        assert_eq!(result["stale_owner_recovered"], true);
        assert_eq!(result["acceptance_eligible"], false);
        let retired = roots
            .active_retirements
            .join(&selected.action)
            .join(format!(
                "{}.{}.{}.json",
                selected.epoch,
                selected.nonce,
                selected.digest.strip_prefix("sha256:").unwrap(),
            ));
        assert_eq!(fs::read(retired).unwrap(), active_before);
        if same_action {
            assert_eq!(
                terminal["verdict"]["blocking_reason"],
                "stale_owner_process_exit"
            );
            assert_eq!(
                terminal["adopted_owner_terminal"]["path"],
                selected.terminal_path.to_string_lossy().as_ref()
            );
            assert_eq!(owner_dirs(root).len(), 1);
        } else {
            assert_eq!(terminal["verdict"]["status"], "done");
            assert_eq!(terminal["lease_epoch"], selected.epoch + 1);
            let result = json_at(
                root,
                terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
            );
            assert_eq!(result["stale_owner_recovered"], true);
        }
    }
}

#[test]
fn observed_ordinary_results_resume_every_publication_frontier_without_changing_the_verdict() {
    use kagiroi_broker::{fsio, protected_data as data};
    for exit in [0, 7] {
        let fixture = checkout();
        let root = &fixture.root;
        let marker = fixture.scratch.join("forward-executions");
        let script = script(
            &fixture,
            "forward.sh",
            &format!("echo run >> {}\nexit {exit}\n", marker.display()),
        );
        let args = flight_args(
            "forward-owner",
            &["--timeout-secs", "60"],
            &["/bin/sh", &script],
        );
        let output = binary(root, &args).output().unwrap();
        assert_eq!(output.status.code(), Some(exit), "{output:?}");
        let owner = owner_dirs(root).pop().unwrap();
        let terminal = json_at(root, owner.join("terminal.json").to_str().unwrap());
        let action = terminal["action_id"].as_str().unwrap();
        let anchors = root
            .join(".git/kagiroi/build-broker/active-retirements-v2")
            .join(action);
        let anchor = fs::read_dir(&anchors)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let active_bytes = fs::read(&anchor).unwrap();
        let restore_active = || {
            assert_eq!(fs::read(&anchor).unwrap(), active_bytes);
            fs::remove_file(&anchor).unwrap();
            fsio::atomic_write(&active(root), &active_bytes, ".fixture-active-").unwrap();
        };
        let mut stems = vec!["result", "publication", "terminal"];
        if exit == 0 {
            stems.push("native-same-posix-session-diagnostic");
        }
        let originals = stems
            .iter()
            .map(|stem| (*stem, fs::read(owner.join(format!("{stem}.json"))).unwrap()))
            .collect::<Vec<_>>();
        // Restore a legal crash frontier from a real completed episode: only
        // result.write is durable. These are this fixture's exact original
        // bytes; no broker mutation hook or fabricated successful run is used.
        restore_active();
        for stem in &stems {
            let path = owner.join(format!("{stem}.json"));
            if *stem == "result" {
                fs::rename(path, owner.join(".result.write.json")).unwrap();
            } else {
                let reservation = owner
                    .join("native-publication-reservations")
                    .join(format!("{stem}.bin"));
                fs::rename(path, &reservation).unwrap();
                fs::write(&reservation, b"").unwrap();
            }
        }
        let output = binary(root, &args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(exit),
            "first forward: {output:?}"
        );
        assert!(!active(root).exists());
        for (stem, bytes) in &originals {
            assert_eq!(
                fs::read(owner.join(format!("{stem}.json"))).unwrap(),
                *bytes
            );
        }
        let plan = fs::read(owner.join("recovery-forward-plan.json")).unwrap();

        for (stem, expected) in &originals {
            let path = owner.join(format!("{stem}.json"));
            let stage = owner.join(format!(".{stem}.stage.json"));
            let write = owner.join(format!(".{stem}.write.json"));
            let reservation = owner
                .join("native-publication-reservations")
                .join(format!("{stem}.bin"));
            let signed_inode = fsio::device_inode(&path).unwrap();
            for frontier in [
                "reserved_empty",
                "reserved_partial",
                "reserved_linked",
                "write",
                "write_linked",
                "stage",
                "stage_linked",
                "final",
            ] {
                restore_active();
                match frontier {
                    "reserved_empty" | "reserved_partial" | "reserved_linked" => {
                        fs::rename(&path, &reservation).unwrap();
                        if frontier == "reserved_linked" {
                            fs::hard_link(&reservation, &write).unwrap();
                        } else {
                            fs::write(
                                &reservation,
                                if frontier == "reserved_empty" {
                                    b"".as_slice()
                                } else {
                                    &expected[..expected.len() / 2]
                                },
                            )
                            .unwrap();
                        }
                    }
                    "write" | "write_linked" => {
                        fs::rename(&path, &write).unwrap();
                        if frontier == "write_linked" {
                            fs::hard_link(&write, &stage).unwrap();
                        }
                    }
                    "stage" => fs::rename(&path, &stage).unwrap(),
                    "stage_linked" => fs::hard_link(&path, &stage).unwrap(),
                    "final" => (),
                    _ => unreachable!(),
                }
                let output = binary(root, &args).output().unwrap();
                assert_eq!(
                    output.status.code(),
                    Some(exit),
                    "{stem}/{frontier}: {output:?}"
                );
                assert!(!active(root).exists());
                assert!(!reservation.exists());
                assert_eq!(fsio::device_inode(&path).unwrap(), signed_inode);
                assert_eq!(fs::read(&path).unwrap(), *expected);
                assert!(!stage.exists() && !write.exists());
                assert_eq!(
                    fs::read(owner.join("recovery-forward-plan.json")).unwrap(),
                    plan
                );
            }
        }
        restore_active();
        let result_path = owner.join("result.json");
        let retained_original = fixture.scratch.join("missing-original-result.json");
        fs::rename(&result_path, &retained_original).unwrap();
        let missing_output = binary(root, &args).output().unwrap();
        assert_eq!(
            missing_output.status.code(),
            Some(73),
            "missing signed inode must not be recreated: {missing_output:?}"
        );
        assert!(!result_path.exists());
        assert_eq!(fs::read(active(root)).unwrap(), active_bytes);
        fs::rename(&retained_original, &result_path).unwrap();
        let resumed = binary(root, &args).output().unwrap();
        assert_eq!(resumed.status.code(), Some(exit));
        assert!(!active(root).exists());
        restore_active();
        let original = fs::read(&result_path).unwrap();
        let mut foreign: Value = serde_json::from_slice(&original).unwrap();
        foreign["execution"]["wrapper_exit_code"] = json!(99);
        let bytes = data::encode(&foreign);
        fs::write(&result_path, &bytes).unwrap();
        let output = binary(root, &args).output().unwrap();
        assert_eq!(output.status.code(), Some(73), "foreign result: {output:?}");
        assert_eq!(fs::read(active(root)).unwrap(), active_bytes);
        assert_eq!(fs::read(&result_path).unwrap(), bytes);
        fs::write(&result_path, &original).unwrap();
        let output = binary(root, &args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(exit),
            "retry after fixture repair: {output:?}"
        );
        assert_eq!(fs::read_to_string(marker).unwrap(), "run\n");
        assert_eq!(owner_dirs(root).len(), 1);
    }
}

#[test]
fn a_partial_cargo_capsule_retains_recovery_custody_and_the_original_output() {
    let fixture = capture_checkout("capsule-failure", false, "capture failure inputs");
    let root = &fixture.root;
    let canonical = root.join("out/review/capture/data.json");
    fs::create_dir_all(canonical.parent().unwrap()).unwrap();
    fs::write(&canonical, b"original output\n").unwrap();
    fs::set_permissions(&canonical, fs::Permissions::from_mode(0o640)).unwrap();
    let before = fs::metadata(&canonical).unwrap();
    let args = flight_args(
        "partial-capsule",
        &[
            "--timeout-secs",
            "60",
            "--capture-stdout",
            "out/review/capture/data.json",
        ],
        &[
            "cargo",
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
        ],
    );
    // Real OS failure, confined to the fresh child process. The broker can
    // write its small records, but copying the Cargo executable fails partway.
    // No production hook, fabricated tool or parent resource limit is used.
    let mut command = binary_with_setup(
        root,
        &args,
        "signal.signal(signal.SIGXFSZ, signal.SIG_IGN)\nresource.setrlimit(resource.RLIMIT_FSIZE, (1 << 20, 1 << 20))",
    );
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    command.env("HOME", &account).env(
        "PATH",
        format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
    );
    let output = command.output().unwrap();
    if runtime_unavailable(&output) {
        return;
    }
    assert_eq!(output.status.code(), Some(74), "{output:?}");
    let references = evidence(&output);
    let terminal = json_at(root, references.last().expect("failure terminal"));
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "captured_stdout_execution_capsule_custody_incomplete"
    );
    assert_eq!(terminal["verdict"]["blocked"], true);
    assert_eq!(terminal["owner_artifacts"]["required"], false);
    let active_before = fs::read(active(root)).expect("partial custody retains ActiveV2");
    let owners = owner_dirs(root);
    assert_eq!(owners.len(), 1);
    assert!(!owners[0].join("terminal.json").exists());
    let partial = owners[0].join("native-cargo-capsule/cargo");
    let size = fs::metadata(&partial).unwrap().len();
    let partial_identity = kagiroi_broker::cargo_tool::entry_identity(&partial).unwrap();
    let partial_digest = kagiroi_broker::fsio::hash_file(&partial).unwrap();
    assert!(size > 0 && size <= 1 << 20);
    let next = binary(
        root,
        &flight_args(
            "partial-capsule-successor",
            &["--broker-wait-secs", "5"],
            &["/usr/bin/true"],
        ),
    )
    .output()
    .unwrap();
    assert_eq!(next.status.code(), Some(73), "{next:?}");
    let references = evidence(&next);
    let block = json_at(root, references.last().unwrap());
    assert_eq!(block["schema"], "kagiroi.build_flight_broker.terminal.v2");
    assert_eq!(block["role"], "rejected");
    assert_eq!(
        block["verdict"]["blocking_reason"],
        "process_custody_stale_recovery_failed"
    );
    assert_eq!(block["verdict"]["blocked"], true);
    assert_eq!(block["owner_artifacts"]["required"], false);
    assert_eq!(block["process_custody"]["required"], false);
    let rejection = references
        .iter()
        .map(|p| json_at(root, p))
        .find(|v| v["schema"] == "kagiroi.build_broker.native_recovery_rejection.v3")
        .unwrap();
    assert_eq!(rejection["active_present"], true);
    assert_eq!(rejection["workload_replayed"], false);
    assert!(
        rejection["recovery_observation"].is_null(),
        "no session round ran: {rejection}"
    );
    assert!(
        !owners[0]
            .join("native-process-supervision-v1/supervision-launch.json")
            .exists()
    );
    assert!(
        !owners[0]
            .join("native-process-supervision-v1/recovery-intent.json")
            .exists()
    );
    assert!(
        !owners[0]
            .join("capture-resource-recovery-plan.json")
            .exists()
    );
    assert_eq!(fs::read(active(root)).unwrap(), active_before);
    assert_eq!(fs::metadata(&partial).unwrap().len(), size);
    assert_eq!(
        kagiroi_broker::cargo_tool::entry_identity(&partial).unwrap(),
        partial_identity
    );
    assert_eq!(
        kagiroi_broker::fsio::hash_file(&partial).unwrap(),
        partial_digest
    );
    let after = fs::metadata(&canonical).unwrap();
    assert_eq!(
        (after.dev(), after.ino(), after.mode()),
        (before.dev(), before.ino(), before.mode())
    );
    assert_eq!(fs::read(&canonical).unwrap(), b"original output\n");
}

// Each command fixture still compiles its own program in an independent
// repository. Skip debug symbols and incremental data that no test reads.
// Prebuilt-profile tests below keep their original Cargo settings and history.
fn command_fixture_inputs() -> Checkout {
    command_fixture_with_helpers(&[])
}

fn command_fixture_with_helpers(helpers: &[&str]) -> Checkout {
    let fixture = checkout_inputs(helpers);
    write_cargo_inputs(
        &fixture.root,
        "[profile.dev]\ndebug=0\nsplit-debuginfo=\"off\"\nincremental=false\n",
    );
    fixture
}

fn write_cargo_inputs(root: &Path, profile: &str) {
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\ntarget-dir=\"out/cargo\"\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!("[package]\nname=\"xtask\"\nversion=\"0.1.0\"\nedition=\"2024\"\n{profile}"),
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n[[package]]\nname = \"xtask\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
}

fn prebuilt_checkout() -> Checkout {
    let fixture = checkout();
    let root = &fixture.root;
    write_cargo_inputs(root, "");
    fs::write(
        root.join("src/main.rs"),
        "fn main() { println!(\"prebuilt fixture\"); }\n",
    )
    .unwrap();
    commit_inputs(root, "prebuilt fixture inputs");
    fixture
}

fn prebuilt_command(root: &Path, release: bool) -> Command {
    let command = if release {
        vec![
            "cargo",
            "build",
            "--release",
            "--package",
            "xtask",
            "--bin",
            "xtask",
        ]
    } else {
        vec!["cargo", "build", "--package", "xtask", "--bin", "xtask"]
    };
    let mut result = binary(
        root,
        &flight_args("prebuilt-real", &["--timeout-secs", "120"], &command),
    );
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    result.env("HOME", &account).env(
        "PATH",
        format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
    );
    result
}

fn docgen_checkout(mode: &str) -> Checkout {
    let fixture = command_fixture_inputs();
    let root = &fixture.root;
    fs::copy(
        workspace().join("xtask/support/broker-conformance/docgen_fixture.rs"),
        root.join("src/main.rs"),
    )
    .unwrap();
    fs::write(root.join("docgen-mode.txt"), format!("{mode}\n")).unwrap();
    fs::create_dir_all(root.join("docs/reference/traceability")).unwrap();
    for path in kagiroi_broker::docgen::OUTPUTS {
        fs::write(root.join(path), format!("original {path}\n")).unwrap();
    }
    commit_inputs(root, "docgen fixture inputs");
    fixture
}
fn docgen_command(root: &Path) -> Command {
    let mut command = binary(
        root,
        &flight_args(
            "docgen-real",
            &["--timeout-secs", "120"],
            &kagiroi_broker::docgen::COMMAND,
        ),
    );
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    command.env("HOME", &account).env(
        "PATH",
        format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
    );
    command
}
fn validate_docgen_result(root: &Path, terminal: &Value) -> Value {
    let result = json_at(
        root,
        terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
    );
    let policy: kagiroi_broker::policy::Policy = serde_json::from_slice(
        &fs::read(root.join("xtask/support/broker-policy.v1.json")).unwrap(),
    )
    .unwrap();
    let git = kagiroi_broker::gitio::Git::new(&policy, Path::new("/usr/bin/git"));
    let owner = Path::new(terminal["owner_artifacts"]["result_path"].as_str().unwrap())
        .parent()
        .unwrap();
    let flight = root
        .join(".git/kagiroi/build-broker/flights")
        .join(terminal["action_id"].as_str().unwrap());
    let digest =
        kagiroi_broker::fsio::hash_file(Path::new(env!("CARGO_BIN_EXE_kagiroi-broker"))).unwrap();
    kagiroi_broker::docgen::validate_bundle(&git, root, owner, &flight, terminal, &result, &digest)
        .unwrap();
    result
}

fn devcycle_checkout(mode: &str) -> Checkout {
    let fixture = command_fixture_inputs();
    let root = &fixture.root;
    fs::copy(
        workspace().join("xtask/support/broker-conformance/devcycle_fixture.rs"),
        root.join("src/main.rs"),
    )
    .unwrap();
    fs::write(root.join("devcycle-mode.txt"), format!("{mode}\n")).unwrap();
    // The fixture child queries the source generation through the standard
    // entry path (`/out/` is ignored, so the copy never enters the fixture's
    // source generation; this development build has no entry lock).
    let entry = root.join("out/broker/bin/kagiroi-broker");
    fs::create_dir_all(entry.parent().unwrap()).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_kagiroi-broker"), &entry).unwrap();
    fs::create_dir_all(root.join("dist/compat")).unwrap();
    fs::write(
        root.join("dist/compat/rootfs.cpio"),
        b"synthetic host-only fixture input\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("docs/reference/traceability")).unwrap();
    for path in kagiroi_broker::docgen::OUTPUTS {
        fs::write(root.join(path), format!("original {path}\n")).unwrap();
    }
    commit_inputs(root, "development cycle fixture inputs");
    fixture
}
fn devcycle_command(root: &Path, plan: bool) -> Command {
    devcycle_command_timeout(root, plan, "120")
}
fn devcycle_command_timeout(root: &Path, plan: bool, timeout: &str) -> Command {
    let mut command = vec![
        "cargo",
        "run",
        "--package",
        "xtask",
        "--",
        "dev",
        "--artifact-dir",
        "out/current",
    ];
    if plan {
        command.push("--plan-only");
    }
    let mut result = binary(
        root,
        &flight_args("devcycle-real", &["--timeout-secs", timeout], &command),
    );
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    result.env("HOME", &account).env(
        "PATH",
        format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
    );
    result
}
fn run_devcycle(root: &Path, plan: bool) -> (Output, Value) {
    let output = devcycle_command(root, plan).output().unwrap();
    let paths = evidence(&output);
    let terminal = paths
        .last()
        .map(|p| json_at(root, p))
        .unwrap_or(Value::Null);
    (output, terminal)
}
fn devcycle_bundle(root: &Path, terminal: &Value) -> kagiroi_broker::devcycle::history::Bundle {
    let owner = Path::new(terminal["owner_artifacts"]["result_path"].as_str().unwrap())
        .parent()
        .unwrap();
    kagiroi_broker::devcycle::history::validate_bundle(
        root,
        &root.join(".git/kagiroi/build-broker/flights"),
        &owner.join("terminal.json"),
    )
    .unwrap()
}

#[test]
fn real_development_cycle_binds_history_and_replays_only_immutable_owner_bytes() {
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (output, terminal) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(0), "{output:?}\n{terminal}");
    let bundle = devcycle_bundle(root, &terminal);
    let manifest = bundle.manifest.bytes.clone();
    let current = json_at(root, "out/current/broker-process-exit-current.json");
    assert_eq!(current["acceptance_eligible"], false);
    assert_eq!(current["manifest_digest"], bundle.manifest.digest);
    let id = bundle.manifest_value["cycle_id"].as_str().unwrap();
    let sample = json_at(root, &format!("out/current/history/{id}.json"));
    assert_eq!(sample["binding_pending"], false);
    assert_eq!(sample["acceptance_eligible"], false);
    assert_eq!(
        sample["final_broker_terminal"]["digest"],
        bundle.terminal.digest
    );
    let (again, replay) = run_devcycle(root, false);
    assert_eq!(again.status.code(), Some(0), "{again:?}\n{replay}");
    assert_eq!(replay["role"], "joiner");
    assert_eq!(
        replay["adopted_owner_terminal"]["digest"],
        bundle.terminal.digest
    );
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    assert_eq!(fs::read(&bundle.manifest.path).unwrap(), manifest);
    let owner = Path::new(terminal["owner_artifacts"]["result_path"].as_str().unwrap())
        .parent()
        .unwrap();
    assert!(!owner.join("snapshot-publication-intent.json").exists());
    assert!(!owner.join("publication-decision.json").exists());
    let launch: Value =
        serde_json::from_slice(&fs::read(kagiroi_broker::native_launch::path(owner)).unwrap())
            .unwrap();
    assert_eq!(
        launch["execution_resources"]["contract"],
        "NativeExecutionResourcesV4"
    );
    let claim = &launch["execution_resources"]["development_writer"];
    assert_eq!(claim["contract"], "NativeDevelopmentWriterClaimV1");
    assert_eq!(claim["value"]["action_id"], terminal["action_id"]);
    assert_eq!(claim["value"]["lease_epoch"], terminal["lease_epoch"]);
    assert_eq!(claim["value"]["owner_nonce"], terminal["owner_nonce"]);
    assert_eq!(
        claim["value"]["artifact_path_digest"],
        bundle.result["artifact_writer"]["path_digest"]
    );
    assert!(!Path::new(claim["directory"]["path"].as_str().unwrap()).exists());
    let writer_retirement = json_at(owner, "development-writer-retirement-terminal.json");
    let journal_retirement = json_at(owner, "snapshot-journal-retirement-terminal.json");
    assert_eq!(writer_retirement["state"], "original_writer_retired");
    assert_eq!(journal_retirement["state"], "original_journals_retired");
    for retirement in [&writer_retirement, &journal_retirement] {
        assert_eq!(
            retirement["owner_terminal"]["digest"],
            bundle.terminal.digest
        );
        assert_eq!(retirement["acceptance_eligible"], false);
    }
    let writer_plan = json_at(owner, "development-writer-retirement-plan.json");
    assert_eq!(writer_plan["writer_claim"], *claim);
    let reserved_root = &launch["execution_resources"]["development_snapshot"];
    assert_eq!(
        reserved_root["identity"]["inode"].as_u64().unwrap(),
        fs::metadata(bundle.manifest.path.parent().unwrap())
            .unwrap()
            .ino()
    );
    assert!(!Path::new(reserved_root["path"].as_str().unwrap()).exists());
    assert_eq!(
        terminal["owner_artifacts"]["result_digest"],
        format!(
            "sha256:{}",
            bundle.manifest_value["provisional_broker_result"]["sha256"]
                .as_str()
                .unwrap()
        )
    );
    let duplicate = root.join("out/current/broker-process-exit-history/duplicate.json");
    fs::copy(
        root.join(format!("out/current/broker-process-exit-history/{id}.json")),
        &duplicate,
    )
    .unwrap();
    let next = devcycle_command(root, false)
        .arg("--changed")
        .output()
        .unwrap();
    let next_terminal = json_at(root, evidence(&next).last().unwrap());
    assert_eq!(next.status.code(), Some(0), "{next:?}\n{next_terminal}");
    let next_bundle = devcycle_bundle(root, &next_terminal);
    assert_eq!(
        next_bundle.closeout.observation["bound_history_sample_count"],
        0
    );
    assert_eq!(
        next_bundle.closeout.observation["duplicate_bound_history_cycle_ids_excluded"],
        json!([id])
    );
    fs::remove_file(duplicate).unwrap();
    let newer_pointer =
        fs::read(root.join("out/current/broker-process-exit-current.json")).unwrap();
    let (plan, plan_terminal) = run_devcycle(root, true);
    assert_eq!(plan.status.code(), Some(0), "{plan:?}\n{plan_terminal}");
    assert_eq!(
        fs::read(root.join("out/current/broker-process-exit-current.json")).unwrap(),
        newer_pointer
    );
    let (old, old_terminal) = run_devcycle(root, false);
    assert_eq!(old.status.code(), Some(0), "{old:?}\n{old_terminal}");
    assert_eq!(
        old_terminal["adopted_owner_terminal"]["digest"],
        bundle.terminal.digest
    );
    assert_eq!(
        fs::read(root.join("out/current/broker-process-exit-current.json")).unwrap(),
        newer_pointer
    );
    assert!(bundle.unchanged());
    assert!(!root.join(".git/kagiroi/build-broker/active.json").exists());
}

#[test]
fn real_development_snapshot_rejects_a_same_byte_replacement_tree() {
    fn copy_tree(from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
        fs::set_permissions(to, fs::metadata(from).unwrap().permissions()).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), &target).unwrap();
            }
        }
    }
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (output, terminal) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(0), "{output:?}\n{terminal}");
    let bundle = devcycle_bundle(root, &terminal);
    let snapshot = bundle.manifest.path.parent().unwrap();
    let original = root.join("out/retained-original-snapshot");
    fs::rename(snapshot, &original).unwrap();
    copy_tree(&original, snapshot);
    assert_eq!(
        fs::read(&bundle.manifest.path).unwrap(),
        bundle.manifest.bytes
    );
    assert_ne!(
        fs::metadata(snapshot).unwrap().ino(),
        fs::metadata(&original).unwrap().ino()
    );
    let result = kagiroi_broker::devcycle::history::validate_bundle(
        root,
        &root.join(".git/kagiroi/build-broker/flights"),
        &bundle.terminal.path,
    );
    assert!(matches!(result, Err(ref e) if e.to_string() == "snapshot_tree_signed_root_changed"));
    assert_eq!(
        fs::read(original.join("cycle-manifest.json")).unwrap(),
        bundle.manifest.bytes
    );
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
}

/// The DevelopmentCycle process exit (the terminal → process exit SLO) is
/// sampled after the wrapped command's session drain and reap, never at the
/// leader's exit: a survivor outside the leader's process group gets the
/// drain's 1 s grace and its KILL before the sample is taken.
#[test]
fn development_process_exit_is_sampled_after_the_session_drain() {
    let fixture = devcycle_checkout("survivor");
    let root = &fixture.root;
    let (output, terminal) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(0), "{output:?}\n{terminal}");
    let exited: u64 = fs::read_to_string(root.join("out/devcycle-fixture-exit-ms.txt"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let observation = json_at(root, "out/current/broker-process-exit-observation.json");
    let process_exit = observation["process_exit_at_unix_ms"].as_u64().unwrap();
    // The session drain waits a 1 s grace before it kills the survivor.
    assert!(
        process_exit >= exited + 1000,
        "process exit {process_exit} is not after the drain (fixture exit {exited})"
    );
    assert!(
        observation["terminal_to_process_exit_ms"]
            .as_u64()
            .is_some_and(|ms| ms >= 1000),
        "{observation}"
    );
    let custody = json_at(
        root,
        terminal["process_custody"]["terminal_path"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(custody["status"], "terminal_clean", "{custody}");
    assert_eq!(custody["members_terminated"], 1, "{custody}");
}

#[test]
fn real_development_plan_closes_without_creating_execution_history() {
    for mode in ["normal", "plan-live"] {
        let fixture = devcycle_checkout(mode);
        let root = &fixture.root;
        let (output, terminal) = run_devcycle(root, true);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{mode}: {output:?}\n{terminal}"
        );
        let bundle = devcycle_bundle(root, &terminal);
        assert!(bundle.closeout.plan_only);
        assert_eq!(bundle.closeout.observation["status"], "planned");
        assert!(
            !root
                .join("out/current/broker-process-exit-current.json")
                .exists()
        );
        assert!(
            !root
                .join("out/current/broker-process-exit-history")
                .exists()
        );
    }
}

#[test]
fn real_development_cycle_joiner_uses_the_completed_owner_bundle_once() {
    let fixture = devcycle_checkout("slow");
    let root = &fixture.root;
    let child = devcycle_command(root, false).spawn().unwrap();
    wait_until(
        "development fixture entered its bounded wait",
        Duration::from_secs(20),
        || root.join("out/current/fixture-ready.json").is_file(),
    );
    let joiner = devcycle_command(root, false).spawn().unwrap();
    let owner = child.wait_with_output().unwrap();
    let joiner = joiner.wait_with_output().unwrap();
    let owner_terminal = json_at(root, evidence(&owner).last().unwrap());
    let joined = json_at(root, evidence(&joiner).last().unwrap());
    assert_eq!(owner.status.code(), Some(0), "{owner:?}\n{owner_terminal}");
    assert_eq!(joiner.status.code(), Some(0), "{joiner:?}\n{joined}");
    let bundle = devcycle_bundle(root, &owner_terminal);
    assert_eq!(joined["role"], "joiner");
    assert_eq!(
        joined["adopted_owner_terminal"]["digest"],
        bundle.terminal.digest
    );
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
}

#[test]
fn real_development_cycle_binding_failure_retains_the_active_episode_and_both_journals() {
    let fixture = devcycle_checkout("history-conflict");
    let root = &fixture.root;
    let (output, rejection) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(73), "{output:?}\n{rejection}");
    assert_eq!(
        rejection["schema"],
        "kagiroi.build_broker.development_cycle_rejection.v2"
    );
    assert_eq!(rejection["phase"], "history-binding");
    assert_eq!(
        rejection["detail"],
        "development_history_child_sample_conflict"
    );
    assert_eq!(rejection["recovery_required"], true);
    let active = json_at(root, ".git/kagiroi/build-broker/active.json");
    let owner = Path::new(active["owner_evidence_root"].as_str().unwrap());
    assert!(owner.join("publication-decision.json").is_file());
    assert!(owner.join("snapshot-publication-intent.json").is_file());
    let launch: Value =
        serde_json::from_slice(&fs::read(kagiroi_broker::native_launch::path(owner)).unwrap())
            .unwrap();
    let writer_meta = Path::new(
        launch["execution_resources"]["development_writer"]["metadata"]["path"]
            .as_str()
            .unwrap(),
    );
    assert!(
        writer_meta.is_file(),
        "unfinished snapshot must retain its signed writer claim"
    );
    assert_eq!(
        fs::metadata(writer_meta).unwrap().ino(),
        launch["execution_resources"]["development_writer"]["metadata"]["identity"]["inode"]
            .as_u64()
            .unwrap()
    );
    let terminal: Value =
        serde_json::from_slice(&fs::read(owner.join("terminal.json")).unwrap()).unwrap();
    assert_eq!(terminal["snapshot_manifest"]["required"], true);
    assert_eq!(terminal["acceptance_eligible"], false);
    assert!(
        !root
            .join("out/current/broker-process-exit-current.json")
            .exists()
    );
    assert!(
        !root
            .join(".git/kagiroi/build-broker/active-retirements-v2")
            .join(active["action_id"].as_str().unwrap())
            .exists()
    );
}

#[test]
fn development_snapshot_inspection_distinguishes_terminal_from_candidate_without_effects() {
    use kagiroi_broker::native_recovery::snapshot::inspect;
    let fixture = devcycle_checkout("history-conflict");
    let root = &fixture.root;
    let (output, _) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(73));
    let (roots, active) = validated_active(root);
    let owner = &active.owner_evidence_root;
    let original_active = fs::read(&roots.active).unwrap();
    let launch: Value =
        serde_json::from_slice(&fs::read(kagiroi_broker::native_launch::path(owner)).unwrap())
            .unwrap();
    let intent = json_at(owner, "snapshot-publication-intent.json");
    let canonical = Path::new(intent["snapshot"]["canonical_directory"].as_str().unwrap());
    let manifest = fs::read(canonical.join("cycle-manifest.json")).unwrap();
    let initial = inspect(&roots.active, &active).unwrap();
    assert_eq!(initial["required_outcome"], "finish_original_terminal");
    assert_eq!(initial["original_owner_terminal_complete"], true);
    // These are reconstructed protocol frontiers, not an actual SIGKILL run.
    for stem in [
        "terminal",
        "native-same-posix-session-diagnostic",
        "publication",
        "result",
    ] {
        let reservation = Path::new(
            launch["execution_resources"]["owner_publications"]["files"][stem]["path"]
                .as_str()
                .unwrap(),
        );
        fs::rename(owner.join(format!("{stem}.json")), reservation).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(reservation)
            .unwrap()
            .set_len(0)
            .unwrap();
        let inspection = inspect(&roots.active, &active).unwrap();
        assert_eq!(
            inspection["required_outcome"], "abort_original_snapshot",
            "{stem}"
        );
        assert_eq!(inspection["decision_present"], true);
        assert_eq!(inspection["acceptance_eligible"], false);
    }
    fs::rename(
        owner.join("publication-decision.json"),
        owner.join("retained-original-decision.json"),
    )
    .unwrap();
    let inspection = inspect(&roots.active, &active).unwrap();
    assert_eq!(inspection["decision_present"], false);
    assert_eq!(inspection["required_outcome"], "abort_original_snapshot");
    let temporary = Path::new(intent["snapshot"]["temporary_directory"].as_str().unwrap());
    fs::rename(canonical, temporary).unwrap();
    assert_eq!(
        inspect(&roots.active, &active).unwrap()["tree_path"],
        json!(temporary)
    );
    let reservation = Path::new(
        launch["execution_resources"]["owner_publications"]["files"]["result"]["path"]
            .as_str()
            .unwrap(),
    );
    fs::rename(
        reservation,
        owner.join("retained-original-empty-result.bin"),
    )
    .unwrap();
    fs::write(reservation, b"").unwrap();
    fs::set_permissions(reservation, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(inspect(&roots.active, &active).is_err());
    assert_eq!(fs::read(&roots.active).unwrap(), original_active);
    assert_eq!(
        fs::read(temporary.join("cycle-manifest.json")).unwrap(),
        manifest
    );
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
}

#[test]
fn development_snapshot_abort_preserves_original_inodes_and_resumes_known_frontiers() {
    use kagiroi_broker::{
        hostproc, native_recovery,
        scheduler::{self, LockOutcome},
    };
    use std::sync::atomic::AtomicI32;
    let fixture = devcycle_checkout("history-conflict");
    let root = &fixture.root;
    let (output, _) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(73));
    let (roots, active) = validated_active(root);
    let LockOutcome::Acquired(_lock) =
        scheduler::acquire_scheduler_interruptibly(&roots, hostproc::monotonic_ms() + 5000)
    else {
        panic!("scheduler lock");
    };
    let interrupt = AtomicI32::new(0);
    let cleanup = native_recovery::recover(&roots.active, &active, &interrupt).unwrap();
    let owner = &active.owner_evidence_root;
    let original_active = fs::read(&roots.active).unwrap();
    let intent = json_at(owner, "snapshot-publication-intent.json");
    let canonical = Path::new(intent["snapshot"]["canonical_directory"].as_str().unwrap());
    let invalidated = Path::new(
        intent["snapshot"]["invalidated_directory"]
            .as_str()
            .unwrap(),
    );
    let manifest = fs::read(canonical.join("cycle-manifest.json")).unwrap();
    let root_inode = fs::metadata(canonical).unwrap().ino();
    assert!(
        native_recovery::snapshot::recover_abort(&roots.active, &active, &cleanup, &interrupt)
            .is_err()
    );
    assert!(!owner.join("snapshot-abort-plan.json").exists());
    let launch: Value =
        serde_json::from_slice(&fs::read(kagiroi_broker::native_launch::path(owner)).unwrap())
            .unwrap();
    let reservation = Path::new(
        launch["execution_resources"]["owner_publications"]["files"]["terminal"]["path"]
            .as_str()
            .unwrap(),
    );
    let terminal_bytes = fs::read(&active.terminal_path).unwrap();
    fs::rename(&active.terminal_path, reservation).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(reservation)
        .unwrap()
        .set_len((terminal_bytes.len() / 2) as u64)
        .unwrap();
    let stems = [
        "result",
        "publication",
        "native-same-posix-session-diagnostic",
        "terminal",
    ];
    let mut originals = Vec::new();
    for stem in stems {
        let path = if stem == "terminal" {
            reservation.to_path_buf()
        } else {
            owner.join(format!("{stem}.json"))
        };
        originals.push((
            path.clone(),
            fs::read(&path).unwrap(),
            fs::metadata(&path).unwrap().ino(),
        ));
    }
    let receipt =
        native_recovery::snapshot::recover_abort(&roots.active, &active, &cleanup, &interrupt)
            .unwrap();
    let receipt_path = Path::new(receipt["path"].as_str().unwrap());
    let receipt_bytes = fs::read(receipt_path).unwrap();
    let record: Value = serde_json::from_slice(&receipt_bytes).unwrap();
    assert_eq!(record["state"], "snapshot_preserved_for_failure");
    assert_eq!(record["manifest_rewritten"], false);
    assert_eq!(record["owner_terminal_required"], true);
    assert_eq!(record["acceptance_eligible"], false);
    assert!(!canonical.exists());
    assert_eq!(fs::metadata(invalidated).unwrap().ino(), root_inode);
    assert_eq!(
        fs::read(invalidated.join("cycle-manifest.json")).unwrap(),
        manifest
    );
    for (i, stem) in stems.iter().enumerate() {
        let path = owner.join(format!("native-original-{stem}.bin"));
        assert_eq!(fs::read(&path).unwrap(), originals[i].1);
        assert_eq!(fs::metadata(&path).unwrap().ino(), originals[i].2);
        assert!(!originals[i].0.exists());
    }
    assert_eq!(
        native_recovery::snapshot::recover_abort(&roots.active, &active, &cleanup, &interrupt)
            .unwrap(),
        receipt
    );
    // Reconstructed interruption frontiers keep the original inodes. They
    // are distinct from the later real-owner signal interruption evidence.
    for preserved_prefix in [0, 2, 4] {
        fs::rename(
            receipt_path,
            owner.join(format!("retained-phase-{preserved_prefix}.json")),
        )
        .unwrap();
        fs::rename(invalidated, canonical).unwrap();
        for i in preserved_prefix..stems.len() {
            fs::rename(
                owner.join(format!("native-original-{}.bin", stems[i])),
                &originals[i].0,
            )
            .unwrap();
        }
        let replay =
            native_recovery::snapshot::recover_abort(&roots.active, &active, &cleanup, &interrupt)
                .unwrap();
        assert_eq!(replay, receipt);
        assert_eq!(fs::read(receipt_path).unwrap(), receipt_bytes);
        assert_eq!(fs::metadata(invalidated).unwrap().ino(), root_inode);
    }
    assert_eq!(fs::read(&roots.active).unwrap(), original_active);
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    let writer = Path::new(
        launch["execution_resources"]["development_writer"]["metadata"]["path"]
            .as_str()
            .unwrap(),
    );
    assert!(writer.is_file());
    assert!(owner.join("publication-decision.json").exists());
    assert!(owner.join("snapshot-publication-intent.json").exists());
    let failed = native_recovery::owner::materialize_failure(
        &roots.active,
        &active,
        &cleanup,
        &active.generation,
        &interrupt,
    )
    .unwrap();
    let result = json_at(owner, "result.json");
    assert_eq!(result["blocking_reason"], "broker_publication_fence_failed");
    assert_eq!(result["execution"]["wrapper_exit_code"], 0);
    assert_eq!(result["execution"]["exit_code"], 78);
    assert_eq!(result["child_receipt"]["verified"], true);
    let failed_terminal = failed.terminal.bytes.clone();
    let terminal = failed.terminal.json().unwrap();
    assert_eq!(terminal["verdict"]["blocked"], true);
    assert_eq!(terminal["snapshot_manifest"]["required"], false);
    assert_eq!(terminal["wrapper_capsule_custody"]["required"], false);
    assert_eq!(terminal["diagnostics"][0]["digest"], receipt["digest"]);
    assert!(failed.failure_diagnostics_match(terminal["diagnostics"].as_array().unwrap()));
    let mut foreign_diagnostics = terminal["diagnostics"].as_array().unwrap().clone();
    foreign_diagnostics[0]["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    assert!(!failed.failure_diagnostics_match(&foreign_diagnostics));
    native_recovery::owner::validate_reference(
        owner,
        &cleanup.terminal.digest,
        &active.action,
        active.epoch,
        &active.nonce,
    )
    .unwrap();
    let again = native_recovery::owner::materialize_failure(
        &roots.active,
        &active,
        &cleanup,
        &"f".repeat(64),
        &interrupt,
    )
    .unwrap();
    assert_eq!(again.terminal.bytes, failed_terminal);
    let finalized =
        native_recovery::snapshot::finalize_abort(&roots.active, &active, &cleanup, &interrupt)
            .unwrap()
            .reference();
    assert_eq!(
        finalized["owner_terminal"]["digest"],
        failed.terminal.digest
    );
    assert!(!writer.parent().unwrap().exists());
    assert!(!owner.join("publication-decision.json").exists());
    assert!(!owner.join("snapshot-publication-intent.json").exists());
    assert_eq!(
        native_recovery::snapshot::finalize_abort(&roots.active, &active, &cleanup, &interrupt)
            .unwrap()
            .reference(),
        finalized
    );
    let historical = native_recovery::owner::validate_reference(
        owner,
        &cleanup.terminal.digest,
        &active.action,
        active.epoch,
        &active.nonce,
    )
    .unwrap();
    assert_eq!(historical.terminal.bytes, failed_terminal);
    assert!(historical.unchanged());
    native_recovery::recheck_current(&roots.active, &active, &cleanup, &interrupt).unwrap();
    scheduler::retire_active(&roots, &active).unwrap();
    drop(_lock);
    // A later independent request may execute again: failed retirement is
    // valid history, never a successful semantic-flight cache entry.
    let (retry, retry_record) = run_devcycle(root, false);
    assert_eq!(retry.status.code(), Some(73), "{retry:?}\n{retry_record}");
    assert_eq!(
        retry_record["schema"],
        "kagiroi.build_broker.development_cycle_rejection.v2"
    );
    assert_eq!(retry_record["phase"], "history-binding");
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"2\n"
    );
    fs::write(invalidated.join("unknown"), b"retain unknown bytes").unwrap();
    assert!(
        native_recovery::owner::validate_reference(
            owner,
            &cleanup.terminal.digest,
            &active.action,
            active.epoch,
            &active.nonce
        )
        .is_err()
    );
    assert_eq!(
        fs::read(invalidated.join("unknown")).unwrap(),
        b"retain unknown bytes"
    );
    assert_eq!(fs::read(receipt_path).unwrap(), receipt_bytes);
}

#[test]
fn stale_development_snapshot_aborts_through_the_broker_without_replaying_cargo() {
    let fixture = devcycle_checkout("history-conflict");
    let root = &fixture.root;
    let (output, _) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(73));
    let old = json_at(root, ".git/kagiroi/build-broker/active.json");
    let owner = Path::new(old["owner_evidence_root"].as_str().unwrap());
    let launch: Value =
        serde_json::from_slice(&fs::read(kagiroi_broker::native_launch::path(owner)).unwrap())
            .unwrap();
    let reserved = Path::new(
        launch["execution_resources"]["owner_publications"]["files"]["terminal"]["path"]
            .as_str()
            .unwrap(),
    );
    // Reconstructed pre-terminal frontier, with the signed original inode.
    fs::rename(owner.join("terminal.json"), reserved).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(reserved)
        .unwrap()
        .set_len(0)
        .unwrap();
    let (recovered, adopted) = run_devcycle(root, false);
    assert_eq!(
        recovered.status.code(),
        Some(78),
        "{recovered:?}\n{adopted}"
    );
    assert_eq!(adopted["role"], "joiner");
    assert_eq!(
        adopted["verdict"]["blocking_reason"],
        "broker_publication_fence_failed"
    );
    assert_eq!(adopted["acceptance_eligible"], false);
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    assert!(!active(root).exists());
    assert!(!owner.join("publication-decision.json").exists());
    assert!(!owner.join("snapshot-publication-intent.json").exists());
    let failed = json_at(owner, "terminal.json");
    assert_eq!(
        adopted["adopted_owner_terminal"]["digest"],
        kagiroi_broker::fsio::sha256_label(&fs::read(owner.join("terminal.json")).unwrap())
    );
    assert_eq!(failed["verdict"]["blocked"], true);
    assert_eq!(
        json_at(owner, "development-writer-retirement-terminal.json")["state"],
        "original_writer_retired"
    );
    assert_eq!(
        json_at(owner, "snapshot-journal-retirement-terminal.json")["state"],
        "original_journals_retired"
    );
}

#[test]
fn development_snapshot_forward_resumes_after_writer_and_journals_are_already_retired() {
    for plan_only in [false, true] {
        let fixture = devcycle_checkout("normal");
        let root = &fixture.root;
        let (output, terminal) = run_devcycle(root, plan_only);
        assert_eq!(output.status.code(), Some(0), "{output:?}\n{terminal}");
        let bundle = devcycle_bundle(root, &terminal);
        let original_terminal = bundle.terminal.bytes.clone();
        let original_manifest = bundle.manifest.bytes.clone();
        let action = terminal["action_id"].as_str().unwrap();
        let retired = root
            .join(".git/kagiroi/build-broker/active-retirements-v2")
            .join(action);
        // Reconstruct only the last retirement boundary using the original
        // Active inode. The separate SIGKILL test observes an actual interruption.
        for _ in 0..2 {
            let paths = fs::read_dir(&retired)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect::<Vec<_>>();
            assert_eq!(paths.len(), 1);
            fs::rename(&paths[0], active(root)).unwrap();
            let (resumed, adopted) = run_devcycle(root, plan_only);
            assert_eq!(resumed.status.code(), Some(0), "{resumed:?}\n{adopted}");
            assert_eq!(adopted["role"], "joiner");
            assert_eq!(
                adopted["adopted_owner_terminal"]["digest"],
                bundle.terminal.digest
            );
            assert!(!active(root).exists());
            assert_eq!(fs::read(&bundle.terminal.path).unwrap(), original_terminal);
            assert_eq!(fs::read(&bundle.manifest.path).unwrap(), original_manifest);
            assert_eq!(
                fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
                b"1\n"
            );
        }
    }
}

fn stop_snapshot_owner(
    root: &Path,
    scratch: &Path,
    trigger: &str,
) -> (
    ProcessCleanup,
    kagiroi_broker::hostproc::Observation,
    PathBuf,
) {
    stop_development_owner_when(root, scratch, |owner| owner.join(trigger).is_file())
}

fn stop_development_owner_when(
    root: &Path,
    scratch: &Path,
    ready: impl FnMut(&Path) -> bool,
) -> (
    ProcessCleanup,
    kagiroi_broker::hostproc::Observation,
    PathBuf,
) {
    stop_development_owner_command_when(root, scratch, devcycle_command(root, false), ready)
}

fn stop_development_owner_command_when(
    root: &Path,
    scratch: &Path,
    mut command: Command,
    mut ready: impl FnMut(&Path) -> bool,
) -> (
    ProcessCleanup,
    kagiroi_broker::hostproc::Observation,
    PathBuf,
) {
    use kagiroi_broker::{hostproc, protected_data as data};
    let log = fs::File::create(scratch.join("snapshot-owner.log")).unwrap();
    let owner = command
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let mut processes = ProcessCleanup {
        owner: Some(owner),
        birth: None,
    };
    let pid = processes.owner.as_ref().unwrap().id() as i32;
    let birth = hostproc::observe(pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let owner_path = loop {
        if let Some(value) = fs::read(active(root))
            .ok()
            .and_then(|b| data::unique_json(&b).ok())
        {
            if let Some(path) = value["owner_evidence_root"].as_str() {
                break PathBuf::from(path);
            }
        }
        assert!(
            Instant::now() < deadline,
            "snapshot owner did not publish ActiveV2"
        );
        assert!(
            processes
                .owner
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_none()
        );
        std::thread::sleep(Duration::from_micros(200));
    };
    loop {
        if ready(&owner_path) {
            assert!(hostproc::signal_observed(&birth, libc::SIGSTOP).unwrap());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "development owner did not reach the selected frontier"
        );
        assert!(
            processes
                .owner
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_none(),
            "snapshot owner completed before stop"
        );
        std::thread::sleep(Duration::from_micros(200));
    }
    loop {
        let mut status = 0;
        // SAFETY: this is the unreaped direct child; the wait is nonblocking.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG | libc::WUNTRACED) };
        assert!(result >= 0);
        if result == pid {
            assert!(libc::WIFSTOPPED(status));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "snapshot SIGSTOP was not observed"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(active(root).is_file());
    assert!(
        !owner_path
            .join("development-writer-retirement-terminal.json")
            .exists()
    );
    (processes, birth, owner_path)
}

#[test]
fn development_copy_sigkill_preserves_partial_originals_and_known_child_exit() {
    use kagiroi_broker::{fsio, native_recovery, protected_data as data};
    use std::os::unix::process::ExitStatusExt;
    let fixture = devcycle_checkout("copy-large");
    let root = &fixture.root;
    let relative = "preflight/large-copy-fixture.bin";
    let node_name = format!(
        "snapshot-preparation-node-{}.json",
        fsio::sha256_hex(relative.as_bytes())
    );
    let (mut processes, birth, owner) =
        stop_development_owner_when(root, &fixture.scratch, |owner| {
            let Some(node) = fs::read(owner.join(&node_name))
                .ok()
                .and_then(|bytes| data::unique_json(&bytes).ok())
            else {
                return false;
            };
            let Some(path) = node["binding"]["path"].as_str() else {
                return false;
            };
            fs::metadata(path).is_ok_and(|m| m.len() > 0 && m.len() < 64 << 20)
        });
    let (roots, episode) = validated_active(root);
    let preparation = json_at(
        root,
        owner.join("snapshot-preparation.json").to_str().unwrap(),
    );
    let temporary = Path::new(preparation["temporary"].as_str().unwrap());
    let invalidated = Path::new(preparation["invalidated"].as_str().unwrap());
    let original_root_inode = fs::metadata(temporary).unwrap().ino();
    let original_file_inode = fs::metadata(temporary.join(relative)).unwrap().ino();
    let partial = fs::read(temporary.join(relative)).unwrap();
    assert!(!partial.is_empty() && partial.len() < 64 << 20);
    assert!(partial.iter().all(|byte| *byte == 0x5a));
    assert!(!owner.join("snapshot-publication-intent.json").exists());
    let evidence_base = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&evidence_base).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix("prepared-copy-sigkill.")
        .tempdir_in(evidence_base)
        .unwrap()
        .keep();
    let mut artifacts = Vec::new();
    for (name, bytes) in [
        ("original-active.json", fs::read(&roots.active).unwrap()),
        (
            "original-preparation.json",
            fs::read(owner.join("snapshot-preparation.json")).unwrap(),
        ),
        (
            "original-allocation.json",
            fs::read(owner.join(&node_name)).unwrap(),
        ),
        (
            "original-supervision.json",
            fs::read(owner.join("native-process-supervision-v1/supervision-terminal.json"))
                .unwrap(),
        ),
        ("original-partial.bin", partial.clone()),
    ] {
        artifacts
            .push(json!({"path":name,"digest":fsio::sha256_label(&bytes),"byte_len":bytes.len()}));
        fs::write(artifact.join(name), bytes).unwrap();
    }
    let mut process = processes.owner.take().unwrap();
    process.kill().unwrap();
    let status = process.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let (recovered, adopted) = run_devcycle(root, false);
    fs::write(artifact.join("recovery.stdout"), &recovered.stdout).unwrap();
    fs::write(artifact.join("recovery.stderr"), &recovered.stderr).unwrap();
    let result = fs::read(owner.join("result.json"))
        .ok()
        .and_then(|bytes| data::unique_json(&bytes).ok())
        .unwrap_or(Value::Null);
    for name in [
        "development-interruption-plan.json",
        "development-interruption.json",
        "recovery-owner-plan.json",
        "result.json",
        "terminal.json",
        "development-writer-retirement-terminal.json",
    ] {
        if let Ok(bytes) = fs::read(owner.join(name)) {
            artifacts.push(
                json!({"path":name,"digest":fsio::sha256_label(&bytes),"byte_len":bytes.len()}),
            );
            fs::write(artifact.join(name), bytes).unwrap();
        }
    }
    let witness = json!({"schema":"kagiroi.broker.test.prepared_copy_sigkill.v1",
        "owner_pid":episode.pid,"owner_start_token":birth.start_token,"exit_signal":status.signal(),
        "original_root_inode":original_root_inode,"original_file_inode":original_file_inode,
        "partial_bytes":partial.len(),"snapshot_intent_present":false,"artifacts":artifacts,
        "recovery_exit":recovered.status.code(),"adoption":adopted,
        "reported_wrapper_exit":result["execution"]["wrapper_exit_code"],
        "known_exit_preserved":result["execution"]["wrapper_exit_code"] == 0,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    fs::write(artifact.join("witness.json"), data::encode(&witness)).unwrap();
    eprintln!(
        "actual prepared-copy SIGKILL evidence={}",
        artifact.display()
    );
    assert_eq!(
        recovered.status.code(),
        Some(78),
        "{recovered:?}\n{adopted}; artifact={}",
        artifact.display()
    );
    assert_eq!(adopted["role"], "joiner");
    assert!(!active(root).exists());
    assert!(!temporary.exists());
    assert_eq!(
        fs::metadata(invalidated).unwrap().ino(),
        original_root_inode
    );
    assert_eq!(
        fs::metadata(invalidated.join(relative)).unwrap().ino(),
        original_file_inode
    );
    assert_eq!(fs::read(invalidated.join(relative)).unwrap(), partial);
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    assert!(
        native_recovery::owner::validate(&episode, None)
            .unwrap()
            .unchanged()
    );
    assert_eq!(result["execution"]["wrapper_exit_code"], 0);
    assert_eq!(result["child_receipt"]["verified"], true);
    assert_eq!(result["acceptance_eligible"], false);
    assert!(
        !root
            .join("out/current/broker-process-exit-current.json")
            .exists()
    );
    // A changed current policy is not the original producer's policy. The
    // normal reader rejects it; the failed historical chain is independently
    // bound to the exact original prebound and cannot gain success authority.
    let custody_path = owner.join("native-process-supervision-v1/supervision-terminal.json");
    let custody_digest = fsio::sha256_label(&fs::read(&custody_path).unwrap());
    let policy_path = root.join("xtask/support/broker-policy.v1.json");
    let mut policy_bytes = fs::read(&policy_path).unwrap();
    policy_bytes.push(b'\n');
    fs::write(&policy_path, &policy_bytes).unwrap();
    assert!(
        kagiroi_broker::native_supervision::validate(
            root,
            &owner,
            &custody_digest,
            &episode.action,
            episode.epoch,
            &episode.nonce
        )
        .is_err()
    );
    assert!(
        native_recovery::owner::validate(&episode, None)
            .unwrap()
            .unchanged()
    );
    let mut tampered = result.clone();
    tampered["execution"]["wrapper_exit_code"] = json!(1);
    fs::write(owner.join("result.json"), data::encode(&tampered)).unwrap();
    assert!(native_recovery::owner::validate(&episode, None).is_err());
}

#[test]
fn development_copy_rejects_an_allocation_rebound_before_first_recovery() {
    use kagiroi_broker::{fsio, protected_data as data};
    let fixture = devcycle_checkout("copy-large");
    let root = &fixture.root;
    let relative = "preflight/large-copy-fixture.bin";
    let node_name = format!(
        "snapshot-preparation-node-{}.json",
        fsio::sha256_hex(relative.as_bytes())
    );
    let (mut processes, _, owner) = stop_development_owner_when(root, &fixture.scratch, |owner| {
        let Some(node) = fs::read(owner.join(&node_name))
            .ok()
            .and_then(|bytes| data::unique_json(&bytes).ok())
        else {
            return false;
        };
        let Some(path) = node["binding"]["path"].as_str() else {
            return false;
        };
        fs::metadata(path).is_ok_and(|m| m.len() > 0 && m.len() < 64 << 20)
    });
    let original_active = fs::read(active(root)).unwrap();
    let launch: Value =
        serde_json::from_slice(&fs::read(kagiroi_broker::native_launch::path(&owner)).unwrap())
            .unwrap();
    let writer_path = PathBuf::from(
        launch["execution_resources"]["development_writer"]["metadata"]["path"]
            .as_str()
            .unwrap(),
    );
    let original_writer = fs::read(&writer_path).unwrap();
    let writer_inode = fs::metadata(&writer_path).unwrap().ino();
    let preparation = json_at(
        root,
        owner.join("snapshot-preparation.json").to_str().unwrap(),
    );
    let node_path = owner.join(&node_name);
    let original_node = fs::read(&node_path).unwrap();
    let mut node = data::unique_json(&original_node).unwrap();
    let path = PathBuf::from(node["binding"]["path"].as_str().unwrap());
    let original_bytes = fs::read(&path).unwrap();
    let original_inode = fs::metadata(&path).unwrap().ino();
    let saved = owner.join("original-partial-copy.bin");
    fs::rename(&path, &saved).unwrap();
    fs::write(&path, &original_bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let foreign = fs::metadata(&path).unwrap();
    assert_ne!(foreign.ino(), original_inode);
    node["binding"]["identity"] = json!({"device":foreign.dev(),"inode":foreign.ino(),"uid":foreign.uid(),"mode":foreign.mode() & 0o7777});
    node["binding"]["created_unix_ns"] = json!(
        u64::try_from(
            foreign
                .created()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
        .unwrap()
    );
    fs::write(&node_path, data::encode(&node)).unwrap();
    processes.stop_owner();
    let (recovered, terminal) = run_devcycle(root, false);
    let invalidated = Path::new(preparation["invalidated"].as_str().unwrap());
    let accepted_foreign =
        fs::metadata(invalidated.join(relative)).is_ok_and(|m| m.ino() == foreign.ino());
    let evidence_base = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&evidence_base).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix("prepared-allocation-rebind.")
        .tempdir_in(evidence_base)
        .unwrap()
        .keep();
    let mut artifacts = Vec::new();
    for (name, bytes) in [
        ("original-active.json", original_active.clone()),
        ("original-allocation.json", original_node),
        ("rebound-allocation.json", data::encode(&node)),
        ("original-preparation.json", data::encode(&preparation)),
        ("recovery.stdout", recovered.stdout.clone()),
        ("recovery.stderr", recovered.stderr.clone()),
    ] {
        artifacts
            .push(json!({"path":name,"digest":fsio::sha256_label(&bytes),"byte_len":bytes.len()}));
        fs::write(artifact.join(name), bytes).unwrap();
    }
    let witness = json!({"schema":"kagiroi.broker.test.prepared_allocation_rebind.v1",
        "original_inode":original_inode,"foreign_inode":foreign.ino(),"same_original_bytes":true,
        "recovery_exit":recovered.status.code(),"foreign_allocation_accepted":accepted_foreign,
        "active_present":active(root).exists(),"terminal":terminal,"artifacts":artifacts,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    fs::write(artifact.join("witness.json"), data::encode(&witness)).unwrap();
    eprintln!("prepared allocation-rebind evidence={}", artifact.display());
    assert_eq!(
        recovered.status.code(),
        Some(73),
        "{recovered:?}\n{terminal}; artifact={}",
        artifact.display()
    );
    assert!(!accepted_foreign);
    assert_eq!(fs::read(active(root)).unwrap(), original_active);
    assert_eq!(fs::read(&path).unwrap(), original_bytes);
    assert_eq!(fs::metadata(&path).unwrap().ino(), foreign.ino());
    assert_eq!(fs::read(&node_path).unwrap(), data::encode(&node));
    assert_eq!(fs::read(&writer_path).unwrap(), original_writer);
    assert_eq!(fs::metadata(&writer_path).unwrap().ino(), writer_inode);
    assert!(!owner.join("development-interruption-plan.json").exists());
    assert_eq!(fs::metadata(saved).unwrap().ino(), original_inode);
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
}

#[test]
fn development_partial_copy_recovery_reenters_frozen_plan_and_record_frontiers() {
    use kagiroi_broker::{
        fsio, hostproc, native_recovery, protected_data as data,
        scheduler::{self, LockOutcome},
    };
    use std::sync::atomic::AtomicI32;
    let fixture = devcycle_checkout("copy-large");
    let root = &fixture.root;
    let relative = "preflight/large-copy-fixture.bin";
    let node_name = format!(
        "snapshot-preparation-node-{}.json",
        fsio::sha256_hex(relative.as_bytes())
    );
    let (mut processes, _, owner) = stop_development_owner_when(root, &fixture.scratch, |owner| {
        fs::read(owner.join(&node_name))
            .ok()
            .and_then(|bytes| data::unique_json(&bytes).ok())
            .and_then(|node| node["binding"]["path"].as_str().map(PathBuf::from))
            .is_some_and(|path| fs::metadata(path).is_ok_and(|m| m.len() > 0 && m.len() < 64 << 20))
    });
    let (roots, episode) = validated_active(root);
    let original_active = fs::read(&roots.active).unwrap();
    let preparation = json_at(&owner, "snapshot-preparation.json");
    let temporary = PathBuf::from(preparation["temporary"].as_str().unwrap());
    let invalidated = PathBuf::from(preparation["invalidated"].as_str().unwrap());
    let partial = fs::read(temporary.join(relative)).unwrap();
    let original_inode = fs::metadata(temporary.join(relative)).unwrap().ino();
    processes.stop_owner();
    let LockOutcome::Acquired(_lock) =
        scheduler::acquire_scheduler_interruptibly(&roots, hostproc::monotonic_ms() + 5000)
    else {
        panic!("scheduler lock");
    };
    let interrupt = AtomicI32::new(0);
    let cleanup = native_recovery::recover(&roots.active, &episode, &interrupt).unwrap();
    let recover = || {
        native_recovery::snapshot::unpublished::recover_owner(
            &roots.active,
            &episode,
            &cleanup,
            &episode.generation,
            &interrupt,
        )
    };
    recover().unwrap().require_current_closed().unwrap();
    let terminal = fs::read(&episode.terminal_path).unwrap();
    let plan_name = "development-interruption-plan.json";
    let record_name = "development-interruption.json";
    let plan = fs::read(owner.join(plan_name)).unwrap();
    let record = fs::read(owner.join(record_name)).unwrap();
    let mut frontiers = Vec::new();
    // Reconstructed legal link frontiers use the same original inodes and
    // bytes. The distinct SIGKILL test covers an actual producer interruption.
    for name in [plan_name, record_name] {
        for (suffix, linked) in [
            ("write", false),
            ("write", true),
            ("stage", false),
            ("stage", true),
        ] {
            let path = owner.join(name);
            let stage = owner.join(format!(".{name}.stage"));
            let write = owner.join(format!(".{name}.write"));
            let before_inode = fs::metadata(&path).unwrap().ino();
            if suffix == "write" {
                fs::rename(&path, &write).unwrap();
                if linked {
                    fs::hard_link(&write, &stage).unwrap();
                }
            } else {
                fs::rename(&path, &stage).unwrap();
                if linked {
                    fs::hard_link(&stage, &path).unwrap();
                }
            }
            recover().unwrap().require_current_closed().unwrap();
            assert_eq!(fs::metadata(&path).unwrap().ino(), before_inode);
            assert!(!write.exists() && !stage.exists());
            assert_eq!(fs::read(owner.join(plan_name)).unwrap(), plan);
            assert_eq!(fs::read(owner.join(record_name)).unwrap(), record);
            assert_eq!(fs::read(&episode.terminal_path).unwrap(), terminal);
            assert_eq!(fs::read(invalidated.join(relative)).unwrap(), partial);
            assert_eq!(
                fs::metadata(invalidated.join(relative)).unwrap().ino(),
                original_inode
            );
            frontiers.push(json!({"record":name,"frontier":suffix,"linked":linked,"original_inode_preserved":true}));
        }
    }
    assert!(!temporary.exists());
    let mut changed = partial.clone();
    changed[0] ^= 1;
    fs::write(invalidated.join(relative), &changed).unwrap();
    assert!(
        recover().is_err(),
        "a frozen plan cannot recapture changed partial bytes"
    );
    assert_eq!(fs::read(invalidated.join(relative)).unwrap(), changed);
    assert_eq!(fs::read(&roots.active).unwrap(), original_active);
    assert_eq!(fs::read(&episode.terminal_path).unwrap(), terminal);
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    let base = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&base).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix("prepared-copy-reentry.")
        .tempdir_in(base)
        .unwrap()
        .keep();
    let mut artifacts = Vec::new();
    for (name, bytes) in [
        (plan_name, plan),
        (record_name, record),
        ("original-terminal.json", terminal),
    ] {
        artifacts.push(json!({"path":name,"digest":fsio::sha256_label(&bytes)}));
        fs::write(artifact.join(name), bytes).unwrap();
    }
    fs::write(artifact.join("witness.json"), data::encode(&json!({
        "schema":"kagiroi.broker.test.prepared_copy_reentry.v1","frontiers":frontiers,"artifacts":artifacts,
        "recapture_rejected":true,"active_preserved":true,"workload_executions":1,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false
    }))).unwrap();
    eprintln!("prepared copy reentry evidence={}", artifact.display());
}

#[test]
fn development_preparation_conflict_preserves_writer_and_foreign_record() {
    use kagiroi_broker::{hostproc, native_launch};
    let fixture = devcycle_checkout("slow");
    let root = &fixture.root;
    let ready = root.join("out/current/fixture-ready.json");
    let (mut processes, birth, owner) =
        stop_snapshot_owner(root, &fixture.scratch, ready.to_str().unwrap());
    let (roots, episode) = validated_active(root);
    let original_active = fs::read(&roots.active).unwrap();
    let prebound =
        native_launch::read_prebound(&owner, &episode.action, episode.epoch, &episode.nonce)
            .unwrap();
    let launch = native_launch::read_launch(&owner, &prebound).unwrap();
    processes.birth = Some(launch.birth.clone());
    let resources = launch.resources.value();
    let writer = Path::new(
        resources["development_writer"]["metadata"]["path"]
            .as_str()
            .unwrap(),
    );
    let writer_bytes = fs::read(writer).unwrap();
    let writer_inode = fs::metadata(writer).unwrap().ino();
    let foreign = owner.join("snapshot-preparation.json");
    let foreign_bytes = b"{\"foreign\":true}\n";
    fs::write(&foreign, foreign_bytes).unwrap();
    fs::set_permissions(&foreign, fs::Permissions::from_mode(0o600)).unwrap();
    let foreign_inode = fs::metadata(&foreign).unwrap().ino();
    assert!(hostproc::signal_observed(&birth, libc::SIGCONT).unwrap());
    let status = processes.owner.take().unwrap().wait().unwrap();
    assert_eq!(status.code(), Some(73));
    let rejection = json_at(
        root,
        owner
            .join("development-cycle-snapshot-rejection.json")
            .to_str()
            .unwrap(),
    );
    assert_eq!(rejection["phase"], "snapshot");
    assert_eq!(rejection["detail"], "snapshot_preparation_already_started");
    assert_eq!(rejection["recovery_required"], true);
    assert_eq!(fs::read(&roots.active).unwrap(), original_active);
    assert_eq!(fs::metadata(writer).unwrap().ino(), writer_inode);
    assert_eq!(fs::read(writer).unwrap(), writer_bytes);
    assert_eq!(fs::metadata(&foreign).unwrap().ino(), foreign_inode);
    assert_eq!(fs::read(&foreign).unwrap(), foreign_bytes);
    assert!(
        !owner
            .join("development-writer-retirement-terminal.json")
            .exists()
    );
    assert!(!owner.join("snapshot-publication-intent.json").exists());
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    let (retry, _) = run_devcycle(root, false);
    assert!(!retry.status.success());
    assert_eq!(fs::read(&roots.active).unwrap(), original_active);
    assert_eq!(fs::read(writer).unwrap(), writer_bytes);
    assert_eq!(fs::read(&foreign).unwrap(), foreign_bytes);
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
}

#[test]
fn failed_development_owner_preserves_its_writer_when_active_retirement_stops() {
    let fixture = devcycle_checkout("unowned-slow");
    let root = &fixture.root;
    let marker = root.join("out/current/fixture-ready.json");
    let child = devcycle_command(root, false)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    while !marker.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(marker.is_file());
    let (roots, episode) = validated_active(root);
    let writer = roots
        .base_dir
        .join("artifact-writers")
        .join(format!(
            "{}.lock",
            episode.value["result_seed"]["artifact_writer"]["path_digest"]
                .as_str()
                .unwrap()
        ))
        .join("meta.json");
    let original = fs::read(&writer).unwrap();
    // An unavailable publication destination models an I/O error on this
    // fixture. Neither the owner nor the test modifies the original writer.
    let destination = roots
        .active_retirements
        .join("active-retirement.pending.json.write");
    fs::create_dir(&destination).unwrap();
    let status = child.wait_with_output().unwrap().status;
    assert_eq!(status.code(), Some(73));
    assert!(roots.active.is_file());
    assert_eq!(fs::read(&writer).unwrap(), original);
    let terminal = json_at(root, episode.terminal_path.to_str().unwrap());
    assert_eq!(terminal["verdict"]["blocked"], true);
    assert_eq!(terminal["acceptance_eligible"], false);
}

#[test]
fn development_owner_sigkill_before_snapshot_retains_signed_root_and_retires_writer() {
    use kagiroi_broker::{fsio, hostproc, native_launch, native_recovery, protected_data as data};
    use std::os::unix::process::ExitStatusExt;
    let fixture = devcycle_checkout("slow");
    let root = &fixture.root;
    let ready = root.join("out/current/fixture-ready.json");
    let (mut processes, birth, owner) =
        stop_snapshot_owner(root, &fixture.scratch, ready.to_str().unwrap());
    let (roots, episode) = validated_active(root);
    let prebound =
        native_launch::read_prebound(&owner, &episode.action, episode.epoch, &episode.nonce)
            .unwrap();
    let launch = native_launch::read_launch(&owner, &prebound).unwrap();
    processes.birth = Some(launch.birth.clone());
    let resources = launch.resources.value();
    let reservation = Path::new(resources["development_snapshot"]["path"].as_str().unwrap());
    let original_inode = fs::metadata(reservation).unwrap().ino();
    assert_eq!(fs::read_dir(reservation).unwrap().count(), 0);
    assert!(!owner.join("snapshot-publication-intent.json").exists());
    assert!(!owner.join("terminal.json").exists());
    let original_active = fs::read(&roots.active).unwrap();
    let mut process = processes.owner.take().unwrap();
    process.kill().unwrap();
    let status = process.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let (recovered, adopted) = run_devcycle(root, false);
    assert_eq!(
        recovered.status.code(),
        Some(78),
        "{recovered:?}\n{adopted}"
    );
    assert_eq!(adopted["role"], "joiner");
    assert_eq!(
        adopted["verdict"]["blocking_reason"],
        "stale_owner_process_exit"
    );
    assert!(!active(root).exists());
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    assert_eq!(fs::metadata(reservation).unwrap().ino(), original_inode);
    assert_eq!(fs::read_dir(reservation).unwrap().count(), 0);
    assert!(
        hostproc::session_members(launch.birth.session_id, &[])
            .unwrap()
            .is_empty()
    );
    let chain = native_recovery::owner::validate(&episode, None).unwrap();
    assert!(chain.unchanged());
    let result: Value =
        serde_json::from_slice(&fs::read(owner.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["execution"]["wrapper_exit_code"], Value::Null);
    assert_eq!(result["child_receipt"]["verified"], false);
    assert_eq!(result["acceptance_eligible"], false);
    assert!(
        !root
            .join("out/current/broker-process-exit-current.json")
            .exists()
    );
    let evidence_base = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&evidence_base).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix("development-unpublished-sigkill.")
        .tempdir_in(evidence_base)
        .unwrap();
    let mut records = vec![("original-active.json", original_active)];
    for name in [
        "development-interruption.json",
        "recovery-owner-plan.json",
        "result.json",
        "terminal.json",
        "development-writer-retirement-plan.json",
        "development-writer-retirement-terminal.json",
    ] {
        records.push((name, fs::read(owner.join(name)).unwrap()));
    }
    let mut artifacts = Vec::new();
    for (name, bytes) in records {
        artifacts
            .push(json!({"path":name,"digest":fsio::sha256_label(&bytes),"byte_len":bytes.len()}));
        fs::write(artifact.path().join(name), bytes).unwrap();
    }
    let witness = json!({"schema":"kagiroi.broker.test.development_unpublished_sigkill.v1",
        "owner_pid":episode.pid,"owner_start_token":birth.start_token,"signal":"SIGKILL",
        "exit_signal":status.signal(),"original_snapshot_root_inode":original_inode,
        "snapshot_intent_present":false,"child_exit_observed":false,"artifacts":artifacts,
        "workload_replayed":false,"adoption":adopted,"role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    fs::write(artifact.path().join("witness.json"), data::encode(&witness)).unwrap();
    eprintln!(
        "actual development interruption SIGKILL evidence={}",
        artifact.keep().display()
    );
    // A foreign entry in the retained signed root cannot become a historical
    // closure merely because its enclosing directory still has the right inode.
    fs::write(
        reservation.join("foreign-entry"),
        b"preserve this foreign output",
    )
    .unwrap();
    assert!(native_recovery::owner::validate(&episode, None).is_err());
    assert_eq!(
        fs::read(reservation.join("foreign-entry")).unwrap(),
        b"preserve this foreign output"
    );
}

#[test]
fn development_snapshot_owner_sigkill_after_history_plan_finishes_without_replaying_cargo() {
    use kagiroi_broker::{fsio, protected_data as data};
    use std::os::unix::process::ExitStatusExt;
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (mut processes, birth, owner_path) =
        stop_snapshot_owner(root, &fixture.scratch, "development-history-plan.json");
    let pid = processes.owner.as_ref().unwrap().id() as i32;
    let plan_path = owner_path.join("development-history-plan.json");
    let original_active = fs::read(active(root)).unwrap();
    let original_plan = fs::read(&plan_path).unwrap();
    let original_terminal = fs::read(owner_path.join("terminal.json")).unwrap();
    let terminal_value = data::unique_json(&original_terminal).unwrap();
    let original_bundle = devcycle_bundle(root, &terminal_value);
    let original_manifest = original_bundle.manifest.bytes.clone();
    let mut owner = processes.owner.take().unwrap();
    owner.kill().unwrap();
    let status = owner.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let (resumed, adopted) = run_devcycle(root, false);
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "{resumed:?}\n{adopted}; fixture={}",
        fixture.scratch.display()
    );
    assert_eq!(adopted["role"], "joiner");
    assert_eq!(
        adopted["adopted_owner_terminal"]["digest"],
        original_bundle.terminal.digest
    );
    assert_eq!(
        fs::read(owner_path.join("terminal.json")).unwrap(),
        original_terminal
    );
    assert_eq!(fs::read(&plan_path).unwrap(), original_plan);
    assert_eq!(
        fs::read(&original_bundle.manifest.path).unwrap(),
        original_manifest
    );
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    assert!(!active(root).exists());
    assert_eq!(
        json_at(&owner_path, "snapshot-forward-terminal.json")["state"],
        "original_terminal_finished"
    );
    let evidence_base = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&evidence_base).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix("snapshot-history-sigkill.")
        .tempdir_in(evidence_base)
        .unwrap();
    let mut artifacts = Vec::new();
    let mut records = vec![
        ("original-active.json", original_active),
        ("original-history-plan.json", original_plan),
        ("original-owner-terminal.json", original_terminal),
        ("original-manifest.json", original_manifest),
    ];
    for name in [
        "snapshot-forward-plan.json",
        "snapshot-forward-terminal.json",
        "development-history-terminal.json",
        "development-writer-retirement-terminal.json",
        "snapshot-journal-retirement-terminal.json",
    ] {
        records.push((name, fs::read(owner_path.join(name)).unwrap()));
    }
    for (name, bytes) in records {
        artifacts
            .push(json!({"path":name,"digest":fsio::sha256_label(&bytes),"byte_len":bytes.len()}));
        fs::write(artifact.path().join(name), bytes).unwrap();
    }
    let witness = json!({"schema":"kagiroi.broker.test.snapshot_history_sigkill.v1","owner_pid":pid,"owner_start_token":birth.start_token,
        "signal":"SIGKILL","exit_signal":status.signal(),"terminal_present_at_stop":true,"writer_retired_at_stop":false,
        "artifacts":artifacts,"adoption":adopted,"workload_replayed":false,"role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    fs::write(artifact.path().join("witness.json"), data::encode(&witness)).unwrap();
    eprintln!(
        "actual snapshot history SIGKILL evidence={}",
        artifact.keep().display()
    );
}

#[test]
fn development_snapshot_owner_sigkill_before_terminal_aborts_without_replaying_cargo() {
    use kagiroi_broker::{fsio, native_recovery, protected_data as data};
    use std::os::unix::process::ExitStatusExt;
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (mut processes, birth, owner) =
        stop_snapshot_owner(root, &fixture.scratch, "snapshot-publication-intent.json");
    let pid = processes.owner.as_ref().unwrap().id() as i32;
    let (roots, episode) = validated_active(root);
    let inspected = native_recovery::snapshot::inspect(&roots.active, &episode).unwrap();
    assert_eq!(
        inspected["required_outcome"], "abort_original_snapshot",
        "{inspected}"
    );
    assert_eq!(inspected["original_owner_terminal_complete"], false);
    let intent_bytes = fs::read(owner.join("snapshot-publication-intent.json")).unwrap();
    let intent = data::unique_json(&intent_bytes).unwrap();
    let tree = Path::new(inspected["tree_path"].as_str().unwrap());
    let manifest = fs::read(tree.join("cycle-manifest.json")).unwrap();
    let original_tree_inode = fs::metadata(tree).unwrap().ino();
    let original_active = fs::read(&roots.active).unwrap();
    let mut process = processes.owner.take().unwrap();
    process.kill().unwrap();
    let status = process.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let (recovered, adopted) = run_devcycle(root, false);
    assert_eq!(
        recovered.status.code(),
        Some(78),
        "{recovered:?}\n{adopted}; fixture={}",
        fixture.scratch.display()
    );
    assert_eq!(adopted["role"], "joiner");
    assert_eq!(
        adopted["verdict"]["blocking_reason"],
        "broker_publication_fence_failed"
    );
    assert!(!active(root).exists());
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    let invalidated = Path::new(
        intent["snapshot"]["invalidated_directory"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(
        fs::metadata(invalidated).unwrap().ino(),
        original_tree_inode
    );
    assert_eq!(
        fs::read(invalidated.join("cycle-manifest.json")).unwrap(),
        manifest
    );
    assert!(
        !root
            .join("out/current/broker-process-exit-current.json")
            .exists()
    );
    let evidence_base = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&evidence_base).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix("snapshot-abort-sigkill.")
        .tempdir_in(evidence_base)
        .unwrap();
    let mut records = vec![
        ("original-active.json", original_active),
        ("original-intent.json", intent_bytes),
        ("original-manifest.json", manifest),
    ];
    for name in [
        "snapshot-abort-plan.json",
        "snapshot-abort-terminal.json",
        "terminal.json",
        "development-writer-retirement-terminal.json",
        "snapshot-journal-retirement-terminal.json",
    ] {
        records.push((name, fs::read(owner.join(name)).unwrap()));
    }
    let mut artifacts = Vec::new();
    for (name, bytes) in records {
        artifacts
            .push(json!({"path":name,"digest":fsio::sha256_label(&bytes),"byte_len":bytes.len()}));
        fs::write(artifact.path().join(name), bytes).unwrap();
    }
    let witness = json!({"schema":"kagiroi.broker.test.snapshot_abort_sigkill.v1","owner_pid":pid,"owner_start_token":birth.start_token,
        "signal":"SIGKILL","exit_signal":status.signal(),"original_owner_terminal_complete":false,"inspection":inspected,
        "original_tree_inode":original_tree_inode,"artifacts":artifacts,"adoption":adopted,"workload_replayed":false,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    fs::write(artifact.path().join("witness.json"), data::encode(&witness)).unwrap();
    eprintln!(
        "actual snapshot abort SIGKILL evidence={}",
        artifact.keep().display()
    );
}

#[test]
fn real_development_cycle_preserves_typed_blockers_and_rejects_invalid_closeout() {
    for (mode, reason) in [
        ("typed-block", "IMPACT_NOT_ACCEPTED"),
        (
            "unowned",
            "DEVELOPMENT_CYCLE_CURRENT_OWNER_CLOSEOUT_MISSING_OR_INVALID",
        ),
        (
            "missing-cycle",
            "DEVELOPMENT_CYCLE_CURRENT_OWNER_CLOSEOUT_MISSING_OR_INVALID",
        ),
        ("missing-slo", "DEVELOPMENT_CYCLE_SLO_MISSING_OR_MALFORMED"),
        (
            "slow-exit",
            "DEVELOPMENT_CYCLE_CURRENT_TERMINAL_EXIT_EXCEEDED_OR_MISSING",
        ),
        ("plan-invalid", "DEVELOPMENT_CYCLE_PLAN_INVALID"),
    ] {
        let fixture = devcycle_checkout(mode);
        let root = &fixture.root;
        let (output, terminal) = run_devcycle(root, mode == "plan-invalid");
        assert_eq!(
            output.status.code(),
            Some(78),
            "{mode}: {output:?}\n{terminal}"
        );
        assert_eq!(
            terminal["verdict"]["blocking_reason"], reason,
            "{mode}: {terminal}"
        );
        assert_eq!(terminal["snapshot_manifest"]["required"], false);
        assert!(
            !root
                .join("out/current/broker-process-exit-current.json")
                .exists()
        );
    }
}

#[test]
fn real_development_cycle_accepts_only_clean_fixed_output_transitions() {
    for mode in ["generated", "dirty-generated", "unrelated-source"] {
        let fixture = devcycle_checkout(mode);
        let root = &fixture.root;
        if mode == "dirty-generated" {
            fs::write(
                root.join(kagiroi_broker::docgen::OUTPUTS[0]),
                b"dirty user generated preimage\n",
            )
            .unwrap();
        }
        let (output, terminal) = run_devcycle(root, false);
        if mode == "generated" {
            assert_eq!(
                output.status.code(),
                Some(0),
                "{mode}: {output:?}\n{terminal}"
            );
            let bundle = devcycle_bundle(root, &terminal);
            assert_eq!(
                bundle.result["authorized_source_transition"]["accepted"],
                true
            );
            assert_eq!(bundle.result["source_generation"]["unchanged"], false);
            assert_eq!(bundle.result["source_generation"]["stable"], true);
        } else {
            assert_eq!(
                output.status.code(),
                Some(78),
                "{mode}: {output:?}\n{terminal}"
            );
            assert_eq!(
                terminal["verdict"]["blocking_reason"],
                "source_generation_changed_before_publish"
            );
            assert_eq!(terminal["snapshot_manifest"]["required"], false);
        }
    }
}

#[test]
fn real_docgen_publishes_then_repeats_unchanged_and_adopts() {
    let fixture = docgen_checkout("write-v1");
    let root = &fixture.root;
    let run = || {
        let output = docgen_command(root).output().unwrap();
        let paths = evidence(&output);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{output:?}\n{:?}",
            paths.last().map(|p| json_at(root, p))
        );
        json_at(root, paths.last().unwrap())
    };
    let first = run();
    assert_eq!(first["role"], "owner");
    let result = validate_docgen_result(root, &first);
    assert_eq!(result["source_generation"]["unchanged"], false);
    assert_eq!(result["authorized_source_transition"]["accepted"], true);
    assert_eq!(result["docgen_stage_publish"]["status"], "published");
    let journal = root
        .join(".git/kagiroi/build-broker/flights")
        .join(first["action_id"].as_str().unwrap())
        .join("docgen-transaction/journal.json");
    assert_eq!(
        json_at(root, journal.to_str().unwrap())["phase"],
        "broker_committed"
    );
    assert!(!active(root).exists());
    let second = run();
    assert_eq!(second["role"], "owner");
    assert_ne!(first["action_id"], second["action_id"]);
    let result = validate_docgen_result(root, &second);
    assert_eq!(result["source_generation"]["unchanged"], true);
    assert_eq!(result["authorized_source_transition"]["accepted"], false);
    assert_eq!(result["docgen_stage_publish"]["status"], "unchanged");
    let third = run();
    assert_eq!(third["role"], "joiner");
    assert_eq!(third["action_id"], second["action_id"]);
    assert_eq!(
        third["adopted_owner_terminal"]["path"],
        second["owner_artifacts"]["result_path"]
            .as_str()
            .unwrap()
            .replace("/result.json", "/terminal.json")
    );
    assert_eq!(owner_dirs(root).len(), 2);
    assert!(!active(root).exists());

    // A pending journal is recovered only by a new owner (bash): a joiner
    // adopts without touching it and never starts another child.
    let mut pending = json_at(root, journal.to_str().unwrap());
    pending["phase"] = json!("outputs_published_pending_broker");
    let bytes = format!("{}\n", kagiroi_broker::fsio::canonical_json(&pending));
    fs::write(&journal, &bytes).unwrap();
    let joined = docgen_command(root).output().unwrap();
    assert_eq!(joined.status.code(), Some(0), "{joined:?}");
    assert_eq!(
        json_at(root, evidence(&joined).last().unwrap())["role"],
        "joiner"
    );
    assert_eq!(fs::read(&journal).unwrap(), bytes.as_bytes());
    assert_eq!(owner_dirs(root).len(), 2);
    assert!(!active(root).exists());
}

#[test]
fn real_docgen_rejections_preserve_canonical_outputs_and_report_the_cause() {
    for mode in [
        "fail",
        "missing",
        "extra",
        "symlink",
        "unrelated",
        "dirty-changing",
        "tracking-flag",
    ] {
        let fixture = docgen_checkout(if matches!(mode, "dirty-changing" | "tracking-flag") {
            "write-v1"
        } else {
            mode
        });
        let root = &fixture.root;
        if mode == "dirty-changing" {
            fs::write(root.join(kagiroi_broker::docgen::OUTPUTS[0]), "user work\n").unwrap();
        }
        if mode == "tracking-flag" {
            git(
                root,
                &[
                    "update-index",
                    "--skip-worktree",
                    kagiroi_broker::docgen::OUTPUTS[0],
                ],
            );
        }
        let before: Vec<_> = kagiroi_broker::docgen::OUTPUTS
            .iter()
            .map(|p| {
                (
                    fs::read(root.join(p)).unwrap(),
                    kagiroi_broker::fsio::device_inode(&root.join(p)).unwrap(),
                )
            })
            .collect();
        let output = docgen_command(root).output().unwrap();
        assert_eq!(output.status.code(), Some(78), "{mode}: {output:?}");
        let paths = evidence(&output);
        let terminal = json_at(root, paths.last().unwrap());
        let result_path = terminal["owner_artifacts"]["result_path"].as_str().unwrap();
        let result = json_at(root, result_path);
        let expected = if mode == "tracking-flag" {
            "docgen_outputs_not_tracked_regular"
        } else {
            "docgen_source_transition_rejected"
        };
        assert_eq!(terminal["verdict"]["blocking_reason"], expected, "{mode}");
        assert_eq!(
            result["authorized_source_transition"]["accepted"], false,
            "{mode}"
        );
        if mode == "tracking-flag" {
            assert_eq!(paths.len(), 1);
            assert!(
                !Path::new(result_path)
                    .with_file_name("cargo-capsule-terminal.json")
                    .exists()
            );
        } else {
            let child = json_at(root, result["child_receipt"]["path"].as_str().unwrap());
            assert_eq!(
                child["execution_v1"]["wrapped_command_exit_code"],
                if mode == "fail" { 19 } else { 0 },
                "{mode}"
            );
            let decision = json_at(
                root,
                Path::new(result_path)
                    .with_file_name("docgen-source-decision.json")
                    .to_str()
                    .unwrap(),
            );
            assert_eq!(decision["blocked"], true, "{mode}");
            assert!(!decision["detail"].as_str().unwrap().is_empty());
        }
        for (index, path) in kagiroi_broker::docgen::OUTPUTS.iter().enumerate() {
            assert_eq!(
                fs::read(root.join(path)).unwrap(),
                before[index].0,
                "{mode}: {path}"
            );
            assert_eq!(
                kagiroi_broker::fsio::device_inode(&root.join(path)).unwrap(),
                before[index].1,
                "{mode}: {path}"
            );
        }
        assert!(!active(root).exists(), "{mode}");
    }
}

#[test]
fn concurrent_docgen_join_waits_for_the_committed_transition() {
    let fixture = docgen_checkout("slow-write-v1");
    let root = &fixture.root;
    let owner = docgen_command(root).spawn().unwrap();
    wait_until("docgen ActiveV2", Duration::from_secs(30), || {
        active(root).exists()
    });
    let joined = docgen_command(root).spawn().unwrap();
    let owner = finish(owner);
    let joined = finish(joined);
    assert_eq!(owner.status.code(), Some(0), "{owner:?}");
    assert_eq!(joined.status.code(), Some(0), "{joined:?}");
    let terminal = json_at(root, evidence(&owner).last().unwrap());
    validate_docgen_result(root, &terminal);
    let adopted = json_at(root, evidence(&joined).last().unwrap());
    assert_eq!(adopted["role"], "joiner");
    assert_eq!(adopted["source_generation"], terminal["source_generation"]);
    let result = json_at(root, adopted["diagnostics"][0]["path"].as_str().unwrap());
    assert_eq!(result["authorized_source_transition"]["accepted"], true);
    assert_eq!(result["source_generation"]["stable"], true);
    assert_eq!(result["source_generation"]["unchanged"], false);
    assert_eq!(owner_dirs(root).len(), 1);
    assert!(!active(root).exists());
}

#[test]
fn real_prebuilt_producer_replays_rematerializes_and_passes_the_existing_reader() {
    use kagiroi_broker::prebuilt::{self, Profile};
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    let run = |release| {
        let output = prebuilt_command(root, release).output().unwrap();
        let paths = evidence(&output);
        assert!(
            output.status.success(),
            "{output:?}\n{:?}",
            paths.last().map(|path| json_at(root, path))
        );
        let terminal_path = paths.last().expect("prebuilt terminal").clone();
        (PathBuf::from(&terminal_path), json_at(root, &terminal_path))
    };
    let (a1_path, a1) = run(false);
    let (_, j1) = run(false);
    fs::write(root.join("seed.txt"), "source B\n").unwrap();
    let (_, b1) = run(false);
    fs::write(root.join("seed.txt"), "seed\n").unwrap();
    let (a2_path, a2) = run(false);
    let (_, j2) = run(false);
    assert_eq!(
        [
            &a1["role"],
            &j1["role"],
            &b1["role"],
            &a2["role"],
            &j2["role"]
        ],
        [
            &json!("owner"),
            &json!("joiner"),
            &json!("owner"),
            &json!("owner"),
            &json!("joiner")
        ]
    );
    assert_eq!(a1["action_id"], a2["action_id"]);
    assert_ne!(a1["action_id"], b1["action_id"]);
    assert_eq!(a1["source_generation"], a2["source_generation"]);
    assert_eq!(
        j1["adopted_owner_terminal"]["path"],
        a1_path.to_string_lossy().as_ref()
    );
    assert_eq!(
        j2["adopted_owner_terminal"]["path"],
        a2_path.to_string_lossy().as_ref()
    );
    let node = prebuilt::load(root, &a2_path).unwrap();
    assert_eq!(node.value["generation"], 2);
    assert_eq!(
        node.value["predecessor"]["path"],
        a1_path
            .with_file_name(prebuilt::RECORD)
            .to_string_lossy()
            .as_ref()
    );
    assert!(prebuilt::snapshot(root, &a1_path, Profile::Debug).is_err());
    prebuilt::snapshot(root, &a2_path, Profile::Debug).unwrap();
    let (release_path, release) = run(true);
    assert_eq!(release["role"], "owner");
    assert_eq!(
        prebuilt::load(root, &release_path).unwrap().value["generation"],
        1
    );
    prebuilt::snapshot(root, &release_path, Profile::Release).unwrap();
    let count = owner_dirs(root).len();
    let executable = root.join(Profile::Debug.binary());
    let replacement = executable.with_file_name("same-bytes-new-inode");
    fs::copy(&executable, &replacement).unwrap();
    fs::rename(&replacement, &executable).unwrap();
    let output = prebuilt_command(root, false).output().unwrap();
    assert_eq!(output.status.code(), Some(73), "{output:?}");
    let paths = evidence(&output);
    let rejection = json_at(root, paths.last().unwrap());
    assert_eq!(
        rejection["verdict"]["blocking_reason"],
        "retired_semantic_flight_resolution_invalid"
    );
    assert_eq!(owner_dirs(root).len(), count);
    assert!(!active(root).exists());
}

/// Issue #195 PR2b: the real producer flight seals the toolchain it ran with
/// beside its owner artifacts, and its unmodified records publish an origin
/// that a clone at the same commit places (an APFS clone, its own inode),
/// runs and admits as PrebuiltIsolatedCycleOwnerV2. Host evidence only.
#[test]
fn real_prebuilt_producer_seals_inputs_and_its_origin_places_into_a_clone() {
    use kagiroi_broker::prebuilt::{self, Profile, origin, placement};
    if !Path::new("/usr/bin/xcrun").exists() {
        return;
    }
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    let output = prebuilt_command(root, false).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("prebuilt_inputs_not_sealed="),
        "{output:?}"
    );
    let terminal_path = PathBuf::from(evidence(&output).last().unwrap());
    let terminal = json_at(root, terminal_path.to_str().unwrap());
    let toolchain = prebuilt::inputs::read(root, &terminal_path, Profile::Debug).unwrap();
    let sealed = json_at(
        root,
        terminal_path
            .with_file_name(prebuilt::inputs::RECORD)
            .to_str()
            .unwrap(),
    );
    assert_eq!(sealed["producer"]["lease_epoch"], terminal["lease_epoch"]);
    assert_eq!(sealed["acceptance_eligible"], false);
    let rustc = toolchain.value()["rustc"]["path"].as_str().unwrap();
    assert!(Path::new(rustc).is_file(), "{rustc}");

    let policy: kagiroi_broker::policy::Policy = serde_json::from_slice(
        &fs::read(root.join("xtask/support/broker-policy.v1.json")).unwrap(),
    )
    .unwrap();
    let broker_git = kagiroi_broker::gitio::Git::new(&policy, Path::new("/usr/bin/git"));
    let base = kagiroi_broker::sourcegen::clean_head_generation(&broker_git, root).unwrap();
    let result = json_at(
        root,
        terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
    );
    let identity_env: kagiroi_broker::envscan::Env = vec![(
        b"HOME".to_vec(),
        kagiroi_broker::cargo_tool::account_home()
            .unwrap()
            .as_os_str()
            .as_encoded_bytes()
            .to_vec(),
    )];
    let input_identity =
        prebuilt::identity::producer(root, Profile::Debug, &identity_env, &broker_git).unwrap();
    assert_eq!(
        input_identity.manifest["depinfo_files"],
        json!(["src/main.rs"])
    );
    let request = origin::OriginRequest {
        input_identity,
        profile: Profile::Debug,
        semantic_env_digest: result["action_identity"]["semantic_env_digest"]
            .as_str()
            .unwrap()
            .into(),
    };
    let inputs = request.with(toolchain);
    let store = fixture.scratch.join("origins");
    let claim = origin::claim_origin(&store, &inputs.key().unwrap()).unwrap();
    let published = origin::publish_origin(&store, root, &request, &claim).unwrap();
    assert!(matches!(published, origin::OriginPublication::Published(_)));
    let origin = published.origin().clone();

    let consumer = fixture.scratch.join("consumer");
    git(
        &fixture.scratch,
        &["clone", "-q", root.to_str().unwrap(), "consumer"],
    );
    let consumer = fs::canonicalize(consumer).unwrap();
    let owner = origin::LocalOwner {
        lease_epoch: 1,
        owner_nonce: "e".repeat(64),
    };
    let owner_root = consumer
        .join("out/run/build-broker/owner-artifacts-v2")
        .join("c".repeat(64))
        .join(format!("1.{}", owner.owner_nonce));
    kagiroi_broker::fsio::create_private_dirs(&owner_root).unwrap();
    let placed = placement::place_origin(
        &store,
        &inputs,
        &consumer,
        &owner_root,
        &owner,
        &broker_git,
        &identity_env,
        &mut || Ok(()),
    )
    .unwrap();
    let binary = consumer.join(Profile::Debug.binary());
    let metadata = fs::symlink_metadata(&binary).unwrap();
    assert_eq!(metadata.nlink(), 1);
    assert_ne!(metadata.ino(), origin.binary_inode);
    assert_eq!(placed.observed.binary_sha256, origin.binary_sha256);
    let run = Command::new(&binary).env_clear().output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"prebuilt fixture\n");
    let head = kagiroi_broker::sourcegen::clean_head_generation(&broker_git, &consumer).unwrap();
    assert_eq!(head, base);
    let admitted =
        prebuilt::isolated_owner(&consumer, Profile::Debug.binary().as_bytes(), &head).unwrap();
    assert_eq!(admitted["contract"], placement::OWNER_CONTRACT);
    assert_eq!(admitted["origin"]["origin_digest"], origin.origin_digest);
}

/// Issue #195 PR2c: real producer flights of checkouts opted into one origin
/// store. The first misses, claims, builds as v1 and publishes; a clone at
/// the same commit hits, places the origin under its own owner without any
/// child and is admitted as PrebuiltIsolatedCycleOwnerV2; after the store's
/// executable is tampered with, a third clone is refused with the typed
/// reason, builds as v1 and publishes nothing. Host evidence only.
#[test]
fn real_prebuilt_producers_route_through_an_opted_in_origin_store() {
    use kagiroi_broker::prebuilt::{self, Profile, origin, placement, route};
    const V1_DEBUG_STAMP: &str = "out/cargo/debug/xtask.kagiroi-build-receipt.json";
    if !Path::new("/usr/bin/xcrun").exists() {
        return;
    }
    let fixture = prebuilt_checkout();
    let store = fixture.scratch.join("origins");
    fs::create_dir(&store).unwrap();
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
    let opt_in = |root: &Path| {
        // The lane helper's `.git/kagiroi` is private.
        let path = root.join(route::CONFIG);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(&path, route::config_bytes(&store)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    };
    let route_record = |root: &Path, output: &Output| {
        let terminal = PathBuf::from(evidence(output).last().unwrap());
        json_at(
            root,
            terminal.with_file_name(route::RECORD).to_str().unwrap(),
        )
    };
    let clone = |name: &str| {
        git(
            &fixture.scratch,
            &["clone", "-q", fixture.root.to_str().unwrap(), name],
        );
        let root = fs::canonicalize(fixture.scratch.join(name)).unwrap();
        opt_in(&root);
        root
    };
    let stderr = |output: &Output| String::from_utf8_lossy(&output.stderr).into_owned();

    // The producer: a miss, a v1 build and a publication.
    let root = &fixture.root;
    opt_in(root);
    let output = prebuilt_command(root, false).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        stderr(&output).contains("prebuilt_origin_route=miss:0"),
        "{output:?}"
    );
    let published = route_record(root, &output);
    assert_eq!(published["route"], route::PUBLISHED, "{published}");
    assert_eq!(published["acceptance_eligible"], false);
    assert!(root.join(V1_DEBUG_STAMP).exists(), "v1 stays local");
    let key = published["key"].as_str().unwrap().to_string();
    let origin_dir = store.join(&key);
    let origin = origin::verify_origin(&origin_dir).unwrap();
    assert_eq!(
        published["detail"]["origin"]["origin_digest"],
        origin.origin_digest
    );

    // A clone at the same commit: a hit, placed without a child.
    let consumer = clone("consumer");
    let output = prebuilt_command(&consumer, false).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        stderr(&output).contains(&format!("prebuilt_origin_route=placed:{key}")),
        "{output:?}"
    );
    let placed = route_record(&consumer, &output);
    assert_eq!(placed["route"], route::PLACED);
    assert_eq!(placed["key"], key.as_str());
    for absent in ["out/cargo/debug/deps", "out/cargo/debug/.fingerprint"] {
        assert!(!consumer.join(absent).exists(), "no cargo child: {absent}");
    }
    assert!(!consumer.join(V1_DEBUG_STAMP).exists());
    let terminal = json_at(&consumer, evidence(&output).last().unwrap());
    assert_eq!(terminal["verdict"]["status"], "done");
    let result = json_at(
        &consumer,
        terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
    );
    let receipt = json_at(&consumer, result["child_receipt"]["path"].as_str().unwrap());
    assert_eq!(receipt["command"], json!([]), "no wrapped command");
    assert_eq!(
        receipt["execution_v1"]["wrapped_command_exit_code"],
        Value::Null
    );
    let binary = consumer.join(Profile::Debug.binary());
    let metadata = fs::symlink_metadata(&binary).unwrap();
    assert_eq!(metadata.nlink(), 1);
    assert_ne!(metadata.ino(), origin.binary_inode);
    let run = Command::new(&binary).env_clear().output().unwrap();
    assert_eq!(run.stdout, b"prebuilt fixture\n");
    let policy: kagiroi_broker::policy::Policy = serde_json::from_slice(
        &fs::read(root.join("xtask/support/broker-policy.v1.json")).unwrap(),
    )
    .unwrap();
    let broker_git = kagiroi_broker::gitio::Git::new(&policy, Path::new("/usr/bin/git"));
    let head = kagiroi_broker::sourcegen::clean_head_generation(&broker_git, &consumer).unwrap();
    let admitted =
        prebuilt::isolated_owner(&consumer, Profile::Debug.binary().as_bytes(), &head).unwrap();
    assert_eq!(admitted["contract"], placement::OWNER_CONTRACT);
    assert_eq!(admitted["origin"]["key"], key.as_str());
    // A second producer flight of the placed checkout is not adopted from
    // the placement owner: it decides again, cannot place over the placed
    // executable and builds as v1, with the refusal recorded.
    let again = prebuilt_command(&consumer, false).output().unwrap();
    assert!(again.status.success(), "{again:?}");
    assert_eq!(
        route_record(&consumer, &again)["detail"]["reason"],
        "prebuilt_origin_placement_refused:prebuilt_origin_placement_invalid:consumer_output_exists"
    );
    assert!(consumer.join(V1_DEBUG_STAMP).exists());

    // Another commit whose change is not a build input (seed.txt): the same
    // input identity, a hit placed without a child.
    let other_commit = clone("other-commit");
    fs::write(other_commit.join("seed.txt"), "another commit\n").unwrap();
    git(&other_commit, &["commit", "-q", "-am", "not a build input"]);
    let output = prebuilt_command(&other_commit, false).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let placed = route_record(&other_commit, &output);
    assert_eq!(placed["route"], route::PLACED, "{placed}");
    assert_eq!(placed["key"], key.as_str());
    assert!(!other_commit.join("out/cargo/debug/deps").exists());
    let head =
        kagiroi_broker::sourcegen::clean_head_generation(&broker_git, &other_commit).unwrap();
    let admitted =
        prebuilt::isolated_owner(&other_commit, Profile::Debug.binary().as_bytes(), &head).unwrap();
    assert_eq!(admitted["contract"], placement::OWNER_CONTRACT);
    // A changed build input (src/main.rs): compared, a miss, built and
    // published as another key.
    let other_input = clone("other-input");
    fs::write(
        other_input.join("src/main.rs"),
        "fn main() { println!(\"other input\"); }\n",
    )
    .unwrap();
    git(&other_input, &["commit", "-q", "-am", "a build input"]);
    let output = prebuilt_command(&other_input, false).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        stderr(&output).contains("prebuilt_origin_route=miss:1"),
        "{output:?}"
    );
    let second = route_record(&other_input, &output);
    assert_eq!(second["route"], route::PUBLISHED, "{second}");
    assert_ne!(second["key"], key.as_str());

    // A tampered store executable: refused with the typed reason, built as
    // v1 and nothing published or pinned.
    let stored = origin_dir.join(origin::ORIGIN_BINARY);
    let bytes = fs::read(&stored).unwrap();
    fs::set_permissions(&stored, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&stored, [bytes.as_slice(), b"\n"].concat()).unwrap();
    fs::set_permissions(&stored, fs::Permissions::from_mode(0o500)).unwrap();
    let refused = clone("refused");
    let output = prebuilt_command(&refused, false).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let record = route_record(&refused, &output);
    assert_eq!(record["route"], route::BUILT_REFUSED);
    assert_eq!(
        record["detail"]["reason"],
        "prebuilt_origin_placement_refused:prebuilt_origin_binary_mismatch"
    );
    assert!(refused.join(V1_DEBUG_STAMP).exists());
    assert!(!placement::pointer_path(&refused, Profile::Debug).exists());
    assert!(
        origin::read_pin(&store, &origin.key, &refused)
            .unwrap()
            .is_none()
    );
}

#[test]
fn failed_prebuilt_compilation_closes_the_observed_failure_without_materialization() {
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    fs::write(
        root.join("src/main.rs"),
        "compile_error!(\"prebuilt failure fixture\"); fn main() {}\n",
    )
    .unwrap();
    let output = prebuilt_command(root, false).output().unwrap();
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    let owners = owner_dirs(root);
    assert_eq!(owners.len(), 1);
    let terminal = json_at(root, owners[0].join("terminal.json").to_str().unwrap());
    assert_eq!(terminal["verdict"]["exit_code"], 101);
    assert_eq!(terminal["verdict"]["blocked"], true);
    for name in [
        kagiroi_broker::prebuilt::RECORD,
        kagiroi_broker::prebuilt::publication::PLAN,
        "prebuilt-materialization-rejection.json",
    ] {
        assert!(
            !owners[0].join(name).exists(),
            "a failed compile is not a successful producer"
        );
    }
    assert!(!active(root).exists());
    let next = binary(
        root,
        &flight_args(
            "prebuilt-successor",
            &["--broker-wait-secs", "5"],
            &["/usr/bin/true"],
        ),
    )
    .output()
    .unwrap();
    assert_eq!(next.status.code(), Some(0), "{next:?}");
}

#[test]
fn prebuilt_source_mutation_during_successful_cargo_is_not_a_completed_producer() {
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    let lock = root.join("Cargo.lock");
    let canonical = fs::read_to_string(&lock).unwrap();
    fs::write(
        &lock,
        canonical.lines().skip(2).collect::<Vec<_>>().join("\n") + "\n",
    )
    .unwrap();
    let output = prebuilt_command(root, false).output().unwrap();
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    let owners = owner_dirs(root);
    assert_eq!(owners.len(), 1);
    let terminal = json_at(root, owners[0].join("terminal.json").to_str().unwrap());
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "source_generation_changed_before_publish"
    );
    let result = json_at(root, owners[0].join("result.json").to_str().unwrap());
    assert_eq!(result["source_generation"]["stable"], false);
    let child = json_at(root, result["child_receipt"]["path"].as_str().unwrap());
    assert_eq!(child["execution_v1"]["wrapped_command_exit_code"], 0);
    assert!(!owners[0].join(kagiroi_broker::prebuilt::RECORD).exists());
    assert!(
        !owners[0]
            .join(kagiroi_broker::prebuilt::publication::PLAN)
            .exists()
    );
    assert!(
        !owners[0]
            .join("prebuilt-materialization-rejection.json")
            .exists()
    );
    assert!(!active(root).exists());
    assert_eq!(fs::read_to_string(lock).unwrap(), canonical);
}

/// #144 review P1: a prebuilt isolated cycle owner the broker does not admit
/// (here an unsealed debug xtask) stops before any child. Owned children all
/// receive the broker context, so withholding cycle custody alone would still
/// have run it.
#[test]
fn an_unadmitted_isolated_cycle_owner_never_starts_its_child() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = checkout();
    let root = &fixture.root;
    let marker = fixture.scratch.join("xtask-ran");
    let xtask = root.join("out/cargo/debug/xtask");
    fs::create_dir_all(xtask.parent().unwrap()).unwrap();
    fs::write(
        &xtask,
        format!("#!/bin/sh\n/usr/bin/touch '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&xtask, fs::Permissions::from_mode(0o700)).unwrap();
    let output = binary(
        root,
        &flight_args(
            "isolated-owner",
            &["--timeout-secs", "60"],
            &[
                "out/cargo/debug/xtask",
                "dev",
                "--changed",
                "--isolated-candidate-execution",
                "seatbelt-cargo",
            ],
        ),
    )
    .output()
    .unwrap();
    if runtime_unavailable(&output) {
        return;
    }
    assert!(!marker.exists(), "the unadmitted xtask ran: {output:?}");
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("development_prebuilt_owner_not_admitted="),
        "{output:?}"
    );
    let terminal = evidence(&output)
        .iter()
        .map(|path| json_at(root, path))
        .find(|value| value["schema"] == "kagiroi.build_flight_broker.terminal.v2")
        .expect("terminal");
    assert_eq!(terminal["verdict"]["blocked"], true);
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "process_custody_initialization_failed"
    );
}

#[test]
fn unguarded_cargo_in_the_checkout_blocks_the_owner() {
    let fixture = checkout();
    let root = &fixture.root;
    let mut background = Command::new("/bin/sleep");
    use std::os::unix::process::CommandExt;
    background
        .arg0("cargo test --flight-unguarded-fixture")
        .arg("30")
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut background = background.spawn().unwrap();
    let marker = fixture.scratch.join("marker");
    let output = binary(
        root,
        &flight_args(
            "flight-unguarded",
            &["--timeout-secs", "30"],
            &["/usr/bin/touch", marker.to_str().unwrap()],
        ),
    )
    .output()
    .unwrap();
    background.kill().unwrap();
    background.wait().unwrap();
    if runtime_unavailable(&output) {
        return;
    }
    assert_eq!(output.status.code(), Some(75), "{output:?}");
    assert!(!marker.exists());
    let lines = evidence(&output);
    let guard = json_at(root, &lines[0]);
    assert_eq!(guard["blocking_reason"], "active_unguarded_process");
    let terminal = json_at(root, &lines[1]);
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "active_unguarded_process"
    );
}

#[test]
fn child_files_inherit_the_private_umask_and_dev_null_stdin() {
    let fixture = checkout();
    let root = &fixture.root;
    let probe = fixture.scratch.join("probe");
    let child = script(
        &fixture,
        "env.sh",
        &format!(
            "umask > {0}.umask\ncat > {0}.stdin\npwd > {0}.pwd\n",
            probe.display()
        ),
    );
    let output = binary(
        root,
        &flight_args(
            "flight-env",
            &["--timeout-secs", "30"],
            &["/bin/sh", &child],
        ),
    )
    .output()
    .unwrap();
    if runtime_unavailable(&output) {
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        fs::read_to_string(probe.with_extension("umask"))
            .unwrap()
            .trim(),
        "0077"
    );
    assert_eq!(
        fs::read_to_string(probe.with_extension("stdin")).unwrap(),
        ""
    );
    assert_eq!(
        fs::read_to_string(probe.with_extension("pwd"))
            .unwrap()
            .trim(),
        root.to_str().unwrap()
    );
    let mode = fs::metadata(root.join("out/run/build-broker/owner-artifacts-v2"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}

case_tests!(
    stale_decided_capture_resumes_exact_commit_and_preserves_unknown_resources,
    stale_decided_capture_case,
    [
        control_stage,
        control_linked,
        control_only,
        terminal_journal,
        foreign_control,
        foreign_control_binding,
        foreign_payload,
        foreign_canonical,
        missing_control,
        missing_result,
        changed_result,
        extra_control_alias,
    ]
);

fn stale_decided_capture_case(case: &str) {
    use kagiroi_broker::{fsio, protected_data as data};
    use std::os::unix::fs::MetadataExt;
    let fixture = capture_checkout("capture-forward-fixture", false, "capture journal inputs");
    let root = &fixture.root;
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    let cargo_home = fixture.scratch.join("private-cargo");
    fs::create_dir(&cargo_home).unwrap();
    let relative = "out/review/capture-forward/metadata.json";
    let args = flight_args(
        "capture-forward",
        &["--timeout-secs", "30", "--capture-stdout", relative],
        &[
            "cargo",
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
        ],
    );
    let configured = || {
        let mut c = binary(root, &args);
        c.env("HOME", &account)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
            )
            .env("CARGO_HOME", &cargo_home);
        c
    };
    let output = configured().output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{case}: original {output:?}");
    let owner = owner_dirs(root).pop().unwrap();

    let terminal_path = owner.join("terminal.json");
    let original_terminal = fs::read(&terminal_path).unwrap();
    let terminal: Value = data::unique_json(&original_terminal).unwrap();
    let anchors = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(terminal["action_id"].as_str().unwrap());
    let anchor = fs::read_dir(&anchors)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let active_bytes = fs::read(&anchor).unwrap();
    let raw = data::unique_json(&active_bytes).unwrap();
    let canonical = root.join(relative);
    let payload = owner.join("captured-stdout.bin");
    let journal = PathBuf::from(raw["capture"]["journal_path"].as_str().unwrap());
    let control = PathBuf::from(raw["capture"]["terminal_commit_path"].as_str().unwrap());
    let mut j = data::unique_json(&fs::read(&journal).unwrap()).unwrap();
    let stage = PathBuf::from(j["terminal_stage_path"].as_str().unwrap());
    let original_result = fs::read(owner.join("result.json")).unwrap();
    let original_publication = fs::read(owner.join("publication.json")).unwrap();
    let original_control = fs::read(&control).unwrap();
    let captured = fs::read(&payload).unwrap();
    let captured_inode = fsio::device_inode(&canonical).unwrap();
    if case != "terminal_journal" {
        j["state"] = json!("commit_ready");
        j["complete"] = json!(false);
        fs::write(&journal, data::encode(&j)).unwrap();
    }
    for stem in ["terminal", "native-same-posix-session-diagnostic"] {
        let reservation = owner
            .join("native-publication-reservations")
            .join(format!("{stem}.bin"));
        fs::rename(owner.join(format!("{stem}.json")), &reservation).unwrap();
        fs::write(&reservation, b"").unwrap();
    }
    match case {
        "control_stage" => fs::rename(&control, &stage).unwrap(),
        "control_linked" => fs::hard_link(&control, &stage).unwrap(),
        "missing_control" => fs::remove_file(&control).unwrap(),
        "missing_result" => fs::remove_file(owner.join("result.json")).unwrap(),
        "extra_control_alias" => {
            fs::hard_link(&control, fixture.scratch.join("extra-control")).unwrap()
        }
        "foreign_control" | "foreign_control_binding" | "foreign_payload" | "foreign_canonical" => {
            let target = match case {
                "foreign_control" | "foreign_control_binding" => &control,
                "foreign_payload" => &payload,
                _ => &canonical,
            };
            let bytes = fs::read(target).unwrap();
            fs::rename(target, fixture.scratch.join("original-resource")).unwrap();
            fs::write(target, bytes).unwrap();
            fs::set_permissions(target, fs::Permissions::from_mode(0o600)).unwrap();
            if case == "foreign_control_binding" {
                let metadata = fs::symlink_metadata(target).unwrap();
                j["terminal_commit_file"]["identity"]["device"] = json!(metadata.dev());
                j["terminal_commit_file"]["identity"]["inode"] = json!(metadata.ino());
                j["terminal_commit_file"]["created_unix_ns"] = json!(
                    u64::try_from(
                        metadata
                            .created()
                            .unwrap()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap()
                            .as_nanos()
                    )
                    .unwrap()
                );
                fs::write(&journal, data::encode(&j)).unwrap();
            }
        }
        "changed_result" => {
            let mut result = data::unique_json(&original_result).unwrap();
            result["execution"]["wrapper_exit_code"] = json!(1);
            fs::write(owner.join("result.json"), data::encode(&result)).unwrap();
        }
        _ => {}
    }
    let before = [
        &canonical,
        &payload,
        &journal,
        &control,
        &stage,
        &owner.join("result.json"),
        &owner.join("publication.json"),
    ]
    .iter()
    .map(|p| {
        (
            (*p).clone(),
            fs::read(p)
                .ok()
                .map(|bytes| (bytes, fsio::device_inode(p).unwrap())),
        )
    })
    .collect::<Vec<_>>();
    fs::remove_file(&anchor).unwrap();
    fsio::atomic_write(&active(root), &active_bytes, ".fixture-active-").unwrap();
    let (_roots, selected) = validated_active(root);
    let result = configured().output().unwrap();
    let rejected = matches!(
        case,
        "foreign_control"
            | "foreign_control_binding"
            | "foreign_payload"
            | "foreign_canonical"
            | "missing_control"
            | "missing_result"
            | "changed_result"
            | "extra_control_alias"
    );
    assert_eq!(
        result.status.code(),
        Some(if rejected { 73 } else { 0 }),
        "{case}: {result:?}"
    );
    assert_eq!(
        owner_dirs(root).len(),
        1,
        "{case}: workload must not execute twice"
    );
    if rejected {
        assert_eq!(fs::read(active(root)).unwrap(), active_bytes);
        for (path, value) in before {
            assert_eq!(
                fs::read(&path)
                    .ok()
                    .map(|bytes| (bytes, fsio::device_inode(&path).unwrap())),
                value,
                "{case}: {path:?}"
            );
        }
        assert!(!terminal_path.exists());
        assert!(!owner.join("recovery-forward-plan.json").exists());
        return;
    }
    assert!(!active(root).exists());
    assert_eq!(fs::read(&terminal_path).unwrap(), original_terminal);
    assert_eq!(
        fs::read(owner.join("result.json")).unwrap(),
        original_result
    );
    assert_eq!(
        fs::read(owner.join("publication.json")).unwrap(),
        original_publication
    );
    assert_eq!(fs::read(&control).unwrap(), original_control);
    assert_eq!(fs::read(&payload).unwrap(), captured);
    assert_eq!(fsio::device_inode(&canonical).unwrap(), captured_inode);
    assert!(!stage.exists());
    assert_eq!(
        data::unique_json(&fs::read(&journal).unwrap()).unwrap()["state"],
        "terminal"
    );
    let result = data::unique_json(&original_result).unwrap();
    let verified = kagiroi_broker::capture::validate_bundle(
        root,
        &owner,
        control.parent().unwrap(),
        &terminal,
        &result,
    )
    .unwrap();
    assert_eq!(verified.payload_digest, fsio::sha256_label(&captured));
    let plan = owner.join("recovery-forward-plan.json");
    assert_eq!(
        data::unique_json(&fs::read(&plan).unwrap()).unwrap()["capture_commit"]["contract"],
        "NativeCaptureCommitRecoveryV1"
    );
    assert!(kagiroi_broker::native_recovery::validate(&selected, None).is_ok());
    if case == "control_stage" {
        let saved_plan = fs::read(&plan).unwrap();
        for (write_frontier, linked) in [(true, false), (true, true), (false, false), (false, true)]
        {
            fs::remove_file(&anchor).unwrap();
            fsio::atomic_write(&active(root), &active_bytes, ".fixture-active-").unwrap();
            let reservation = owner.join("native-publication-reservations/terminal.bin");
            fs::rename(&terminal_path, &reservation).unwrap();
            fs::write(&reservation, b"").unwrap();
            let write = owner.join(".recovery-forward-plan.json.write");
            let staged = owner.join(".recovery-forward-plan.json.stage");
            if write_frontier {
                fs::rename(&plan, &write).unwrap();
                if linked {
                    fs::hard_link(&write, &staged).unwrap();
                }
            } else if linked {
                fs::hard_link(&plan, &staged).unwrap();
            } else {
                fs::rename(&plan, &staged).unwrap();
            }
            let resumed = configured().output().unwrap();
            assert_eq!(resumed.status.code(), Some(0), "plan reentry: {resumed:?}");
            assert_eq!(fs::read(&plan).unwrap(), saved_plan);
            assert_eq!(fs::read(&terminal_path).unwrap(), original_terminal);
            assert_eq!(
                fs::read(owner.join("result.json")).unwrap(),
                original_result
            );
            assert!(!active(root).exists());
        }
    }
}

#[test]
fn prebuilt_owner_sigkill_after_durable_plan_finishes_without_replaying_cargo() {
    use kagiroi_broker::{fsio, hostproc, prebuilt, protected_data as data};
    use std::os::unix::process::ExitStatusExt;
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    let log = fs::File::create(fixture.scratch.join("prebuilt-owner.log")).unwrap();
    let owner = prebuilt_command(root, false)
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let mut processes = ProcessCleanup {
        owner: Some(owner),
        birth: None,
    };
    let pid = processes.owner.as_ref().unwrap().id() as i32;
    let birth = hostproc::observe(pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let owner_path = loop {
        if let Some(raw) = fs::read(active(root))
            .ok()
            .and_then(|b| data::unique_json(&b).ok())
        {
            if let Some(path) = raw["owner_evidence_root"].as_str() {
                break PathBuf::from(path);
            }
        }
        assert!(Instant::now() < deadline, "owner did not publish ActiveV2");
        assert!(
            processes
                .owner
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_none(),
            "owner exited before observation"
        );
        std::thread::sleep(Duration::from_micros(200));
    };
    let plan = owner_path.join(prebuilt::publication::PLAN);
    loop {
        if plan.is_file() {
            assert!(hostproc::signal_observed(&birth, libc::SIGSTOP).unwrap());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "producer did not publish its plan"
        );
        assert!(
            processes
                .owner
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_none(),
            "owner completed before publication observation"
        );
        std::thread::sleep(Duration::from_micros(200));
    }
    loop {
        let mut status = 0;
        // SAFETY: pid is this test's unreaped direct child; WNOHANG bounds the wait.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG | libc::WUNTRACED) };
        assert!(result >= 0);
        if result == pid {
            assert!(libc::WIFSTOPPED(status));
            break;
        }
        assert!(Instant::now() < deadline, "SIGSTOP not observed");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        !owner_path.join(prebuilt::RECORD).exists(),
        "stop must occur before materialization completes"
    );
    assert!(active(root).is_file());
    let original_active = fs::read(active(root)).unwrap();
    let original_active_digest = fsio::sha256_label(&original_active);
    let original_plan = fs::read(&plan).unwrap();
    let plan_value = data::unique_json(&original_plan).unwrap();
    let original_result = fs::read(owner_path.join("result.json")).unwrap();
    let original_child = fs::read(Path::new(
        data::unique_json(&original_result).unwrap()["child_receipt"]["path"]
            .as_str()
            .unwrap(),
    ))
    .unwrap();
    let terminal_before = owner_path.join("terminal.json").is_file();
    let mut owner = processes.owner.take().unwrap();
    owner.kill().unwrap();
    let status = owner.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let output = prebuilt_command(root, false).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "recovery: {output:?}; owner log={}",
        fixture.scratch.display()
    );
    let joined = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(joined["role"], "joiner");
    assert_eq!(
        owner_dirs(root).len(),
        1,
        "recovery must not run a new Cargo owner"
    );
    assert_eq!(fs::read(&plan).unwrap(), original_plan);
    assert_eq!(
        fs::read(owner_path.join("result.json")).unwrap(),
        original_result
    );
    assert_eq!(
        fs::read(Path::new(
            data::unique_json(&original_result).unwrap()["child_receipt"]["path"]
                .as_str()
                .unwrap()
        ))
        .unwrap(),
        original_child
    );
    let terminal_bytes = fs::read(owner_path.join("terminal.json")).unwrap();
    assert_eq!(
        fsio::sha256_label(&terminal_bytes),
        plan_value["terminal"]["digest"]
    );
    let current = prebuilt::snapshot(
        root,
        &owner_path.join("terminal.json"),
        prebuilt::Profile::Debug,
    )
    .unwrap();
    assert!(!active(root).exists());
    let cleanup_path = owner_path.join("native-process-supervision-v1/recovery-terminal.json");
    let cleanup = json_at(root, cleanup_path.to_str().unwrap());
    let evidence_base = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&evidence_base).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix("prebuilt-publication-sigkill.")
        .tempdir_in(evidence_base)
        .unwrap();
    let mut artifacts = Vec::new();
    for (name, bytes) in [
        ("original-active.json", original_active),
        ("original-plan.json", original_plan),
        ("original-result.json", original_result),
        ("original-child.json", original_child),
        ("owner-terminal.json", terminal_bytes),
        ("recovery-terminal.json", fs::read(cleanup_path).unwrap()),
        (
            "materialization.json",
            fs::read(owner_path.join(prebuilt::RECORD)).unwrap(),
        ),
        (
            "recovery-forward-plan.json",
            fs::read(owner_path.join("recovery-forward-plan.json")).unwrap(),
        ),
    ] {
        artifacts
            .push(json!({"path":name,"digest":fsio::sha256_label(&bytes),"byte_len":bytes.len()}));
        fs::write(artifact.path().join(name), bytes).unwrap();
    }
    let witness = json!({"schema":"kagiroi.broker.test.prebuilt_publication_sigkill.v1","signal":"SIGKILL",
        "owner_pid":pid,"owner_start_token":birth.start_token,"active_digest":original_active_digest,"artifacts":artifacts,
        "terminal_present_at_stop":terminal_before,"materialization_present_at_stop":false,"exit_signal":status.signal(),
        "recovery_cleanup":cleanup,"adoption":joined,"materialization_snapshot":current,"owner_count":1,"workload_replayed":false,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    fs::write(artifact.path().join("witness.json"), data::encode(&witness)).unwrap();
    let kept = artifact.keep();
    eprintln!(
        "actual prebuilt publication SIGKILL evidence={}",
        kept.display()
    );
}

#[test]
fn prebuilt_recovery_preserves_original_wait_across_plan_stamp_and_owner_frontiers() {
    use kagiroi_broker::{fsio, prebuilt, protected_data as data};
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    let output = prebuilt_command(root, false).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let owner = owner_dirs(root).pop().unwrap();
    let terminal_path = owner.join("terminal.json");
    let terminal = fs::read(&terminal_path).unwrap();
    let result = fs::read(owner.join("result.json")).unwrap();
    let plan = fs::read(owner.join(prebuilt::publication::PLAN)).unwrap();
    let value = data::unique_json(&plan).unwrap();
    let stamp = root.join("out/cargo/debug/xtask.kagiroi-build-receipt.json");
    let stamp_stage = PathBuf::from(value["new_stamp_file"]["path"].as_str().unwrap());
    let executable = root.join(prebuilt::Profile::Debug.binary());
    let binary_inode = fsio::device_inode(&executable).unwrap();
    let child_path = PathBuf::from(
        data::unique_json(&result).unwrap()["child_receipt"]["path"]
            .as_str()
            .unwrap(),
    );
    let child = fs::read(&child_path).unwrap();
    let anchors = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(value["action_id"].as_str().unwrap());
    let anchor = fs::read_dir(&anchors)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let active_bytes = fs::read(&anchor).unwrap();
    // These are reconstructed legal prefixes of an actual completed owner.
    // The separate SIGKILL test observes a real interrupted publication.
    for case in [
        "plan_write",
        "plan_linked",
        "stamp_stage",
        "materialization_missing",
        "materialization_write",
        "materialization_write_linked",
        "materialization_stage",
        "materialization_linked",
        "terminal_write",
        "terminal_linked",
    ] {
        assert_eq!(fs::read(&anchor).unwrap(), active_bytes);
        fs::remove_file(&anchor).unwrap();
        fsio::atomic_write(&active(root), &active_bytes, ".fixture-active-").unwrap();
        let (stem, write, linked) = match case {
            "plan_write" => (Some(prebuilt::publication::PLAN), true, false),
            "plan_linked" => (Some(prebuilt::publication::PLAN), false, true),
            "materialization_write" => (Some(prebuilt::RECORD), true, false),
            "materialization_write_linked" => (Some(prebuilt::RECORD), true, true),
            "materialization_stage" => (Some(prebuilt::RECORD), false, false),
            "materialization_linked" => (Some(prebuilt::RECORD), false, true),
            "terminal_write" => (Some("terminal.json"), true, false),
            "terminal_linked" => (Some("terminal.json"), false, true),
            _ => (None, false, false),
        };
        if let Some(name) = stem {
            let destination = owner.join(name);
            let is_plan = name == prebuilt::publication::PLAN;
            let stage = owner.join(if is_plan {
                format!(".{name}.stage")
            } else {
                format!(".{}.stage.json", name.strip_suffix(".json").unwrap())
            });
            let write_path = owner.join(if is_plan {
                format!(".{name}.write")
            } else {
                format!(".{}.write.json", name.strip_suffix(".json").unwrap())
            });
            if write {
                fs::rename(&destination, &write_path).unwrap();
                if linked {
                    fs::hard_link(&write_path, &stage).unwrap();
                }
            } else if linked {
                fs::hard_link(&destination, &stage).unwrap();
            } else {
                fs::rename(&destination, &stage).unwrap();
            }
        } else {
            fs::remove_file(owner.join(prebuilt::RECORD)).unwrap();
            if case == "stamp_stage" {
                fs::rename(&stamp, &stamp_stage).unwrap();
            }
        }
        let output = prebuilt_command(root, false).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{case}: {output:?}");
        assert_eq!(owner_dirs(root).len(), 1);
        assert!(!active(root).exists());
        assert_eq!(fs::read(&terminal_path).unwrap(), terminal);
        assert_eq!(fs::read(owner.join("result.json")).unwrap(), result);
        assert_eq!(
            fs::read(owner.join(prebuilt::publication::PLAN)).unwrap(),
            plan
        );
        assert_eq!(fs::read(&child_path).unwrap(), child);
        assert_eq!(fsio::device_inode(&executable).unwrap(), binary_inode);
        prebuilt::snapshot(root, &terminal_path, prebuilt::Profile::Debug).unwrap();
    }
}

#[test]
fn prebuilt_recovery_does_not_infer_a_plan_or_replace_foreign_files() {
    use kagiroi_broker::{fsio, prebuilt, protected_data as data};
    for case in [
        "binary",
        "stamp",
        "materialization",
        "missing_plan",
        "partial_plan",
    ] {
        let fixture = prebuilt_checkout();
        let root = &fixture.root;
        let output = prebuilt_command(root, false).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let owner = owner_dirs(root).pop().unwrap();
        let terminal = fs::read(owner.join("terminal.json")).unwrap();
        let value = data::unique_json(&terminal).unwrap();
        let anchor = fs::read_dir(
            root.join(".git/kagiroi/build-broker/active-retirements-v2")
                .join(value["action_id"].as_str().unwrap()),
        )
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
        let active_bytes = fs::read(&anchor).unwrap();
        fs::remove_file(anchor).unwrap();
        fsio::atomic_write(&active(root), &active_bytes, ".fixture-active-").unwrap();
        let path = match case {
            "binary" => root.join(prebuilt::Profile::Debug.binary()),
            "stamp" => root.join("out/cargo/debug/xtask.kagiroi-build-receipt.json"),
            "materialization" => owner.join(prebuilt::RECORD),
            _ => owner.join(prebuilt::publication::PLAN),
        };
        if case == "missing_plan" {
            fs::remove_file(&path).unwrap();
        } else if case == "partial_plan" || case == "materialization" {
            fs::write(&path, b"{\"partial\":").unwrap();
        } else {
            let replacement = fixture.scratch.join("foreign-file");
            fs::copy(&path, &replacement).unwrap();
            fs::rename(&replacement, &path).unwrap();
        }
        let held = fs::read(&path).ok();
        let output = prebuilt_command(root, false).output().unwrap();
        // A missing plan is never inferred: the success is preserved with
        // its ActiveV2 and rejected like every other unbound producer state.
        assert_eq!(output.status.code(), Some(73), "{case}: {output:?}");
        assert_eq!(
            fs::read(&path).ok(),
            held,
            "foreign content was changed for {case}"
        );
        assert_eq!(fs::read(active(root)).unwrap(), active_bytes);
        assert_eq!(fs::read(owner.join("terminal.json")).unwrap(), terminal);
        assert_eq!(owner_dirs(root).len(), 1);
    }
}

#[test]
fn capture_publication_sigkill_preserves_the_original_decision_without_replaying_cargo() {
    use kagiroi_broker::{fsio, hostproc, native_recovery, protected_data as data};
    use std::os::unix::process::ExitStatusExt;
    let fixture = capture_checkout("capture-kill-fixture", false, "capture kill inputs");
    let root = &fixture.root;
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    let cargo_home = fixture.scratch.join("private-cargo");
    fs::create_dir(&cargo_home).unwrap();
    let relative = "out/review/capture-kill/metadata.json";
    let args = flight_args(
        "capture-kill",
        &["--timeout-secs", "30", "--capture-stdout", relative],
        &[
            "cargo",
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
        ],
    );
    let configured = || {
        let mut command = binary(root, &args);
        command
            .env("HOME", &account)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
            )
            .env("CARGO_HOME", &cargo_home);
        command
    };
    let log = fs::File::create(fixture.scratch.join("capture-owner.log")).unwrap();
    let owner = configured()
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let mut processes = ProcessCleanup {
        owner: Some(owner),
        birth: None,
    };
    let pid = processes.owner.as_ref().unwrap().id() as i32;
    let birth = hostproc::observe(pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let owner_path = loop {
        if let Some(raw) = fs::read(active(root))
            .ok()
            .and_then(|bytes| data::unique_json(&bytes).ok())
        {
            if let Some(path) = raw["owner_evidence_root"].as_str() {
                break PathBuf::from(path);
            }
        }
        assert!(Instant::now() < deadline, "ActiveV2 was not published");
        assert!(
            processes
                .owner
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_none()
        );
        std::thread::sleep(Duration::from_micros(200));
    };
    loop {
        if owner_path.join("result.json").is_file() {
            assert!(hostproc::signal_observed(&birth, libc::SIGSTOP).unwrap());
            break;
        }
        assert!(Instant::now() < deadline, "result was not published");
        assert!(
            processes
                .owner
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_none(),
            "owner finished before publication observation"
        );
        std::thread::sleep(Duration::from_micros(200));
    }
    loop {
        let mut status = 0;
        // SAFETY: this is the test's unreaped direct child and the wait is bounded.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG | libc::WUNTRACED) };
        assert!(result >= 0);
        if result == pid {
            assert!(libc::WIFSTOPPED(status));
            break;
        }
        assert!(Instant::now() < deadline, "SIGSTOP was not observed");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        !owner_path.join("terminal.json").exists(),
        "stop must precede the owner terminal"
    );
    let original_active = fs::read(active(root)).unwrap();
    let (roots, selected) = validated_active(root);
    assert_eq!(selected.pid, pid as i64);
    assert_eq!(
        selected.identity,
        birth.start_token.strip_prefix("sha256:").unwrap()
    );
    let rollback = native_recovery::capture_journal::precommit_route(&selected).unwrap();
    let journal = PathBuf::from(selected.value["capture"]["journal_path"].as_str().unwrap());
    let original_journal = fs::read(&journal).unwrap();
    let original_result = fs::read(owner_path.join("result.json")).unwrap();
    let value = data::unique_json(&original_result).unwrap();
    let child_path = PathBuf::from(value["child_receipt"]["path"].as_str().unwrap());
    let original_child = fs::read(&child_path).unwrap();
    let original_launch = fs::read(kagiroi_broker::native_launch::path(&owner_path)).unwrap();
    let original_payload = fs::read(owner_path.join("captured-stdout.bin")).unwrap();
    let mut stopped = processes.owner.take().unwrap();
    stopped.kill().unwrap();
    let status = stopped.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let output = configured().output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(if rollback { 78 } else { 0 }),
        "recovery: {output:?}; fixture {}",
        fixture.scratch.display()
    );
    assert_eq!(
        owner_dirs(root).len(),
        1,
        "recovery must not execute Cargo again"
    );
    assert!(!roots.active.exists());
    assert_eq!(fs::read(&child_path).unwrap(), original_child);
    assert_eq!(
        fs::read(kagiroi_broker::native_launch::path(&owner_path)).unwrap(),
        original_launch
    );
    assert_eq!(
        fs::read(owner_path.join("captured-stdout.bin")).unwrap(),
        original_payload
    );
    if rollback {
        assert!(!root.join(relative).exists());
        assert_eq!(
            fs::read(owner_path.join("native-original-result.bin")).unwrap(),
            original_result
        );
        let closed = native_recovery::owner::validate(&selected, None).unwrap();
        assert!(closed.unchanged());
        assert_eq!(
            json_at(root, owner_path.join("result.json").to_str().unwrap())["execution"]["wrapper_exit_code"],
            Value::Null
        );
    } else {
        assert_eq!(fs::read(root.join(relative)).unwrap(), original_payload);
        assert_eq!(
            fs::read(owner_path.join("result.json")).unwrap(),
            original_result
        );
        let terminal = json_at(root, owner_path.join("terminal.json").to_str().unwrap());
        kagiroi_broker::native_launch::validate_owner_publications(&owner_path, &terminal).unwrap();
    }
    let evidence_base = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&evidence_base).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix("capture-publication-sigkill.")
        .tempdir_in(evidence_base)
        .unwrap();
    let mut artifacts = Vec::new();
    for (name, bytes) in [
        ("original-active.json", original_active),
        ("original-journal.json", original_journal),
        ("original-result.json", original_result),
        ("original-child.json", original_child),
        ("original-launch.json", original_launch),
        (
            "owner-terminal.json",
            fs::read(owner_path.join("terminal.json")).unwrap(),
        ),
        (
            "recovery-terminal.json",
            fs::read(owner_path.join("native-process-supervision-v1/recovery-terminal.json"))
                .unwrap(),
        ),
        (
            "publication-plan.json",
            fs::read(owner_path.join(if rollback {
                "capture-journal-recovery-plan.json"
            } else {
                "recovery-forward-plan.json"
            }))
            .unwrap(),
        ),
    ] {
        artifacts
            .push(json!({"path":name,"digest":fsio::sha256_label(&bytes),"byte_len":bytes.len()}));
        fs::write(artifact.path().join(name), bytes).unwrap();
    }
    let witness = json!({"schema":"kagiroi.broker.test.capture_publication_sigkill.v1","signal":"SIGKILL","owner_pid":pid,"owner_start_token":birth.start_token,
        "terminal_present_at_stop":false,"undecided_at_stop":rollback,"exit_signal":status.signal(),"artifacts":artifacts,"owner_count":1,"workload_replayed":false,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    fs::write(artifact.path().join("witness.json"), data::encode(&witness)).unwrap();
    eprintln!(
        "actual capture publication SIGKILL evidence={}",
        artifact.keep().display()
    );
}

/// Plan §12.31: the binary neither resolves nor executes
/// `scripts/kagiroi_build_singleflight.sh`.  With the wrapper removed from
/// the checkout, `--check-instructions` still publishes the wrapper's
/// `kagiroi.build_singleflight.v1` pre-lock record (clean and violating
/// runbook), and an ordinary flight still runs and closes its terminal.
#[test]
fn check_instructions_and_flights_need_no_singleflight_wrapper() {
    let fixture = checkout();
    let root = &fixture.root;
    let wrapper = "scripts/kagiroi_build_singleflight.sh";
    assert!(!workspace().join(wrapper).try_exists().unwrap());
    assert!(!root.join(wrapper).try_exists().unwrap());

    let query = binary(root, &["--check-instructions"]).output().unwrap();
    if runtime_unavailable(&query) {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        return;
    }
    assert_eq!(query.status.code(), Some(0), "{query:?}");
    let records = evidence(&query);
    assert_eq!(records.len(), 1, "{query:?}");
    let record = json_at(root, &records[0]);
    assert_eq!(record["schema"], "kagiroi.build_singleflight.v1");
    assert_eq!(record["scope"], "check-instructions");
    assert_eq!(record["status"], "done");
    assert_eq!(record["blocked"], false);
    assert_eq!(record["exit_code"], 0);
    assert_eq!(record["acceptance_eligible"], false);
    assert_eq!(record["release_proof"], false);
    let governance = &record["runbook_command_governance_v2"];
    assert_eq!(governance["required"], true, "{record}");
    assert_eq!(governance["complete"], true, "{record}");
    assert_eq!(governance["violation_count"], 0, "{record}");

    fs::write(
        root.join("AGENTS.md"),
        "# Flight fixture\n\n```bash\ncargo test --package xtask\n```\n",
    )
    .unwrap();
    git(root, &["commit", "-q", "-am", "raw gate instruction"]);
    let violation = binary(root, &["--check-instructions"]).output().unwrap();
    assert_eq!(violation.status.code(), Some(78), "{violation:?}");
    let record = json_at(root, evidence(&violation).last().unwrap());
    assert_eq!(record["status"], "awaiting_review");
    assert_eq!(record["blocking_reason"], "raw_gate_instruction");
    assert_eq!(
        record["runbook_command_governance_v2"]["violation_count"],
        1
    );
    assert_eq!(record["acceptance_eligible"], false);

    let flight = binary(root, &flight_args("no-wrapper", &[], &["/usr/bin/true"]))
        .output()
        .unwrap();
    assert_eq!(flight.status.code(), Some(0), "{flight:?}");
    let terminal = json_at(root, evidence(&flight).last().unwrap());
    assert_eq!(
        terminal["schema"],
        "kagiroi.build_flight_broker.terminal.v2"
    );
    assert_eq!(terminal["verdict"]["status"], "done");
    assert_eq!(terminal["acceptance_eligible"], false);
    assert!(!root.join(wrapper).try_exists().unwrap());
}

/// Plan §12.31 (`E0514`): the docgen capsule executes the toolchain `cargo`
/// directly, so the broker must hand its nested Rustup proxies the toolchain
/// the checkout pin selected.  The generator records the `RUSTUP_TOOLCHAIN`
/// it inherited; it must name the `rust-toolchain.toml` channel of the
/// checkout, never be absent (host default by working directory).
#[test]
fn docgen_capsule_child_is_bound_to_the_checkout_toolchain_pin() {
    let fixture = docgen_checkout("toolchain-env");
    let root = &fixture.root;
    fs::copy(
        workspace().join("rust-toolchain.toml"),
        root.join("rust-toolchain.toml"),
    )
    .unwrap();
    git(root, &["add", "rust-toolchain.toml"]);
    git(root, &["commit", "-q", "-m", "checkout toolchain pin"]);
    let pin = fs::read_to_string(root.join("rust-toolchain.toml")).unwrap();
    let channel = pin
        .lines()
        .find_map(|line| line.trim().strip_prefix("channel = "))
        .unwrap()
        .trim_matches('"')
        .to_string();
    let output = docgen_command(root).output().unwrap();
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        return;
    }
    let terminal = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(output.status.code(), Some(0), "{output:?}\n{terminal}");
    validate_docgen_result(root, &terminal);
    for path in kagiroi_broker::docgen::OUTPUTS {
        let text = fs::read_to_string(root.join(path)).unwrap();
        let toolchain = text
            .trim_end()
            .rsplit_once("rustup_toolchain=")
            .map(|(_, value)| value.to_string())
            .unwrap_or_default();
        assert!(
            toolchain == channel || toolchain.starts_with(&format!("{channel}-")),
            "{path}: capsule child toolchain {toolchain:?} is not the checkout pin {channel}"
        );
    }
}

#[test]
fn interrupted_development_cycle_releases_its_published_failure_without_replaying_it() {
    let fixture = devcycle_checkout("slow");
    let root = &fixture.root;
    let mut interrupted = false;
    let (mut processes, _, _) = stop_development_owner_when(root, &fixture.scratch, |owner| {
        if !interrupted && root.join("out/current/fixture-ready.json").is_file() {
            let (_, episode) = validated_active(root);
            let birth = kagiroi_broker::hostproc::observe(episode.pid as i32).unwrap();
            assert!(kagiroi_broker::hostproc::signal_observed(&birth, libc::SIGINT).unwrap());
            interrupted = true;
        }
        interrupted && fs::metadata(owner.join("terminal.json")).is_ok_and(|m| m.nlink() == 1)
    });
    let (roots, episode) = validated_active(root);
    assert_eq!(fs::metadata(&roots.active).unwrap().nlink(), 1);
    // Simulate losing this fixture owner after the failure was sealed and
    // before its writer or scheduler anchor retired.
    processes.stop_owner();
    let terminal = fs::read(&episode.terminal_path).unwrap();
    let sealed: Value = serde_json::from_slice(&terminal).unwrap();
    assert_eq!(sealed["verdict"]["blocking_reason"], "broker_interrupted");
    assert_eq!(sealed["verdict"]["acceptance_eligible"], false);
    let owner_root = &episode.owner_evidence_root;
    let result = fs::read(owner_root.join("result.json")).unwrap();
    let publication = fs::read(owner_root.join("publication.json")).unwrap();
    let observed: Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(observed["execution"]["wrapper_exit_code"], Value::Null);
    assert_eq!(observed["child_receipt"]["verified"], false);
    assert_eq!(sealed["verdict"]["exit_code"], 130);
    let original_inodes = || {
        ["terminal.json", "publication.json", "result.json"]
            .map(|name| fs::metadata(owner_root.join(name)).unwrap().ino())
    };
    let before = original_inodes();
    let (output, next) = run_devcycle(root, true);
    assert_eq!(output.status.code(), Some(0), "{output:?}\n{next}");
    assert!(!active(root).exists());
    assert!(
        owner_root
            .join("development-writer-retirement-terminal.json")
            .is_file()
    );
    assert_eq!(before, original_inodes());
    assert_eq!(fs::read(&episode.terminal_path).unwrap(), terminal);
    assert_eq!(fs::read(owner_root.join("result.json")).unwrap(), result);
    assert_eq!(
        fs::read(owner_root.join("publication.json")).unwrap(),
        publication
    );
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"2\n"
    );
}

#[test]
fn timed_out_development_cycle_releases_its_failed_writer_for_the_next_owner() {
    let fixture = devcycle_checkout("slow");
    let root = &fixture.root;
    let (warm, _) = run_devcycle(root, true);
    assert!(warm.status.success(), "{warm:?}");
    let (mut owner, _, _) = stop_development_owner_command_when(
        root,
        &fixture.scratch,
        devcycle_command_timeout(root, false, "1"),
        |evidence| fs::metadata(evidence.join("terminal.json")).is_ok_and(|m| m.nlink() == 1),
    );
    let (roots, episode) = validated_active(root);
    owner.stop_owner();
    let original = fs::read(&episode.terminal_path).unwrap();
    let report = json_at(root, episode.result_path.to_str().unwrap());
    let child = json_at(root, report["child_receipt"]["path"].as_str().unwrap());
    assert_eq!(child["blocking_reason"], "wrapped_command_timeout");
    let rejection = episode
        .owner_evidence_root
        .join("development-cycle-parent-rejection.json");
    let rejection_bytes = fs::read(&rejection).unwrap();
    let mut changed: Value = serde_json::from_slice(&rejection_bytes).unwrap();
    changed["source_generation"] = json!("another-generation");
    fs::write(&rejection, serde_json::to_vec(&changed).unwrap()).unwrap();
    let (refused, _) = run_devcycle(root, true);
    assert!(!refused.status.success());
    assert!(roots.active.is_file());
    assert_eq!(fs::read(&episode.terminal_path).unwrap(), original);
    fs::write(rejection, rejection_bytes).unwrap();
    let (recovered, _) = run_devcycle(root, true);
    assert!(recovered.status.success(), "{recovered:?}");
    assert!(!roots.active.exists());
    assert_eq!(fs::read(episode.terminal_path).unwrap(), original);
    assert!(
        episode
            .owner_evidence_root
            .join("development-writer-retirement-terminal.json")
            .is_file()
    );
}
