use super::*;
use crate::gate::{GATE_SIGNATURE_FILE, attest, store_gate, store_gate_dir};
use crate::image::{ImageAt, build_image, verify_image};

#[test]
fn repeated_object_references_must_agree_about_size() {
    use kagiroi_pkg_format::{Tree, TreeEntry};
    let fx = Fixture::new();
    let objects = Objects::create(&fx.path("objects")).unwrap();
    let (_, sha256) = objects.put_bytes(b"same").unwrap();
    let file = |path: &str, size| TreeEntry {
        path: path.into(),
        kind: TreeEntryKind::File {
            size,
            sha256,
            executable: false,
        },
    };
    let tree = Tree::new(vec![file("a", 4), file("b", 5)]).unwrap();
    let mut verified = std::collections::BTreeSet::new();
    assert_eq!(
        code(pack::verify_tree_objects(&tree, &objects, &mut verified)),
        "PKG_TOOL_OBJECT_SIZE_MISMATCH"
    );
    verified.clear();
    let wrong = Tree::new(vec![file("a", 5)]).unwrap();
    assert_eq!(
        code(pack::verify_tree_objects(&wrong, &objects, &mut verified)),
        "PKG_TOOL_OBJECT_SIZE_MISMATCH"
    );
    assert!(verified.is_empty());
}

fn with_gate(fx: &Fixture) -> (Store, PathBuf, PathBuf) {
    let hello = fx.pack_hello("1.0", b"one");
    let id = pack::read_package(&hello, TRUSTED_KEYS).unwrap().id;
    let records = fx.path("records.jsonl");
    fs::write(&records, b"").unwrap();
    let source = fx.path("gate");
    attest(&records, &hello, &source).unwrap();
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, &[], &[hello]).unwrap();
    let store = Store::open(&root).unwrap();
    let saved = store_gate_dir(&store, &id);
    store_gate(&store, &source).unwrap();
    (store, source, saved)
}

#[test]
fn valid_records_survive_verification_without_promoting_their_verdict() {
    let fx = Fixture::new();
    let (store, source, _) = with_gate(&fx);
    assert_eq!(store.verify().unwrap()["gate_records"], 1);
    let report = store_gate(&store, &source).unwrap();
    assert_eq!(report["host_check"], "missing");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["release_proof"], false);
    let path = fx.path("store.img");
    build_image(&store, &path).unwrap();
    let at = ImageAt::file(&path);
    assert_eq!(verify_image(&at, TRUSTED_KEYS).unwrap()["gate_records"], 1);
}

#[test]
fn repeated_registration_checks_the_stored_signature() {
    let fx = Fixture::new();
    let (store, source, saved) = with_gate(&fx);
    fs::remove_file(saved.join(GATE_SIGNATURE_FILE)).unwrap();
    assert!(store_gate(&store, &source).is_err());
    assert!(store.verify().is_err());
    assert!(!saved.join(GATE_SIGNATURE_FILE).exists());
}

#[test]
fn a_valid_record_for_another_package_is_not_exported() {
    let fx = Fixture::new();
    let (store, _, saved) = with_gate(&fx);
    let other = fx.pack_tool();
    fs::rename(&saved, fx.path("previous")).unwrap();
    attest(&fx.path("records.jsonl"), &other, &saved).unwrap();
    let image = fx.path("store.img");
    assert!(build_image(&store, &image).is_err());
    assert!(!image.exists());
    assert!(store.verify().is_err());
}

#[test]
fn unknown_and_unrelated_gate_directories_are_rejected() {
    let fx = Fixture::new();
    let (store, _, saved) = with_gate(&fx);
    let invalid = saved.with_file_name("unknown");
    fs::rename(&saved, &invalid).unwrap();
    assert!(store.verify().is_err());
    let absent = Sha256Digest::of(b"not present").to_store_name();
    fs::rename(invalid, saved.with_file_name(absent)).unwrap();
    assert!(store.verify().is_err());
    assert!(build_image(&store, &fx.path("store.img")).is_err());
}

#[test]
fn matching_version_or_rootfs_does_not_override_a_conflicting_subject() {
    use serde_json::json;
    let fx = Fixture::new();
    let hello = fx.pack_hello("1.0", b"one");
    let id = pack::read_package(&hello, TRUSTED_KEYS)
        .unwrap()
        .id
        .to_hex();
    let other = Sha256Digest::of(b"other package").to_hex();
    let records = fx.path("records.jsonl");
    let row = |n: usize, gate: &str, subject: serde_json::Value| {
        json!({
            "schema": "kagiroi.agent.gate_record.v1", "id": format!("gr-{n:012x}"), "t": n,
            "gate": gate, "result": "pass", "subject": subject,
        })
        .to_string()
    };
    let lines = [
        row(
            1,
            "delivered_to_store",
            json!({"package_id": id, "rootfs_sha256": "aa"}),
        ),
        row(
            2,
            "host_check",
            json!({"package_id": other, "package": "hello", "version": "1.0"}),
        ),
        row(
            3,
            "clone_compare",
            json!({"package_id": other, "package": "hello", "candidate_rootfs_sha256": "aa"}),
        ),
        row(
            4,
            "host_check",
            json!({"package_id": id, "package": "wrong"}),
        ),
        row(
            5,
            "clone_compare",
            json!({"version": "2.0", "package": "hello", "candidate_rootfs_sha256": "aa"}),
        ),
        row(
            6,
            "host_check",
            json!({"package_id": false, "package": "hello", "version": "1.0"}),
        ),
    ];
    fs::write(&records, lines.join("\n")).unwrap();
    let report = attest(&records, &hello, &fx.path("gate")).unwrap();
    assert_eq!(report["records"], json!(["gr-000000000001"]));
    assert_eq!(report["host_check"], "missing");
    assert_eq!(report["vm_compare"], "missing");
}

#[test]
fn broken_gate_directories_are_not_missing_optional_records() {
    for parent in [false, true] {
        let fx = Fixture::new();
        let (store, source, saved) = with_gate(&fx);
        let path = if parent {
            saved.parent().unwrap()
        } else {
            &saved
        };
        fs::rename(path, fx.path("previous")).unwrap();
        std::os::unix::fs::symlink("gone", path).unwrap();
        let out = fx.path("store.img");
        assert!(build_image(&store, &out).is_err());
        assert!(!out.exists());
        assert!(store.verify().is_err());
        assert!(store_gate(&store, &source).is_err());
    }
}

#[test]
fn readers_coexist_but_block_standalone_imports() {
    let fx = Fixture::new();
    let (store, _, _) = with_gate(&fx);
    let other = fx.pack_tool();
    let reader = store.read_lock().unwrap();
    assert_eq!(store.verify().unwrap()["packages"], 1);
    assert_eq!(code(store.import(&other)), "PKG_TOOL_STORE_LOCKED");
    assert_eq!(store.verify().unwrap()["packages"], 1);
    // 起動している最中の子プロセスは、鍵のファイルを開いたままにしている。
    let _inherited = reader.file.try_clone().unwrap();
    drop(reader);
    store.import(&other).unwrap();
    assert_eq!(store.verify().unwrap()["packages"], 2);
}

#[test]
fn verify_also_rehashes_unreferenced_content() {
    let fx = Fixture::new();
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, &[], &[]).unwrap();
    let store = Store::open(&root).unwrap();
    let objects = store.objects();
    let (_, digest) = objects.put_bytes(b"leftover").unwrap();
    assert_eq!(store.verify().unwrap()["unreferenced_objects"], 1);
    let path = objects.path(&digest);
    make_writable(&path);
    fs::write(path, b"modified").unwrap();
    assert_eq!(code(store.verify()), "PKG_DIGEST_MISMATCH");
}

#[test]
fn verification_and_export_cannot_mix_two_store_snapshots() {
    let fx = Fixture::new();
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, &[], &[]).unwrap();
    let store = Store::open(&root).unwrap();
    let writer = store.lock().unwrap();
    let out = fx.path("root.tar");
    assert_eq!(code(store.verify()), "PKG_TOOL_STORE_LOCKED");
    assert_eq!(
        code(export_root(&store, &out, &[])),
        "PKG_TOOL_STORE_LOCKED"
    );
    assert!(!out.exists());
    drop(writer);
    store.verify().unwrap();
    export_root(&store, &out, &[]).unwrap();
}

#[test]
fn image_export_rejects_an_invalid_previous_generation_or_package_description() {
    use kagiroi_pkg_format::{Generation, PreviousGeneration};
    let fx = Fixture::new();
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, &[], &[fx.pack_hello("1.0", b"one")]).unwrap();
    let store = Store::open(&root).unwrap();
    let (first, id) = store.current(Profile::User).unwrap();
    let path = root.join("profiles/user/generations/2.toml");
    let out = fx.path("store.img");
    for (previous_id, name, expected) in [
        (Sha256Digest::of(b"other"), "hello", "PKG_GENERATION_CHAIN"),
        (id, "other", "PKG_GENERATION_PACKAGE_MISMATCH"),
    ] {
        let mut packages = first.packages.clone();
        packages[0].name = name.into();
        let generation = Generation::new(
            Profile::User,
            2,
            Some(PreviousGeneration {
                number: 1,
                id: previous_id,
            }),
            packages,
        )
        .unwrap();
        fs::write(&path, generation.to_canonical()).unwrap();
        assert_eq!(code(store.verify()), expected);
        assert_eq!(code(build_image(&store, &out)), expected);
        assert!(!out.exists());
        assert_eq!(code(store.switch(Profile::User, 2)), expected);
        assert_eq!(store.current(Profile::User).unwrap(), (first.clone(), id));
    }
}

#[test]
fn image_and_store_follow_branches_after_rollback() {
    let fx = Fixture::new();
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, &[], &[]).unwrap();
    let store = Store::open(&root).unwrap();
    store
        .commit(Profile::User, &[fx.pack_hello("1.0", b"one")], &[])
        .unwrap();
    store.rollback(Profile::User).unwrap();
    store.commit(Profile::User, &[fx.pack_tool()], &[]).unwrap();
    let (current, _) = store.current(Profile::User).unwrap();
    assert_eq!(current.number, 3);
    assert_eq!(current.previous.unwrap().number, 1);
    let report = store.verify().unwrap();
    assert_eq!(report["profiles"][1]["generations"], 3);
    assert_eq!(report["unreferenced_packages"], 0);
    let image = fx.path("store.img");
    build_image(&store, &image).unwrap();
    assert_eq!(
        verify_image(&ImageAt::file(&image), TRUSTED_KEYS).unwrap()["status"],
        "ok"
    );
}

#[test]
fn generation_file_numbers_cannot_overflow_the_next_commit() {
    let fx = Fixture::new();
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, &[], &[]).unwrap();
    let store = Store::open(&root).unwrap();
    let before = store.current(Profile::User).unwrap();
    let package = fx.pack_tool();
    for number in [u64::MAX, i64::MAX as u64 + 1, i64::MAX as u64, 0] {
        let path = root.join(format!("profiles/user/generations/{number}.toml"));
        fs::write(&path, b"not a generation").unwrap();
        assert_eq!(
            code(store.commit(Profile::User, std::slice::from_ref(&package), &[])),
            "PKG_TOOL_STORE_LAYOUT"
        );
        assert_eq!(fs::read_dir(root.join("packages")).unwrap().count(), 0);
        assert_eq!(store.current(Profile::User).unwrap(), before);
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn switching_follows_only_the_target_branch_to_its_root() {
    use kagiroi_pkg_format::{Generation, PreviousGeneration};
    let fx = Fixture::new();
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, &[], &[]).unwrap();
    let store = Store::open(&root).unwrap();
    let first = store.current(Profile::User).unwrap();
    let append = |number, parent, id| {
        let generation = Generation::new(
            Profile::User,
            number,
            Some(PreviousGeneration { number: parent, id }),
            vec![],
        )
        .unwrap();
        let path = root.join(format!("profiles/user/generations/{number}.toml"));
        fs::write(path, generation.to_canonical()).unwrap();
        generation.id()
    };
    let second = append(2, 1, Sha256Digest::of(b"wrong"));
    append(3, 2, second);
    append(4, 1, first.1);
    assert_eq!(code(store.switch(Profile::User, 3)), "PKG_GENERATION_CHAIN");
    assert_eq!(store.current(Profile::User).unwrap(), first);
    store.switch(Profile::User, 4).unwrap();
    store.rollback(Profile::User).unwrap();
    assert_eq!(store.current(Profile::User).unwrap(), first);
}
