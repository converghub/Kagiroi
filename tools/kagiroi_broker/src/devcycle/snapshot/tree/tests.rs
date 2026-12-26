use super::*;
use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};

struct Fixture {
    _temp: tempfile::TempDir,
    parent: PathBuf,
    temporary: PathBuf,
    canonical: PathBuf,
    invalidated: PathBuf,
    original: Binding,
}
fn directory(path: &Path) {
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let parent = base.join("cycles");
        directory(&parent);
        let temporary = parent.join(".cycle.7.tmp");
        directory(&temporary);
        directory(&temporary.join("empty"));
        directory(&temporary.join("impact"));
        write(
            &temporary.join("cycle-manifest.json"),
            b"{\"original\":true}\n",
        );
        write(&temporary.join("impact/report.json"), b"{\"value\":1}\n");
        let original = Binding::capture(&temporary, &mut || Ok(())).unwrap();
        Self {
            canonical: parent.join("cycle"),
            invalidated: parent.join(".invalidated-publication-owner"),
            _temp: temp,
            parent,
            temporary,
            original,
        }
    }
    fn locate(&self) -> io::Result<PathBuf> {
        self.original.locate(
            &[&self.temporary, &self.canonical, &self.invalidated],
            &mut || Ok(()),
        )
    }
}

#[test]
fn original_tree_moves_without_rewriting_a_byte_and_reenters_after_rename() {
    let f = Fixture::new();
    let payload = fs::read(f.temporary.join("cycle-manifest.json")).unwrap();
    let inode = fs::metadata(&f.temporary).unwrap().ino();
    f.original
        .move_to(&f.temporary, &f.canonical, &mut || Ok(()))
        .unwrap();
    assert_eq!(f.locate().unwrap(), f.canonical);
    let stopped = f.original.move_to(&f.canonical, &f.invalidated, &mut || {
        if f.invalidated.exists() {
            Err(io::Error::new(io::ErrorKind::Interrupted, "after rename"))
        } else {
            Ok(())
        }
    });
    assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(f.locate().unwrap(), f.invalidated);
    assert_eq!(fs::metadata(&f.invalidated).unwrap().ino(), inode);
    assert_eq!(
        fs::read(f.invalidated.join("cycle-manifest.json")).unwrap(),
        payload
    );
    let parsed: Binding =
        serde_json::from_value(serde_json::to_value(&f.original).unwrap()).unwrap();
    parsed.verify_at(&f.invalidated, &mut || Ok(())).unwrap();
}

#[test]
fn verified_rechecks_reject_replaced_or_rewritten_files_and_namespace_changes() {
    use std::io::Write;
    for case in [
        "replacement",
        "rewrite-restored-mtime",
        "extra-directory",
        "hardlink",
        "mode",
    ] {
        let f = Fixture::new();
        let verified = f
            .original
            .verified_at(&f.temporary, &mut || Ok(()))
            .unwrap();
        verified.recheck_at(&f.temporary, &mut || Ok(())).unwrap();
        let path = f.temporary.join("impact/report.json");
        let before = fs::metadata(&path).unwrap();
        crate::test_files::next_file_time();
        match case {
            "replacement" => {
                let bytes = fs::read(&path).unwrap();
                fs::rename(&path, f.parent.join("original-report.json")).unwrap();
                write(&path, &bytes);
            }
            "rewrite-restored-mtime" => {
                let mut file = OpenOptions::new().write(true).open(&path).unwrap();
                file.write_all(&vec![b'x'; before.len() as usize]).unwrap();
                file.sync_all().unwrap();
                file.set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
                    .unwrap();
                let after = fs::metadata(&path).unwrap();
                assert_eq!(before.ino(), after.ino());
                assert_eq!(before.len(), after.len());
                assert_eq!(
                    (before.mtime(), before.mtime_nsec()),
                    (after.mtime(), after.mtime_nsec())
                );
            }
            "extra-directory" => directory(&f.temporary.join("foreign")),
            "hardlink" => fs::hard_link(&path, f.parent.join("extra-link")).unwrap(),
            "mode" => fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap(),
            _ => unreachable!(),
        }
        assert!(
            verified.recheck_at(&f.temporary, &mut || Ok(())).is_err(),
            "{case}"
        );
    }
}

#[test]
fn a_serialized_digest_cannot_create_verified_recheck_authority_without_reading_contents() {
    let f = Fixture::new();
    let mut value = serde_json::to_value(&f.original).unwrap();
    value["nodes"]["impact/report.json"]["digest"] =
        serde_json::json!(format!("sha256:{}", "0".repeat(64)));
    let rebound: Binding = serde_json::from_value(value).unwrap();
    assert!(rebound.verified_at(&f.temporary, &mut || Ok(())).is_err());
    let verified = Binding::capture_verified(&f.temporary, &mut || Ok(())).unwrap();
    assert_eq!(verified.binding(), &f.original);
    assert!(
        verified
            .recheck_at(&f.temporary, &mut || Err(data::invalid("stop")))
            .is_err()
    );
}

#[test]
fn exec_reserved_root_keeps_its_identity_after_move_and_cannot_be_substituted() {
    let f = Fixture::new();
    let owner = f.parent.join("owner");
    directory(&owner);
    let root = reserve(&owner).unwrap();
    let target = f.parent.join("signed-copy");
    move_empty(&owner, &root, &target, &mut || Ok(())).unwrap();
    assert!(!root.path.exists());
    verify_root_at(&root, &target).unwrap();
    write(&target.join("original"), b"preserved");
    let old = f.parent.join("retained-signed-copy");
    fs::rename(&target, &old).unwrap();
    directory(&target);
    write(&target.join("original"), b"preserved");
    assert!(verify_root_at(&root, &target).is_err());
    verify_root_at(&root, &old).unwrap();
}

fn mismatch_fields(error: &io::Error) -> Vec<String> {
    IdentityMismatch::detail(error).unwrap()["differences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["field"].as_str().unwrap().to_owned())
        .collect()
}

/// A root signed before a host restart differs from the observation in its
/// device number only. A recorded bundle accepts that on the workspace's
/// device; the flight being closed now and every other signed field stay
/// exact, and a substituted directory is still rejected.
#[test]
fn a_recorded_root_signed_before_a_restart_differs_only_in_its_device() {
    let f = Fixture::new();
    let owner = f.parent.join("owner");
    directory(&owner);
    let root = reserve(&owner).unwrap();
    let target = f.parent.join("signed-copy");
    move_empty(&owner, &root, &target, &mut || Ok(())).unwrap();
    let device = root.identity.device;
    let workspace = DeviceRule::Workspace(device);
    let mut rebooted = root.clone();
    rebooted.identity.device = device + 1;
    verify_root_under(&rebooted, &target, workspace).unwrap();
    // The flight being closed now (and a stopped owner) keeps the device.
    let strict = verify_root_at(&rebooted, &target).unwrap_err();
    assert_eq!(strict.to_string(), "snapshot_tree_signed_root_changed");
    assert_eq!(mismatch_fields(&strict), ["device"]);
    let detail = IdentityMismatch::detail(&strict).unwrap();
    assert_eq!(detail["device_rule"], json!({"kind":"signed"}));
    assert_eq!(detail["differences"][0]["signed"], device + 1);
    assert_eq!(detail["differences"][0]["observed"], device);
    // Another volume than the workspace's: the same inode number there is
    // not the signed directory.
    let elsewhere =
        verify_root_under(&rebooted, &target, DeviceRule::Workspace(device + 7)).unwrap_err();
    assert_eq!(mismatch_fields(&elsewhere), ["device"]);
    let cases: [(&str, fn(&mut DirectoryBinding)); 4] = [
        ("inode", |b| b.identity.inode += 1),
        ("created_unix_ns", |b| b.created_unix_ns += 1),
        ("uid", |b| b.identity.uid += 1),
        ("mode", |b| b.identity.mode = 0o500),
    ];
    for (field, change) in cases {
        let mut signed = rebooted.clone();
        change(&mut signed);
        let error = verify_root_under(&signed, &target, workspace).unwrap_err();
        assert_eq!(error.to_string(), "snapshot_tree_signed_root_changed");
        assert!(
            mismatch_fields(&error).iter().any(|f| f == field),
            "{field}: {:?}",
            mismatch_fields(&error)
        );
    }
    // A replacement directory at the signed path is another inode and birth.
    let retained = f.parent.join("retained-signed-copy");
    fs::rename(&target, &retained).unwrap();
    directory(&target);
    let replaced = verify_root_under(&rebooted, &target, workspace).unwrap_err();
    assert_eq!(mismatch_fields(&replaced), ["inode", "created_unix_ns"]);
    // The original at another path is the signed directory again.
    verify_root_under(&rebooted, &retained, workspace).unwrap();
    // A missing root records why it could not be observed.
    fs::remove_dir(&target).unwrap();
    let missing = verify_root_under(&rebooted, &target, workspace).unwrap_err();
    assert!(IdentityMismatch::detail(&missing).unwrap()["observation_error"].is_string());
}

/// The signed original tree of a recorded bundle: every node's device may
/// differ after a restart, nothing else may.
#[test]
fn a_recorded_tree_signed_before_a_restart_is_verified_on_the_workspace_device() {
    let f = Fixture::new();
    let device = fs::metadata(&f.temporary).unwrap().dev();
    let workspace = DeviceRule::Workspace(device);
    let rebooted = |edit: &dyn Fn(&mut serde_json::Value)| -> Binding {
        let mut value = serde_json::to_value(&f.original).unwrap();
        value["parent"]["identity"]["device"] = json!(device + 1);
        for node in value["nodes"].as_object_mut().unwrap().values_mut() {
            node["identity"]["device"] = json!(device + 1);
        }
        edit(&mut value);
        serde_json::from_value(value).unwrap()
    };
    let signed = rebooted(&|_| {});
    assert_ne!(signed, f.original);
    let verified = signed
        .verified_under(&f.temporary, &mut || Ok(()), workspace)
        .unwrap();
    assert_eq!(verified.binding(), &f.original);
    verified.recheck_at(&f.temporary, &mut || Ok(())).unwrap();
    // The flight being closed now keeps every signed device.
    let strict = signed
        .verified_at(&f.temporary, &mut || Ok(()))
        .err()
        .unwrap();
    assert_eq!(
        strict.to_string(),
        "snapshot_tree_original_binding_mismatch"
    );
    let fields = mismatch_fields(&strict);
    assert!(fields.iter().all(|f| f.ends_with("device")), "{fields:?}");
    assert_eq!(fields.len(), f.original.node_count() + 1);
    assert!(
        signed
            .verified_under(
                &f.temporary,
                &mut || Ok(()),
                DeviceRule::Workspace(device + 7)
            )
            .is_err()
    );
    // One node's inode or birth time, or a parent rebound, is still exact.
    fn bump(value: &mut serde_json::Value) {
        *value = json!(value.as_u64().unwrap() + 1);
    }
    let cases: [(&str, fn(&mut serde_json::Value)); 3] = [
        ("nodes/impact/report.json/inode", |v| {
            bump(&mut v["nodes"]["impact/report.json"]["identity"]["inode"])
        }),
        ("nodes/impact/report.json/created_unix_ns", |v| {
            bump(&mut v["nodes"]["impact/report.json"]["created_unix_ns"])
        }),
        ("parent.inode", |v| {
            bump(&mut v["parent"]["identity"]["inode"])
        }),
    ];
    for (field, edit) in cases {
        let changed = rebooted(&edit);
        let error = changed
            .verified_under(&f.temporary, &mut || Ok(()), workspace)
            .err()
            .unwrap();
        assert_eq!(mismatch_fields(&error), [field], "{field}");
    }
}

#[test]
fn a_nonempty_reserved_root_is_not_moved_or_cleaned_up() {
    let f = Fixture::new();
    let owner = f.parent.join("owner");
    directory(&owner);
    let root = reserve(&owner).unwrap();
    write(&root.path.join("unexpected"), b"retain");
    let target = f.parent.join("signed-copy");
    assert!(move_empty(&owner, &root, &target, &mut || Ok(())).is_err());
    assert_eq!(fs::read(root.path.join("unexpected")).unwrap(), b"retain");
    assert!(!target.exists());
}

#[test]
fn same_bytes_in_a_replacement_inode_or_directory_are_not_the_original_tree() {
    for whole_tree in [false, true] {
        let f = Fixture::new();
        if whole_tree {
            let retained = f.parent.join("retained-original");
            fs::rename(&f.temporary, &retained).unwrap();
            directory(&f.temporary);
            directory(&f.temporary.join("empty"));
            directory(&f.temporary.join("impact"));
            for relative in ["cycle-manifest.json", "impact/report.json"] {
                fs::copy(retained.join(relative), f.temporary.join(relative)).unwrap();
            }
        } else {
            let path = f.temporary.join("impact/report.json");
            let bytes = fs::read(&path).unwrap();
            fs::rename(&path, f.parent.join("original-report.json")).unwrap();
            write(&path, &bytes);
        }
        assert!(f.locate().is_err());
        assert!(
            f.original
                .move_to(&f.temporary, &f.invalidated, &mut || Ok(()))
                .is_err()
        );
        assert!(f.temporary.is_dir());
        assert!(!f.invalidated.exists());
    }
}

#[test]
fn full_namespace_protection_and_payload_changes_are_rejected_without_effects() {
    for case in [
        "empty-directory",
        "file",
        "missing",
        "bytes",
        "mode",
        "hardlink",
        "symlink",
        "fifo",
    ] {
        let f = Fixture::new();
        let target = f.temporary.join("impact/report.json");
        match case {
            "empty-directory" => directory(&f.temporary.join("extra")),
            "file" => write(&f.temporary.join("extra"), b""),
            "missing" => fs::remove_file(&target).unwrap(),
            "bytes" => write(&target, b"{\"value\":2}\n"),
            "mode" => fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap(),
            "hardlink" => fs::hard_link(&target, f.parent.join("external-alias")).unwrap(),
            "symlink" => {
                fs::remove_file(&target).unwrap();
                std::os::unix::fs::symlink(f.temporary.join("cycle-manifest.json"), &target)
                    .unwrap();
            }
            "fifo" => {
                fs::remove_file(&target).unwrap();
                let path = std::ffi::CString::new(target.as_os_str().as_bytes()).unwrap();
                assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
            }
            _ => unreachable!(),
        }
        assert!(f.locate().is_err(), "{case}");
        assert!(
            f.original
                .move_to(&f.temporary, &f.invalidated, &mut || Ok(()))
                .is_err(),
            "{case}"
        );
        assert!(f.temporary.is_dir());
        assert!(!f.invalidated.exists());
    }
}

#[test]
fn absent_duplicate_and_foreign_destination_frontiers_preserve_both_trees() {
    let f = Fixture::new();
    directory(&f.canonical);
    write(&f.canonical.join("foreign"), b"retain");
    assert!(f.locate().is_err());
    assert!(
        f.original
            .move_to(&f.temporary, &f.canonical, &mut || Ok(()))
            .is_err()
    );
    assert_eq!(fs::read(f.canonical.join("foreign")).unwrap(), b"retain");
    let missing = Fixture::new();
    fs::rename(&missing.temporary, missing.parent.join("unlisted-original")).unwrap();
    assert!(missing.locate().is_err());
}

#[test]
fn a_parent_replacement_and_a_destination_race_do_not_authorize_a_rename() {
    let f = Fixture::new();
    let old_parent = f.parent.with_file_name("retained-cycles");
    fs::rename(&f.parent, &old_parent).unwrap();
    directory(&f.parent);
    fs::rename(
        old_parent.join(f.temporary.file_name().unwrap()),
        &f.temporary,
    )
    .unwrap();
    assert!(f.locate().is_err());
    let f = Fixture::new();
    let mut inserted = false;
    let result = f.original.move_to(&f.temporary, &f.canonical, &mut || {
        if !inserted {
            directory(&f.canonical);
            write(&f.canonical.join("foreign"), b"untouched");
            inserted = true;
        }
        Ok(())
    });
    assert!(result.is_err());
    assert!(f.temporary.exists());
    assert_eq!(fs::read(f.canonical.join("foreign")).unwrap(), b"untouched");
}

#[test]
fn chunk_fences_abort_large_reads_and_late_mutation_is_detected() {
    let f = Fixture::new();
    write(&f.temporary.join("0-payload"), &vec![7; 3 << 20]);
    let mut calls = 0;
    let error = Binding::capture(&f.temporary, &mut || {
        calls += 1;
        if calls == 6 {
            Err(io::Error::new(io::ErrorKind::TimedOut, "deadline"))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    let f = Fixture::new();
    let mut calls = 0;
    Binding::capture(&f.temporary, &mut || {
        calls += 1;
        Ok(())
    })
    .unwrap();
    let mut observed = 0;
    assert!(
        Binding::capture(&f.temporary, &mut || {
            observed += 1;
            if observed == calls {
                write(&f.temporary.join("impact/report.json"), b"late mutation");
            }
            Ok(())
        })
        .is_err()
    );
}

#[test]
fn size_depth_and_unknown_binding_fields_fail_closed() {
    let f = Fixture::new();
    let large = f.temporary.join("payload");
    write(&large, b"");
    OpenOptions::new()
        .write(true)
        .open(&large)
        .unwrap()
        .set_len(MAX_FILE + 1)
        .unwrap();
    assert!(Binding::capture(&f.temporary, &mut || Ok(())).is_err());
    let f = Fixture::new();
    let mut path = f.temporary.clone();
    for _ in 0..=MAX_DEPTH {
        path.push("d");
        directory(&path);
    }
    assert!(Binding::capture(&f.temporary, &mut || Ok(())).is_err());
    let f = Fixture::new();
    let mut value = serde_json::to_value(&f.original).unwrap();
    value["alternate_tree"] = serde_json::json!(true);
    assert!(serde_json::from_value::<Binding>(value).is_err());
}

#[test]
fn the_reader_counts_every_node_and_accepts_the_exact_depth_and_node_bounds() {
    let f = Fixture::new();
    let mut relative = PathBuf::from("deep");
    directory(&f.temporary.join(&relative));
    for _ in 1..MAX_DEPTH - 1 {
        relative.push("d");
        directory(&f.temporary.join(&relative));
    }
    relative.push("file");
    assert_eq!(relative.components().count(), MAX_DEPTH);
    write(&f.temporary.join(relative), b"depth bound");
    let initial = Binding::capture(&f.temporary, &mut || Ok(())).unwrap();
    for index in initial.nodes.len()..MAX_NODES {
        write(&f.temporary.join(format!("n{index:05}")), b"");
    }
    let exact = Binding::capture(&f.temporary, &mut || Ok(())).unwrap();
    assert_eq!(exact.nodes.len(), MAX_NODES);
    exact.verify_at(&f.temporary, &mut || Ok(())).unwrap();
    write(&f.temporary.join("extra"), b"");
    assert_eq!(
        Binding::capture(&f.temporary, &mut || Ok(()))
            .unwrap_err()
            .to_string(),
        "snapshot_tree_roster_limit_exceeded"
    );
}

fn witness_reason(error: io::Error) -> String {
    error.to_string()
}

/// A shared writable mapping store changes the bytes that read(2) returns
/// without moving ctime or mtime until msync/munmap (measured on APFS). Only a
/// byte comparison detects it; an identity recheck cannot.
fn mmap_store(path: &Path, offset: usize) -> (*mut libc::c_void, usize) {
    use std::os::fd::AsRawFd;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    let len = file.metadata().unwrap().len() as usize;
    unsafe {
        let address = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        );
        assert_ne!(address, libc::MAP_FAILED);
        let bytes = address as *mut u8;
        *bytes.add(offset) ^= 0xff;
        (address, len)
    }
}

#[test]
fn witness_compares_every_byte_and_detects_changes_identity_cannot_see() {
    for case in [
        "mmap-store-without-msync",
        "rewrite",
        "rewrite-restored-mtime",
        "replacement",
        "extra-file",
        "extra-directory",
        "hardlink",
        "mode",
        "truncate",
    ] {
        let f = Fixture::new();
        let (located, witness) = f
            .original
            .locate_witness(
                &[&f.temporary, &f.canonical, &f.invalidated],
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!(located, f.temporary);
        witness
            .check_at(&f.temporary, &mut || Ok(()), Grade::Content)
            .unwrap();
        let path = f.temporary.join("impact/report.json");
        let before = fs::metadata(&path).unwrap();
        let mut mapping = None;
        crate::test_files::next_file_time();
        match case {
            "mmap-store-without-msync" => mapping = Some(mmap_store(&path, 2)),
            "rewrite" => {
                let mut file = OpenOptions::new().write(true).open(&path).unwrap();
                std::io::Write::write_all(&mut file, &vec![b'x'; before.len() as usize]).unwrap();
            }
            "rewrite-restored-mtime" => {
                let mut file = OpenOptions::new().write(true).open(&path).unwrap();
                std::io::Write::write_all(&mut file, &vec![b'y'; before.len() as usize]).unwrap();
                file.set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
                    .unwrap();
            }
            "replacement" => {
                let bytes = fs::read(&path).unwrap();
                fs::rename(&path, f.parent.join("original-report.json")).unwrap();
                write(&path, &bytes);
            }
            "extra-file" => write(&f.temporary.join("impact/extra.json"), b"{}\n"),
            "extra-directory" => directory(&f.temporary.join("foreign")),
            "hardlink" => fs::hard_link(&path, f.parent.join("extra-link")).unwrap(),
            "mode" => fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap(),
            "truncate" => OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(1)
                .unwrap(),
            _ => unreachable!(),
        }
        let content = witness.check_at(&f.temporary, &mut || Ok(()), Grade::Content);
        assert!(content.is_err(), "{case}");
        let identity = witness.check_at(&f.temporary, &mut || Ok(()), Grade::Identity);
        if case == "mmap-store-without-msync" {
            // The case that separates the byte witness from an identity witness.
            // macOS stamps the file when the store is flushed, Linux at the
            // first store into a clean page.
            assert_eq!(identity.is_ok(), cfg!(target_os = "macos"));
            assert_ne!(fs::read(&path).unwrap(), b"{\"value\":1}\n");
            let error = witness
                .locate(
                    &[&f.temporary, &f.canonical, &f.invalidated],
                    &mut || Ok(()),
                    Grade::Content,
                )
                .unwrap_err();
            if cfg!(target_os = "macos") {
                assert!(witness_reason(error).contains("snapshot_tree_witness_bytes_changed"));
            }
        } else {
            assert!(identity.is_err(), "{case}");
        }
        if let Some((address, len)) = mapping {
            unsafe { libc::munmap(address, len) };
        }
    }
}

#[test]
fn witness_follows_the_exclusive_slot_frontier_and_rejects_a_second_tree() {
    let f = Fixture::new();
    let slots = [
        f.temporary.as_path(),
        f.canonical.as_path(),
        f.invalidated.as_path(),
    ];
    let (_, witness) = f.original.locate_witness(&slots, &mut || Ok(())).unwrap();
    f.original
        .move_to(&f.temporary, &f.invalidated, &mut || Ok(()))
        .unwrap();
    assert_eq!(
        witness
            .locate(&slots, &mut || Ok(()), Grade::Content)
            .unwrap(),
        f.invalidated
    );
    directory(&f.canonical);
    for grade in [Grade::Identity, Grade::Content] {
        assert!(
            witness_reason(witness.locate(&slots, &mut || Ok(()), grade).unwrap_err())
                .contains("snapshot_tree_frontier_not_exclusive")
        );
    }
}

#[test]
fn a_witness_requires_a_complete_hashed_read_within_the_size_bound() {
    let f = Fixture::new();
    let slots = [
        f.temporary.as_path(),
        f.canonical.as_path(),
        f.invalidated.as_path(),
    ];
    // A serialized binding with a substituted digest cannot become a witness.
    let mut value = serde_json::to_value(&f.original).unwrap();
    value["nodes"]["impact/report.json"]["digest"] =
        serde_json::json!(format!("sha256:{}", "0".repeat(64)));
    let rebound: Binding = serde_json::from_value(value).unwrap();
    assert!(rebound.locate_witness(&slots, &mut || Ok(())).is_err());
    // A declared size over the design bound is refused before any byte is read.
    let mut oversized = f.original.clone();
    oversized.total_bytes = WITNESS_MAX_BYTES + 1;
    let mut fenced = 0;
    let Err(error) = oversized.locate_witness(&slots, &mut || {
        fenced += 1;
        Ok(())
    }) else {
        panic!("an oversized tree produced a witness");
    };
    assert!(witness_reason(error).contains("snapshot_tree_witness_size_limit_exceeded"));
    assert_eq!(fenced, 1, "only the entry fence ran; no node was opened");
    // An interrupted read never yields a witness.
    let mut reads = 0;
    assert!(
        f.original
            .witness_at(&f.temporary, &mut || {
                reads += 1;
                if reads > 3 {
                    Err(data::invalid("stop"))
                } else {
                    Ok(())
                }
            })
            .is_err()
    );
}

/// `Witness` has no Clone, Serialize or Deserialize: its only constructor is
/// the complete read. Checked with method resolution on concrete types: the
/// extra borrow selects the `&Probe<T>` impl when `T` has the trait, so the
/// lint's suggestion to drop it would always pick the fallback.
#[test]
#[allow(clippy::needless_borrow)]
fn witness_is_neither_cloneable_nor_serializable() {
    use std::marker::PhantomData;
    struct Probe<T>(PhantomData<T>);
    trait Fallback {
        fn clone_capable(&self) -> bool {
            false
        }
        fn serializable(&self) -> bool {
            false
        }
        fn deserializable(&self) -> bool {
            false
        }
    }
    impl<T> Fallback for Probe<T> {}
    trait CloneCapable {
        fn clone_capable(&self) -> bool {
            true
        }
    }
    impl<T: Clone> CloneCapable for &Probe<T> {}
    trait Serializable {
        fn serializable(&self) -> bool {
            true
        }
    }
    impl<T: Serialize> Serializable for &Probe<T> {}
    trait Deserializable {
        fn deserializable(&self) -> bool {
            true
        }
    }
    impl<T: serde::de::DeserializeOwned> Deserializable for &Probe<T> {}
    let witness = &Probe::<Witness>(PhantomData);
    assert!(!(&witness).clone_capable());
    assert!(!(&witness).serializable());
    assert!(!(&witness).deserializable());
    let binding = &Probe::<Binding>(PhantomData);
    assert!((&binding).clone_capable() && (&binding).serializable());
    assert!((&binding).deserializable());
}

/// This process's descriptors whose object lies under `root` (macOS
/// `F_GETPATH`). Tests running in parallel never open another test's private
/// fixture, so the set is exact for one fixture whatever else is open.
#[cfg(target_os = "macos")]
fn descriptors_under(root: &Path) -> BTreeSet<i32> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir("/dev/fd").unwrap().flatten() {
        let Some(fd) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        let mut buffer = [0u8; libc::PATH_MAX as usize];
        if unsafe { libc::fcntl(fd, libc::F_GETPATH, buffer.as_mut_ptr()) } != 0 {
            continue;
        }
        let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
        if Path::new(std::ffi::OsStr::from_bytes(&buffer[..end])).starts_with(root) {
            found.insert(fd);
        }
    }
    found
}

/// The held checks still resolve every name: a path that now names another
/// object (renamed directory, replaced file, foreign entry) is rejected even
/// though the held descriptors still refer to the original inodes.
#[test]
fn held_witness_checks_that_every_path_still_names_its_held_object() {
    for case in [
        "directory-swapped",
        "file-renamed-away-and-back-copy",
        "unknown-entry",
        "root-swapped",
    ] {
        let f = Fixture::new();
        let slots = [
            f.temporary.as_path(),
            f.canonical.as_path(),
            f.invalidated.as_path(),
        ];
        let (_, witness) = f.original.locate_witness(&slots, &mut || Ok(())).unwrap();
        witness
            .check_at(&f.temporary, &mut || Ok(()), Grade::Content)
            .unwrap();
        match case {
            "directory-swapped" => {
                fs::rename(f.temporary.join("impact"), f.parent.join("held-impact")).unwrap();
                directory(&f.temporary.join("impact"));
                write(&f.temporary.join("impact/report.json"), b"{\"value\":1}\n");
            }
            "file-renamed-away-and-back-copy" => {
                let path = f.temporary.join("impact/report.json");
                fs::rename(&path, f.parent.join("held-report.json")).unwrap();
                fs::copy(f.parent.join("held-report.json"), &path).unwrap();
            }
            "unknown-entry" => write(&f.temporary.join("impact/unknown"), b"x"),
            "root-swapped" => {
                fs::rename(&f.temporary, f.parent.join("held-root")).unwrap();
                directory(&f.temporary);
            }
            _ => unreachable!(),
        }
        for grade in [Grade::Identity, Grade::Content] {
            assert!(
                witness
                    .check_at(&f.temporary, &mut || Ok(()), grade)
                    .is_err(),
                "{case} {grade:?}"
            );
        }
    }
}

/// Every held descriptor is close-on-exec, none reaches a child process, and
/// all of them close when the witness is dropped and on a failed read.
#[cfg(target_os = "macos")]
#[test]
fn held_descriptors_are_close_on_exec_and_closed_with_the_witness() {
    use std::os::fd::RawFd;
    let f = Fixture::new();
    let slots = [
        f.temporary.as_path(),
        f.canonical.as_path(),
        f.invalidated.as_path(),
    ];
    assert!(descriptors_under(&f.parent).is_empty());
    let (_, witness) = f.original.locate_witness(&slots, &mut || Ok(())).unwrap();
    let held: BTreeSet<RawFd> = witness.held_descriptors().into_iter().collect();
    assert_eq!(held.len(), f.original.nodes.len());
    assert_eq!(descriptors_under(&f.parent), held);
    let mut objects = BTreeSet::new();
    for fd in &held {
        let flags = unsafe { libc::fcntl(*fd, libc::F_GETFD) };
        assert!(
            flags >= 0 && flags & libc::FD_CLOEXEC != 0,
            "descriptor {fd} is inheritable"
        );
        let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
        assert_eq!(unsafe { libc::fstat(*fd, stat.as_mut_ptr()) }, 0);
        let stat = unsafe { stat.assume_init() };
        objects.insert(format!("{} {}", stat.st_dev, stat.st_ino));
    }
    // The child lists the object of every descriptor it inherited.
    let child = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "cd /dev/fd && for n in *; do /usr/bin/stat -L -f '%d %i' \"$n\" 2>/dev/null; done; exit 0",
        ])
        .output()
        .unwrap();
    assert!(child.status.success(), "{child:?}");
    let inherited: BTreeSet<String> = String::from_utf8_lossy(&child.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    assert!(!inherited.is_empty());
    assert!(objects.is_disjoint(&inherited), "{inherited:?}");
    drop(witness);
    assert!(descriptors_under(&f.parent).is_empty());
    // A read that fails part-way keeps no descriptor either.
    let mut reads = 0;
    let failed = f.original.witness_at(&f.temporary, &mut || {
        reads += 1;
        if reads > 4 {
            Err(data::invalid("stop"))
        } else {
            Ok(())
        }
    });
    assert!(reads > 4 && failed.is_err());
    assert!(descriptors_under(&f.parent).is_empty());
    // So does a check that stops on a changed tree.
    let (_, witness) = f.original.locate_witness(&slots, &mut || Ok(())).unwrap();
    write(&f.temporary.join("impact/unknown"), b"x");
    assert!(
        witness
            .check_at(&f.temporary, &mut || Ok(()), Grade::Content)
            .is_err()
    );
    drop(witness);
    assert!(descriptors_under(&f.parent).is_empty());
}

#[test]
fn a_descriptor_budget_that_cannot_fit_is_refused_before_any_open() {
    let error = require_descriptor_budget(usize::MAX / 2).unwrap_err();
    assert!(witness_reason(error).contains("snapshot_tree_witness_descriptor_budget_exceeded"));
    require_descriptor_budget(16).unwrap();
}

/// The no-replace move hashes every current byte before and after the
/// rename through the held descriptors and rejects a changed source.
#[test]
fn held_move_hashes_before_and_after_and_rejects_a_changed_tree() {
    let f = Fixture::new();
    let slots = [
        f.temporary.as_path(),
        f.canonical.as_path(),
        f.invalidated.as_path(),
    ];
    let (_, witness) = f.original.locate_witness(&slots, &mut || Ok(())).unwrap();
    witness
        .move_guarded(&f.temporary, &f.invalidated, &mut || Ok(()), &mut || Ok(()))
        .unwrap();
    assert_eq!(
        witness
            .locate(&slots, &mut || Ok(()), Grade::Content)
            .unwrap(),
        f.invalidated
    );
    let f = Fixture::new();
    let slots = [
        f.temporary.as_path(),
        f.canonical.as_path(),
        f.invalidated.as_path(),
    ];
    let (_, witness) = f.original.locate_witness(&slots, &mut || Ok(())).unwrap();
    let (address, len) = mmap_store(&f.temporary.join("impact/report.json"), 1);
    let refused =
        witness.move_guarded(&f.temporary, &f.invalidated, &mut || Ok(()), &mut || Ok(()));
    unsafe { libc::munmap(address, len) };
    assert!(refused.is_err());
    assert!(f.temporary.exists() && !f.invalidated.exists());
}
