//! Process custody of the binary itself, for the properties the retired
//! Python process custodian and the deleted shell suites used to own:
//! indeterminate owner liveness, idempotent stale-owner recovery, dangling
//! fixed owner records, a setsid-escaped descendant, the OS-owned runtime
//! admission before any child, the launched child's session and descriptors,
//! and the lease fence of a live owner. Nothing here runs the bash broker,
//! its singleflight wrapper or the Python custodian; every signalled process
//! is one the test started (or a descendant of it).
use super::*;
use kagiroi_broker::{fsio, hostproc, native_recovery, protected_data as data};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicI32;

/// `(relative path) -> (inode, nlink, digest)` of every file below `root`.
fn tree(root: &Path) -> BTreeMap<String, (u64, u64, String)> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, (u64, u64, String)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let relative = path.strip_prefix(base).unwrap().display().to_string();
            if metadata.is_dir() {
                walk(base, &path, out);
            } else if metadata.file_type().is_symlink() {
                let target = fs::read_link(&path).unwrap().display().to_string();
                out.insert(relative, (metadata.ino(), metadata.nlink(), target));
            } else {
                let digest = fsio::sha256_label(&fs::read(&path).unwrap());
                out.insert(relative, (metadata.ino(), metadata.nlink(), digest));
            }
        }
    }
    let mut out = BTreeMap::new();
    if root.exists() {
        walk(root, root, &mut out);
    }
    out
}

/// A running owner whose wrapped child holds `sleep 30`, then the owner
/// killed so that only its signed child birth survives (a stale owner).
struct StaleOwner {
    fixture: Checkout,
    cleanup: ProcessCleanup,
    executions: PathBuf,
    child: String,
    child_birth: hostproc::Observation,
}

fn stale_owner(scope: &'static str) -> StaleOwner {
    let fixture = checkout();
    let root = fixture.root.clone();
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
        &root,
        &flight_args(scope, &["--timeout-secs", "60"], &["/bin/sh", &child]),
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
    let child_birth = hostproc::observe(child_pid).unwrap();
    cleanup.birth = Some(child_birth.clone());
    cleanup.stop_owner();
    StaleOwner {
        fixture,
        cleanup,
        executions,
        child,
        child_birth,
    }
}

fn alive(birth: &hostproc::Observation) -> bool {
    hostproc::observe(birth.pid)
        .is_some_and(|now| !now.terminal_state && now.start_token == birth.start_token)
}

/// The retired custodian refused an owner-death transition on an
/// indeterminate owner observation. Natively, an ActiveV2 whose owner
/// identity cannot be judged (here a pid identity that is not a lowercase
/// birth token, the only indeterminate observation a test can force without
/// privileges) is never treated as a dead owner: the request is rejected as
/// `owner_identity_indeterminate`, no recovery is attempted, the exact
/// ActiveV2 bytes stay, and the surviving child is not signalled.
#[test]
fn an_indeterminate_owner_observation_never_starts_stale_recovery() {
    let stale = stale_owner("custody-indeterminate");
    let root = &stale.fixture.root;
    let (roots, selected) = validated_active(root);
    let supervision = selected
        .owner_evidence_root
        .join("native-process-supervision-v1");
    let owner_before = tree(&selected.owner_evidence_root);
    let mut value: Value = serde_json::from_slice(&fs::read(&roots.active).unwrap()).unwrap();
    let token = value["pid_identity"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 64);
    value["pid_identity"] = json!(token.to_uppercase());
    let indeterminate = data::encode(&value);
    fs::write(&roots.active, &indeterminate).unwrap();
    assert_eq!(
        hostproc::identity_status(selected.pid as i32, &token.to_uppercase()),
        hostproc::IDENTITY_INDETERMINATE
    );
    for (scope, command) in [
        (
            "custody-indeterminate",
            vec!["/bin/sh", stale.child.as_str()],
        ),
        ("custody-indeterminate-other", vec!["/usr/bin/true"]),
    ] {
        let output = binary(
            root,
            &flight_args(
                scope,
                &["--timeout-secs", "60", "--broker-wait-secs", "5"],
                &command,
            ),
        )
        .output()
        .unwrap();
        assert_eq!(output.status.code(), Some(78), "{output:?}");
        let terminal = json_at(root, evidence(&output).last().unwrap());
        assert_eq!(
            terminal["verdict"]["blocking_reason"], "owner_process_identity_indeterminate",
            "{scope}: {terminal}"
        );
        assert_eq!(terminal["verdict"]["blocked"], true, "{scope}");
        assert_eq!(terminal["owner_nonce"], selected.nonce.as_str(), "{scope}");
        assert_eq!(terminal["acceptance_eligible"], false);
        assert_eq!(fs::read(&roots.active).unwrap(), indeterminate, "{scope}");
        assert!(
            alive(&stale.child_birth),
            "{scope}: the child was signalled"
        );
        assert!(
            !supervision.join("recovery-intent.json").exists(),
            "{scope}: recovery was attempted"
        );
        assert_eq!(tree(&selected.owner_evidence_root), owner_before, "{scope}");
        assert_eq!(fs::read_to_string(&stale.executions).unwrap(), "run\n");
    }
    drop(stale.cleanup);
}

/// The retired custodian's cleanup was idempotent after a clean terminal.
/// Natively, re-entering stale-owner recovery on an owner whose recovery
/// terminal is already published re-observes the empty session, sends no
/// signal, records nothing new and returns the same terminal; every byte and
/// inode of the owner tree stays. The next flight then adopts the recovered
/// failure without replaying the workload.
#[test]
fn stale_recovery_reentry_after_its_clean_terminal_changes_nothing() {
    let stale = stale_owner("custody-reentry");
    let root = &stale.fixture.root;
    let (roots, selected) = validated_active(root);
    let interrupt = AtomicI32::new(0);
    let first = native_recovery::recover(&roots.active, &selected, &interrupt).unwrap();
    assert!(
        !alive(&stale.child_birth),
        "the stale child survived recovery"
    );
    let terminal = native_recovery::terminal_path(&selected.owner_evidence_root);
    let recovered: Value = serde_json::from_slice(&fs::read(&terminal).unwrap()).unwrap();
    assert_eq!(recovered["cleanup_complete"], true);
    assert_eq!(recovered["exit_status_observed"], false);
    let signals = recovered["signal_intents"].as_array().unwrap().len();
    assert!(signals > 0);
    let before = tree(&selected.owner_evidence_root);
    let active_before = fs::read(&roots.active).unwrap();
    for _ in 0..2 {
        let again = native_recovery::recover(&roots.active, &selected, &interrupt).unwrap();
        assert_eq!(again.reference(), first.reference());
        assert_eq!(again.active_digest, first.active_digest);
        assert_eq!(tree(&selected.owner_evidence_root), before);
        assert_eq!(fs::read(&roots.active).unwrap(), active_before);
    }
    let output = binary(
        root,
        &flight_args(
            "custody-reentry",
            &["--timeout-secs", "60", "--broker-wait-secs", "15"],
            &["/bin/sh", &stale.child],
        ),
    )
    .output()
    .unwrap();
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    let joiner = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(joiner["role"], "joiner");
    assert_eq!(
        joiner["verdict"]["blocking_reason"],
        "stale_owner_process_exit"
    );
    assert!(!roots.active.exists());
    assert_eq!(fs::read_to_string(&stale.executions).unwrap(), "run\n");
    let after: Value = serde_json::from_slice(&fs::read(&terminal).unwrap()).unwrap();
    assert_eq!(after, recovered, "the recovery terminal was rewritten");
    drop(stale.cleanup);
}

/// The retired custodian rejected a terminal whose fixed artifacts were
/// dangling. Natively, a completed owner whose retained records (result,
/// publication, terminal, and the supervision prebound, launch and terminal)
/// are each replaced by a dangling symlink, or by a symlink to the same
/// bytes, is never opened as a completed owner, and the reader leaves the
/// link in place. Restoring the original inode restores the reader.
#[test]
fn a_completed_owner_with_a_dangling_fixed_record_is_never_opened() {
    use kagiroi_broker::{
        completed_owner::CompletedOwner, gitio::Git, policy, scheduler::StateRoots,
    };
    let fixture = checkout();
    let root = &fixture.root;
    let output = binary(
        root,
        &flight_args(
            "custody-dangling",
            &["--timeout-secs", "30"],
            &["/usr/bin/true"],
        ),
    )
    .output()
    .unwrap();
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let terminal_path = evidence(&output)
        .into_iter()
        .find(|p| json_at(root, p)["schema"] == "kagiroi.build_flight_broker.terminal.v2")
        .unwrap();
    let terminal_path = root.join(terminal_path);
    let owner = terminal_path.parent().unwrap().to_path_buf();
    let digest = fsio::sha256_label(&fs::read(&terminal_path).unwrap());
    let loaded = policy::load_from(root).unwrap();
    let git = Git::new(&loaded.policy, Path::new("/usr/bin/git"));
    let roots = StateRoots::discover(&git, root, &Vec::new()).unwrap();
    CompletedOwner::open(root, &roots, &owner, &digest)
        .unwrap()
        .check()
        .unwrap();
    let records = [
        "result.json",
        "publication.json",
        "terminal.json",
        "native-process-supervision-v1/supervision-prebound.json",
        "native-process-supervision-v1/supervision-launch.json",
        "native-process-supervision-v1/supervision-terminal.json",
    ];
    for relative in records {
        let path = owner.join(relative);
        assert!(path.is_file(), "{relative} is not a retained record");
    }
    let before = tree(&owner);
    for relative in records {
        let path = owner.join(relative);
        let saved = fixture.scratch.join("saved-record");
        fs::rename(&path, &saved).unwrap();
        let copy = fixture.scratch.join("same-bytes");
        fs::copy(&saved, &copy).unwrap();
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o600)).unwrap();
        for (kind, target) in [
            ("dangling", fixture.scratch.join("missing-record")),
            ("same-bytes", copy.clone()),
        ] {
            std::os::unix::fs::symlink(&target, &path).unwrap();
            assert!(
                CompletedOwner::open(root, &roots, &owner, &digest).is_err(),
                "{kind} {relative} was opened"
            );
            assert_eq!(fs::read_link(&path).unwrap(), target, "{kind} {relative}");
            fs::remove_file(&path).unwrap();
        }
        fs::remove_file(&copy).unwrap();
        fs::rename(&saved, &path).unwrap();
        assert_eq!(tree(&owner), before, "{relative} not restored");
        CompletedOwner::open(root, &roots, &owner, &digest)
            .unwrap()
            .check()
            .unwrap();
    }
}

/// The retired custodian recorded a setsid-escaped descendant as
/// diagnostic-only. Natively the containment claim is the leader's POSIX
/// session and nothing more: a descendant that called setsid() before the
/// leader exited is outside it, so the flight keeps the child's verdict, the
/// supervision terminal claims a clean `same_posix_session` (no member, no
/// escape detection, not acceptance-eligible), and the escaped process is
/// neither signalled nor counted.
#[test]
fn a_setsid_escaped_descendant_is_outside_the_claim_and_not_signalled() {
    let fixture = checkout();
    let root = &fixture.root;
    let marker = fixture.scratch.join("escaped.json");
    let escaper = script(
        &fixture,
        "escape.py",
        &format!(
            "import json, os, time\n\
             marker = {marker:?}\n\
             if os.fork() == 0:\n\
             \x20   null = os.open('/dev/null', os.O_RDWR)\n\
             \x20   for fd in (0, 1, 2):\n\
             \x20       os.dup2(null, fd)\n\
             \x20   os.setsid()\n\
             \x20   with open(marker + '.tmp', 'w') as f:\n\
             \x20       json.dump({{'pid': os.getpid(), 'sid': os.getsid(0)}}, f)\n\
             \x20   os.rename(marker + '.tmp', marker)\n\
             \x20   time.sleep(30)\n\
             \x20   os._exit(0)\n\
             while not os.path.exists(marker):\n\
             \x20   time.sleep(0.01)\n",
            marker = marker.display().to_string(),
        ),
    );
    let output = binary(
        root,
        &flight_args(
            "custody-escape",
            &["--timeout-secs", "30"],
            &["/usr/bin/python3", "-I", "-S", &escaper],
        ),
    )
    .output()
    .unwrap();
    let escaped: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
    let pid = escaped["pid"].as_i64().unwrap() as i32;
    let birth = hostproc::observe(pid).expect("the escaped descendant is observable");
    let _guard = ProcessCleanup {
        owner: None,
        birth: Some(birth.clone()),
    };
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(escaped["sid"], escaped["pid"]);
    let terminal = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(terminal["role"], "owner");
    assert_eq!(terminal["verdict"]["status"], "done");
    assert_eq!(terminal["verdict"]["exit_code"], 0);
    assert_eq!(terminal["acceptance_eligible"], false);
    let custody = json_at(
        root,
        terminal["process_custody"]["terminal_path"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(custody["status"], "terminal_clean");
    assert_eq!(custody["cleanup_complete"], true);
    assert_eq!(custody["containment_scope"], "same_posix_session");
    assert_eq!(custody["escape_detected"], false);
    assert_eq!(custody["member_count"], 0);
    assert_eq!(custody["role"], "diagnostic_fallback");
    assert_eq!(custody["acceptance_eligible"], false);
    assert_ne!(custody["session_id"], escaped["sid"]);
    assert!(alive(&birth), "the escaped descendant was signalled");
    assert_eq!(birth.session_id, pid);
    assert!(!active(root).exists());
}

/// The retired custodian refused a non-canonical or writable executable path
/// before any child. Natively, a governance helper path that walks through a
/// world-writable directory, or through a user-owned symlink, withholds the
/// whole runtime: the request stops with the typed pre-exec rejection before
/// any lease, state directory or child.
#[test]
fn an_inadmissible_runtime_path_stops_before_any_state_or_child() {
    let system = kagiroi_broker::runtime::host_identity().system;
    let probe = checkout();
    let policy: Value = serde_json::from_slice(
        &fs::read(probe.root.join("xtask/support/broker-policy.v1.json")).unwrap(),
    )
    .unwrap();
    let paths = &policy["preexec"]["os_owned_runtime"]["platforms"][&system];
    let python = paths["python"].as_str().unwrap().to_string();
    let (tmp, escape) = if system == "Darwin" {
        ("/private/tmp", "../..")
    } else {
        ("/tmp", "..")
    };
    let alias = probe.scratch.join("alias");
    std::os::unix::fs::symlink(Path::new(&python).parent().unwrap(), &alias).unwrap();
    let python_name = Path::new(&python).file_name().unwrap().to_str().unwrap();
    for (name, replacement) in [
        ("writable-ancestor", format!("{tmp}/{escape}{python}")),
        (
            "user-owned-symlink",
            alias.join(python_name).display().to_string(),
        ),
    ] {
        assert!(Path::new(&replacement).is_file(), "{name}: {replacement}");
        let fixture = checkout();
        let root = &fixture.root;
        let relative = "xtask/support/broker-policy.v1.json";
        let mut changed = policy.clone();
        changed["preexec"]["os_owned_runtime"]["platforms"][&system]["python"] = json!(replacement);
        fs::write(
            root.join(relative),
            serde_json::to_vec_pretty(&changed).unwrap(),
        )
        .unwrap();
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "inadmissible runtime path"]);
        let touched = fixture.scratch.join("child-ran");
        let output = binary(
            root,
            &flight_args(
                "custody-runtime",
                &["--timeout-secs", "30"],
                &["/usr/bin/touch", touched.to_str().unwrap()],
            ),
        )
        .output()
        .unwrap();
        assert!(runtime_unavailable(&output), "{name}: {output:?}");
        assert_eq!(output.status.code(), Some(78), "{name}: {output:?}");
        assert!(!touched.exists(), "{name}: the child ran");
        assert!(!active(root).exists(), "{name}: a lease was taken");
        assert!(
            !root.join(".git/kagiroi").exists(),
            "{name}: broker state was created"
        );
        assert!(owner_dirs(root).is_empty(), "{name}: owner evidence");
        assert!(evidence(&output).is_empty(), "{name}: evidence published");
    }
}

/// The deleted singleflight launch probe: the wrapped command leads a new
/// session and process group of its own (not the caller's), inherits no
/// broker-private descriptor beyond stdin/stdout/stderr, and its stderr
/// reaches the caller's stderr, never stdout.
#[test]
fn the_wrapped_command_leads_its_own_session_with_only_stdio() {
    let fixture = checkout();
    let root = &fixture.root;
    let probe = script(
        &fixture,
        "probe.py",
        "import json, os, sys\n\
         open_fds = []\n\
         for fd in range(3, 1024):\n\
         \x20   try:\n\
         \x20       os.fstat(fd)\n\
         \x20   except OSError:\n\
         \x20       continue\n\
         \x20   open_fds.append(fd)\n\
         print('probe=' + json.dumps({'pid': os.getpid(), 'sid': os.getsid(0), \
         'pgid': os.getpgid(0), 'fds': open_fds}), flush=True)\n\
         print('probe-stderr-line', file=sys.stderr, flush=True)\n",
    );
    let output = binary(
        root,
        &flight_args(
            "custody-launch",
            &["--timeout-secs", "30"],
            &["/usr/bin/python3", "-I", "-S", &probe],
        ),
    )
    .output()
    .unwrap();
    if runtime_unavailable(&output) {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = stdout
        .lines()
        .find_map(|line| line.strip_prefix("probe="))
        .expect("probe line on stdout");
    let probe: Value = serde_json::from_str(line).unwrap();
    assert_eq!(probe["sid"], probe["pid"], "{probe}");
    assert_eq!(probe["pgid"], probe["pid"], "{probe}");
    // SAFETY: getsid(0) only reads this test process's session.
    let own_session = unsafe { libc::getsid(0) };
    assert_ne!(probe["sid"], json!(own_session));
    assert_eq!(probe["fds"], json!([]), "inherited descriptors: {probe}");
    assert!(stderr.contains("probe-stderr-line\n"), "{stderr}");
    assert!(!stdout.contains("probe-stderr-line"), "{stdout}");
    let terminal = json_at(root, evidence(&output).last().unwrap());
    let custody = json_at(
        root,
        terminal["process_custody"]["terminal_path"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(custody["leader_pid"], probe["pid"]);
    assert_eq!(custody["session_id"], probe["pid"]);
}

/// The owner's signed launch record (`NativeLaunchV1`).
fn launch_record(owner: &Path) -> PathBuf {
    owner.join("native-process-supervision-v1/supervision-launch.json")
}

/// The owner's prebound supervision record, written before its ActiveV2.
fn prebound_record(owner: &Path) -> PathBuf {
    owner.join("native-process-supervision-v1/supervision-prebound.json")
}

/// Replace the lease with foreign bytes or remove it; the foreign bytes. The
/// owner may be suspended, so the lease is read as bytes, not validated.
fn lose_lease(root: &Path, mode: &str) -> Option<Vec<u8>> {
    let path = active(root);
    if mode == "foreign" {
        let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value["owner_nonce"] = json!("f".repeat(64));
        let bytes = data::encode(&value);
        let replacement = path.with_extension("replacement");
        fs::write(&replacement, &bytes).unwrap();
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&replacement, &path).unwrap();
        Some(bytes)
    } else {
        fs::remove_file(&path).unwrap();
        None
    }
}

/// Exit 78 with only the owner's own `lease_fence_lost` receipt: no owner
/// result, publication or terminal (not even a stage), and the lease left as
/// the test made it.
fn assert_fence_lost(
    root: &Path,
    owner: &Path,
    mode: &str,
    foreign: &Option<Vec<u8>>,
    output: &Output,
    nonce: &str,
) {
    for name in [
        "result.json",
        "publication.json",
        "terminal.json",
        ".result.stage.json",
        ".publication.stage.json",
        ".terminal.stage.json",
    ] {
        assert!(
            !fsio::lexists(&owner.join(name)),
            "{mode}: {name} published after the fence was lost"
        );
    }
    match foreign {
        Some(bytes) => assert_eq!(&fs::read(active(root)).unwrap(), bytes, "{mode}"),
        None => assert!(!fsio::lexists(&active(root)), "{mode}: ActiveV2 recreated"),
    }
    assert_eq!(output.status.code(), Some(78), "{mode}: {output:?}");
    let receipt_path = evidence(output).last().unwrap().clone();
    assert!(
        receipt_path.contains("/out/run/build-broker/receipts/"),
        "{mode}"
    );
    let receipt = json_at(root, &receipt_path);
    assert_eq!(receipt["role"], "owner", "{mode}");
    assert_eq!(
        receipt["verdict"]["blocking_reason"], "lease_fence_lost",
        "{mode}"
    );
    assert_eq!(receipt["owner_artifacts"]["required"], false, "{mode}");
    assert_eq!(receipt["owner_nonce"], nonce, "{mode}");
}

/// `kill` returns before a process on another CPU has stopped (Linux), so the
/// owner's records are read only after this process, its parent, sees the stop.
fn wait_until_stopped(pid: i32) {
    // SAFETY: `info` is only written by the call; WNOWAIT leaves the child as it is.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    assert_eq!(
        unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WSTOPPED | libc::WEXITED | libc::WNOWAIT,
            )
        },
        0
    );
}

/// Before the signed launch: the owner is suspended once its ActiveV2 and
/// prebound record exist, the window is confirmed by the structured state
/// (no `supervision-launch.json`, the child's start marker absent), the lease
/// is lost, and the owner resumes. It launches no child and closes only its
/// own receipt as `lease_fence_lost` (78), whether the loss lands before it
/// bound the published lease or at the launch fence. An attempt whose owner
/// had already launched when suspended is not this window and is retried with
/// a new action (bounded); nothing waits on time.
#[test]
fn a_lease_lost_before_the_signed_launch_runs_no_child_and_is_typed() {
    for mode in ["foreign", "removed"] {
        let mut caught = false;
        for attempt in 0..40 {
            let fixture = checkout();
            let root = &fixture.root;
            let release = fixture.scratch.join("release");
            let marker = fixture.scratch.join("child-started");
            let child = script(
                &fixture,
                &format!("held-{attempt}.sh"),
                &format!(
                    "touch '{}'\n{}",
                    marker.display(),
                    fixture_processes::held_loop(&release)
                ),
            );
            let owner = binary(
                root,
                &flight_args(
                    "custody-fence-before-launch",
                    &["--timeout-secs", "60"],
                    &["/bin/sh", &child],
                ),
            )
            .spawn()
            .unwrap();
            let pid = owner.id() as i32;
            let mut cleanup = ProcessCleanup {
                owner: Some(owner),
                birth: None,
            };
            wait_until("lease and prebound record", Duration::from_secs(20), || {
                active(root).exists()
                    && owner_dirs(root)
                        .first()
                        .is_some_and(|o| prebound_record(o).exists())
            });
            // SAFETY: signals only the owner process this test spawned.
            assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
            wait_until_stopped(pid);
            let owner_root = owner_dirs(root).remove(0);
            let window = !launch_record(&owner_root).exists() && !marker.exists();
            let nonce: Value = serde_json::from_slice(&fs::read(active(root)).unwrap()).unwrap();
            let nonce = nonce["owner_nonce"].as_str().unwrap().to_string();
            let foreign = window.then(|| lose_lease(root, mode)).flatten();
            assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);
            fs::write(&release, "").unwrap();
            let output = finish(cleanup.owner.take().unwrap());
            if !window {
                continue;
            }
            assert!(!marker.exists(), "{mode}: the child ran");
            if launch_record(&owner_root).exists() {
                // The loss landed while the owner was writing this record: the
                // fence after the record held the child back. This is not the
                // window before the record either.
                assert_fence_lost(root, &owner_root, mode, &foreign, &output, &nonce);
                continue;
            }
            assert_fence_lost(root, &owner_root, mode, &foreign, &output, &nonce);
            caught = true;
            break;
        }
        assert!(caught, "{mode}: the pre-launch window was never reached");
    }
}

/// After the signed launch: a live owner whose ActiveV2 was replaced by
/// foreign bytes, or removed, while its child ran has lost its lease fence:
/// it publishes no owner result, publication or terminal (not even a stage),
/// never rewrites or recreates ActiveV2, and closes only its own receipt as
/// blocked `lease_fence_lost` (exit 78). The loss is made only once the
/// structured launch record exists.
#[test]
fn a_live_owner_that_lost_its_lease_fence_publishes_nothing() {
    for mode in ["foreign", "removed"] {
        let fixture = checkout();
        let root = &fixture.root;
        let release = fixture.scratch.join("release");
        let child = held_until(&fixture, "held.sh", &release);
        let owner = binary(
            root,
            &flight_args(
                "custody-fence",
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
        wait_until("signed launch", Duration::from_secs(20), || {
            active(root).exists()
                && owner_dirs(root)
                    .first()
                    .is_some_and(|o| launch_record(o).exists())
        });
        let (roots, selected) = validated_active(root);
        let foreign = if mode == "foreign" {
            let mut value: Value =
                serde_json::from_slice(&fs::read(&roots.active).unwrap()).unwrap();
            value["owner_nonce"] = json!("f".repeat(64));
            let bytes = data::encode(&value);
            let replacement = roots.active.with_extension("replacement");
            fs::write(&replacement, &bytes).unwrap();
            fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
            fs::rename(&replacement, &roots.active).unwrap();
            Some(bytes)
        } else {
            fs::remove_file(&roots.active).unwrap();
            None
        };
        fs::write(&release, "").unwrap();
        let output = finish(cleanup.owner.take().unwrap());
        for name in ["result.json", "publication.json", "terminal.json"] {
            assert!(
                !selected.owner_evidence_root.join(name).exists(),
                "{mode}: {name} published after the fence was lost"
            );
        }
        match foreign {
            Some(bytes) => assert_eq!(fs::read(&roots.active).unwrap(), bytes, "{mode}"),
            None => assert!(!fsio::lexists(&roots.active), "{mode}: ActiveV2 recreated"),
        }
        assert_eq!(output.status.code(), Some(78), "{mode}: {output:?}");
        let receipt_path = evidence(&output).last().unwrap().clone();
        assert!(
            receipt_path.contains("/out/run/build-broker/receipts/"),
            "{mode}"
        );
        let receipt = json_at(root, &receipt_path);
        assert_eq!(receipt["role"], "owner", "{mode}");
        assert_eq!(
            receipt["verdict"]["blocking_reason"], "lease_fence_lost",
            "{mode}"
        );
        assert_eq!(receipt["owner_artifacts"]["required"], false, "{mode}");
        assert_eq!(receipt["owner_nonce"], selected.nonce.as_str(), "{mode}");
        for name in [
            ".result.stage.json",
            ".publication.stage.json",
            ".terminal.stage.json",
        ] {
            assert!(
                !fsio::lexists(&selected.owner_evidence_root.join(name)),
                "{mode}: {name}"
            );
        }
    }
}

/// A same-action joiner whose bounded wait expires while the owner is live
/// closes only its own request: exit 75 `broker_queue_timeout` (a joiner
/// receipt, a queued terminal) bound to the live owner's epoch and nonce,
/// with the owner's ActiveV2
/// byte-identical and the owner (and its child) untouched. The owner then
/// finishes its one execution normally.
#[test]
fn a_same_action_queue_timeout_never_touches_the_live_owner() {
    let fixture = checkout();
    let root = &fixture.root;
    let release = fixture.scratch.join("release");
    let executions = fixture.scratch.join("executions");
    let child = script(
        &fixture,
        "held.sh",
        &format!(
            "echo run >> '{}'\n{}",
            executions.display(),
            super::fixture_processes::held_loop(&release)
        ),
    );
    let owner = binary(
        root,
        &flight_args(
            "custody-join-timeout",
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
    wait_until("owner child", Duration::from_secs(20), || {
        fs::read_to_string(&executions).is_ok_and(|s| s == "run\n")
    });
    let (roots, selected) = validated_active(root);
    let active_before = fs::read(&roots.active).unwrap();
    let timed_out = binary(
        root,
        &flight_args(
            "custody-join-timeout",
            &["--timeout-secs", "60", "--broker-wait-secs", "1"],
            &["/bin/sh", &child],
        ),
    )
    .output()
    .unwrap();
    assert_eq!(timed_out.status.code(), Some(75), "{timed_out:?}");
    let terminal = json_at(root, evidence(&timed_out).last().unwrap());
    assert_eq!(
        terminal["action_id"],
        selected.action.as_str(),
        "{terminal}"
    );
    assert_eq!(terminal["role"], "queued", "{terminal}");
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "broker_queue_timeout"
    );
    assert_eq!(terminal["lease_epoch"], selected.epoch);
    assert_eq!(terminal["owner_nonce"], selected.nonce.as_str());
    assert_eq!(terminal["acceptance_eligible"], false);
    let receipt = json_at(root, terminal["diagnostics"][0]["path"].as_str().unwrap());
    assert_eq!(receipt["execution"]["role"], "joiner", "{receipt}");
    assert_eq!(fs::read(&roots.active).unwrap(), active_before);
    assert_eq!(
        hostproc::identity_status(selected.pid as i32, &selected.identity),
        hostproc::IDENTITY_MATCHED,
        "the live owner was disturbed"
    );
    assert_eq!(fs::read_to_string(&executions).unwrap(), "run\n");
    fs::write(&release, "").unwrap();
    let owner = finish(cleanup.owner.take().unwrap());
    assert_eq!(owner.status.code(), Some(0), "{owner:?}");
    let terminal = json_at(root, evidence(&owner).last().unwrap());
    assert_eq!(terminal["role"], "owner");
    assert_eq!(terminal["verdict"]["status"], "done");
    assert_eq!(fs::read_to_string(&executions).unwrap(), "run\n");
    assert!(!active(root).exists());
    assert_eq!(owner_dirs(root).len(), 1);
}

/// Regression for a leaked wrapped child (a `held.sh` that outlived its
/// test for hours): a test that panics while its owner holds a wrapped
/// child, without any `ProcessCleanup`, leaves no process behind. The
/// fixture's `Drop` closes the owner and the child's own session by their
/// exact births during unwinding; the retained fixture keeps only files.
#[test]
fn a_panicking_fixture_test_leaves_no_process_behind() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Mutex;
    let base = Mutex::new(None::<PathBuf>);
    let owner = Mutex::new(None::<Child>);
    let leader = Mutex::new(None::<hostproc::Observation>);
    let unwound = catch_unwind(AssertUnwindSafe(|| {
        let fixture = checkout();
        let root = fixture.root.clone();
        *base.lock().unwrap() = Some(root.parent().unwrap().to_path_buf());
        let release = fixture.scratch.join("release");
        let child = held_until(&fixture, "held.sh", &release);
        let spawned = binary(
            &root,
            &flight_args(
                "custody-panic",
                &["--timeout-secs", "60"],
                &["/bin/sh", &child],
            ),
        )
        .spawn()
        .unwrap();
        *owner.lock().unwrap() = Some(spawned);
        wait_until("signed launch", Duration::from_secs(30), || {
            owner_dirs(&root).into_iter().any(|dir| {
                fs::read(kagiroi_broker::native_launch::path(&dir))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .and_then(|record| {
                        let birth = hostproc::observe(record["pid"].as_i64()? as i32)?;
                        (birth.start_token == record["start_token"].as_str()?)
                            .then(|| *leader.lock().unwrap() = Some(birth))
                    })
                    .is_some()
            })
        });
        panic!("deliberate failure while the wrapped child is held");
    }));
    assert!(unwound.is_err());
    let base = base.into_inner().unwrap().unwrap();
    let leader = leader.into_inner().unwrap().expect("leader observed");
    let mut owner = owner.into_inner().unwrap().unwrap();
    let status = owner.wait().unwrap();
    assert!(!status.success(), "the owner was not closed: {status:?}");
    assert!(
        hostproc::observe(leader.pid)
            .is_none_or(|now| now.terminal_state || now.start_token != leader.start_token),
        "the held child {} survived its panicking test",
        leader.pid
    );
    assert!(super::fixture_processes::fixture_processes(&base).is_empty());
    fs::remove_dir_all(&base).unwrap();
}
