//! Fixture tests of the gate target seed (#239 P4). No real Cargo build:
//! the producer child is a stand-in that writes a target and Cargo-shaped
//! JSON messages; supervised receipts are real (`/usr/bin/true` under the
//! tree supervisor). The real-Cargo relocation test is in
//! `isolated_tests.rs`.
use super::*;
use crate::sealed_store::Census;
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

const REG: &str = "registry+https://github.com/rust-lang/crates.io-index#";
const LIB_H: &str = "0123456789abcdef";
const BUILD_H: &str = "1111111111111111";
const RUN_H: &str = "2222222222222222";
const PATH_H: &str = "aaaaaaaaaaaaaaaa";
const VENDOR_DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn canonical_temp() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(dir.path()).unwrap();
    (dir, path)
}

fn private(path: &Path) -> PathBuf {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::canonicalize(path).unwrap()
}

fn store(lanes: &Path, cap: u64, reserve: u64) -> SealedStore {
    SealedStore::ensure(lanes, cap, reserve, 0).unwrap()
}

fn base() -> BaseLayout {
    BaseLayout {
        commit: "c".repeat(40),
        manifests: vec![("Cargo.toml".into(), b"[workspace]\n".to_vec())],
        sources: vec!["src/lib.rs".into()],
        digest: "d".repeat(64),
    }
}

fn lane_binding(lane: &Path) -> LaneBinding {
    let meta = fs::symlink_metadata(lane).unwrap();
    LaneBinding {
        task_id: format!("task-{}", "e".repeat(64)),
        lane_path: lane.into(),
        lane_identity: crate::sealed_store::dir_identity(&meta).unwrap(),
        lease_generation: 1,
        lease_sha256: "f".repeat(64),
    }
}

fn gate_args() -> Vec<String> {
    ["test", "--package", "foo", "--offline", "--locked"]
        .map(String::from)
        .to_vec()
}

fn seed_lane(store: &SealedStore, lane: &Path) -> SeedLane {
    SeedLane {
        checkout: lane.into(),
        opt_in: OptIn {
            store_root: store.root.clone(),
            policy_sha256: store.policy_sha256.clone(),
            gate_args: gate_args(),
        },
        store: store.clone(),
        lane: lane_binding(lane),
        base: base(),
        used: false,
        early_due: false,
        early_outcome: None,
    }
}

pub(crate) fn key(name: &str) -> SeedKey {
    SeedKey {
        key: crate::sha256(name.as_bytes()),
        preimage: json!({"fixture": name}),
    }
}

/// One fixture lane: its gate lane root and empty gate target.
struct Lane {
    _dir: tempfile::TempDir,
    root: PathBuf,
    target: PathBuf,
    vendor: PathBuf,
    args: Vec<String>,
    command: Command,
    dependencies: Value,
    /// The lane's interrupt check while it waits for another producer
    /// (fixtures count its calls: a call means the lane is waiting).
    stop: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Lane {
    fn new(parent: &Path, name: &str) -> Self {
        let dir = tempfile::tempdir_in(parent).unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let root = private(&base.join(name));
        let target = private(&root.join("target"));
        let vendor = private(&base.join("vendor"));
        Self {
            _dir: dir,
            root,
            target,
            vendor,
            args: gate_args(),
            command: Command::new("/usr/bin/true"),
            dependencies: json!({"area": {"key": "k"}, "lock_sha256": "l"}),
            stop: Arc::new(|| false),
        }
    }
    /// A lane whose waits mark `waiting` (never stopping them).
    fn waiting(parent: &Path, name: &str, waiting: Arc<AtomicBool>) -> Self {
        let mut lane = Self::new(parent, name);
        lane.stop = Arc::new(move || {
            waiting.store(true, Ordering::SeqCst);
            false
        });
        lane
    }
    fn inputs(&self, deadline: Instant) -> RunInputs<'_> {
        RunInputs {
            checkout: &self.root,
            root: &self.root,
            target: &self.target,
            gate_args: &self.args,
            gate_command: &self.command,
            test_runner: None,
            dependencies: &self.dependencies,
            vendor: &self.vendor,
            vendor_digest: VENDOR_DIGEST,
            toolchain: Path::new("/nonexistent-toolchain"),
            deadline,
            stop: &*self.stop,
        }
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(120)
}

/// What the stand-in producer does.
#[derive(Clone, Copy, PartialEq)]
enum Behaviour {
    Success,
    ExitFailure,
    Survivors,
    Unknown,
}

type Hook = Arc<dyn Fn() -> bool + Send + Sync>;

struct StandIn {
    behaviour: Behaviour,
    runs: Arc<AtomicUsize>,
    /// Set once the child runs (its claim and intent are written).
    started: Arc<AtomicBool>,
    /// The child does not end before this holds (a deterministic point
    /// for the test, never a fixed sleep).
    hold: Option<Hook>,
    /// Runs inside the child, after its intent (a fault the test injects).
    during: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The child is `/usr/bin/true` under the tree supervisor, which writes
    /// the real original receipt its intent names.
    real_receipt: bool,
}

impl StandIn {
    fn new(behaviour: Behaviour) -> Self {
        Self {
            behaviour,
            runs: Arc::new(AtomicUsize::new(0)),
            started: Arc::new(AtomicBool::new(false)),
            hold: None,
            during: None,
            real_receipt: false,
        }
    }
}

/// Waits (bounded) until `condition` holds.
fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(120);
    while !condition() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// A producer target with registry units (lib, build script, its run), a
/// path unit, an uplifted copy and Cargo's own files; and its messages.
fn fake_target(target: &Path) -> Vec<u8> {
    let d = target.join("debug");
    for (path, bytes) in [
        (format!("deps/libfoo-{LIB_H}.rlib"), b"rlib".as_slice()),
        (format!("deps/libfoo-{LIB_H}.rmeta"), b"rmeta"),
        (format!("deps/foo-{LIB_H}.d"), b"dep-info"),
        (format!(".fingerprint/foo-{LIB_H}/lib-foo"), b"fp"),
        (format!(".fingerprint/foo-{LIB_H}/lib-foo.json"), b"{}"),
        (format!("build/foo-{BUILD_H}/build-script-build"), b"exe"),
        (
            format!(".fingerprint/foo-{BUILD_H}/build-script-build-script-build"),
            b"fp",
        ),
        (format!("build/foo-{RUN_H}/out/generated.rs"), b"gen"),
        (
            format!("build/foo-{RUN_H}/output"),
            b"cargo:rerun-if-changed=build.rs",
        ),
        (format!("build/foo-{RUN_H}/root-output"), b"/old/out"),
        (
            format!(".fingerprint/foo-{RUN_H}/run-build-script-build-script-build"),
            b"fp",
        ),
        (format!("deps/libbar-{PATH_H}.rlib"), b"path"),
        (format!(".fingerprint/bar-{PATH_H}/lib-bar"), b"fp"),
        (format!("deps/bar-{PATH_H}"), b"test exe"),
        ("bar".to_string(), b"uplifted"),
        (".cargo-lock".to_string(), b""),
    ] {
        write(&d.join(path), bytes);
    }
    fs::set_permissions(
        d.join(format!("build/foo-{BUILD_H}/build-script-build")),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    write(&target.join(".rustc_info.json"), b"{}");
    write(&target.join("CACHEDIR.TAG"), b"tag");
    let t = |p: &str| d.join(p).to_string_lossy().into_owned();
    let messages = [
        json!({"reason":"compiler-artifact","package_id":format!("{REG}foo@1.0.0"),
            "filenames":[t(&format!("deps/libfoo-{LIB_H}.rlib")), t(&format!("deps/libfoo-{LIB_H}.rmeta"))]}),
        json!({"reason":"compiler-artifact","package_id":format!("{REG}foo@1.0.0"),
            "filenames":[t(&format!("build/foo-{BUILD_H}/build-script-build"))]}),
        json!({"reason":"build-script-executed","package_id":format!("{REG}foo@1.0.0"),
            "out_dir":t(&format!("build/foo-{RUN_H}/out"))}),
        json!({"reason":"compiler-artifact","package_id":"path+file:///w/bar#0.1.0",
            "filenames":[t(&format!("deps/libbar-{PATH_H}.rlib")), t("bar")]}),
        json!({"reason":"build-finished","success":true}),
    ];
    let mut out = Vec::new();
    for m in messages {
        out.extend(serde_json::to_vec(&m).unwrap());
        out.push(b'\n');
    }
    out
}

impl SeedChild for StandIn {
    fn run(
        &mut self,
        sandbox: &CargoSandbox,
        argv: &[String],
        files: &ProducerFiles,
        _deadline: Instant,
        prepared: &mut dyn FnMut(&PreparedChild) -> Result<(), TaskError>,
    ) -> ChildEnd {
        self.runs.fetch_add(1, Ordering::SeqCst);
        assert_eq!(argv, producer_args(&gate_args()));
        // The stub workspace is the base's, inside the lane root.
        assert_eq!(
            fs::read(sandbox.workspace.join("src/lib.rs")).unwrap(),
            tree::STUB.as_bytes()
        );
        if self.real_receipt {
            let command = crate::cargo_domain::tree_supervised_command(
                vec!["/usr/bin/true".into()],
                &sandbox.tmp_dir,
                Vec::new(),
                &files.receipt,
                deadline(),
                crate::cargo_domain::TreeLimits {
                    scan_roots: vec![sandbox.tmp_dir.clone()],
                    ..Default::default()
                },
            )
            .unwrap();
            if let Err(error) = prepared(&PreparedChild::of(&command).unwrap()) {
                return ChildEnd::NotStarted(error.to_string());
            }
            let ran = crate::domain::execute(
                command,
                deadline(),
                1 << 20,
                || false,
                crate::cargo_domain::TREE_DOMAIN,
            )
            .unwrap();
            assert!(ran.child_reaped, "{}", ran.outcome);
        } else if let Err(error) = prepared(&PreparedChild {
            expected_argv: json!(["/usr/bin/true"]),
            receipt: files.receipt.clone(),
            host_admission_nonce: None,
        }) {
            return ChildEnd::NotStarted(error.to_string());
        }
        self.started.store(true, Ordering::SeqCst);
        if let Some(during) = &self.during {
            during();
        }
        if let Some(hold) = &self.hold {
            wait_for("the test's release of the producer", || hold());
        }
        let stdout = fake_target(&sandbox.target_dir);
        let confirmed = |exit_code, survivors| ChildEnd::Confirmed {
            exit_code: Some(exit_code),
            outcome: "exited".into(),
            survivors,
            stdout: stdout.clone(),
            record: json!({}),
        };
        match self.behaviour {
            Behaviour::Success => confirmed(0, false),
            Behaviour::ExitFailure => confirmed(101, false),
            Behaviour::Survivors => confirmed(0, true),
            Behaviour::Unknown => ChildEnd::Unknown("child_not_reaped".into(), json!({})),
        }
    }
}

fn run_until(
    seed: &mut SeedLane,
    lane: &Lane,
    k: &SeedKey,
    child: &mut dyn SeedChild,
    until: Instant,
) -> Outcome {
    let mut record = json!({});
    let outcome = ensure_keyed(seed, &lane.inputs(until), k, child, &mut record).unwrap();
    merged(outcome, &record)
}

fn run(seed: &mut SeedLane, lane: &Lane, k: &SeedKey, child: &mut dyn SeedChild) -> Outcome {
    run_until(seed, lane, k, child, deadline())
}

fn outcome(o: &Outcome) -> String {
    o.record()["outcome"].as_str().unwrap().to_string()
}

fn census(s: &SealedStore) -> Census {
    let locked = s.lock().unwrap();
    s.census(&locked).unwrap()
}

#[test]
fn the_opt_in_round_trips_and_refuses_the_reuse_gate() {
    let (_t, lanes) = canonical_temp();
    let lane = private(&lanes.join("lane"));
    fs::create_dir(lane.join(".git")).unwrap();
    let config = GateSeedConfig {
        retain_bytes_cap: 1 << 30,
        reserve_bytes: 512 << 20,
        min_free_bytes: 0,
        gate_command: "cargo test --package improvementd".into(),
    };
    assert_eq!(read_opt_in(&lane).unwrap(), None);
    let receipt = opt_in_lane(&lanes, &lane, &config).unwrap();
    assert_eq!(receipt["schema"], OPT_IN_RECEIPT_SCHEMA);
    let opt_in = read_opt_in(&lane).unwrap().unwrap();
    assert_eq!(opt_in.gate_args, config.gate_args().unwrap());
    assert_eq!(opt_in.store_root, lanes.join(store::STORE_DIR));
    // A second opt-in is never written over the first.
    assert!(opt_in_lane(&lanes, &lane, &config).is_err());
    // An opt-in that is not its canonical encoding is refused.
    let path = lane.join(OPT_IN);
    let mut bytes = fs::read(&path).unwrap();
    bytes.insert(0, b' ');
    fs::write(&path, bytes).unwrap();
    assert!(read_opt_in(&lane).is_err());
    // Test 12: the power contract gate (reuse evidence) and non-test gates
    // never get a seed.
    for command in [
        crate::verification_reuse::POWER_COMMAND,
        "cargo check --package improvementd",
        "./scripts/x.sh",
    ] {
        let config = GateSeedConfig {
            gate_command: command.into(),
            ..config.clone()
        };
        assert!(config.gate_args().is_err(), "{command}");
    }
}

#[test]
fn the_seed_key_changes_with_each_input_and_not_with_limits() {
    let prepared = || crate::verification_reuse_context::PreparedInputs {
        test_runner_observation: None,
        tools: [("cargo".to_string(), json!({"sha256": "a"}))].into(),
        argv: vec!["/usr/bin/sandbox-exec".into(), "test".into()],
        env: [("CARGO_INCREMENTAL".to_string(), "0".to_string())].into(),
        profile_sha256: "sha256:p".into(),
        limits: json!({"memory_stop_bytes": 1}),
        capture_bytes: 1,
    };
    let deps = json!({"area": {"key": "area"}, "lock_sha256": "lock"});
    let args = gate_args();
    let k = |args: &[String],
             deps: &Value,
             vendor: &str,
             base: &BaseLayout,
             p: crate::verification_reuse_context::PreparedInputs| {
        seed_key(args, deps, vendor, base, &p).unwrap().key
    };
    let current = seed_key(&args, &deps, VENDOR_DIGEST, &base(), &prepared()).unwrap();
    let reference = current.key;
    assert_eq!(current.preimage["allowlist_rule"], "crates_io_units.v2");
    assert_eq!(reference, crate::sha256(&encode(&current.preimage)));
    let mut previous = current.preimage;
    previous["allowlist_rule"] = json!("crates_io_units.v1");
    assert_ne!(reference, crate::sha256(&encode(&previous)));
    assert_eq!(
        reference,
        k(&args, &deps, VENDOR_DIGEST, &base(), prepared())
    );
    let mut changed = vec![
        k(
            &args,
            &json!({"area": {"key": "other"}, "lock_sha256": "lock"}),
            VENDOR_DIGEST,
            &base(),
            prepared(),
        ),
        k(&args, &deps, &"1".repeat(64), &base(), prepared()),
    ];
    let mut other_base = base();
    other_base.digest = "9".repeat(64);
    changed.push(k(&args, &deps, VENDOR_DIGEST, &other_base, prepared()));
    let mut p = prepared();
    p.tools.insert("rustc".into(), json!({"sha256": "b"}));
    changed.push(k(&args, &deps, VENDOR_DIGEST, &base(), p));
    let mut p = prepared();
    p.argv.push("--lib".into());
    changed.push(k(&args, &deps, VENDOR_DIGEST, &base(), p));
    let mut p = prepared();
    p.env.insert("CARGO_PROFILE_TEST_DEBUG".into(), "0".into());
    changed.push(k(&args, &deps, VENDOR_DIGEST, &base(), p));
    let mut p = prepared();
    p.profile_sha256 = "sha256:q".into();
    changed.push(k(&args, &deps, VENDOR_DIGEST, &base(), p));
    let release: Vec<String> = ["test", "--release"].map(String::from).to_vec();
    changed.push(k(&release, &deps, VENDOR_DIGEST, &base(), prepared()));
    for key in &changed {
        assert_ne!(key, &reference);
    }
    assert_eq!(changed.iter().collect::<BTreeSet<_>>().len(), changed.len());
    // Limits (jobs, memory stop) are not in the key.
    let mut p = prepared();
    p.limits = json!({"memory_stop_bytes": 2});
    assert_eq!(reference, k(&args, &deps, VENDOR_DIGEST, &base(), p));
    // A different placement can execute its own checked test runner without
    // changing any compiler input of the producer's --no-run build.
    let mut p = prepared();
    p.test_runner_observation =
        Some(json!({"sha256":"another-lane","grant_sha256":"another-attempt"}));
    assert_eq!(reference, k(&args, &deps, VENDOR_DIGEST, &base(), p));
    // An unknown dependency area is not a key.
    assert!(seed_key(&args, &json!({}), VENDOR_DIGEST, &base(), &prepared()).is_err());
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("/usr/bin/git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn the_base_layout_reads_the_commit_objects_never_the_candidate() {
    let (_t, root) = canonical_temp();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    write(
        &repo.join("Cargo.toml"),
        b"[workspace]\nmembers = [\"a\"]\n",
    );
    write(&repo.join("a/Cargo.toml"), b"[package]\nname = \"a\"\n");
    write(&repo.join("a/src/lib.rs"), b"pub fn real() {}\n");
    write(
        &repo.join("a/build.rs"),
        b"fn main() { println!(\"x\"); }\n",
    );
    write(&repo.join("README.md"), b"not an input\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let commit = git(&repo, &["rev-parse", "HEAD"]);
    let git_dir = repo.join(".git");
    let before = tree::base_layout(&repo, &git_dir, &commit).unwrap();
    // Test 2: the candidate changes its worktree, index and Cargo
    // configuration; the base's inputs do not change.
    write(
        &repo.join(".cargo/config.toml"),
        b"[build]\nrustflags = [\"-Cplanted\"]\n",
    );
    write(&repo.join("a/src/lib.rs"), b"pub fn changed() {}\n");
    write(&repo.join("a/src/extra.rs"), b"\n");
    git(&repo, &["add", "-A"]);
    let after = tree::base_layout(&repo, &git_dir, &commit).unwrap();
    assert_eq!(before.digest, after.digest);
    assert_eq!(after.manifests.len(), 2);
    assert_eq!(after.sources, vec!["a/build.rs", "a/src/lib.rs"]);
    let (_u, out) = canonical_temp();
    let dest = private(&out.join("stub"));
    tree::write_stub_workspace(&after, &dest).unwrap();
    assert_eq!(
        fs::read(dest.join("a/src/lib.rs")).unwrap(),
        tree::STUB.as_bytes()
    );
    assert_eq!(
        fs::read(dest.join("a/build.rs")).unwrap(),
        tree::STUB.as_bytes()
    );
    assert!(!dest.join(".cargo").exists() && !dest.join("README.md").exists());
    // Test 15: a base whose workspace patches a source is not supported.
    write(
        &repo.join("Cargo.toml"),
        b"[workspace]\nmembers = [\"a\"]\n[patch.crates-io]\nfoo = { path = \"x\" }\n",
    );
    git(&repo, &["commit", "-q", "-am", "patch"]);
    let patched = git(&repo, &["rev-parse", "HEAD"]);
    let refused = tree::base_layout(&repo, &git_dir, &patched).unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("gate_seed_input_unsupported:source_override")
    );
    assert!(tree::base_layout(&repo, &git_dir, "zz").is_err());
}

#[test]
fn the_allowlist_keeps_only_crates_io_units() {
    let (_t, root) = canonical_temp();
    let target = private(&root.join("target"));
    let messages = fake_target(&target);
    let selection = tree::select_units(&target, &messages).unwrap();
    let kept: BTreeSet<_> = selection.files.iter().map(String::as_str).collect();
    assert_eq!(selection.units.len(), 3);
    assert_eq!(selection.path_units, 1);
    for file in &selection.files {
        assert!(!file.contains(PATH_H), "{file}");
    }
    assert!(kept.contains(format!("debug/deps/libfoo-{LIB_H}.rlib").as_str()));
    assert!(kept.contains(format!("debug/build/foo-{RUN_H}/out/generated.rs").as_str()));
    for excluded in [
        "debug/bar",
        "debug/.cargo-lock",
        ".rustc_info.json",
        "CACHEDIR.TAG",
    ] {
        assert!(!kept.contains(excluded), "{excluded}");
    }
    // A registry unit without its fingerprint is refused.
    fs::remove_dir_all(target.join(format!("debug/.fingerprint/foo-{LIB_H}"))).unwrap();
    assert!(tree::select_units(&target, &messages).is_err());
}

#[test]
fn per_unit_seed_does_not_capture_a_legacy_or_other_package_with_the_same_hash() {
    let (_t, root) = canonical_temp();
    let target = private(&root.join("target"));
    let unit = format!("debug/build/foo/{LIB_H}");
    let artifact = format!("{unit}/out/libfoo-{LIB_H}.rlib");
    let fingerprint = format!("{unit}/fingerprint/lib-foo");
    write(&target.join(&artifact), b"rlib");
    write(&target.join(&fingerprint), b"fp");
    write(
        &target.join(format!("debug/deps/libfoo-{LIB_H}.rlib")),
        b"legacy",
    );
    write(
        &target.join(format!("debug/build/bar/{LIB_H}/out/libbar.rlib")),
        b"path",
    );
    let message = json!({"reason":"compiler-artifact","package_id":format!("{REG}foo@1.0.0"),
        "filenames":[target.join(&artifact)]});
    let selection = tree::select_units(&target, message.to_string().as_bytes()).unwrap();
    assert_eq!(selection.files, vec![fingerprint.clone(), artifact]);
    assert_eq!(selection.units.len(), 1);
    fs::remove_file(target.join(fingerprint)).unwrap();
    write(
        &target.join(format!("debug/.fingerprint/foo-{LIB_H}/lib-foo")),
        b"legacy fp",
    );
    assert!(tree::select_units(&target, message.to_string().as_bytes()).is_err());
}

/// Publishes the fixture seed of `k` through the producer path.
fn publish_fixture(s: &SealedStore, parent: &Path, k: &SeedKey) -> Outcome {
    let lane = Lane::new(parent, "producer");
    let mut seed = seed_lane(s, &lane.root);
    let mut child = StandIn::new(Behaviour::Success);
    run(&mut seed, &lane, k, &mut child)
}

#[test]
fn a_producer_publishes_and_a_lane_at_another_path_places_it() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k = key("publish");
    let a = Lane::new(&lanes, "a");
    let mut seed = seed_lane(&s, &a.root);
    let mut child = StandIn::new(Behaviour::Success);
    let produced = run(&mut seed, &a, &k, &mut child);
    assert_eq!(outcome(&produced), "placed", "{}", produced.record());
    let record = produced.record();
    assert_eq!(record["built"], true);
    assert_eq!(record["claim_end"]["state"], "published");
    assert_eq!(record["join"]["outcome"], prejoin::IN_FLIGHT_PRODUCER);
    // Nothing of the claim stays: no reservation, intent, pin or staging.
    let after = census(&s);
    assert!(after.claims.is_empty() && after.unknown.is_empty());
    let snapshot = store::snapshot(&s.root);
    assert_eq!(snapshot["keys"], json!([k.key]));
    assert_eq!(snapshot["pins"], json!([]));
    assert_eq!(snapshot["intents"], json!([]));
    // The published tree is read-only and holds the registry units only.
    let published = s.key_dir(&k.key).join(store::TREE);
    assert!(!published.join("debug/bar").exists());
    assert!(
        !published
            .join(format!("debug/deps/libbar-{PATH_H}.rlib"))
            .exists()
    );
    // Test 5: the placed copy is an independent inode; writing it does not
    // reach the published file.
    let placed = a.target.join(format!("debug/deps/libfoo-{LIB_H}.rlib"));
    let source = published.join(format!("debug/deps/libfoo-{LIB_H}.rlib"));
    let (pm, sm) = (
        fs::metadata(&placed).unwrap(),
        fs::metadata(&source).unwrap(),
    );
    assert_ne!((pm.dev(), pm.ino()), (sm.dev(), sm.ino()));
    assert_eq!(
        (pm.nlink(), pm.mtime(), pm.mtime_nsec()),
        (1, sm.mtime(), sm.mtime_nsec())
    );
    fs::write(&placed, b"written by the gate").unwrap();
    assert_eq!(fs::read(&source).unwrap(), b"rlib");
    // Another lane (another path) places the same key without building.
    let b = Lane::new(&lanes, "b");
    let mut seed_b = seed_lane(&s, &b.root);
    let mut never = StandIn::new(Behaviour::Unknown);
    let placed_b = run(&mut seed_b, &b, &k, &mut never);
    assert_eq!(outcome(&placed_b), "placed");
    assert_eq!(never.runs.load(Ordering::SeqCst), 0);
    // What the gate then did: one unit rewritten, one added.
    let seal: Value =
        serde_json::from_slice(&fs::read(s.key_dir(&k.key).join(store::SEAL)).unwrap()).unwrap();
    write(
        &b.target
            .join(format!("debug/.fingerprint/foo-{LIB_H}/lib-foo")),
        b"rewritten",
    );
    write(
        &b.target
            .join("debug/.fingerprint/cand-9999999999999999/lib-cand"),
        b"new",
    );
    let after_run = tree::after_run(&b.target, &seal);
    assert_eq!(after_run["sealed_units"], 3);
    assert_eq!(after_run["fresh_units"], 2);
    assert_eq!(after_run["rebuilt_units"], json!([format!("foo-{LIB_H}")]));
    assert_eq!(after_run["new_units"], json!(["cand-9999999999999999"]));
}

#[test]
fn a_tampered_seed_blocks_is_kept_and_is_never_built_again() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k = key("tamper");
    assert_eq!(outcome(&publish_fixture(&s, &lanes, &k)), "placed");
    let file = s
        .key_dir(&k.key)
        .join(store::TREE)
        .join(format!("debug/deps/libfoo-{LIB_H}.rlib"));
    let mtime = fs::metadata(&file).unwrap().modified().unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&file, b"rliB").unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    let tampered = crate::sha256(&fs::read(&file).unwrap());
    let b = Lane::new(&lanes, "b");
    let mut never = StandIn::new(Behaviour::Success);
    let blocked = run(&mut seed_lane(&s, &b.root), &b, &k, &mut never);
    assert_eq!(outcome(&blocked), "blocked:seed_seal_mismatch");
    assert!(
        blocked.record()["mismatch"]
            .as_str()
            .unwrap()
            .starts_with("content_differs:")
    );
    // Test 14: nothing was placed and nothing was built.
    assert!(fs::read_dir(&b.target).unwrap().next().is_none());
    assert_eq!(never.runs.load(Ordering::SeqCst), 0);
    // The key is kept as it is (quarantined) and never reclaimed.
    assert!(
        fs::symlink_metadata(s.root.join("quarantine").join(format!("{}.json", k.key))).is_ok()
    );
    s.reclaim(u64::MAX / 4).unwrap();
    assert_eq!(crate::sha256(&fs::read(&file).unwrap()), tampered);
    let c = census(&s);
    assert!(c.quarantined_bytes > 0 && c.published_bytes == 0);
    // Supplement 3: a later lane is blocked at once; no claim, no build of
    // the same key.
    let generation = |s: &SealedStore| {
        let locked = s.lock().unwrap();
        s.marker(&locked, &k.key).unwrap().map(|m| m.0)
    };
    let before = generation(&s);
    let c_lane = Lane::new(&lanes, "c");
    let again = run(&mut seed_lane(&s, &c_lane.root), &c_lane, &k, &mut never);
    assert_eq!(outcome(&again), "blocked:seed_key_quarantined");
    assert_eq!(generation(&s), before);
    assert_eq!(never.runs.load(Ordering::SeqCst), 0);
}

#[test]
fn seal_verification_catches_each_kind_of_change() {
    let (_t, root) = canonical_temp();
    let tree_dir = private(&root.join("tree"));
    write(&tree_dir.join("a/one"), b"one");
    write(&tree_dir.join("two"), b"two");
    let (files, dirs, _) = tree::seal_entries(&tree_dir).unwrap();
    let seal = json!({"files": files, "directories": dirs});
    crate::deps::make_read_only(&tree_dir).unwrap();
    tree::verify(&tree_dir, &seal).unwrap();
    let mode = |p: &Path, m: u32| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
    // A file added.
    mode(&tree_dir, 0o755);
    write(&tree_dir.join("three"), b"3");
    mode(&tree_dir.join("three"), 0o444);
    mode(&tree_dir, 0o555);
    assert!(tree::verify(&tree_dir, &seal).is_err());
    mode(&tree_dir, 0o755);
    fs::remove_file(tree_dir.join("three")).unwrap();
    mode(&tree_dir, 0o555);
    tree::verify(&tree_dir, &seal).unwrap();
    // A mode change.
    mode(&tree_dir.join("two"), 0o555);
    assert!(
        matches!(tree::verify(&tree_dir, &seal), Err(TaskError::Corrupt(reason)) if reason.starts_with("metadata_differs"))
    );
    mode(&tree_dir.join("two"), 0o444);
    // A modification time change.
    let file = fs::File::open(tree_dir.join("two")).unwrap();
    file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(7))
        .unwrap();
    assert!(
        matches!(tree::verify(&tree_dir, &seal), Err(TaskError::Corrupt(reason)) if reason.starts_with("metadata_differs"))
    );
    // A writable file.
    mode(&tree_dir.join("a/one"), 0o644);
    assert!(tree::verify(&tree_dir, &seal).is_err());
}

#[test]
fn a_placement_that_fails_part_way_leaves_an_empty_target() {
    let (_t, root) = canonical_temp();
    let tree_dir = private(&root.join("tree"));
    write(&tree_dir.join("a/one"), b"one");
    let (files, dirs, _) = tree::seal_entries(&tree_dir).unwrap();
    let mut seal = json!({"files": files, "directories": dirs});
    // A sealed file the tree does not have: the clone fails part way and the
    // target is emptied again.
    seal["files"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path":"zz","bytes":1,"executable":false,"mtime":[0,0],"sha256":"x"}));
    let target = private(&root.join("target"));
    assert!(matches!(
        tree::place(&tree_dir, &seal, &target),
        Err(PlaceError::Other(_))
    ));
    assert!(fs::read_dir(&target).unwrap().next().is_none());
    // A target that is not empty is refused.
    write(&target.join("x"), b"x");
    assert!(tree::place(&tree_dir, &seal, &target).is_err());
}

#[test]
fn concurrent_requests_build_once_and_the_waiter_places() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k = key("concurrent");
    let runs = Arc::new(AtomicUsize::new(0));
    // Whichever lane claims the key, its child does not end before the
    // other lane is waiting on that claim (its interrupt check ran), so the
    // waiter joins deterministically.
    let waiting = [
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    ];
    let handles: Vec<_> = (0..2)
        .map(|i| {
            let s = s.clone();
            let k = k.clone();
            let runs = runs.clone();
            let lanes = lanes.clone();
            let mine = waiting[i].clone();
            let other = waiting[1 - i].clone();
            std::thread::spawn(move || {
                let lane = Lane::waiting(&lanes, &format!("l{i}"), mine);
                let mut seed = seed_lane(&s, &lane.root);
                let mut child = StandIn::new(Behaviour::Success);
                child.runs = runs;
                child.hold = Some(Arc::new(move || other.load(Ordering::SeqCst)));
                let o = run(&mut seed, &lane, &k, &mut child);
                (outcome(&o), o.record())
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(runs.load(Ordering::SeqCst), 1, "{results:?}");
    for (o, record) in &results {
        assert_eq!(o, "placed", "{record}");
    }
    let joins: Vec<&Value> = results.iter().map(|(_, r)| &r["join"]["outcome"]).collect();
    assert!(
        joins.contains(&&json!(prejoin::IN_FLIGHT_PRODUCER)),
        "{joins:?}"
    );
    assert!(joins.contains(&&json!(prejoin::JOINED)), "{joins:?}");
}

#[test]
fn confirmed_failures_are_misses_and_a_later_request_takes_over() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k = key("failure");
    for (behaviour, reason) in [
        (
            Behaviour::ExitFailure,
            "absent:producer_failed:exited:Some(101)",
        ),
        (
            Behaviour::Survivors,
            "absent:producer_failed:descendants_survived_exit",
        ),
    ] {
        let lane = Lane::new(&lanes, "f");
        let mut child = StandIn::new(behaviour);
        let o = run(&mut seed_lane(&s, &lane.root), &lane, &k, &mut child);
        assert_eq!(outcome(&o), reason, "{}", o.record());
        assert_eq!(o.record()["claim_end"]["state"], "failed");
        assert_eq!(o.record()["claim_end"]["written"], true);
        // Test 11: nothing published; the staging is reclaimable; nothing
        // of the claim is held.
        assert!(!s.key_dir(&k.key).exists());
        let c = census(&s);
        assert!(c.claims.is_empty() && c.unknown.is_empty(), "{c:?}");
        assert_eq!(store::snapshot(&s.root)["intents"], json!([]));
        // The gate builds in its own, still empty, target.
        assert!(fs::read_dir(&lane.target).unwrap().next().is_none());
    }
    // Test 13: the next request takes over the failed claim and builds.
    let lane = Lane::new(&lanes, "next");
    let mut child = StandIn::new(Behaviour::Success);
    let o = run(&mut seed_lane(&s, &lane.root), &lane, &k, &mut child);
    assert_eq!(outcome(&o), "placed", "{}", o.record());
    assert_eq!(o.record()["join"]["outcome"], prejoin::TAKEOVER);
    assert!(
        o.record()["previous_producer"]
            .as_str()
            .unwrap()
            .starts_with("producer_failed:")
    );
}

#[test]
fn a_corrupt_marker_blocks_instead_of_building() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k = key("corrupt");
    let in_flight = private(&s.root.join("in-flight"));
    crate::domain::write_new(&in_flight.join(format!("{}.json", k.key)), b"{\"x\":1}\n").unwrap();
    let lane = Lane::new(&lanes, "l");
    let mut child = StandIn::new(Behaviour::Success);
    let o = run(&mut seed_lane(&s, &lane.root), &lane, &k, &mut child);
    assert!(
        outcome(&o).starts_with("blocked:seed_store_anomaly:"),
        "{}",
        outcome(&o)
    );
    assert_eq!(child.runs.load(Ordering::SeqCst), 0);
}

#[test]
fn an_unknown_producer_end_holds_the_claim_and_blocks_its_waiters() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k = key("unknown");
    let a = Lane::new(&lanes, "a");
    let mut child = StandIn::new(Behaviour::Unknown);
    let o = run(&mut seed_lane(&s, &a.root), &a, &k, &mut child);
    assert!(
        outcome(&o).starts_with("blocked:seed_producer_termination_unknown"),
        "{}",
        o.record()
    );
    assert_eq!(o.record()["claim_held"], true);
    // Test 7: the claim, its reservation, staging and intent stay.
    assert_eq!(census(&s).claims.len(), 1);
    assert_eq!(
        store::snapshot(&s.root)["intents"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // A waiter whose own limit comes first (its deadline less the broker's
    // 30 s margin, here half a second away) is blocked, never a miss, and
    // typed as its own limit, not as the producer's end.
    let b = Lane::new(&lanes, "b");
    let mut never = StandIn::new(Behaviour::Success);
    let soon = Instant::now() + Duration::from_millis(30_500);
    let waited = run_until(&mut seed_lane(&s, &b.root), &b, &k, &mut never, soon);
    assert!(
        outcome(&waited).starts_with("blocked:seed_join_deadline_own:"),
        "{}",
        outcome(&waited)
    );
    assert_eq!(never.runs.load(Ordering::SeqCst), 0);
    // Supplement 1: the cycle's end alone closes nothing; the producer
    // (this process) is alive and its receipt is missing.
    let binding = lane_binding(&a.root);
    let closed = close_lane_claims(
        &s.root,
        &s.policy_sha256,
        &binding.task_id,
        &a.root,
        binding.lane_identity,
        true,
    )
    .unwrap();
    assert_eq!(closed["closed"], json!([]));
    assert_eq!(closed["kept"][0]["reason"], "receipt_missing");
    assert_eq!(census(&s).claims.len(), 1);
}

/// A real original supervisor receipt: `/usr/bin/true` under the tree
/// supervisor. Returns its supervised argv.
pub(crate) fn supervised_true(dir: &Path, receipt: &Path) -> Value {
    let command = crate::cargo_domain::tree_supervised_command(
        vec!["/usr/bin/true".into()],
        dir,
        Vec::new(),
        receipt,
        deadline(),
        crate::cargo_domain::TreeLimits {
            scan_roots: vec![dir.to_path_buf()],
            ..Default::default()
        },
    )
    .unwrap();
    let spec = PreparedChild::of(&command).unwrap();
    let ran = crate::domain::execute(
        command,
        deadline(),
        1 << 20,
        || false,
        crate::cargo_domain::TREE_DOMAIN,
    )
    .unwrap();
    assert!(ran.child_reaped, "{}", ran.outcome);
    spec.expected_argv
}

/// An owner record of a process that has ended.
pub(crate) fn ended_owner(lane: &Path) -> prejoin::Owner {
    let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let pid = child.id() as i64;
    child.wait().unwrap();
    prejoin::Owner {
        pid,
        start_token: "0".repeat(64),
        boot_session: kagiroi_broker::hostproc::boot_session().unwrap(),
        lease_epoch: 1,
        owner_nonce: nonce().unwrap(),
        checkout_root: lane.into(),
    }
}

/// Claims `k` as `owner` with the permitted deadline `deadline_epoch_ms`.
pub(crate) fn claim_with_deadline(
    s: &SealedStore,
    k: &SeedKey,
    owner: &prejoin::Owner,
    deadline_epoch_ms: u64,
) -> ClaimId {
    let joined = prejoin::join_with::<()>(
        &s.root,
        &prejoin::Prekey {
            key: k.key.clone(),
            summary: json!({}),
        },
        &prejoin::Claimant {
            owner: owner.clone(),
            reserving: false,
            deadline_epoch_ms: Some(deadline_epoch_ms),
        },
        &prejoin::Wait::for_flight(Some(kagiroi_broker::hostproc::epoch_ms() + 120_000)),
        &mut || None,
        &|| false,
    );
    let prejoin::Joined::Build { claim, .. } = joined else {
        panic!("not a build: {}", joined.record());
    };
    ClaimId::from_claim(&claim)
}

/// Claims `k` as `owner` and admits it (reservation and staging).
pub(crate) fn admitted(s: &SealedStore, k: &SeedKey, owner: &prejoin::Owner) -> ClaimId {
    let claim = claim_with_deadline(s, k, owner, kagiroi_broker::hostproc::epoch_ms() + 60_000);
    let locked = s.lock().unwrap();
    s.admit(&locked, &claim).unwrap().unwrap();
    claim
}

#[test]
fn only_the_original_receipt_bound_to_the_claim_closes_it() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let lane = private(&lanes.join("lane"));
    let binding = lane_binding(&lane);
    let identity = binding.lane_identity;
    let close = |cycle: bool| {
        close_lane_claims(
            &s.root,
            &s.policy_sha256,
            &binding.task_id,
            &lane,
            identity,
            cycle,
        )
        .unwrap()
    };
    let state = |k: &SeedKey| {
        let locked = s.lock().unwrap();
        s.marker(&locked, &k.key).unwrap().unwrap().2
    };
    let intent = |claim: &ClaimId, owner: &prejoin::Owner, receipt: &Path, argv: &Value| Intent {
        schema: store::INTENT_SCHEMA.into(),
        claim: claim.clone(),
        owner: owner_value(owner),
        lane: binding.clone(),
        reserve_bytes: s.policy.reserve_bytes,
        receipt: receipt.into(),
        expected_argv: argv.clone(),
        host_admission_nonce: None,
    };
    let write_intent = |i: &Intent| {
        let locked = s.lock().unwrap();
        s.write_intent(&locked, i).unwrap();
    };
    let receipts = private(&lane.join("receipts"));
    let good = receipts.join("good.json");
    let argv = supervised_true(&receipts, &good);
    let owner = ended_owner(&lane);

    // S1-a: an ended owner, but no receipt: kept.
    let k = key("s1a");
    let claim = admitted(&s, &k, &owner);
    write_intent(&intent(
        &claim,
        &owner,
        &receipts.join("missing.json"),
        &argv,
    ));
    assert_eq!(close(true)["kept"][0]["reason"], "receipt_missing");
    assert_eq!(state(&k), "building");

    // S1-b: a receipt of another command: kept.
    let k = key("s1b");
    let claim = admitted(&s, &k, &owner);
    write_intent(&intent(&claim, &owner, &good, &json!(["/bin/echo"])));
    let kept = close(true)["kept"].clone();
    assert!(
        kept.as_array()
            .unwrap()
            .iter()
            .any(|k| k["reason"] == "receipt_termination_unconfirmed"),
        "{kept}"
    );
    assert_eq!(state(&k), "building");

    // The right receipt while the owner is alive: kept.
    let k = key("s1b-alive");
    let alive = prejoin::Owner::current(1, &nonce().unwrap(), &lane).unwrap();
    let claim = admitted(&s, &k, &alive);
    write_intent(&intent(&claim, &alive, &good, &argv));
    close(true);
    assert_eq!(state(&k), "building");

    // S1-c: the bound, confirmed receipt of an ended producer closes its
    // claim as failed; its staging becomes reclaimable.
    let k = key("s1c");
    let claim = admitted(&s, &k, &owner);
    write_intent(&intent(&claim, &owner, &good, &argv));
    let closed = close(false);
    assert!(
        closed["closed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["claim"]["key"] == k.key.as_str() && c["state"] == "failed"),
        "{closed}"
    );
    assert_eq!(state(&k), "failed");
    assert!(!s.staging(&claim).exists());

    // Before launch: a pending record and a claim, no intent.
    let k = key("before-launch");
    let dead = ended_owner(&lane);
    {
        let locked = s.lock().unwrap();
        s.write_pending(&locked, &k.key, &owner_value(&dead), &binding)
            .unwrap();
    }
    let claim = admitted(&s, &k, &dead);
    let closed = close(false);
    assert!(
        closed["closed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["before_launch"] == true && c["claim"]["key"] == k.key.as_str()),
        "{closed}"
    );
    assert_eq!(state(&k), "failed");
    assert!(!s.staging(&claim).exists());
    // PR #259 external review (P1-1): an unreadable record that no lane's
    // note attributes may be this lane's: it is kept, never closed.
    crate::domain::write_new(&s.root.join("intents").join("broken.json"), b"{").unwrap();
    let closed = close(false);
    assert!(
        closed["kept"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["record"] == "intents/broken.json" && k["reason"] == "record_unattributed"),
        "{closed}"
    );
    assert_eq!(closed["other_lane_unreadable"], json!([]), "{closed}");
    fs::remove_file(s.root.join("intents").join("broken.json")).unwrap();
    assert_eq!(
        fs::read_dir(s.root.join("intents")).unwrap().count(),
        3,
        "claims that cannot be closed stay"
    );
    // Review F9: the close opens the store its lane's opt-in bound; a store
    // whose policy is not that one is refused.
    assert!(
        close_lane_claims(
            &s.root,
            &"0".repeat(64),
            &binding.task_id,
            &lane,
            identity,
            false
        )
        .is_err()
    );
}

/// Makes the broker's marker unwritable while `during` is set (its store's
/// `claims` directory is no longer private, so every marker write refuses),
/// and restores it.
pub(crate) fn marker_writes(store_root: &Path, allowed: bool) {
    let mode = if allowed { 0o700 } else { 0o500 };
    fs::set_permissions(store_root.join("claims"), fs::Permissions::from_mode(mode)).unwrap();
}

/// Review F3 (replaces the old S1-d): a producer that published but whose
/// publication could not be written to the broker's marker is a store
/// anomaly (not an authority mismatch); its intent stays, and the close
/// records the claim as published from the original receipt.
#[test]
fn a_publication_whose_end_cannot_be_written_is_closed_as_published() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k = key("publish-unrecorded");
    let lane = Lane::new(&lanes, "a");
    let mut seed = seed_lane(&s, &lane.root);
    let mut child = StandIn::new(Behaviour::Success);
    child.real_receipt = true;
    let root = s.root.clone();
    child.during = Some(Arc::new(move || marker_writes(&root, false)));
    let o = run(&mut seed, &lane, &k, &mut child);
    marker_writes(&s.root, true);
    assert!(
        outcome(&o)
            .starts_with("blocked:seed_store_anomaly:claim_finish_failed_after_publication:"),
        "{}",
        o.record()
    );
    assert_eq!(o.record()["claim_held"], true);
    // Published, its reservation released, its intent kept.
    assert!(s.key_dir(&k.key).join(store::SEAL).exists());
    assert!(census(&s).claims.is_empty());
    assert_eq!(
        store::snapshot(&s.root)["intents"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let binding = &seed.lane;
    let close = || {
        close_lane_claims_with(
            &s.root,
            &s.policy_sha256,
            &binding.task_id,
            &binding.lane_path,
            binding.lane_identity,
            false,
            &|_| false,
        )
        .unwrap()
    };
    // A published seal of another artifact contract closes nothing.
    let path = s.key_dir(&k.key).join(store::SEAL);
    let sealed = fs::read(&path).unwrap();
    let reseal = |bytes: &[u8]| {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    };
    let mut other: Value = serde_json::from_slice(&sealed).unwrap();
    other["contract"] = json!("another.artifact.contract");
    reseal(&encode(&other));
    let held = close();
    assert_eq!(held["closed"], json!([]), "{held}");
    assert!(
        kept_reasons(&held).contains(&"published_seal_family_unconfirmed".to_string()),
        "{held}"
    );
    reseal(&sealed);
    let closed = close();
    assert_eq!(closed["closed"][0]["state"], "published", "{closed}");
    let locked = s.lock().unwrap();
    assert_eq!(s.marker(&locked, &k.key).unwrap().unwrap().2, "published");
    drop(locked);
    assert_eq!(store::snapshot(&s.root)["intents"], json!([]));
    // A later lane places it.
    let b = Lane::new(&lanes, "b");
    let mut never = StandIn::new(Behaviour::Unknown);
    let placed = run(&mut seed_lane(&s, &b.root), &b, &k, &mut never);
    assert_eq!(outcome(&placed), "placed");
}

/// A published key as a producer leaves it: a read-only directory with a
/// seal naming it (published at `at`) and a `bytes`-sized file, the seal
/// listing that file (a reclaim deletes only a key that matches its seal).
fn fake_published(s: &SealedStore, key: &str, bytes: usize, at: u64) -> PathBuf {
    let dir = private(&s.root.join(key));
    write(&dir.join("tree/blob"), &vec![0u8; bytes]);
    let (files, directories, _) = tree::seal_entries(&dir.join(store::TREE)).unwrap();
    write(
        &dir.join(store::SEAL),
        &encode(
            &json!({"schema": SEAL_SCHEMA, "contract": CONTRACT, "key": key,
            "published_epoch_ms": at, "files": files, "directories": directories}),
        ),
    );
    crate::deps::make_read_only(&dir).unwrap();
    dir
}

#[test]
fn the_cap_reclaims_unreferenced_keys_first_and_is_a_miss_beyond_them() {
    let (_t, lanes) = canonical_temp();
    let reserve = 2 << 20;
    let s = store(&lanes, 8 << 20, reserve);
    let first = key("first");
    assert_eq!(outcome(&publish_fixture(&s, &lanes, &first)), "placed");
    // A pinned key the cap cannot reclaim, and an unpinned old one it can.
    let pinned = fake_published(&s, &"f".repeat(64), 4 << 20, 1);
    let old = fake_published(&s, &"e".repeat(64), 3 << 19, 2);
    {
        let locked = s.lock().unwrap();
        s.pin(
            &locked,
            &"f".repeat(64),
            &"1".repeat(64),
            &json!({"lane": lane_binding(&lanes)}),
        )
        .unwrap();
    }
    let second = key("second");
    let o = publish_fixture(&s, &lanes, &second);
    assert_eq!(outcome(&o), "placed", "{}", o.record());
    // Test 8: only the unpinned key was reclaimed, and only what the new
    // reservation needed.
    assert!(!old.exists());
    assert!(pinned.exists() && s.key_dir(&first.key).exists());
    assert_eq!(
        o.record()["reclaim"]["renamed"][0]["key"],
        "e".repeat(64).as_str()
    );
    // Tests 10 and 16: nothing more can be reclaimed, so a third key is a
    // typed miss after the reclaim; the gate builds without a seed.
    fake_published(&s, &"9".repeat(64), 3 << 19, 3);
    {
        let locked = s.lock().unwrap();
        for (k, id) in [
            (first.key.clone(), "2"),
            (second.key.clone(), "3"),
            ("9".repeat(64), "4"),
        ] {
            s.pin(
                &locked,
                &k,
                &id.repeat(64),
                &json!({"lane": lane_binding(&lanes)}),
            )
            .unwrap();
        }
    }
    let third = key("third");
    let o = publish_fixture(&s, &lanes, &third);
    assert_eq!(
        outcome(&o),
        "absent:seed_store_cap_exceeded",
        "{}",
        o.record()
    );
    assert_eq!(o.record()["claim_end"]["state"], "failed");
    assert!(census(&s).claims.is_empty());
    assert!(!s.key_dir(&third.key).exists());
}

/// Review F5: store anomalies are typed blocks, never misses; Tasks that
/// make the store together see one policy (no false miss from the race).
#[test]
fn store_anomalies_refuse_the_opt_in_as_blocks_and_concurrent_creation_agrees() {
    let (_t, root) = canonical_temp();
    let config = GateSeedConfig {
        retain_bytes_cap: 1 << 30,
        reserve_bytes: 512 << 20,
        min_free_bytes: 0,
        gate_command: "cargo test --package improvementd".into(),
    };
    let lane = |name: &str| {
        let lane = private(&root.join(name));
        fs::create_dir(lane.join(".git")).unwrap();
        lane
    };
    let anomaly = |r: Result<Value, OptInRefusal>| match r {
        Err(refusal @ OptInRefusal::Anomaly(_)) => refusal.outcome(),
        other => panic!("not an anomaly: {other:?}"),
    };
    // A store directory that is not private.
    let open_lanes = private(&root.join("open"));
    fs::create_dir(open_lanes.join(store::STORE_DIR)).unwrap();
    fs::set_permissions(
        open_lanes.join(store::STORE_DIR),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let outcome = anomaly(opt_in_lane(&open_lanes, &lane("l1"), &config));
    assert!(
        outcome.starts_with("blocked:gate_seed_opt_in_refused:") && outcome.contains("not_private"),
        "{outcome}"
    );
    // A store of another policy.
    let lanes = private(&root.join("lanes"));
    opt_in_lane(&lanes, &lane("l2"), &config).unwrap();
    let other = GateSeedConfig {
        retain_bytes_cap: 2 << 30,
        ..config.clone()
    };
    assert!(anomaly(opt_in_lane(&lanes, &lane("l3"), &other)).contains("policy_differs"));
    // A store reached through a link is not canonical.
    let linked = root.join("linked");
    std::os::unix::fs::symlink(&lanes, &linked).unwrap();
    assert!(anomaly(opt_in_lane(&linked, &lane("l4"), &config)).contains("not_canonical"));
    // Eight Tasks making one new store together: every one opts in with the
    // same policy.
    let fresh = private(&root.join("fresh"));
    let lanes_of: Vec<PathBuf> = (0..8).map(|i| lane(&format!("c{i}"))).collect();
    let barrier = Arc::new(std::sync::Barrier::new(lanes_of.len()));
    let handles: Vec<_> = lanes_of
        .into_iter()
        .map(|lane| {
            let (fresh, config, barrier) = (fresh.clone(), config.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                opt_in_lane(&fresh, &lane, &config).map(|r| r["opt_in"]["policy_sha256"].clone())
            })
        })
        .collect();
    let policies: BTreeSet<String> = handles
        .into_iter()
        .map(|h| h.join().unwrap().unwrap().as_str().unwrap().to_string())
        .collect();
    assert_eq!(policies.len(), 1, "{policies:?}");
}

/// Review F8: a reclaim takes nothing while the census has entries it
/// cannot attribute; a reclaim directory that another process is deleting
/// is counted as far as it still exists, never an anomaly. Review F10: a
/// pending record of a waiter that ended does not keep a key.
#[test]
fn reclaim_and_census_tolerate_what_they_must_and_nothing_else() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 8 << 20, 2 << 20);
    let old = fake_published(&s, &"e".repeat(64), 3 << 19, 1);
    let unknown = private(&s.root.join("stray"));
    let record = s.reclaim(u64::MAX / 4).unwrap();
    assert_eq!(
        record["skipped"]["reason"], "census_unknown_entries",
        "{record}"
    );
    assert!(old.exists());
    fs::remove_dir(&unknown).unwrap();
    // A pending record of an ended waiter does not keep the key; one of a
    // live process does.
    let binding = lane_binding(&lanes);
    {
        let locked = s.lock().unwrap();
        let live = prejoin::Owner::current(1, &nonce().unwrap(), &lanes).unwrap();
        s.write_pending(&locked, &"e".repeat(64), &owner_value(&live), &binding)
            .unwrap();
    }
    s.reclaim(u64::MAX / 4).unwrap();
    assert!(old.exists());
    for entry in fs::read_dir(s.root.join("intents")).unwrap() {
        fs::remove_file(entry.unwrap().path()).unwrap();
    }
    {
        let locked = s.lock().unwrap();
        s.write_pending(
            &locked,
            &"e".repeat(64),
            &owner_value(&ended_owner(&lanes)),
            &binding,
        )
        .unwrap();
    }
    s.reclaim(u64::MAX / 4).unwrap();
    assert!(!old.exists());
    // A reclaim directory that vanished while it was walked counts nothing.
    assert_eq!(
        store::reclaim_usage(&s.root.join(".reclaim.gone"), s.identity.0).unwrap(),
        0
    );
    assert!(store::reclaim_usage(&s.root.join("missing"), s.identity.0).is_ok());
}

/// Review R259-3: a publication stopped after its rename and root sync,
/// before its reservation was released, leaves the published seed, the
/// intent and the reservation. The close settles it: the seed is kept, the
/// marker records the publication, the reservation and intent are gone (the
/// claim is no longer charged), and closing again changes nothing.
#[test]
fn a_publication_stopped_before_its_reservation_release_is_settled_by_the_close() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let lane = private(&lanes.join("lane"));
    let binding = lane_binding(&lane);
    let identity = binding.lane_identity;
    let receipts = private(&lane.join("receipts"));
    let good = receipts.join("good.json");
    let argv = supervised_true(&receipts, &good);
    let owner = ended_owner(&lane);
    let k = key("published-reserved");
    let claim = admitted(&s, &k, &owner);
    {
        let locked = s.lock().unwrap();
        s.write_intent(
            &locked,
            &Intent {
                schema: store::INTENT_SCHEMA.into(),
                claim: claim.clone(),
                owner: owner_value(&owner),
                lane: binding.clone(),
                reserve_bytes: s.policy.reserve_bytes,
                receipt: good.clone(),
                expected_argv: argv.clone(),
                host_admission_nonce: None,
            },
        )
        .unwrap();
    }
    // Staged, sealed and read-only; then the publication's rename and root
    // sync, and the stop before the reservation is released.
    let staging = s.staging(&claim);
    write(&staging.join(store::TREE).join("unit"), b"unit");
    crate::domain::write_new(
        &staging.join(store::SEAL),
        &encode(
            &json!({"schema": SEAL_SCHEMA, "contract": CONTRACT, "key": k.key,
            "claim": {"generation": claim.generation, "nonce": claim.nonce},
            "published_epoch_ms": 1}),
        ),
    )
    .unwrap();
    crate::deps::make_read_only(&staging).unwrap();
    crate::deps::publish(&staging, &s.key_dir(&k.key)).unwrap();
    fs::File::open(&s.root).unwrap().sync_all().unwrap();
    let before = census(&s);
    assert_eq!(before.claims.len(), 1);
    assert_eq!(before.claims[0].staged_bytes, 0);
    assert_eq!(before.claims[0].charged_bytes, s.policy.reserve_bytes);
    let close = || {
        close_lane_claims_with(
            &s.root,
            &s.policy_sha256,
            &binding.task_id,
            &lane,
            identity,
            false,
            &|_| false,
        )
        .unwrap()
    };
    let closed = close();
    assert_eq!(closed["closed"][0]["state"], "published", "{closed}");
    assert_eq!(closed["kept"], json!([]), "{closed}");
    let check = || {
        let locked = s.lock().unwrap();
        assert_eq!(s.marker(&locked, &k.key).unwrap().unwrap().2, "published");
        drop(locked);
        assert!(s.key_dir(&k.key).join(store::SEAL).exists());
        let snapshot = store::snapshot(&s.root);
        assert_eq!(snapshot["reservations"], json!([]), "{snapshot}");
        assert_eq!(snapshot["intents"], json!([]), "{snapshot}");
        let after = census(&s);
        assert!(after.claims.is_empty());
        assert_eq!(after.unrealized(), 0);
        assert!(after.published_bytes > 0);
    };
    check();
    // Closing again is safe and changes nothing.
    let again = close();
    assert_eq!(again["closed"], json!([]), "{again}");
    assert_eq!(again["kept"], json!([]), "{again}");
    check();
}

/// An opted-in lane (its retention pin written) with one admitted claim
/// whose producer ended without a publication: its intent names an
/// original receipt in the lane that confirms the end.
struct PinnedClaim {
    _temp: tempfile::TempDir,
    lane: PathBuf,
    store: SealedStore,
    receipt: PathBuf,
    task_id: String,
    identity: store::DirIdentity,
    key: String,
}

impl PinnedClaim {
    fn new(name: &str) -> Self {
        let (temp, lanes) = canonical_temp();
        let lane = private(&lanes.join("lane"));
        fs::create_dir(lane.join(".git")).unwrap();
        let opted = opt_in_lane(&lanes, &lane, &pinned_config()).unwrap();
        let s = SealedStore::open(
            &lanes.join(store::STORE_DIR),
            opted["opt_in"]["policy_sha256"].as_str().unwrap(),
        )
        .unwrap();
        let binding = lane_binding(&lane);
        let receipts = private(&lane.join("receipts"));
        let receipt = receipts.join("seed-1.supervisor.json");
        let argv = supervised_true(&receipts, &receipt);
        let owner = ended_owner(&lane);
        let k = key(name);
        let claim = admitted(&s, &k, &owner);
        {
            let locked = s.lock().unwrap();
            s.write_intent(
                &locked,
                &Intent {
                    schema: store::INTENT_SCHEMA.into(),
                    claim,
                    owner: owner_value(&owner),
                    lane: binding.clone(),
                    reserve_bytes: s.policy.reserve_bytes,
                    receipt: receipt.clone(),
                    expected_argv: argv,
                    host_admission_nonce: None,
                },
            )
            .unwrap();
        }
        assert!(lane.join(LANE_PIN).is_file());
        Self {
            _temp: temp,
            identity: binding.lane_identity,
            task_id: binding.task_id,
            lane,
            store: s,
            receipt,
            key: k.key,
        }
    }

    fn close(&self) -> Value {
        close_and_settle_lane(
            &self.store.root,
            &self.store.policy_sha256,
            None,
            &self.task_id,
            &self.lane,
            self.identity,
            false,
        )
        .unwrap()
    }

    fn pinned(&self) -> bool {
        self.lane.join(LANE_PIN).exists()
    }

    fn records(&self, dir: &str) -> usize {
        store::snapshot(&self.store.root)[dir]
            .as_array()
            .unwrap()
            .len()
    }

    fn marker(&self) -> String {
        let locked = self.store.lock().unwrap();
        self.store.marker(&locked, &self.key).unwrap().unwrap().2
    }

    fn mode(&self, dir: &str, mode: u32) {
        fs::set_permissions(self.store.root.join(dir), fs::Permissions::from_mode(mode)).unwrap();
    }
}

fn kept_reasons(record: &Value) -> Vec<String> {
    record["kept"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kept| kept["reason"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn kept_records(record: &Value) -> Vec<String> {
    record["kept"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kept| kept["record"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Makes every later directory sync of `dir` on this thread fail.
fn fail_syncs_of(dir: PathBuf) {
    store::fail_dir_syncs(Some(Box::new(move |path: &Path| path == dir)));
}

/// #239 P4 (PR #259 review, finding 2a): only a missing intents or pins
/// directory means "none". One that cannot be listed holds the lane: its
/// retention pin, the original receipt, the claim's intent and reservation
/// and the broker's marker all stay; once it can be listed the close
/// settles the claim and releases the pin. The intents name is a regular
/// file here (listing: `ENOTDIR`; a sync of it still succeeds, so only the
/// listing decides), the pins directory has no permission (`EACCES`).
#[test]
fn an_unlistable_intents_or_pins_directory_keeps_the_lane_pin() {
    let f = PinnedClaim::new("unlistable");
    let intents = f.store.root.join("intents");
    let aside = f.store.root.join("intents-aside");
    fs::rename(&intents, &aside).unwrap();
    fs::write(&intents, b"").unwrap();
    let held = f.close();
    fs::remove_file(&intents).unwrap();
    fs::rename(&aside, &intents).unwrap();
    assert_eq!(held["outcome"], "held", "{held}");
    assert_eq!(held["closed"], json!([]), "{held}");
    assert_eq!(kept_reasons(&held), ["record_unreadable"], "{held}");
    assert!(
        kept_records(&held)
            .iter()
            .any(|r| r.starts_with("intents:")),
        "{held}"
    );
    assert!(f.pinned() && f.receipt.is_file());
    assert_eq!(f.records("intents"), 1);
    assert_eq!(f.records("reservations"), 1);
    assert_eq!(f.marker(), "building");
    // An unlistable pins directory holds the lane the same way (the claim
    // itself is closed by this pass: its records can be listed).
    fs::create_dir(f.store.root.join("pins")).unwrap();
    f.mode("pins", 0o000);
    let held = f.close();
    f.mode("pins", 0o700);
    assert_eq!(held["outcome"], "held", "{held}");
    assert_eq!(held["closed"][0]["state"], "failed", "{held}");
    assert!(
        kept_records(&held).iter().any(|r| r.starts_with("pins:")),
        "{held}"
    );
    assert!(f.pinned() && f.receipt.is_file());
    // Everything can be listed: nothing is kept and the pin is released.
    let closed = f.close();
    assert_eq!(closed["outcome"], "closed", "{closed}");
    assert_eq!(closed["kept"], json!([]), "{closed}");
    assert!(!f.pinned());
    assert_eq!(f.records("intents"), 0);
    assert_eq!(f.records("reservations"), 0);
}

/// #239 P4 (PR #259 review, finding 2b): an intent whose unlink succeeded but whose
/// directory sync failed is not settled. The next close no longer lists it,
/// but it keeps the lane's pin until the intents directory is synced again;
/// then the pin is released.
#[test]
fn an_intent_removal_whose_sync_failed_keeps_the_lane_pin_until_it_is_synced() {
    let f = PinnedClaim::new("unsynced-removal");
    fail_syncs_of(f.store.root.join("intents"));
    let held = f.close();
    assert_eq!(held["outcome"], "held", "{held}");
    assert!(
        kept_reasons(&held).contains(&"claim_release_failed".to_string()),
        "{held}"
    );
    // The unlink happened; only its sync failed.
    assert_eq!(f.records("intents"), 0);
    assert_eq!(f.records("reservations"), 0);
    assert_eq!(f.marker(), "failed");
    assert!(f.pinned() && f.receipt.is_file());
    // Nothing is listed now, but the removal is still owed its sync.
    let again = f.close();
    assert_eq!(again["outcome"], "held", "{again}");
    assert_eq!(again["closed"], json!([]), "{again}");
    assert_eq!(kept_reasons(&again), ["removal_unsynced"], "{again}");
    assert!(f.pinned() && f.receipt.is_file());
    // The sync succeeds: the pin is released.
    store::fail_dir_syncs(None);
    let closed = f.close();
    assert_eq!(closed["outcome"], "closed", "{closed}");
    assert_eq!(closed["kept"], json!([]), "{closed}");
    assert!(!f.pinned());
}

/// #239 P4 (PR #259 review 2, P2-4; external review P3-1): every file and directory
/// of a staged seed is fsynced, then one final barrier on the staging root
/// (`durable::sync`, `F_FULLFSYNC` on macOS) makes them durable together,
/// and only after it does the publication rename it into place: each step
/// is its own observed event, the barrier comes once, after every file and
/// directory sync, and nothing is published before it. A file sync or the
/// barrier that fails ends the claim as failed and publishes nothing.
#[test]
fn a_staged_seed_is_durable_before_its_publication() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k = key("durable-staging");
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(
        tree::SyncEvent,
        PathBuf,
        bool,
    )>::new()));
    let log = seen.clone();
    let key_dir = s.key_dir(&k.key);
    tree::on_tree_syncs(Some(Box::new(move |event, path: &Path| {
        log.borrow_mut()
            .push((event, path.into(), key_dir.exists()));
        false
    })));
    let produced = publish_fixture(&s, &lanes, &k);
    tree::on_tree_syncs(None);
    assert_eq!(outcome(&produced), "placed", "{}", produced.record());
    let record = produced.record();
    let claim = ClaimId {
        key: k.key.clone(),
        generation: record["claim"]["generation"].as_u64().unwrap(),
        nonce: record["claim"]["nonce"].as_str().unwrap().into(),
    };
    let staging = s.staging(&claim);
    let staged = staging.join(store::TREE);
    let seal: Value =
        serde_json::from_slice(&fs::read(s.key_dir(&k.key).join(store::SEAL)).unwrap()).unwrap();
    let seen = seen.borrow();
    assert!(seen.iter().all(|(_, _, published)| !published), "{seen:?}");
    // One barrier, on the staging root, the last event.
    let barriers: Vec<usize> = seen
        .iter()
        .enumerate()
        .filter(|(_, (event, _, _))| *event == tree::SyncEvent::Barrier)
        .map(|(at, _)| at)
        .collect();
    assert_eq!(barriers, [seen.len() - 1], "{seen:?}");
    assert_eq!(seen[seen.len() - 1].1, staging, "{seen:?}");
    let of = |kind: tree::SyncEvent| -> BTreeSet<PathBuf> {
        seen.iter()
            .filter(|(event, _, _)| *event == kind)
            .map(|(_, p, _)| p.clone())
            .collect()
    };
    let (files, dirs) = (of(tree::SyncEvent::File), of(tree::SyncEvent::Directory));
    for file in seal["files"].as_array().unwrap() {
        let path = staged.join(file["path"].as_str().unwrap());
        assert!(files.contains(&path), "{path:?} not synced: {seen:?}");
    }
    for dir in seal["directories"].as_array().unwrap() {
        let path = staged.join(dir.as_str().unwrap());
        assert!(dirs.contains(&path), "{path:?} not synced: {seen:?}");
    }
    assert!(dirs.contains(&staged) && dirs.contains(&staging));
    assert!(files.contains(&staging.join(store::SEAL)));
    drop(seen);
    // One staged file's sync fails, then the barrier fails: nothing is
    // published, the claim ends as failed with its reservation released.
    for (name, fails) in [
        (
            "durable-staging-file-fails",
            Box::new(|event: tree::SyncEvent, path: &Path| {
                event == tree::SyncEvent::File && path.to_string_lossy().ends_with(".rlib")
            }) as Box<dyn FnMut(tree::SyncEvent, &Path) -> bool>,
        ),
        (
            "durable-staging-barrier-fails",
            Box::new(|event: tree::SyncEvent, _: &Path| event == tree::SyncEvent::Barrier),
        ),
    ] {
        let k = key(name);
        tree::on_tree_syncs(Some(fails));
        let failed = publish_fixture(&s, &lanes, &k);
        tree::on_tree_syncs(None);
        assert!(
            outcome(&failed).starts_with("absent:producer_failed:staging:")
                && outcome(&failed).contains("seed_tree_unsynced"),
            "{name}: {}",
            failed.record()
        );
        assert!(!s.key_dir(&k.key).exists(), "{name}");
        assert!(census(&s).claims.is_empty(), "{name}");
        assert_eq!(store::snapshot(&s.root)["intents"], json!([]), "{name}");
        let locked = s.lock().unwrap();
        assert_eq!(
            s.marker(&locked, &k.key).unwrap().unwrap().2,
            "failed",
            "{name}"
        );
    }
}

// ---------------------------------------------------------------------------
// PR #259 external review: "absent" and "could not be confirmed" are
// different observations.
// ---------------------------------------------------------------------------

/// An opted-in lane (its retention pin written) of a store with no claim
/// yet.
struct OptedLane {
    _temp: tempfile::TempDir,
    lane: PathBuf,
    store: SealedStore,
    binding: LaneBinding,
}

impl OptedLane {
    fn new() -> Self {
        let (temp, lanes) = canonical_temp();
        let lane = private(&lanes.join("lane"));
        fs::create_dir(lane.join(".git")).unwrap();
        let opted = opt_in_lane(&lanes, &lane, &pinned_config()).unwrap();
        let store = SealedStore::open(
            &lanes.join(store::STORE_DIR),
            opted["opt_in"]["policy_sha256"].as_str().unwrap(),
        )
        .unwrap();
        Self {
            _temp: temp,
            binding: lane_binding(&lane),
            lane,
            store,
        }
    }

    fn close(&self, cycle_confirmed: bool) -> Value {
        close_and_settle_lane(
            &self.store.root,
            &self.store.policy_sha256,
            None,
            &self.binding.task_id,
            &self.lane,
            self.binding.lane_identity,
            cycle_confirmed,
        )
        .unwrap()
    }

    fn pinned(&self) -> bool {
        self.lane.join(LANE_PIN).exists()
    }
}

fn pinned_config() -> GateSeedConfig {
    GateSeedConfig {
        retain_bytes_cap: 1 << 30,
        reserve_bytes: 64 << 20,
        min_free_bytes: 0,
        gate_command: "cargo test --package probe".into(),
    }
}

/// Whether a later producer could take `k` over now: a join whose own wait
/// has already ended returns at once, with a build only when the marker no
/// longer holds the key as building.
fn takeover_possible(s: &SealedStore, k: &SeedKey, lane: &Path) -> Value {
    let other = prejoin::Owner::current(1, &nonce().unwrap(), lane).unwrap();
    let now = kagiroi_broker::hostproc::epoch_ms();
    let joined = prejoin::join_with::<()>(
        &s.root,
        &prejoin::Prekey {
            key: k.key.clone(),
            summary: json!({}),
        },
        &prejoin::Claimant {
            owner: other,
            reserving: false,
            deadline_epoch_ms: Some(now + 60_000),
        },
        &prejoin::Wait::for_flight(Some(now)),
        &mut || None,
        &|| false,
    );
    let mut record = joined.record().clone();
    record["built"] = json!(matches!(joined, prejoin::Joined::Build { .. }));
    record
}

/// PR #259 external review 2, P1-B: a producer that is alive but whose
/// identity cannot be observed (the broker reports it indeterminate) is not
/// ended. A close after an unconfirmed cycle keeps its pending record, its
/// building claim, reservation and staging and the lane's pin, and another
/// waiter does not take a new generation of the key.
#[test]
fn an_owner_that_cannot_be_observed_keeps_its_pending_claim() {
    let f = OptedLane::new();
    let k = key("owner-unobservable");
    let live = prejoin::Owner::current(1, &nonce().unwrap(), &f.lane).unwrap();
    {
        let locked = f.store.lock().unwrap();
        f.store
            .write_pending(&locked, &k.key, &owner_value(&live), &f.binding)
            .unwrap();
    }
    let claim = admitted(&f.store, &k, &live);
    store::owners_unobservable(true);
    let held = f.close(false);
    store::owners_unobservable(false);
    assert_eq!(held["outcome"], "held", "{held}");
    assert!(
        kept_reasons(&held).contains(&"producer_process_alive".to_string()),
        "{held}"
    );
    assert!(f.pinned());
    let snap = store::snapshot(&f.store.root);
    assert_eq!(snap["intents"].as_array().unwrap().len(), 1, "{snap}");
    assert_eq!(snap["reservations"].as_array().unwrap().len(), 1, "{snap}");
    assert!(f.store.staging(&claim).exists());
    {
        let locked = f.store.lock().unwrap();
        assert_eq!(
            f.store.marker(&locked, &k.key).unwrap().unwrap().2,
            "building"
        );
    }
    let joined = takeover_possible(&f.store, &k, &f.lane);
    assert_eq!(joined["built"], false, "{joined}");
    let locked = f.store.lock().unwrap();
    assert_eq!(
        f.store.marker(&locked, &k.key).unwrap().unwrap().0,
        claim.generation
    );
}

/// Writes `bytes` over the existing record `path` (its mode and link kept).
fn overwrite(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
}

/// PR #259 external review 2, P1-A: only a store root confirmed absent is
/// a discarded store. Another store made at the same root (another store
/// id), or one whose policy cannot be read, holds the lane typed
/// (`store_identity_unconfirmed`) with its pin and original receipt; the
/// one recovery, discarding the store root, then releases the pin.
#[test]
fn a_store_root_that_is_not_the_opted_store_holds_the_lane() {
    for case in ["remade", "store_id_unreadable"] {
        let f = PinnedClaim::new(&format!("root-{case}"));
        let store_id = f.store.policy.store_id.clone();
        let lanes = f.store.root.parent().unwrap().to_path_buf();
        let aside = lanes.join("store-aside");
        fs::rename(&f.store.root, &aside).unwrap();
        match case {
            "remade" => drop(store(&lanes, 1 << 30, 64 << 20)),
            _ => {
                fs::rename(&aside, &f.store.root).unwrap();
                overwrite(&f.store.root.join(store::POLICY_FILE), b"{");
            }
        }
        let close = || {
            close_and_settle_lane(
                &f.store.root,
                &f.store.policy_sha256,
                Some(&store_id),
                &f.task_id,
                &f.lane,
                f.identity,
                false,
            )
            .unwrap()
        };
        let held = close();
        assert_eq!(held["outcome"], "held", "{case}: {held}");
        assert_eq!(
            kept_reasons(&held),
            ["store_identity_unconfirmed"],
            "{case}: {held}"
        );
        assert_eq!(held["kept"][0]["recovery"], store::STORE_RECOVERY);
        assert_eq!(held["store_discarded"], false, "{case}: {held}");
        assert!(f.pinned() && f.receipt.is_file(), "{case}");
        // The recovery: the store root is discarded.
        fs::remove_dir_all(&f.store.root).unwrap();
        let closed = close();
        assert_eq!(closed["outcome"], "closed", "{case}: {closed}");
        assert_eq!(closed["store_discarded"], true, "{case}: {closed}");
        assert!(!f.pinned(), "{case}");
    }
}

/// The reservation record of `claim` (its name is the claim's stem).
fn reservation_of(s: &SealedStore, claim: &ClaimId) -> PathBuf {
    s.root.join("reservations").join(format!(
        "{}.{}.{}.json",
        claim.key, claim.generation, claim.nonce
    ))
}

/// A running producer of `k` (its marker, reservation and staging made, its
/// intent not yet) and its owner.
fn running_producer(
    s: &SealedStore,
    lane: &Path,
    binding: &LaneBinding,
    k: &SeedKey,
) -> (ClaimId, prejoin::Owner) {
    let live = prejoin::Owner::current(1, &nonce().unwrap(), lane).unwrap();
    {
        let locked = s.lock().unwrap();
        s.write_pending(&locked, &k.key, &owner_value(&live), binding)
            .unwrap();
    }
    let claim = claim_with_deadline(s, k, &live, kagiroi_broker::hostproc::epoch_ms() + 60_000);
    let locked = s.lock().unwrap();
    s.record_pending_claim(&locked, &k.key, &owner_value(&live), &claim)
        .unwrap();
    s.admit(&locked, &claim).unwrap().unwrap();
    (claim, live)
}

/// The one intent record of `key` in the store.
fn intent_of(s: &SealedStore, key: &str) -> PathBuf {
    let intents = s.root.join("intents");
    let names: Vec<_> = fs::read_dir(&intents)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(key))
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    intents.join(&names[0])
}

/// PR #259 external review 4, P2-1: an intent is settled only on the
/// owner the broker's marker records for its claim. Producer A ended and
/// its original receipt confirms the end; producer B runs, its marker,
/// claim, reservation, staging and intent made. Only the owner, receipt,
/// expected argv and host admission nonce of B's intent are replaced by A's
/// (its name, claim, lane binding, lane note and B's marker unchanged).
/// The close holds B's intent typed (`claim_owner_contradicts_marker`):
/// B's marker bytes, reservation, staging and intent stay, and so does the
/// lane's pin. A's own claim is still settled by the same close.
#[test]
fn an_intent_whose_owner_contradicts_its_markers_owner_is_held_and_never_settled() {
    let f = PinnedClaim::new("intent-owner-a");
    let binding = lane_binding(&f.lane);
    let kb = key("intent-owner-b");
    let (b, live) = running_producer(&f.store, &f.lane, &binding, &kb);
    {
        let locked = f.store.lock().unwrap();
        f.store
            .write_intent(
                &locked,
                &Intent {
                    schema: store::INTENT_SCHEMA.into(),
                    claim: b.clone(),
                    owner: owner_value(&live),
                    lane: binding.clone(),
                    reserve_bytes: f.store.policy.reserve_bytes,
                    receipt: f.lane.join("receipts").join("seed-b.supervisor.json"),
                    expected_argv: json!(["seed-b"]),
                    host_admission_nonce: Some("b".repeat(64)),
                },
            )
            .unwrap();
    }
    let a: Value = serde_json::from_slice(&fs::read(intent_of(&f.store, &f.key)).unwrap()).unwrap();
    let b_intent = intent_of(&f.store, &kb.key);
    let mut forged: Value = serde_json::from_slice(&fs::read(&b_intent).unwrap()).unwrap();
    for field in ["owner", "receipt", "expected_argv", "host_admission_nonce"] {
        forged[field] = a[field].clone();
    }
    overwrite(&b_intent, &encode(&forged));
    let marker_b = f
        .store
        .root
        .join("in-flight")
        .join(format!("{}.json", kb.key));
    let marker_before = fs::read(&marker_b).unwrap();
    let held = f.close();
    // B's claim first: its marker, reservation, staging and intent stay.
    assert_eq!(fs::read(&marker_b).unwrap(), marker_before, "{held}");
    assert!(reservation_of(&f.store, &b).is_file(), "{held}");
    assert!(f.store.staging(&b).join("tree").is_dir(), "{held}");
    assert!(b_intent.is_file(), "{held}");
    assert_eq!(held["outcome"], "held", "{held}");
    assert!(
        kept_reasons(&held).contains(&"claim_owner_contradicts_marker".to_string()),
        "{held}"
    );
    assert!(f.pinned());
    // A's own claim is settled by the same close.
    let closed = held["closed"].as_array().unwrap();
    assert_eq!(closed.len(), 1, "{held}");
    assert_eq!(closed[0]["claim"]["key"], f.key.as_str(), "{held}");
    assert_eq!(closed[0]["state"], "failed", "{held}");
    assert_eq!(f.marker(), "failed");
}

/// PR #259 external review 4, P2-1: an intent whose claim's marker cannot
/// be read, or is missing (the broker never removes one), is not settled:
/// its intent, reservation, staging and the lane's pin stay; once the
/// marker is there again the close settles the claim.
#[test]
fn an_intent_whose_marker_is_unobservable_or_missing_is_held_until_it_is_there() {
    let f = PinnedClaim::new("intent-marker-unobservable");
    f.mode("in-flight", 0o000);
    let held = f.close();
    f.mode("in-flight", 0o700);
    assert_eq!(held["outcome"], "held", "{held}");
    assert!(
        kept_reasons(&held).contains(&"marker_unconfirmed".to_string()),
        "{held}"
    );
    assert!(f.pinned() && f.receipt.is_file());
    assert_eq!(f.records("intents"), 1);
    assert_eq!(f.records("reservations"), 1);
    assert_eq!(f.marker(), "building");
    let marker = f
        .store
        .root
        .join("in-flight")
        .join(format!("{}.json", f.key));
    let bytes = fs::read(&marker).unwrap();
    fs::remove_file(&marker).unwrap();
    let held = f.close();
    assert_eq!(held["outcome"], "held", "{held}");
    assert!(
        kept_reasons(&held).contains(&"marker_absent".to_string()),
        "{held}"
    );
    assert!(f.pinned());
    assert_eq!(f.records("intents"), 1);
    assert_eq!(f.records("reservations"), 1);
    fs::write(&marker, &bytes).unwrap();
    let closed = f.close();
    assert_eq!(closed["outcome"], "closed", "{closed}");
    assert!(!f.pinned());
    assert_eq!(f.records("intents"), 0);
    assert_eq!(f.records("reservations"), 0);
    assert_eq!(f.marker(), "failed");
}

/// PR #259 external review 4, P2-1 (the retry it keeps): an intent whose
/// marker moved on to a later generation is not an owner contradiction.
/// The close wrote the failure to the marker, then its settlement failed
/// (the staging's lookup: `EIO`); another producer took the key over; a
/// later close settles the old claim from its intent.
#[test]
fn an_intent_settlement_that_failed_is_retried_after_a_later_generation() {
    let f = PinnedClaim::new("intent-retry-later-generation");
    let intent: Value =
        serde_json::from_slice(&fs::read(intent_of(&f.store, &f.key)).unwrap()).unwrap();
    let claim: ClaimId = serde_json::from_value(intent["claim"].clone()).unwrap();
    let staging = f.store.staging(&claim);
    let watched = staging.clone();
    store::fail_observations(Some(Box::new(move |path: &Path| {
        (path == watched).then_some(libc::EIO)
    })));
    let held = f.close();
    store::fail_observations(None);
    assert_eq!(held["outcome"], "held", "{held}");
    assert!(
        kept_reasons(&held).contains(&"claim_release_failed".to_string()),
        "{held}"
    );
    assert_eq!(f.marker(), "failed");
    assert!(staging.exists());
    let other = prejoin::Owner::current(1, &nonce().unwrap(), &f.lane).unwrap();
    let next = claim_with_deadline(
        &f.store,
        &key("intent-retry-later-generation"),
        &other,
        kagiroi_broker::hostproc::epoch_ms() + 60_000,
    );
    assert_eq!(next.generation, claim.generation + 1);
    let closed = f.close();
    assert_eq!(closed["outcome"], "closed", "{closed}");
    assert!(!staging.exists(), "{closed}");
    assert_eq!(f.records("intents"), 0);
    assert!(!reservation_of(&f.store, &claim).exists());
    assert!(!f.pinned());
}

/// A pin of `key` in the lane of `f` held by `owner`, made through the
/// store's own API: its id and path.
fn pin_as(f: &OptedLane, key: &str, owner: &prejoin::Owner) -> (String, PathBuf) {
    let id = nonce().unwrap();
    let locked = f.store.lock().unwrap();
    let path = f
        .store
        .pin(
            &locked,
            key,
            &id,
            &json!({"lane": f.binding, "owner": owner_value(owner)}),
        )
        .unwrap();
    (id, path)
}

/// PR #259 external review 4, P2-2: a pin is released only as the record
/// its path names. In one lane, owner A (ended) and owner B (running) each
/// hold a pin; A's pin bytes are written at B's pin path. With the cycle's
/// end confirmed, the close holds B's path typed (`pin_key_mismatch`): B's
/// pin file and the lane's pin stay. A's own stale pin is still released.
#[test]
fn a_pin_record_carrying_another_keys_pin_bytes_is_held_and_never_released() {
    let f = OptedLane::new();
    let dead = ended_owner(&f.lane);
    let live = prejoin::Owner::current(1, &nonce().unwrap(), &f.lane).unwrap();
    let ka = key("pin-swap-a").key;
    let (id_a, path_a) = pin_as(&f, &ka, &dead);
    let (_, path_b) = pin_as(&f, &key("pin-swap-b").key, &live);
    let bytes_a = fs::read(&path_a).unwrap();
    overwrite(&path_b, &bytes_a);
    let held = f.close(true);
    assert_eq!(fs::read(&path_b).unwrap(), bytes_a, "{held}");
    assert_eq!(held["outcome"], "held", "{held}");
    assert!(
        kept_reasons(&held).contains(&"pin_key_mismatch".to_string()),
        "{held}"
    );
    assert!(f.pinned());
    assert!(!path_a.exists(), "{held}");
    assert_eq!(held["pins_released"], json!([{"key": ka, "pin": id_a}]));
}

/// PR #259 external review 6: the one durability step before an
/// irreversible operation ([`store::durable_basis`]) succeeds only for a
/// directory it synced; a directory whose sync fails, a missing one, a
/// regular file and one that cannot be looked up are typed errors.
#[test]
fn the_durable_basis_is_a_synced_directory_or_a_typed_error() {
    let (_t, root) = canonical_temp();
    let dir = private(&root.join("dir"));
    store::durable_basis(&dir).unwrap();
    fail_syncs_of(dir.clone());
    let failed = store::durable_basis(&dir).unwrap_err().to_string();
    store::fail_dir_syncs(None);
    assert!(failed.contains("gate_seed_basis_unsynced"), "{failed}");
    let absent = store::durable_basis(&root.join("absent"))
        .unwrap_err()
        .to_string();
    assert!(absent.contains("gate_seed_basis_absent"), "{absent}");
    fs::write(root.join("file"), b"").unwrap();
    let file = store::durable_basis(&root.join("file"))
        .unwrap_err()
        .to_string();
    assert!(file.contains("gate_seed_basis_not_a_directory"), "{file}");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let inner = store::durable_basis(&dir.join("inner"))
        .unwrap_err()
        .to_string();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(inner.contains("gate_seed_basis_unconfirmed"), "{inner}");
}

/// PR #259 external review 2, P2-C: what a reclaim deletes is the whole key
/// root, so the key root must hold exactly its seal and its tree. A third
/// file beside them (outside the seal) makes the key corrupt: a direct
/// reclaim with no pin renames nothing (the census does not attribute it),
/// a placement is refused and never builds, and when the quarantine cannot
/// be written the key and the extra file are still kept.
#[test]
fn a_key_root_entry_outside_its_seal_is_never_placed_or_reclaimed() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k1 = key("extra-entry");
    let k2 = key("extra-entry-unquarantinable");
    assert_eq!(outcome(&publish_fixture(&s, &lanes, &k1)), "placed");
    assert_eq!(outcome(&publish_fixture(&s, &lanes, &k2)), "placed");
    let add_extra = |k: &SeedKey| {
        let dir = s.key_dir(&k.key);
        let mode = fs::symlink_metadata(&dir).unwrap().mode() & 0o7777;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.join("extra"), b"outside the seal").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    };
    add_extra(&k1);
    add_extra(&k2);
    let kept = |k: &SeedKey| {
        s.key_dir(&k.key).join("extra").is_file() && s.key_dir(&k.key).join(store::SEAL).is_file()
    };
    assert!(
        census(&s)
            .unknown
            .iter()
            .any(|entry| entry.starts_with(&k1.key) && entry.contains("extra")),
        "{:?}",
        census(&s).unknown
    );
    // A direct reclaim (no pin): nothing is renamed.
    let reclaimed = s.reclaim(1 << 40).unwrap();
    assert_eq!(reclaimed["renamed"], json!([]), "{reclaimed}");
    assert!(kept(&k1) && kept(&k2), "{reclaimed}");
    // Placement is refused (never built); the key is quarantined.
    let mut never = StandIn::new(Behaviour::Unknown);
    let b = Lane::new(&lanes, "b");
    let o = run_settled(&mut seed_lane(&s, &b.root), &b, &k1, &mut never);
    assert_eq!(
        outcome(&o),
        "blocked:seed_published_corrupt:key_root_entries_unexpected:extra,seal.json,tree",
        "{}",
        o.record()
    );
    assert_eq!(fs::read_dir(&b.target).unwrap().count(), 0);
    assert!(kept(&k1));
    assert!(
        s.root
            .join("quarantine")
            .join(format!("{}.json", k1.key))
            .is_file()
    );
    // A quarantine that cannot be written: the key and its extra entry stay.
    let quarantine = s.root.join("quarantine");
    fs::set_permissions(&quarantine, fs::Permissions::from_mode(0o500)).unwrap();
    let c = Lane::new(&lanes, "c");
    let o = run_settled(&mut seed_lane(&s, &c.root), &c, &k2, &mut never);
    let reclaimed = s.reclaim(1 << 40);
    fs::set_permissions(&quarantine, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(outcome(&o).starts_with("blocked:"), "{}", o.record());
    assert_eq!(fs::read_dir(&c.target).unwrap().count(), 0);
    assert_eq!(reclaimed.unwrap()["renamed"], json!([]));
    assert!(kept(&k2));
    assert!(!quarantine.join(format!("{}.json", k2.key)).exists());
    assert_eq!(never.runs.load(Ordering::SeqCst), 0);
}

#[test]
fn the_store_policy_is_written_once_and_must_match() {
    let (_t, lanes) = canonical_temp();
    let first = store(&lanes, 1 << 30, 512 << 20);
    assert_eq!(first.policy.mode, "isolated_evaluation");
    // The same settings open; others are refused.
    store(&lanes, 1 << 30, 512 << 20);
    assert!(SealedStore::ensure(&lanes, 2 << 30, 512 << 20, 0).is_err());
    assert!(SealedStore::open(&first.root, &first.policy_sha256).is_ok());
    assert!(SealedStore::open(&first.root, &"0".repeat(64)).is_err());
    // A reservation that does not fit the cap is not a policy.
    let (_u, other) = canonical_temp();
    assert!(SealedStore::ensure(&other, 1 << 20, 1 << 20, 0).is_err());
}

/// PR #259 external review 3, P2: a pending record whose claim is not a
/// claim (generation 0, a nonce that is not 64 hex digits), or whose name
/// is not `pending.<its key>.<its owner nonce>.json` (its lane note made
/// for that name), is held typed when it is read: its building claim,
/// reservation and staging and the lane's pin stay.
#[test]
fn a_pending_record_inconsistent_with_itself_is_held_when_read() {
    let cases: [(&str, &str); 3] = [
        ("claim_generation_zero", "pending_claim_invalid"),
        ("claim_nonce_invalid", "pending_claim_invalid"),
        ("record_name_other_owner", "pending_record_name_mismatch"),
    ];
    for (case, reason) in cases {
        let f = OptedLane::new();
        let dead = ended_owner(&f.lane);
        let k = key(&format!("pending-inconsistent-{case}"));
        {
            let locked = f.store.lock().unwrap();
            f.store
                .write_pending(&locked, &k.key, &owner_value(&dead), &f.binding)
                .unwrap();
        }
        let claim = admitted(&f.store, &k, &dead);
        {
            let locked = f.store.lock().unwrap();
            f.store
                .record_pending_claim(&locked, &k.key, &owner_value(&dead), &claim)
                .unwrap();
        }
        let intents = f.store.root.join("intents");
        let mut pending = intents.join(format!("pending.{}.{}.json", k.key, dead.owner_nonce));
        let mut record: Value = serde_json::from_slice(&fs::read(&pending).unwrap()).unwrap();
        match case {
            "claim_generation_zero" => record["claim"]["generation"] = json!(0),
            "claim_nonce_invalid" => record["claim"]["nonce"] = json!("x"),
            _ => {
                let other = nonce().unwrap();
                let renamed = intents.join(format!("pending.{}.{other}.json", k.key));
                fs::rename(&pending, &renamed).unwrap();
                // The lane's note of the record under its new name.
                let lanes: Vec<_> = fs::read_dir(f.store.root.join("lanes"))
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .collect();
                assert_eq!(lanes.len(), 1, "{lanes:?}");
                fs::write(
                    lanes[0].join(format!("intents.pending.{}.{other}.json", k.key)),
                    b"",
                )
                .unwrap();
                pending = renamed;
            }
        }
        overwrite(&pending, &encode(&record));
        let held = f.close(false);
        assert_eq!(held["outcome"], "held", "{case}: {held}");
        assert!(
            kept_reasons(&held).contains(&reason.to_string()),
            "{case}: {held}"
        );
        assert!(pending.is_file(), "{case}");
        {
            let locked = f.store.lock().unwrap();
            assert_eq!(
                f.store.marker(&locked, &k.key).unwrap().unwrap().2,
                "building",
                "{case}"
            );
        }
        assert!(reservation_of(&f.store, &claim).is_file(), "{case}");
        assert!(f.store.staging(&claim).exists(), "{case}");
        assert!(f.pinned(), "{case}");
    }
}

/// A run through the same conversion of a store failure as [`ensure`].
fn run_settled(
    seed: &mut SeedLane,
    lane: &Lane,
    k: &SeedKey,
    child: &mut dyn SeedChild,
) -> Outcome {
    let mut record = json!({});
    let result = ensure_keyed(seed, &lane.inputs(deadline()), k, child, &mut record);
    merged(settled_outcome(result, &record), &record)
}

/// PR #259 external review 3, P2 (the pending close's look for an intent):
/// an intent of the pending record's key that contradicts its own name (its
/// claim's stem is not its name; it names another owner and lane) may be
/// the producer's, so the pending record is kept (`intent_ambiguous`) with
/// its building claim, reservation and staging, never settled as a producer
/// that never launched.
#[test]
fn an_intent_of_the_key_inconsistent_with_its_name_keeps_the_pending_claim() {
    let f = OptedLane::new();
    let dead = ended_owner(&f.lane);
    let k = key("pending-beside-inconsistent-intent");
    {
        let locked = f.store.lock().unwrap();
        f.store
            .write_pending(&locked, &k.key, &owner_value(&dead), &f.binding)
            .unwrap();
    }
    let claim = admitted(&f.store, &k, &dead);
    let mut other_lane = f.binding.clone();
    other_lane.task_id = format!("task-{}", "a".repeat(64));
    let other = ended_owner(&f.lane);
    let intent = Intent {
        schema: store::INTENT_SCHEMA.into(),
        claim: ClaimId {
            key: k.key.clone(),
            generation: claim.generation,
            nonce: nonce().unwrap(),
        },
        owner: owner_value(&other),
        lane: other_lane,
        reserve_bytes: f.store.policy.reserve_bytes,
        receipt: f.lane.join("receipt.json"),
        expected_argv: json!([]),
        host_admission_nonce: None,
    };
    let name = format!("{}.{}.{}.json", k.key, claim.generation, nonce().unwrap());
    let path = f.store.root.join("intents").join(&name);
    fs::write(&path, encode(&json!(intent))).unwrap();
    let held = f.close(false);
    assert!(reservation_of(&f.store, &claim).is_file(), "{held}");
    assert!(f.store.staging(&claim).exists(), "{held}");
    assert_eq!(held["outcome"], "held", "{held}");
    assert!(
        kept_reasons(&held).contains(&"intent_ambiguous".to_string()),
        "{held}"
    );
    let locked = f.store.lock().unwrap();
    assert_eq!(
        f.store.marker(&locked, &k.key).unwrap().unwrap().2,
        "building"
    );
}

/// PR #259 external review 2, P2-B: a broker marker that can be read but
/// breaks the marker contract (its state missing, null or unknown; its
/// owner missing, of the wrong type or missing a field) is not "no claim":
/// the close keeps the pending record, the reservation, the staging and the
/// lane's pin; once the marker is the broker's again the close settles the
/// claim.
#[test]
fn a_marker_that_breaks_its_contract_keeps_the_pending_claim() {
    let cases: [(&str, fn(&mut Value)); 6] = [
        ("state_missing", |m| {
            m.as_object_mut().unwrap().remove("state");
        }),
        ("state_null", |m| m["state"] = Value::Null),
        ("state_unknown", |m| m["state"] = json!("pausing")),
        ("owner_missing", |m| {
            m.as_object_mut().unwrap().remove("owner");
        }),
        ("owner_pid_string", |m| m["owner"]["pid"] = json!("1")),
        ("owner_field_missing", |m| {
            m["owner"].as_object_mut().unwrap().remove("boot_session");
        }),
    ];
    for (name, break_it) in cases {
        let f = OptedLane::new();
        let dead = ended_owner(&f.lane);
        let k = key(&format!("marker-contract-{name}"));
        {
            let locked = f.store.lock().unwrap();
            f.store
                .write_pending(&locked, &k.key, &owner_value(&dead), &f.binding)
                .unwrap();
        }
        let claim = admitted(&f.store, &k, &dead);
        let path = f
            .store
            .root
            .join("in-flight")
            .join(format!("{}.json", k.key));
        let original = fs::read(&path).unwrap();
        let mut marker: Value = serde_json::from_slice(&original).unwrap();
        break_it(&mut marker);
        overwrite(&path, &encode(&marker));
        let held = f.close(false);
        assert_eq!(held["outcome"], "held", "{name}: {held}");
        assert!(
            kept_reasons(&held).contains(&"marker_unconfirmed".to_string()),
            "{name}: {held}"
        );
        assert!(f.pinned(), "{name}");
        let snap = store::snapshot(&f.store.root);
        assert_eq!(
            snap["intents"].as_array().unwrap().len(),
            1,
            "{name}: {snap}"
        );
        assert_eq!(
            snap["reservations"].as_array().unwrap().len(),
            1,
            "{name}: {snap}"
        );
        assert!(f.store.staging(&claim).exists(), "{name}");
        overwrite(&path, &original);
        let closed = f.close(false);
        assert_eq!(closed["outcome"], "closed", "{name}: {closed}");
        assert!(census(&f.store).claims.is_empty(), "{name}");
        assert!(!f.store.staging(&claim).exists(), "{name}");
    }
}

/// PR #259 external review 4, P2-2: a pin record of this lane is checked
/// as it was written. A record of the retired format
/// (`kagiroi.gate_target_seed.pin.v1`, no id: never completed from its
/// path), one without its id, and one whose file name is not `<id>.json`
/// are held typed even though their holder ended and the cycle's end is
/// confirmed: the pin file and the lane's pin stay.
#[test]
fn a_pin_record_of_the_retired_format_is_held() {
    pin_record_altered("v1_schema", "pin_schema_retired");
}

/// Review F2: eligibility is decided before anything is joined or built. A
/// lane whose target another gate already wrote, or whose seed was already
/// used by an earlier run, gets a typed miss (the gate builds as before),
/// never a block, and nothing is claimed.
#[test]
fn an_ineligible_run_is_a_miss_decided_before_any_join_or_build() {
    let (_t, lanes) = canonical_temp();
    let s = store(&lanes, 1 << 30, 64 << 20);
    let k = key("eligibility");
    let marker = |s: &SealedStore| {
        let locked = s.lock().unwrap();
        s.marker(&locked, &k.key).unwrap()
    };
    // Another gate ran first in the lane.
    let a = Lane::new(&lanes, "a");
    write(&a.target.join("debug/.fingerprint/other/x"), b"x");
    let mut child = StandIn::new(Behaviour::Success);
    let mut seed = seed_lane(&s, &a.root);
    // Through the full entry (before the key is captured) and with a key.
    let first = ensure(&mut seed, &a.inputs(deadline()), &mut child);
    assert_eq!(
        outcome(&first),
        "absent:seed_target_not_empty",
        "{}",
        first.record()
    );
    let keyed = run(&mut seed_lane(&s, &a.root), &a, &k, &mut child);
    assert_eq!(outcome(&keyed), "absent:seed_target_not_empty");
    assert_eq!(child.runs.load(Ordering::SeqCst), 0);
    assert!(marker(&s).is_none());
    assert_eq!(store::snapshot(&s.root)["intents"], json!([]));
    // The second run of the same gate in a lane whose first run produced
    // and placed the seed: a miss, whatever its target holds.
    let b = Lane::new(&lanes, "b");
    let mut seed = seed_lane(&s, &b.root);
    let mut child = StandIn::new(Behaviour::Success);
    assert_eq!(outcome(&run(&mut seed, &b, &k, &mut child)), "placed");
    let generation = marker(&s).map(|m| m.0);
    let again = run(&mut seed, &b, &k, &mut child);
    assert_eq!(outcome(&again), "absent:seed_target_used_in_lane");
    for entry in fs::read_dir(&b.target).unwrap() {
        crate::deps::remove_tree(&entry.unwrap().path()).unwrap();
    }
    let emptied = run(&mut seed, &b, &k, &mut child);
    assert_eq!(outcome(&emptied), "absent:seed_target_used_in_lane");
    assert_eq!(child.runs.load(Ordering::SeqCst), 1);
    assert_eq!(marker(&s).map(|m| m.0), generation);
}

fn pin_record_altered(case: &str, reason: &str) {
    {
        let f = OptedLane::new();
        let dead = ended_owner(&f.lane);
        let k = key(&format!("pin-format-{case}")).key;
        let (_, mut path) = pin_as(&f, &k, &dead);
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        match case {
            "v1_schema" => {
                record["schema"] = json!("kagiroi.gate_target_seed.pin.v1");
                record.as_object_mut().unwrap().remove("id");
            }
            "id_missing" => {
                record.as_object_mut().unwrap().remove("id");
            }
            _ => {
                let renamed = path.with_file_name("not-an-id.json");
                fs::rename(&path, &renamed).unwrap();
                // The lane's note of the record under its new name.
                fs::write(
                    only_note_dir(&f.store).join(format!("pins.{k}.not-an-id.json")),
                    b"",
                )
                .unwrap();
                path = renamed;
            }
        }
        overwrite(&path, &encode(&record));
        let held = f.close(true);
        assert!(path.is_file(), "{case}: {held}");
        assert_eq!(held["outcome"], "held", "{case}: {held}");
        assert!(
            kept_reasons(&held).contains(&reason.to_string()),
            "{case}: {held}"
        );
        assert_eq!(held["pins_released"], json!([]), "{case}: {held}");
        assert!(f.pinned(), "{case}");
    }
}

/// The one lane note directory of a store with a single lane.
fn only_note_dir(s: &SealedStore) -> PathBuf {
    let mut dirs: Vec<PathBuf> = fs::read_dir(s.root.join("lanes"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(dirs.len(), 1, "{dirs:?}");
    dirs.pop().unwrap()
}
