//! Reconstructed copy frontiers retain the real producer's signed records and
//! original inodes. Actual producer SIGKILL coverage remains in flight.rs.
use super::*;
use kagiroi_broker::{fsio, native_recovery, protected_data as data};
use std::os::unix::fs::{DirBuilderExt, symlink};

const LARGE: &str = "preflight/large-copy-fixture.bin";
const PLAN: &str = "snapshot-preparation.json";

#[test]
fn development_snapshot_intent_cannot_bypass_the_authenticated_original_allocation() {
    let fixture = devcycle_checkout("history-conflict");
    let root = &fixture.root;
    let (first, _) = run_devcycle(root, false);
    assert_eq!(first.status.code(), Some(73));
    let (_, episode) = validated_active(root);
    let owner = &episode.owner_evidence_root;
    let active_bytes = fs::read(active(root)).unwrap();
    let intent_path = owner.join("snapshot-publication-intent.json");
    let original_intent = fs::read(&intent_path).unwrap();
    let mut intent = data::unique_json(&original_intent).unwrap();
    let tree = PathBuf::from(intent["snapshot"]["canonical_directory"].as_str().unwrap());
    let invalidated = PathBuf::from(
        intent["snapshot"]["invalidated_directory"]
            .as_str()
            .unwrap(),
    );
    let relative = "provisional-broker-result.json";
    let path = tree.join(relative);
    let bytes = fs::read(&path).unwrap();
    let original_inode = fs::metadata(&path).unwrap().ino();
    let saved = fixture.scratch.join("original-copied-candidate.json");
    fs::rename(&path, &saved).unwrap();
    fs::write(&path, &bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let foreign = fs::metadata(&path).unwrap();
    assert_ne!(foreign.ino(), original_inode);
    let node = &mut intent["snapshot"]["original_tree"]["nodes"][relative];
    node["identity"] = json!({"device":foreign.dev(),"inode":foreign.ino(),"uid":foreign.uid(),"mode":foreign.mode()&0o7777});
    node["created_unix_ns"] = json!(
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
    node["mtime"] = json!([foreign.mtime(), foreign.mtime_nsec()]);
    node["ctime"] = json!([foreign.ctime(), foreign.ctime_nsec()]);
    let intent_bytes = data::encode(&intent);
    fs::write(&intent_path, &intent_bytes).unwrap();
    let decision_path = owner.join("publication-decision.json");
    let mut decision = json_at(owner, "publication-decision.json");
    decision["snapshot_intent"]["digest"] = json!(fsio::sha256_label(&intent_bytes));
    fs::write(&decision_path, data::encode(&decision)).unwrap();
    let launch = json_at(
        owner,
        "native-process-supervision-v1/supervision-launch.json",
    );
    let terminal_reservation = Path::new(
        launch["execution_resources"]["owner_publications"]["files"]["terminal"]["path"]
            .as_str()
            .unwrap(),
    );
    fs::rename(&episode.terminal_path, terminal_reservation).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(terminal_reservation)
        .unwrap()
        .set_len(0)
        .unwrap();
    let writer = Path::new(intent["writer_claim"]["metadata"]["path"].as_str().unwrap());
    let writer_bytes = fs::read(writer).unwrap();
    let (recovered, terminal) = run_devcycle(root, false);
    let accepted_foreign =
        fs::metadata(invalidated.join(relative)).is_ok_and(|m| m.ino() == foreign.ino());
    let base = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&base).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix("intent-allocation-rebind.")
        .tempdir_in(base)
        .unwrap()
        .keep();
    let mut artifacts = Vec::new();
    for (name, value) in [
        ("original-active.json", active_bytes.clone()),
        ("original-intent.json", original_intent),
        ("rebound-intent.json", intent_bytes),
        ("rebound-decision.json", data::encode(&decision)),
        ("recovery.stdout", recovered.stdout.clone()),
        ("recovery.stderr", recovered.stderr.clone()),
    ] {
        artifacts.push(json!({"path":name,"digest":fsio::sha256_label(&value)}));
        fs::write(artifact.join(name), value).unwrap();
    }
    fs::write(artifact.join("witness.json"),data::encode(&json!({
        "schema":"kagiroi.broker.test.intent_allocation_rebind.v1","artifacts":artifacts,
        "original_inode":original_inode,"foreign_inode":foreign.ino(),"foreign_tree_accepted":accepted_foreign,
        "exit_code":recovered.status.code(),"active_present":active(root).exists(),"terminal":terminal,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false
    }))).unwrap();
    eprintln!("intent allocation-rebind evidence={}", artifact.display());
    assert_eq!(
        recovered.status.code(),
        Some(73),
        "{recovered:?}\n{terminal}; artifact={}",
        artifact.display()
    );
    assert!(!accepted_foreign);
    assert_eq!(fs::read(active(root)).unwrap(), active_bytes);
    assert_eq!(fs::read(writer).unwrap(), writer_bytes);
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(fs::metadata(saved).unwrap().ino(), original_inode);
}

fn allocation_name(relative: &str) -> String {
    format!(
        "snapshot-preparation-node-{}.json",
        fsio::sha256_hex(relative.as_bytes())
    )
}

#[test]
fn development_completed_snapshot_rejects_rebinding_through_the_retired_intent() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let f = devcycle_checkout("normal");
    let root = &f.root;
    let (first, terminal) = run_devcycle(root, false);
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let bundle = devcycle_bundle(root, &terminal);
    let owner = bundle.terminal.path.parent().unwrap();
    assert!(!owner.join("snapshot-publication-intent.json").exists());
    let tree = bundle.manifest.path.parent().unwrap();
    let path = tree.join("provisional-broker-result.json");
    let bytes = fs::read(&path).unwrap();
    let original_inode = fs::metadata(&path).unwrap().ino();
    fs::rename(&path, f.scratch.join("original-candidate.json")).unwrap();
    fs::write(&path, &bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let foreign = fs::metadata(&path).unwrap();
    assert_ne!(foreign.ino(), original_inode);
    let plan_path = owner.join("snapshot-journal-retirement-plan.json");
    let mut plan = json_at(owner, "snapshot-journal-retirement-plan.json");
    let mut intent = data::unique_json(
        &STANDARD
            .decode(plan["original_intent"]["payload_b64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    let node = &mut intent["snapshot"]["original_tree"]["nodes"]["provisional-broker-result.json"];
    node["identity"] = json!({"device":foreign.dev(),"inode":foreign.ino(),"uid":foreign.uid(),"mode":foreign.mode()&0o7777});
    node["created_unix_ns"] = json!(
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
    node["mtime"] = json!([foreign.mtime(), foreign.mtime_nsec()]);
    node["ctime"] = json!([foreign.ctime(), foreign.ctime_nsec()]);
    let changed = data::encode(&intent);
    let digest = fsio::sha256_label(&changed);
    plan["original_intent"]["payload_b64"] = json!(STANDARD.encode(&changed));
    plan["original_intent"]["digest"] = json!(&digest);
    plan["original_intent"]["origin"]["digest"] = json!(&digest);
    plan["original_intent"]["origin"]["byte_len"] = json!(changed.len());
    fs::write(&plan_path, data::encode(&plan)).unwrap();
    assert!(
        kagiroi_broker::devcycle::history::validate_bundle(
            root,
            &root.join(".git/kagiroi/build-broker/flights"),
            &bundle.terminal.path
        )
        .is_err()
    );
    assert!(!bundle.unchanged());
    assert_eq!(fs::read(path).unwrap(), bytes);
    witness(
        "retired-intent-rebind.",
        &[
            json!({"original_inode":original_inode,"foreign_inode":foreign.ino(),"retired_intent_rebound":true,"normal_reader_rejected":true}),
        ],
    );
}

struct CopyFixture {
    checkout: Checkout,
    owner: PathBuf,
    plan: Value,
    temporary: PathBuf,
    invalidated: PathBuf,
    reserved: PathBuf,
    saved: PathBuf,
}
impl CopyFixture {
    fn new(manifest: bool) -> Self {
        let checkout = devcycle_checkout("copy-large");
        let relative = if manifest {
            "cycle-manifest.json"
        } else {
            LARGE
        };
        let name = allocation_name(relative);
        let (mut processes, _, owner) =
            stop_development_owner_when(&checkout.root, &checkout.scratch, |owner| {
                fs::read(owner.join(&name))
                    .ok()
                    .and_then(|bytes| data::unique_json(&bytes).ok())
                    .and_then(|node| node["binding"]["path"].as_str().map(PathBuf::from))
                    .is_some_and(|path| {
                        fs::metadata(path)
                            .is_ok_and(|m| m.len() > 0 && (manifest || m.len() < 64 << 20))
                    })
                    && !owner.join("snapshot-publication-intent.json").exists()
            });
        assert!(!owner.join("snapshot-publication-intent.json").exists());
        processes.stop_owner();
        let plan = json_at(&owner, PLAN);
        let temporary = PathBuf::from(plan["temporary"].as_str().unwrap());
        let invalidated = PathBuf::from(plan["invalidated"].as_str().unwrap());
        let reserved = PathBuf::from(plan["original_root"]["path"].as_str().unwrap());
        let saved = checkout.scratch.join("reconstructed-later-objects");
        fs::create_dir(&saved).unwrap();
        Self {
            checkout,
            owner,
            plan,
            temporary,
            invalidated,
            reserved,
            saved,
        }
    }
    fn retain(&self, path: &Path) {
        let label = format!(
            "{}-{}",
            fs::read_dir(&self.saved).unwrap().count(),
            path.file_name().unwrap().to_str().unwrap()
        );
        fs::rename(path, self.saved.join(label)).unwrap();
    }
    fn empty_prefix(&self, keep_first_directory: bool) -> Option<PathBuf> {
        let first = self.plan["directories"][0]["relative"].as_str().unwrap();
        assert_eq!(Path::new(first).components().count(), 1);
        let retained_journal = keep_first_directory.then(|| allocation_name(first));
        for entry in fs::read_dir(&self.owner).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if name.starts_with("snapshot-preparation-node-")
                && Some(name) != retained_journal.as_deref()
            {
                self.retain(&path);
            }
        }
        for entry in fs::read_dir(&self.temporary).unwrap() {
            let path = entry.unwrap().path();
            if keep_first_directory && path == self.temporary.join(first) {
                for child in fs::read_dir(&path).unwrap() {
                    self.retain(&child.unwrap().path());
                }
            } else {
                self.retain(&path);
            }
        }
        retained_journal.map(|name| self.owner.join(name))
    }
    fn writer(&self) -> PathBuf {
        PathBuf::from(
            self.plan["original_writer"]["metadata"]["path"]
                .as_str()
                .unwrap(),
        )
    }
    fn recover(&self) -> (Output, Value) {
        run_devcycle(&self.checkout.root, false)
    }
}

fn frontier(path: &Path, stage: &str, linked: bool) {
    let name = path.file_name().unwrap().to_str().unwrap();
    let write = path.with_file_name(format!(".{name}.write"));
    let pending = path.with_file_name(format!(".{name}.stage"));
    match stage {
        "write" => {
            fs::rename(path, &write).unwrap();
            if linked {
                fs::hard_link(&write, &pending).unwrap();
            }
        }
        "stage" => {
            fs::rename(path, &pending).unwrap();
            if linked {
                fs::hard_link(&pending, path).unwrap();
            }
        }
        "final" => assert!(!linked),
        _ => unreachable!(),
    }
}

fn witness(kind: &str, rows: &[Value]) {
    let root = workspace().join("out/test/broker-recovery");
    fs::create_dir_all(&root).unwrap();
    let artifact = tempfile::Builder::new()
        .prefix(kind)
        .tempdir_in(root)
        .unwrap()
        .keep();
    fs::write(artifact.join("witness.json"), data::encode(&json!({
        "schema":"kagiroi.broker.test.preparation_frontiers.v1","kind":kind,
        "reconstructed_frontiers":true,"cases":rows,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false
    }))).unwrap();
    eprintln!("preparation frontier evidence={}", artifact.display());
}

/// `kind` × `(stage, linked)` of the former loop, in its order.
const AUTHENTIC_PREFIX_KINDS: [&str; 3] = ["reserved", "directory", "file"];
const AUTHENTIC_PREFIX_STAGES: [(&str, bool); 5] = [
    ("write", false),
    ("write", true),
    ("stage", false),
    ("stage", true),
    ("final", false),
];

fn authentic_prefix_name(kind: &str, stage: &str, linked: bool) -> String {
    format!("{kind}_{stage}{}", if linked { "_linked" } else { "" })
}

case_tests!(
    development_preparation_authentic_prefixes_preserve_empty_roots_and_allocations,
    authentic_prefix_case,
    [
        reserved_write,
        reserved_write_linked,
        reserved_stage,
        reserved_stage_linked,
        reserved_final,
        directory_write,
        directory_write_linked,
        directory_stage,
        directory_stage_linked,
        directory_final,
        file_write,
        file_write_linked,
        file_stage,
        file_stage_linked,
        file_final,
    ]
);

#[test]
fn development_preparation_authentic_prefix_case_tests_declare_every_case_once() {
    let table: Vec<String> = AUTHENTIC_PREFIX_KINDS
        .iter()
        .flat_map(|kind| {
            AUTHENTIC_PREFIX_STAGES
                .iter()
                .map(move |(stage, linked)| authentic_prefix_name(kind, stage, *linked))
        })
        .collect();
    assert_eq!(
        development_preparation_authentic_prefixes_preserve_empty_roots_and_allocations::CASES,
        table
    );
}

fn authentic_prefix_case(declared: &str) {
    let (kind, stage, linked) = AUTHENTIC_PREFIX_KINDS
        .iter()
        .flat_map(|kind| {
            AUTHENTIC_PREFIX_STAGES
                .iter()
                .map(move |(stage, linked)| (*kind, *stage, *linked))
        })
        .find(|(kind, stage, linked)| authentic_prefix_name(kind, stage, *linked) == declared)
        .unwrap_or_else(|| panic!("{declared}: not a declared case"));
    let f = CopyFixture::new(false);
    let root_inode = fs::metadata(&f.temporary).unwrap().ino();
    let journal = match kind {
        "reserved" => {
            f.empty_prefix(false);
            fs::rename(&f.temporary, &f.reserved).unwrap();
            f.owner.join(PLAN)
        }
        "directory" => f.empty_prefix(true).unwrap(),
        "file" => {
            fs::OpenOptions::new()
                .write(true)
                .open(f.temporary.join(LARGE))
                .unwrap()
                .set_len(0)
                .unwrap();
            f.owner.join(allocation_name(LARGE))
        }
        _ => unreachable!(),
    };
    let journal_bytes = fs::read(&journal).unwrap();
    let journal_inode = fs::metadata(&journal).unwrap().ino();
    let (_, active) = validated_active(&f.checkout.root);
    frontier(&journal, stage, linked);
    let started = Instant::now();
    let (output, terminal) = f.recover();
    let elapsed_ms = started.elapsed().as_millis();
    assert_eq!(
        output.status.code(),
        Some(78),
        "{kind}/{stage}/{linked}: {output:?}\n{terminal}"
    );
    assert_eq!(terminal["role"], "joiner");
    let kept = if kind == "reserved" {
        &f.reserved
    } else {
        &f.invalidated
    };
    assert_eq!(fs::metadata(kept).unwrap().ino(), root_inode);
    assert_eq!(fs::metadata(&journal).unwrap().ino(), journal_inode);
    assert_eq!(fs::read(&journal).unwrap(), journal_bytes);
    assert!(!f.temporary.exists());
    assert!(!f.writer().exists());
    assert!(
        native_recovery::owner::validate(&active, None)
            .unwrap()
            .unchanged()
    );
    assert_eq!(
        fs::read(f.checkout.root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    let row = json!({"kind":kind,"stage":stage,"linked":linked,"exit":output.status.code(),"recovery_elapsed_ms":elapsed_ms,"original_inode":root_inode,"terminal":terminal});
    witness(&format!("preparation-prefixes-{declared}."), &[row]);
}

case_tests!(
    development_preparation_moved_root_and_partial_manifest_preserve_original_contents,
    moved_root_case,
    [moved_empty, partial_manifest]
);

fn moved_root_case(kind: &str) {
    assert!(matches!(kind, "moved_empty" | "partial_manifest"), "{kind}");
    let f = CopyFixture::new(kind == "partial_manifest");
    let (_, active) = validated_active(&f.checkout.root);
    let root_inode = fs::metadata(&f.temporary).unwrap().ino();
    let partial = if kind == "partial_manifest" {
        let path = f.temporary.join("cycle-manifest.json");
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.len() > 2);
        let count = bytes.len() / 2;
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_len(count as u64)
            .unwrap();
        Some(bytes[..count].to_vec())
    } else {
        f.empty_prefix(false);
        None
    };
    let started = Instant::now();
    let (output, terminal) = f.recover();
    let elapsed_ms = started.elapsed().as_millis();
    assert_eq!(
        output.status.code(),
        Some(78),
        "{kind}: {output:?}\n{terminal}"
    );
    assert_eq!(fs::metadata(&f.invalidated).unwrap().ino(), root_inode);
    if let Some(partial) = partial {
        assert_eq!(
            fs::read(f.invalidated.join("cycle-manifest.json")).unwrap(),
            partial
        );
    } else {
        assert_eq!(fs::read_dir(&f.invalidated).unwrap().count(), 0);
    }
    assert!(
        native_recovery::owner::validate(&active, None)
            .unwrap()
            .unchanged()
    );
    assert_eq!(
        fs::read(f.checkout.root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    let row = json!({"kind":kind,"exit":output.status.code(),"recovery_elapsed_ms":elapsed_ms,"original_inode":root_inode,"terminal":terminal});
    witness(&format!("preparation-positive-{kind}."), &[row]);
}

case_tests!(
    development_preparation_unbound_records_and_foreign_nodes_are_preserved_and_rejected,
    unbound_record_case,
    [
        plan_partial,
        plan_missing,
        node_partial,
        node_missing,
        unknown_record,
        unknown_node,
        root_replaced,
        directory_replaced,
        file_replaced,
        file_hardlink,
        file_symlink,
        file_oversize,
        pending_nonempty,
        orphan_records_at_reserved_root,
    ]
);

fn unbound_record_case(kind: &str) {
    let f = CopyFixture::new(false);
    let file = f.temporary.join(LARGE);
    let journal = f.owner.join(allocation_name(LARGE));
    let writer = f.writer();
    let writer_bytes = fs::read(&writer).unwrap();
    let writer_inode = fs::metadata(&writer).unwrap().ino();
    let active_path = active(&f.checkout.root);
    let active_bytes = fs::read(&active_path).unwrap();
    let watched = match kind {
        "plan_partial" | "node_partial" => {
            let path = if kind == "plan_partial" {
                f.owner.join(PLAN)
            } else {
                journal.clone()
            };
            let bytes = fs::read(&path).unwrap();
            fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len((bytes.len() / 2) as u64)
                .unwrap();
            Some(path)
        }
        "plan_missing" => {
            f.retain(&f.owner.join(PLAN));
            None
        }
        "node_missing" => {
            f.retain(&journal);
            None
        }
        "unknown_record" => {
            let path = f.owner.join("snapshot-preparation-foreign.json");
            fs::write(&path, b"foreign\n").unwrap();
            Some(path)
        }
        "unknown_node" => {
            let path = f.temporary.join("foreign.bin");
            fs::write(&path, b"foreign\n").unwrap();
            Some(path)
        }
        "root_replaced" => {
            f.retain(&f.temporary);
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&f.temporary)
                .unwrap();
            None
        }
        "directory_replaced" => {
            let path = file.parent().unwrap();
            let saved = f.saved.join("original-directory");
            fs::rename(path, &saved).unwrap();
            fs::DirBuilder::new().mode(0o700).create(path).unwrap();
            for child in fs::read_dir(&saved).unwrap() {
                let child = child.unwrap();
                fs::rename(child.path(), path.join(child.file_name())).unwrap();
            }
            None
        }
        "file_replaced" => {
            let bytes = fs::read(&file).unwrap();
            f.retain(&file);
            fs::write(&file, bytes).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
            Some(file.clone())
        }
        "file_hardlink" => {
            fs::hard_link(&file, f.saved.join("extra-link")).unwrap();
            Some(file.clone())
        }
        "file_symlink" => {
            let saved = f.saved.join("original-file");
            fs::rename(&file, &saved).unwrap();
            symlink(saved, &file).unwrap();
            Some(file.clone())
        }
        "file_oversize" => {
            fs::OpenOptions::new()
                .write(true)
                .open(&file)
                .unwrap()
                .set_len((64 << 20) + 1)
                .unwrap();
            None
        }
        "pending_nonempty" => {
            frontier(&journal, "write", false);
            Some(file.clone())
        }
        "orphan_records_at_reserved_root" => {
            for child in fs::read_dir(&f.temporary).unwrap() {
                f.retain(&child.unwrap().path());
            }
            f.retain(&f.owner.join(PLAN));
            fs::rename(&f.temporary, &f.reserved).unwrap();
            None
        }
        _ => unreachable!(),
    };
    let before = watched.as_ref().map(|path| {
        (
            fs::symlink_metadata(path).unwrap().ino(),
            fs::read(path).unwrap(),
        )
    });
    let started = Instant::now();
    let (output, terminal) = f.recover();
    let elapsed_ms = started.elapsed().as_millis();
    assert_eq!(
        output.status.code(),
        Some(73),
        "{kind}: {output:?}\n{terminal}"
    );
    assert_eq!(fs::read(&active_path).unwrap(), active_bytes, "{kind}");
    assert_eq!(fs::read(&writer).unwrap(), writer_bytes, "{kind}");
    assert_eq!(fs::metadata(&writer).unwrap().ino(), writer_inode, "{kind}");
    if let Some((inode, bytes)) = before {
        let path = watched.unwrap();
        assert_eq!(fs::symlink_metadata(&path).unwrap().ino(), inode);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    assert!(!f.invalidated.exists(), "{kind}");
    assert!(
        !f.owner.join("development-interruption-plan.json").exists(),
        "{kind}"
    );
    assert_eq!(
        fs::read(f.checkout.root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    let row = json!({"kind":kind,"exit":output.status.code(),"recovery_elapsed_ms":elapsed_ms,"active_preserved":true,"writer_inode":writer_inode,"terminal":terminal});
    witness(&format!("preparation-negative-{kind}."), &[row]);
}

#[test]
fn development_preparation_source_drift_and_next_writer_keep_historical_failure_separate() {
    use kagiroi_broker::{
        gitio::Git,
        hostproc, policy,
        scheduler::{self, LockOutcome},
        sourcegen,
    };
    use std::sync::atomic::AtomicI32;
    let f = CopyFixture::new(false);
    let root = &f.checkout.root;
    let (roots, episode) = validated_active(root);
    fs::write(
        root.join("seed.txt"),
        b"source changed after the original child exited\n",
    )
    .unwrap();
    let loaded = policy::load_from(root).unwrap();
    let git = Git::new(&loaded.policy, Path::new("/usr/bin/git"));
    let changed = sourcegen::source_generation(&git, root).unwrap();
    assert_ne!(changed, episode.generation);
    let interrupt = AtomicI32::new(0);
    let finalized = {
        let LockOutcome::Acquired(_lock) =
            scheduler::acquire_scheduler_interruptibly(&roots, hostproc::monotonic_ms() + 5000)
        else {
            panic!("scheduler lock")
        };
        let cleanup = native_recovery::recover(&roots.active, &episode, &interrupt).unwrap();
        let finalized = native_recovery::snapshot::unpublished::recover_owner(
            &roots.active,
            &episode,
            &cleanup,
            &changed,
            &interrupt,
        )
        .unwrap();
        finalized.require_current_closed().unwrap();
        scheduler::retire_active(&roots, &episode).unwrap();
        finalized
    };
    let original_terminal = fs::read(&episode.terminal_path).unwrap();
    let result = json_at(&f.owner, "result.json");
    assert_eq!(result["source_generation"]["before"], episode.generation);
    assert_eq!(result["source_generation"]["after"], changed);
    assert_eq!(result["source_generation"]["stable"], false);
    assert_eq!(result["authorized_source_transition"]["accepted"], false);
    assert_eq!(result["execution"]["wrapper_exit_code"], 0);
    assert_eq!(result["execution"]["exit_code"], 78);
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    fs::write(root.join("devcycle-mode.txt"), b"stale-child\n").unwrap();
    let ready = root.join("out/current/fixture-ready.json");
    let (mut next, _, _) =
        stop_development_owner_when(root, &f.checkout.scratch, |_| ready.is_file());
    let (_, next_episode) = validated_active(root);
    assert_ne!(next_episode.nonce, episode.nonce);
    let next_writer = f.writer();
    let next_writer_bytes = fs::read(&next_writer).unwrap();
    let next_active = fs::read(&roots.active).unwrap();
    assert_eq!(json_at(&f.owner, "result.json"), result);
    assert!(
        native_recovery::owner::validate(&episode, None)
            .unwrap()
            .unchanged()
    );
    assert!(
        finalized.require_current_closed().is_err(),
        "old closure cannot retire a later writer"
    );
    assert_eq!(fs::read(&next_writer).unwrap(), next_writer_bytes);
    assert_eq!(fs::read(&roots.active).unwrap(), next_active);
    assert_eq!(fs::read(&episode.terminal_path).unwrap(), original_terminal);
    next.stop_owner();
    let (cleanup, terminal) = run_devcycle(root, false);
    assert_eq!(cleanup.status.code(), Some(78), "{cleanup:?}\n{terminal}");
    assert!(!roots.active.exists());
    assert!(
        native_recovery::owner::validate(&episode, None)
            .unwrap()
            .unchanged()
    );
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"2\n"
    );
    witness(
        "preparation-source-writer.",
        &[json!({
            "source_before":episode.generation,"observed_source_after":changed,
            "original_failure_digest":fsio::sha256_label(&original_terminal),
            "new_owner_nonce":next_episode.nonce,"old_current_closure_rejected":true,
            "historical_failure_unchanged":true,"new_writer_preserved":true,"distinct_executions":2
        })],
    );
}
