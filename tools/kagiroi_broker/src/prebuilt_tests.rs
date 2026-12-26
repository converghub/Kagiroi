//! Filesystem fixtures for the actual materialization contract and publisher.
//! These are not Cargo execution, containment, or guest acceptance evidence.
use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

pub(super) const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(super) const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ACTIVE_DIGEST: &str =
    "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
pub(super) const SA: &str = "1111111111111111111111111111111111111111111111111111111111111111";
pub(super) const SB: &str = "2222222222222222222222222222222222222222222222222222222222222222";
/// The broker semantic-env digest the fixture producer flight records.
pub(super) const SEMANTIC_ENV: &str =
    "sha256:5555555555555555555555555555555555555555555555555555555555555555";

fn write(path: &Path, payload: &[u8], mode: u32) {
    fsio::create_private_dirs(path.parent().unwrap()).unwrap();
    fs::write(path, payload).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}
fn write_json(path: &Path, value: &Value) {
    write(path, &bytes(value), 0o600);
}
/// The source files of the fixture build (what its dep-info names), also
/// written into the fixture consumer checkouts.
pub(super) const SOURCES: [(&str, &str); 3] = [
    ("src/main.rs", "fn main() {}\n"),
    ("Cargo.toml", "[package]\nname = \"xtask\"\n"),
    ("Cargo.lock", "version = 4\n"),
];
/// The input manifest of the fixture build (`src/main.rs`).
pub(super) fn fixture_manifest() -> Value {
    json!({
        "contract": identity::CONTRACT, "version": identity::VERSION, "profile": "debug",
        "depinfo": identity::depinfo_path(Profile::Debug), "depinfo_files": ["src/main.rs"],
        "package_manifests": ["Cargo.toml"], "fixed_files": ["Cargo.lock"],
        "build_script_packages": [], "env": [], "location_env": [],
    })
}
/// A synthetic input identity of the fixture build (`seed` is 64 hex).
pub(super) fn test_identity(seed: &str) -> identity::InputIdentity {
    identity::InputIdentity {
        digest: format!("sha256:{seed}"),
        manifest: fixture_manifest(),
    }
}
/// Writes the fixture build's sources, its dep-info and one unit dep-info
/// in `root` (absent files only).
pub(super) fn write_sources(root: &Path) {
    for (path, body) in SOURCES {
        if !root.join(path).exists() {
            fsio::create_private_dirs(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), body).unwrap();
        }
    }
}
fn write_depinfo(root: &Path) {
    let main = root.join("src/main.rs");
    let binary = root.join(Profile::Debug.binary());
    write(
        &root.join(identity::depinfo_path(Profile::Debug)),
        format!("{}: {}\n", binary.display(), main.display()).as_bytes(),
        0o600,
    );
}
/// The fixture build's bin unit hash (`out/cargo/debug/.fingerprint`).
pub(super) const BIN_UNIT: u64 = 0xa1;
/// One Cargo unit record of a fixture build: `.fingerprint/<dir>/<file>`
/// (the fingerprint hash as 16 hex of its little-endian bytes), its JSON
/// naming `deps` by fingerprint hash, and its `deps/` dep-info when given.
pub(super) struct Unit<'a> {
    pub(super) dir: &'a str,
    pub(super) file: &'a str,
    pub(super) hash: u64,
    pub(super) deps: &'a [u64],
    pub(super) depinfo: Option<String>,
}
/// Writes `units` in the debug target directory of `root`. A `bin-<name>`
/// unit also gets its output `deps/<name>-<hash>` with the bytes of the
/// uplifted executable when that exists.
pub(super) fn write_units(root: &Path, units: &[Unit<'_>]) {
    write_units_in(root, "out/cargo/debug", units);
}

/// [`write_units`] in another Cargo profile directory of the fixture.
pub(super) fn write_units_in(root: &Path, directory: &str, units: &[Unit<'_>]) {
    let target = root.join(directory);
    for unit in units {
        let dir = target.join(".fingerprint").join(unit.dir);
        let hex: String = unit
            .hash
            .to_le_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        write(&dir.join(unit.file), hex.as_bytes(), 0o600);
        let deps: Vec<Value> = unit
            .deps
            .iter()
            .map(|hash| json!([1, "dep", false, hash]))
            .collect();
        write_json(
            &dir.join(format!("{}.json", unit.file)),
            &json!({"rustc": 1, "deps": deps}),
        );
        let hash = unit.dir.rsplit_once('-').unwrap().1;
        let (kind, name) = unit.file.split_once('-').unwrap();
        if let Some(body) = &unit.depinfo {
            let path = format!("deps/{}-{hash}.d", name.replace('-', "_"));
            write(&target.join(path), body.as_bytes(), 0o600);
        }
        let uplifted = target.join(name);
        if kind == "bin" && uplifted.exists() {
            fs::copy(
                &uplifted,
                target.join(format!("deps/{}-{hash}", name.replace('-', "_"))),
            )
            .unwrap();
        }
    }
}
/// The fixture build's own unit: the bin unit of the executable, reading
/// `src/main.rs` and no variable.
fn write_bin_unit(root: &Path) {
    let binary = root.join(Profile::Debug.binary());
    let main = root.join("src/main.rs");
    write_units(
        root,
        &[Unit {
            dir: "xtask-00000000000000a1",
            file: "bin-xtask",
            hash: BIN_UNIT,
            deps: &[],
            depinfo: Some(format!("{}: {}\n", binary.display(), main.display())),
        }],
    );
}
pub(super) fn genesis() -> Value {
    json!({"generation":1,"predecessor":null,"replacement":null})
}
/// A synthetic toolchain observation (fixture paths that are never opened):
/// every content digest depends on `variant`.
pub(super) fn toolchain(variant: &str) -> inputs::Toolchain {
    let digest = |text: &str| fsio::sha256_label(format!("{variant}:{text}").as_bytes());
    let root = "/toolchains/nightly-aarch64-apple-darwin";
    inputs::Toolchain::from_value(&json!({
        "rustc": {"path": format!("{root}/bin/rustc"), "sha256": digest("rustc"), "size": 1},
        "cargo": {"path": format!("{root}/bin/cargo"), "sha256": digest("cargo"), "size": 2},
        "rustc_version_verbose_sha256": digest("rustc -vV"),
        "cargo_version_sha256": digest("cargo -V"),
        "host_triple": "aarch64-apple-darwin",
        "sysroot": {"path": root, "digest": digest("sysroot"), "files": 3},
        "apple_developer_dir": "/Applications/Xcode.app/Contents/Developer",
        "apple_sdk": {"path": "/sdk/MacOSX.sdk", "canonical_path": "/sdk/MacOSX15.sdk", "settings_sha256": digest("sdk")},
        "linker": {"path": "/usr/bin/cc", "sha256": digest("cc"), "resolved_path": "/xcode/bin/clang", "resolved_sha256": digest("clang"), "ld_path": "/xcode/bin/ld", "ld_sha256": digest("ld")},
    }))
    .unwrap()
}

pub(super) struct Fixture {
    pub(super) profile: Profile,
    _temporary: Option<tempfile::TempDir>,
    pub(super) root: PathBuf,
    epoch: u64,
    a: Vec<PathBuf>,
    b: Vec<PathBuf>,
}
impl Fixture {
    pub(super) fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        Self {
            profile: Profile::Debug,
            _temporary: Some(temporary),
            root,
            epoch: 0,
            a: vec![],
            b: vec![],
        }
    }
    /// A fixture producer in an existing canonical checkout `root` (owned
    /// by the caller).
    pub(super) fn at(root: &Path) -> Self {
        Self {
            profile: Profile::Debug,
            _temporary: None,
            root: root.to_path_buf(),
            epoch: 0,
            a: vec![],
            b: vec![],
        }
    }
    fn prepare(
        &mut self,
        action: &str,
        source: &str,
        intent: Value,
    ) -> (Producer, PathBuf, Vec<u8>) {
        let producer = Producer {
            profile: self.profile,
            intent,
        };
        producer.validate(&self.root, source, action, true).unwrap();
        self.epoch += 1;
        let nonce = format!("{:064x}", self.epoch);
        let owner = self
            .root
            .join("out/run/build-broker/owner-artifacts-v2")
            .join(action)
            .join(format!("{}.{nonce}", self.epoch));
        let result_path = owner.join("result.json");
        // A real child receipt in the producer's receipt directory, bound by
        // digest as the flight binds it (v1 reads only the digest).
        let child = self
            .root
            .join("out/run/build-singleflight")
            .join(format!("fixture-{}-xtask-1.json", self.epoch));
        let child_bytes =
            bytes(&json!({"schema":"fixture.child_receipt.v1","action":action,"epoch":self.epoch}));
        write(&child, &child_bytes, 0o600);
        let result = json!({"schema":"kagiroi.build_flight_broker.v1","contract":"BuildFlightBrokerV1","action_identity":{"digest":action,"execution_class":"authority-free-local-diagnostic","semantic_env_digest":SEMANTIC_ENV},"request_metadata":{"execution_class":"authority-free-local-diagnostic"},"source_generation":{"before":source,"after":source,"stable":true},"child_receipt":{"path":child,"verified":true,"digest":fsio::sha256_hex(&child_bytes)},"command":self.profile.command(),"status":"done","blocked":false,"acceptance_eligible":false,"release_proof":false});
        write_json(&result_path, &result);
        let terminal = json!({"schema":"kagiroi.build_flight_broker.terminal.v2","contract":"BuildFlightBrokerTerminalV2","role":"owner","action_id":action,"source_generation":source,"lease_epoch":self.epoch,"owner_nonce":nonce,"owner_artifacts":{"required":true,"result_path":result_path,"result_digest":fsio::sha256_label(&bytes(&result))},"verdict":{"status":"done","blocked":false,"blocking_reason":"not_applicable","exit_code":0,"acceptance_eligible":false},"complete":true,"acceptance_eligible":false,"release_proof":false});
        write(
            &self.root.join(self.profile.binary()),
            format!("#!/bin/sh\n# {action}\nexit 0\n").as_bytes(),
            0o700,
        );
        (producer, owner, bytes(&terminal))
    }
    pub(super) fn publish(&mut self, action: &str, source: &str, intent: Value) -> PathBuf {
        let (producer, owner, terminal_bytes) = self.prepare(action, source, intent);
        let publication = publication::Publication::prepare(
            &producer,
            &self.root,
            source,
            action,
            &owner,
            ACTIVE_DIGEST,
            &terminal_bytes,
            &mut || Ok(()),
        )
        .unwrap();
        write(&owner.join("terminal.json"), &terminal_bytes, 0o600);
        publication.finish(&mut || Ok(())).unwrap();
        let terminal = owner.join("terminal.json");
        if action == A {
            self.a.push(terminal.clone());
        }
        if action == B {
            self.b.push(terminal.clone());
        }
        terminal
    }
    /// A producer flight's success: the v1 genesis publication, then the
    /// inputs record it seals while still the owner.
    pub(super) fn produce(
        &mut self,
        action: &str,
        source: &str,
        toolchain: &inputs::Toolchain,
    ) -> PathBuf {
        write_sources(&self.root);
        write_depinfo(&self.root);
        let terminal = self.publish(action, source, genesis());
        write_bin_unit(&self.root);
        inputs::seal(
            &self.root,
            &terminal,
            Profile::Debug,
            toolchain,
            &mut || Ok(()),
        )
        .unwrap();
        terminal
    }
    fn resolution(&self) -> io::Result<Resolution> {
        resolve(&self.root, SA, A, Profile::Debug, &self.a)
    }
    fn next_a(&self) -> Value {
        match self.resolution().unwrap() {
            Resolution::Build(v) => v,
            _ => panic!("expected rematerialization"),
        }
    }
    fn setup() -> Self {
        let mut f = Self::new();
        f.publish(A, SA, genesis());
        f.publish(B, SB, genesis());
        let intent = f.next_a();
        assert_eq!(intent["generation"], 2);
        f.publish(A, SA, intent);
        f
    }
    fn held(&self) -> Vec<Value> {
        [Profile::Debug.binary().into(), Profile::Debug.stamp()]
            .iter()
            .map(|p: &String| read_file(&self.root.join(p), 512 << 20).unwrap().0)
            .collect()
    }
}

#[test]
fn producer_grammar_is_exact_for_each_finite_tool_and_profile() {
    for profile in Profile::ALL {
        let command: Vec<Vec<u8>> = profile
            .command()
            .iter()
            .map(|v| v.as_bytes().to_vec())
            .collect();
        assert_eq!(Profile::detect(&command), Some(profile));
        for extra in [
            "--locked",
            "--offline",
            "--release",
            "--target=x86_64-unknown-none",
        ] {
            let mut changed = command.clone();
            changed.push(extra.as_bytes().to_vec());
            assert_eq!(Profile::detect(&changed), None);
        }
    }
    for argv in [
        vec!["cargo", "build", "--bin", "xtask", "--package", "xtask"],
        vec![
            "/usr/bin/cargo",
            "build",
            "--package",
            "xtask",
            "--bin",
            "xtask",
        ],
        // The controller producer is only its dedicated `controller`
        // profile (#195 R1): the former dev argv and other profiles are no
        // producer.
        vec![
            "cargo",
            "build",
            "--package",
            "kagiroi_dev_controller",
            "--bin",
            "kagiroi-dev-controller",
        ],
        vec![
            "cargo",
            "build",
            "--package",
            "kagiroi_dev_controller",
            "--bin",
            "kagiroi-dev-controller",
            "--profile",
            "dev",
        ],
        vec![
            "cargo",
            "build",
            "--package",
            "kagiroi_dev_controller",
            "--bin",
            "kagiroi-dev-controller",
            "--profile",
            "test",
        ],
        vec![
            "cargo",
            "build",
            "--profile",
            "controller",
            "--package",
            "kagiroi_dev_controller",
            "--bin",
            "kagiroi-dev-controller",
        ],
    ] {
        assert_eq!(
            Profile::detect(
                &argv
                    .iter()
                    .map(|s| s.as_bytes().to_vec())
                    .collect::<Vec<_>>()
            ),
            None
        );
    }
}

#[test]
fn lineage_reuses_exact_current_output_and_rematerializes_a_b_a() {
    let f = Fixture::setup();
    let second = load(&f.root, &f.a[1]).unwrap();
    assert_eq!(second.value["generation"], 2);
    assert_eq!(
        second.value["predecessor"],
        reference(&load(&f.root, &f.a[0]).unwrap().binding)
    );
    assert_eq!(
        second.value["replacement"]["materialization"],
        reference(&load(&f.root, &f.b[0]).unwrap().binding)
    );
    assert!(matches!(f.resolution().unwrap(), Resolution::Reuse(p) if p == f.a[1]));
    assert!(snapshot(&f.root, &f.a[0], Profile::Debug).is_err());
    assert_eq!(
        snapshot(&f.root, &f.a[1], Profile::Debug).unwrap().len(),
        64
    );
    let producer = Producer {
        profile: Profile::Debug,
        intent: second.value.clone(),
    };
    assert!(
        producer.validate(&f.root, SA, A, true).is_err(),
        "an immutable record is not an intent"
    );
}

#[test]
fn malformed_lineage_and_rebound_fields_never_become_current() {
    for case in 0..9 {
        let f = Fixture::setup();
        let path = f.a[1].with_file_name(RECORD);
        let (_, mut value) = record(&path, 128 << 10).unwrap();
        match case {
            0 => value["predecessor"]["sha256"] = json!(format!("sha256:{}", "0".repeat(64))),
            1 => value["generation"] = json!(3),
            2 => value["unknown"] = json!(true),
            3 => value["acceptance_eligible"] = json!(true),
            4 => value["complete"] = json!(false),
            5 => {
                value["producer_receipt"]["owner_episode_digest"] =
                    json!(format!("sha256:{}", "0".repeat(64)))
            }
            6 => {
                value["producer_receipt"]["child_receipt_digest"] =
                    json!(format!("sha256:{}", "0".repeat(64)))
            }
            7 => value["binary_binding"]["identity"]["ino"] = json!(0),
            8 => value["replacement"]["binary"]["identity"]["size"] = json!(0),
            _ => unreachable!(),
        }
        write_json(&path, &value);
        let before = f.held();
        assert!(f.resolution().is_err(), "case {case}");
        assert_eq!(f.held(), before, "validation is read-only");
    }
}

#[test]
fn forks_duplicates_missing_records_and_stages_are_rejected() {
    for case in 0..4 {
        let mut f = Fixture::setup();
        match case {
            // An adversarial second genesis bypasses the real resolver.
            0 => {
                f.publish(A, SA, genesis());
            }
            1 => f.a.push(f.a[0].clone()),
            2 => fs::remove_file(f.a[1].with_file_name(RECORD)).unwrap(),
            3 => write(&f.a[1].with_file_name(STAGE), b"{}\n", 0o600),
            _ => unreachable!(),
        }
        assert!(f.resolution().is_err(), "case {case}");
    }
}

#[test]
fn same_bytes_new_inode_and_unfinished_stamp_do_not_adopt_old_success() {
    for case in 0..4 {
        let f = Fixture::setup();
        let binary = f.root.join(Profile::Debug.binary());
        match case {
            0 => {
                let next = binary.with_file_name("replacement");
                write(&next, &fs::read(&binary).unwrap(), 0o700);
                fs::rename(next, &binary).unwrap();
            }
            1 => write(&binary, b"corrupt executable", 0o700),
            2 => {
                let producer = load(&f.root, &f.b[0]).unwrap().value["producer_receipt"].clone();
                write_json(&f.root.join(Profile::Debug.stamp()), &producer);
            }
            3 => {
                let saved = binary.with_file_name("real-binary");
                fs::rename(&binary, &saved).unwrap();
                symlink(saved, &binary).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(f.resolution().is_err(), "case {case}");
        assert!(snapshot(&f.root, &f.a[1], Profile::Debug).is_err());
    }
}

#[test]
fn publication_interruption_leaves_no_adoptable_completion_edge() {
    let mut f = Fixture::setup();
    let (producer, owner, terminal) = f.prepare(&"d".repeat(64), &"3".repeat(64), genesis());
    write(&owner.join(STAGE), b"occupied stage\n", 0o600);
    assert!(
        publication::Publication::prepare(
            &producer,
            &f.root,
            &"3".repeat(64),
            &"d".repeat(64),
            &owner,
            ACTIVE_DIGEST,
            &terminal,
            &mut || Ok(())
        )
        .is_err()
    );
    assert!(!owner.join(RECORD).exists());
    assert_eq!(fs::read(owner.join(STAGE)).unwrap(), b"occupied stage\n");
    assert!(current(&f.root, Profile::Debug).is_err());
    assert!(f.resolution().is_err());
    assert!(snapshot(&f.root, &owner.join("terminal.json"), Profile::Debug).is_err());
}

#[test]
fn replacement_fences_refuse_changed_stamp_before_build_or_publication() {
    for before_build in [true, false] {
        let mut f = Fixture::new();
        f.publish(A, SA, genesis());
        f.publish(B, SB, genesis());
        let producer = Producer {
            profile: Profile::Debug,
            intent: f.next_a(),
        };
        producer.validate(&f.root, SA, A, before_build).unwrap();
        let stamp = f.root.join(Profile::Debug.stamp());
        let old = fs::read(&stamp).unwrap();
        let next = stamp.with_file_name("replacement-stamp");
        write(&next, &old, 0o600);
        fs::rename(next, &stamp).unwrap(); // Same bytes, guaranteed new inode.
        let before = f.held();
        assert!(producer.validate(&f.root, SA, A, before_build).is_err());
        assert_eq!(f.held(), before);
    }
}

#[test]
fn planned_and_loaded_graph_count_a_shared_ancestor_once() {
    let mut f = Fixture::setup();
    let previous = load(&f.root, &f.b[0]).unwrap();
    let intent = json!({"generation":2,"predecessor":reference(&previous.binding),"replacement":current(&f.root, Profile::Debug).unwrap()});
    let before = f.held();
    for (limit, accepted) in [(4, true), (3, false)] {
        let mut graph = Graph::new(&f.root, true);
        graph.max_nodes = limit;
        assert_eq!(
            graph.intent(SB, B, Profile::Debug, &intent).is_ok(),
            accepted
        );
    }
    assert_eq!(f.held(), before);
    let terminal = f.publish(B, SB, intent);
    for (limit, accepted) in [(4, true), (3, false)] {
        let mut graph = Graph::new(&f.root, false);
        graph.max_nodes = limit;
        assert_eq!(graph.load(&terminal).is_ok(), accepted);
    }
    // Memoization cannot hide the depth of an already validated ancestor.
    let mut graph = Graph::new(&f.root, false);
    graph.max_depth = 2;
    let first = graph.load(&f.a[1]).unwrap();
    let again = graph.load(&f.a[1]).unwrap();
    assert!(Rc::ptr_eq(&first, &again));
    assert!(graph.load(&terminal).is_err());

    // The same path in a fresh traversal must still read the file system.
    let path = f.a[1].with_file_name(RECORD);
    let mut bytes = fs::read(&path).unwrap();
    bytes.push(b' ');
    fs::write(&path, bytes).unwrap();
    assert!(load(&f.root, &f.a[1]).is_err());
}

#[test]
fn prebuilt_binding_hashes_all_chunks_even_without_retaining_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let file = fs::canonicalize(dir.path()).unwrap().join("payload");
    let bytes: Vec<_> = (0..(2 * 65536 + 13)).map(|n| (n % 251) as u8).collect();
    write(&file, &bytes, 0o600);
    let (retained, payload) = read_file(&file, bytes.len() as u64).unwrap();
    let (streamed, empty) = read_file(&file, 17 << 20).unwrap();
    assert_eq!(retained, streamed);
    assert_eq!(streamed["sha256"], fsio::sha256_label(&bytes));
    assert_eq!(payload, bytes);
    assert!(empty.is_empty());
    assert!(read_file(&file, bytes.len() as u64 - 1).is_err());
}

#[test]
fn planned_head_reserves_depth_before_any_new_effect() {
    let mut f = Fixture::new();
    f.publish(A, SA, genesis());
    for generation in 2..=MAX_DEPTH {
        let other = fsio::sha256_hex(format!("depth-{generation}").as_bytes());
        f.publish(&other, SB, genesis());
        let intent = f.next_a();
        f.publish(A, SA, intent);
    }
    assert_eq!(
        load(&f.root, f.a.last().unwrap()).unwrap().height,
        MAX_DEPTH
    );
    f.publish(&fsio::sha256_hex(b"over-depth"), SB, genesis());
    let before = f.held();
    let intent = f.next_a();
    let producer = Producer {
        profile: Profile::Debug,
        intent,
    };
    assert!(producer.validate(&f.root, SA, A, true).is_err());
    assert_eq!(f.held(), before);
    let producer = Producer {
        profile: Profile::Debug,
        intent: json!({"generation":MAX_GENERATION+1,"predecessor":null,"replacement":null}),
    };
    assert!(producer.validate(&f.root, SA, A, true).is_err());
}

#[test]
fn prebuilt_publication_requires_terminal_and_resumes_both_forward_edges() {
    for edge in ["stamp_published", "materialization_published"] {
        let mut f = Fixture::new();
        f.publish(A, SA, genesis());
        f.publish(B, SB, genesis());
        let intent = f.next_a();
        let before = read_file(&f.root.join(Profile::Debug.stamp()), 64 << 10).unwrap();
        let (producer, owner, terminal) = f.prepare(A, SA, intent);
        let prepared = publication::Publication::prepare(
            &producer,
            &f.root,
            SA,
            A,
            &owner,
            ACTIVE_DIGEST,
            &terminal,
            &mut || Ok(()),
        )
        .unwrap();
        assert!(
            prepared.finish(&mut || Ok(())).is_err(),
            "terminal must already be durable"
        );
        assert_eq!(
            read_file(&f.root.join(Profile::Debug.stamp()), 64 << 10).unwrap(),
            before
        );
        assert!(!owner.join(RECORD).exists());
        write(&owner.join("terminal.json"), &terminal, 0o600);
        let mut hit = false;
        let stopped = prepared.finish_with(&mut || Ok(()), &mut |at| {
            if at == edge {
                hit = true;
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "fixture publication stop",
                ))
            } else {
                Ok(())
            }
        });
        assert!(hit && stopped.is_err());
        let resumed =
            publication::Publication::load(&f.root, SA, A, &owner, ACTIVE_DIGEST).unwrap();
        resumed.finish(&mut || Ok(())).unwrap();
        let materialization = read_file(&owner.join(RECORD), 128 << 10).unwrap();
        let stamp = read_file(&f.root.join(Profile::Debug.stamp()), 64 << 10).unwrap();
        resumed.finish(&mut || Ok(())).unwrap();
        assert_eq!(
            read_file(&owner.join(RECORD), 128 << 10).unwrap(),
            materialization
        );
        assert_eq!(
            read_file(&f.root.join(Profile::Debug.stamp()), 64 << 10).unwrap(),
            stamp
        );
        assert_eq!(fs::read(owner.join("terminal.json")).unwrap(), terminal);
        assert!(snapshot(&f.root, &owner.join("terminal.json"), Profile::Debug).is_ok());
        f.a.push(owner.join("terminal.json"));
        assert!(matches!(f.resolution().unwrap(), Resolution::Reuse(_)));
    }
}

#[test]
fn prebuilt_publication_preserves_foreign_inputs_and_unsigned_frontiers() {
    for case in 0..8 {
        let mut f = Fixture::new();
        let (producer, owner, terminal) = f.prepare(A, SA, genesis());
        publication::Publication::prepare(
            &producer,
            &f.root,
            SA,
            A,
            &owner,
            ACTIVE_DIGEST,
            &terminal,
            &mut || Ok(()),
        )
        .unwrap();
        write(&owner.join("terminal.json"), &terminal, 0o600);
        let stage = f
            .root
            .join(format!("{}.write.{:064x}", Profile::Debug.stamp(), f.epoch));
        let stamp = f.root.join(Profile::Debug.stamp());
        let binary = f.root.join(Profile::Debug.binary());
        let changed = match case {
            0 => {
                write(&stamp, b"{}\n", 0o600);
                stamp.clone()
            }
            1 | 2 => {
                let target = if case == 1 { &stage } else { &binary };
                let replacement = target.with_extension("foreign");
                write(
                    &replacement,
                    &fs::read(target).unwrap(),
                    if case == 1 { 0o600 } else { 0o700 },
                );
                fs::rename(&replacement, target).unwrap();
                target.clone()
            }
            3 => {
                fs::hard_link(&stage, owner.join("foreign-alias")).unwrap();
                stage.clone()
            }
            4 => {
                write(&owner.join("terminal.json"), b"{}\n", 0o600);
                owner.join("terminal.json")
            }
            5 => {
                write(&owner.join(publication::PLAN), b"{}\n", 0o600);
                owner.join(publication::PLAN)
            }
            6 => {
                write(&owner.join(STAGE), b"foreign partial", 0o600);
                owner.join(STAGE)
            }
            7 => {
                fs::remove_file(owner.join(publication::PLAN)).unwrap();
                stage.clone()
            }
            _ => unreachable!(),
        };
        let held = fs::read(&changed).unwrap();
        let result = publication::Publication::load(&f.root, SA, A, &owner, ACTIVE_DIGEST)
            .and_then(|publication| publication.finish(&mut || Ok(())));
        assert!(result.is_err(), "foreign frontier {case}");
        assert_eq!(
            fs::read(&changed).unwrap(),
            held,
            "foreign data must remain, case {case}"
        );
        assert!(
            !owner.join(RECORD).exists(),
            "foreign frontier may not complete"
        );
    }
}

#[test]
fn prebuilt_publication_rejects_rebound_active_and_replacement_after_stamp_rename() {
    for change_stamp in [false, true] {
        let mut f = Fixture::new();
        let (producer, owner, terminal) = f.prepare(A, SA, genesis());
        let prepared = publication::Publication::prepare(
            &producer,
            &f.root,
            SA,
            A,
            &owner,
            ACTIVE_DIGEST,
            &terminal,
            &mut || Ok(()),
        )
        .unwrap();
        assert!(
            publication::Publication::load(
                &f.root,
                SA,
                A,
                &owner,
                &format!("sha256:{}", "e".repeat(64))
            )
            .is_err()
        );
        write(&owner.join("terminal.json"), &terminal, 0o600);
        assert!(
            prepared
                .finish_with(&mut || Ok(()), &mut |at| {
                    if at == "stamp_published" {
                        Err(io::Error::other("interrupted"))
                    } else {
                        Ok(())
                    }
                })
                .is_err()
        );
        let target = f.root.join(if change_stamp {
            Profile::Debug.stamp()
        } else {
            Profile::Debug.binary().into()
        });
        let bytes = fs::read(&target).unwrap();
        let replacement = target.with_extension("foreign");
        write(
            &replacement,
            &bytes,
            if change_stamp { 0o600 } else { 0o700 },
        );
        fs::rename(&replacement, &target).unwrap();
        let result = publication::Publication::load(&f.root, SA, A, &owner, ACTIVE_DIGEST)
            .and_then(|p| p.finish(&mut || Ok(())));
        assert!(result.is_err());
        assert_eq!(fs::read(target).unwrap(), bytes);
        assert!(!owner.join(RECORD).exists());
    }
}

#[test]
fn prebuilt_plan_resumes_every_exact_link_frontier_before_terminal_publication() {
    for mask in [1, 3, 2, 6, 4] {
        let mut f = Fixture::new();
        let (producer, owner, terminal) = f.prepare(A, SA, genesis());
        publication::Publication::prepare(
            &producer,
            &f.root,
            SA,
            A,
            &owner,
            ACTIVE_DIGEST,
            &terminal,
            &mut || Ok(()),
        )
        .unwrap();
        let path = owner.join(publication::PLAN);
        let write = owner.join(format!(".{}.write", publication::PLAN));
        let stage = owner.join(format!(".{}.stage", publication::PLAN));
        let original = fs::read(&path).unwrap();
        let inode = fsio::device_inode(&path).unwrap();
        match mask {
            1 | 3 => {
                fs::rename(&path, &write).unwrap();
                if mask == 3 {
                    fs::hard_link(&write, &stage).unwrap();
                }
            }
            2 => fs::rename(&path, &stage).unwrap(),
            6 => fs::hard_link(&path, &stage).unwrap(),
            4 => (),
            _ => unreachable!(),
        }
        let resumed =
            publication::Publication::load(&f.root, SA, A, &owner, ACTIVE_DIGEST).unwrap();
        resumed.seal_plan(&mut || Ok(())).unwrap();
        assert_eq!(fsio::device_inode(&path).unwrap(), inode);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(!write.exists() && !stage.exists());
        assert!(!owner.join("terminal.json").exists());
        assert!(!f.root.join(Profile::Debug.stamp()).exists());
        write_json(
            &owner.join("terminal.json"),
            &serde_json::from_slice(&terminal).unwrap(),
        );
        resumed.finish(&mut || Ok(())).unwrap();
        resumed.require_current_closed().unwrap();
    }
}

#[test]
fn pinned_prebuilt_plan_rejects_foreign_inode_and_expired_recovery_before_effects() {
    for case in 0..3 {
        let mut f = Fixture::new();
        let (producer, owner, terminal) = f.prepare(A, SA, genesis());
        let prepared = publication::Publication::prepare(
            &producer,
            &f.root,
            SA,
            A,
            &owner,
            ACTIVE_DIGEST,
            &terminal,
            &mut || Ok(()),
        )
        .unwrap();
        write(&owner.join("terminal.json"), &terminal, 0o600);
        let plan = owner.join(publication::PLAN);
        let original = fs::read(&plan).unwrap();
        match case {
            0 => {
                let foreign = owner.join("foreign-plan");
                write(&foreign, &original, 0o600);
                fs::rename(foreign, &plan).unwrap();
                assert!(prepared.finish(&mut || Ok(())).is_err());
            }
            1 => {
                write(
                    &owner.join(format!(".{}.stage", publication::PLAN)),
                    &original,
                    0o600,
                );
                assert!(
                    publication::Publication::load(&f.root, SA, A, &owner, ACTIVE_DIGEST).is_err()
                );
            }
            2 => {
                assert!(
                    matches!(publication::Publication::load_until(&f.root,SA,A,&owner,ACTIVE_DIGEST,0),Err(error) if error.kind()==io::ErrorKind::TimedOut)
                );
            }
            _ => unreachable!(),
        }
        assert_eq!(fs::read(plan).unwrap(), original);
        assert!(!f.root.join(Profile::Debug.stamp()).exists());
        assert!(!owner.join(RECORD).exists());
    }
}

#[test]
fn only_a_current_materialization_built_from_head_owns_an_isolated_cycle() {
    let mut f = Fixture::new();
    f.publish(A, SA, genesis());
    let named = Profile::Debug.binary().as_bytes();
    let owner = isolated_owner(&f.root, named, SA).unwrap();
    assert_eq!(owner["contract"], "PrebuiltIsolatedCycleOwnerV1");
    assert_eq!(owner["base_source_generation"], format!("sha256:{SA}"));
    assert_eq!(owner["acceptance_eligible"], false);
    // The same checkout named by its absolute path.
    let absolute = f.root.join(Profile::Debug.binary());
    assert!(isolated_owner(&f.root, absolute.as_os_str().as_encoded_bytes(), SA).is_ok());
    // Built from another base (a candidate, or an older HEAD).
    assert_eq!(
        isolated_owner(&f.root, named, SB).unwrap_err(),
        "prebuilt_owner_not_built_from_head"
    );
    // Another checkout's or another profile's binary.
    for other in [
        b"/elsewhere/out/cargo/debug/xtask".as_slice(),
        b"out/cargo/release/xtask",
    ] {
        assert_eq!(
            isolated_owner(&f.root, other, SA).unwrap_err(),
            "prebuilt_owner_binary_not_this_checkout"
        );
    }
    // A binary changed after its materialization is not current.
    write(
        &f.root.join(Profile::Debug.binary()),
        b"#!/bin/sh\n# replaced\nexit 0\n",
        0o700,
    );
    assert!(isolated_owner(&f.root, named, SA).is_err());
}

#[test]
fn an_unsealed_build_owns_no_isolated_cycle() {
    let f = Fixture::new();
    write(
        &f.root.join(Profile::Debug.binary()),
        b"#!/bin/sh\nexit 0\n",
        0o700,
    );
    assert!(isolated_owner(&f.root, Profile::Debug.binary().as_bytes(), SA).is_err());
}

#[test]
fn controller_identity_uses_its_own_units_depinfo_and_stamp_family() {
    let f = Fixture::new();
    let profile = Profile::ControllerDebug;
    write_sources(&f.root);
    write(
        &f.root.join(profile.binary()),
        b"controller executable",
        0o700,
    );
    let depinfo = format!(
        "{}: {}\n",
        f.root.join(profile.binary()).display(),
        f.root.join("src/main.rs").display()
    );
    write(
        &f.root.join(identity::depinfo_path(profile)),
        depinfo.as_bytes(),
        0o600,
    );
    write_units_in(
        &f.root,
        "out/cargo/controller",
        &[Unit {
            dir: "kagiroi_dev_controller-c001",
            file: "bin-kagiroi-dev-controller",
            hash: 0xca,
            deps: &[],
            depinfo: Some(depinfo),
        }],
    );
    let units = identity::producer_units(&f.root, profile).unwrap();
    assert_eq!(
        units,
        vec![
            f.root
                .join("out/cargo/controller/deps/kagiroi_dev_controller-c001.d")
        ]
    );
    let manifest = identity::producer_manifest(&f.root, profile).unwrap();
    assert_eq!(manifest["tool_kind"], "dev_controller");
    assert_eq!(manifest["version"], 2);
    assert_eq!(
        manifest["depinfo"],
        "out/cargo/controller/kagiroi-dev-controller.d"
    );
    assert_eq!(manifest["profile"], "controller");
    let mut other = manifest;
    other["depinfo"] = json!(identity::depinfo_path(Profile::Debug));
    assert!(identity::validate_manifest(&other).is_err());
    assert_ne!(profile.stamp_schema(), Profile::Debug.stamp_schema());
    assert_ne!(profile.stamp_contract(), Profile::Debug.stamp_contract());
    assert_eq!(
        Profile::from_binary(&json!(profile.binary())).unwrap(),
        profile
    );
    assert!(Profile::from_binary(&json!("/tmp/kagiroi-dev-controller")).is_err());
    // The former dev-profile output and profile name are no controller
    // producer (#195 R1): no dual read of the old `debug` directory.
    assert!(Profile::from_binary(&json!("out/cargo/debug/kagiroi-dev-controller")).is_err());
    assert_eq!(Profile::from_parts("dev_controller", "debug"), None);
    assert_eq!(
        Profile::from_parts("dev_controller", "controller"),
        Some(profile)
    );
}
