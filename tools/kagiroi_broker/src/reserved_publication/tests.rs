use super::*;
use serde_json::json;
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, PermissionsExt, symlink},
};

fn fixture() -> (tempfile::TempDir, PathBuf, Reserved) {
    let temp = tempfile::tempdir().unwrap();
    let owner = fs::canonicalize(temp.path()).unwrap();
    let reserved = Reserved::prepare(&owner, "result").unwrap();
    (temp, owner, reserved)
}
fn expected() -> Vec<u8> {
    data::encode(&json!({"payload":"x".repeat(160000),"acceptance_eligible":false}))
}

#[test]
fn partial_private_bytes_stay_unpublished_and_resume_only_exact_expected_prefix() {
    let (_temp, owner, reserved) = fixture();
    let paths = owner_slots(&owner, "result").unwrap();
    let bytes = expected();
    assert!(
        reserved
            .stage(&paths, OWNER_MASKS, &bytes, &mut || Ok(()), &mut |_| Err(
                io::Error::other("interrupted")
            ))
            .is_err()
    );
    let (mask, partial) = inspect(&reserved.binding, &paths, OWNER_MASKS).unwrap();
    assert_eq!(mask, 1);
    assert_eq!(partial, bytes[..65536]);
    assert!(data::unique_json(&partial).is_err());
    assert!(paths[1..].iter().all(|path| !fsio::lexists(path)));
    let mut different = bytes.clone();
    different[1] = b'!';
    assert!(
        reserved
            .publish_owner(&owner, "result", &different, &mut || Ok(()))
            .is_err()
    );
    assert_eq!(fs::read(&paths[0]).unwrap(), partial);
    let reopened = Reserved::open(&reserved.binding, &paths, OWNER_MASKS).unwrap();
    assert_eq!(
        reopened
            .publish_owner(&owner, "result", &bytes, &mut || Ok(()))
            .unwrap(),
        fsio::sha256_label(&bytes)
    );
    assert_eq!(
        inspect(&reserved.binding, &paths, OWNER_MASKS).unwrap(),
        (8, bytes)
    );
}

#[test]
fn every_original_owner_link_frontier_keeps_the_signed_inode() {
    for mask in OWNER_MASKS {
        let (_temp, owner, reserved) = fixture();
        let paths = owner_slots(&owner, "result").unwrap();
        let bytes = data::encode(&json!({"original":true}));
        fs::write(&paths[0], &bytes).unwrap();
        for i in 1..paths.len() {
            if mask & (1 << i) != 0 {
                fs::hard_link(&paths[0], &paths[i]).unwrap();
            }
        }
        if mask & 1 == 0 {
            fs::remove_file(&paths[0]).unwrap();
        }
        let reopened = Reserved::open(&reserved.binding, &paths, OWNER_MASKS).unwrap();
        reopened
            .publish_owner(&owner, "result", &bytes, &mut || Ok(()))
            .unwrap();
        assert_eq!(
            inspect(&reserved.binding, &paths, OWNER_MASKS).unwrap(),
            (8, bytes)
        );
        assert_eq!(
            fs::metadata(paths.last().unwrap()).unwrap().ino(),
            reserved.binding.identity.inode
        );
    }
}

#[test]
fn control_interruption_never_exposes_partial_json() {
    for stop in [
        "reservation_chunk_written",
        "reservation_linked",
        "reservation_retired",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let owner = fs::canonicalize(temp.path()).unwrap();
        let reserved = Reserved::prepare(&owner, CONTROL).unwrap();
        let stage = owner.join("capture-control.stage.json");
        let paths = control_slots(&owner, &stage);
        let bytes = expected();
        assert!(
            reserved
                .stage(&paths, CONTROL_MASKS, &bytes, &mut || Ok(()), &mut |edge| {
                    if edge == stop {
                        Err(io::Error::other("interrupted"))
                    } else {
                        Ok(())
                    }
                })
                .is_err()
        );
        let (mask, actual) = inspect(&reserved.binding, &paths, CONTROL_MASKS).unwrap();
        if mask == 1 {
            assert!(!stage.exists());
            assert_eq!(actual, bytes[..65536]);
        } else {
            assert_eq!(actual, bytes);
            assert!(data::unique_json(&fs::read(&stage).unwrap()).is_ok());
        }
        let reopened = Reserved::open(&reserved.binding, &paths, CONTROL_MASKS).unwrap();
        reopened
            .publish_control(&owner, &stage, &bytes, &mut || Ok(()))
            .unwrap();
        assert_eq!(
            inspect(&reserved.binding, &paths, CONTROL_MASKS).unwrap(),
            (2, bytes)
        );
    }
}

#[test]
fn a_fence_cannot_rewrite_the_observed_inode_before_the_next_write() {
    let (_temp, owner, reserved) = fixture();
    let paths = owner_slots(&owner, "result").unwrap();
    let bytes = expected();
    let mut fences = 0;
    let foreign = b"foreign bytes";
    assert!(
        reserved
            .stage(
                &paths,
                OWNER_MASKS,
                &bytes,
                &mut || {
                    fences += 1;
                    if fences == 2 {
                        fs::write(&paths[0], foreign)?;
                    }
                    Ok(())
                },
                &mut |_| Ok(())
            )
            .is_err()
    );
    assert_eq!(fs::read(&paths[0]).unwrap(), foreign);
    assert!(paths[1..].iter().all(|path| !fsio::lexists(path)));
}

#[test]
fn mutation_after_a_chunk_is_preserved_without_writing_the_next_chunk() {
    let (_temp, owner, reserved) = fixture();
    let paths = owner_slots(&owner, "result").unwrap();
    let bytes = expected();
    let foreign = b"another writer";
    assert!(
        reserved
            .stage(&paths, OWNER_MASKS, &bytes, &mut || Ok(()), &mut |edge| {
                if edge == "reservation_chunk_written" {
                    fs::write(&paths[0], foreign)?;
                }
                Ok(())
            })
            .is_err()
    );
    assert_eq!(fs::read(&paths[0]).unwrap(), foreign);
    assert!(paths[1..].iter().all(|path| !fsio::lexists(path)));
}

#[test]
fn mutation_after_last_chunk_is_rejected_before_public_link() {
    let (_temp, owner, reserved) = fixture();
    let paths = owner_slots(&owner, "result").unwrap();
    let bytes = data::encode(&json!({"single_chunk":true}));
    let foreign = b"changed at sync boundary";
    assert!(
        reserved
            .stage(&paths, OWNER_MASKS, &bytes, &mut || Ok(()), &mut |edge| {
                if edge == "reservation_chunk_written" {
                    fs::write(&paths[0], foreign)?;
                }
                Ok(())
            })
            .is_err()
    );
    assert_eq!(fs::read(&paths[0]).unwrap(), foreign);
    assert!(paths[1..].iter().all(|path| !fsio::lexists(path)));
}

#[test]
fn foreign_same_bytes_inode_and_extra_alias_are_rejected_without_changes() {
    for extra_alias in [false, true] {
        let (_temp, owner, reserved) = fixture();
        let paths = owner_slots(&owner, "result").unwrap();
        let bytes = data::encode(&json!({"same":true}));
        fs::write(&paths[0], &bytes).unwrap();
        let foreign = owner.join("foreign.bin");
        if extra_alias {
            fs::hard_link(&paths[0], &foreign).unwrap();
        } else {
            fs::rename(&paths[0], &foreign).unwrap();
            fsio::atomic_write(&paths[0], &bytes, ".fixture-").unwrap();
        }
        let before = data::Identity::at(&paths[0]).unwrap();
        assert!(
            reserved
                .publish_owner(&owner, "result", &bytes, &mut || Ok(()))
                .is_err()
        );
        assert!(before.unchanged(&paths[0]));
        assert_eq!(fs::read(&paths[0]).unwrap(), bytes);
        assert_eq!(fs::read(&foreign).unwrap(), bytes);
        assert!(paths[1..].iter().all(|path| !fsio::lexists(path)));
    }
}

#[test]
fn special_file_replacements_fail_before_open_and_keep_the_original() {
    for case in 0..4 {
        let (_temp, owner, reserved) = fixture();
        let paths = owner_slots(&owner, "result").unwrap();
        let retained = owner.join("retained-original.bin");
        fs::rename(&paths[0], &retained).unwrap();
        match case {
            0 => fs::create_dir(&paths[0]).unwrap(),
            1 => symlink(&retained, &paths[0]).unwrap(),
            2 => {
                let path = std::ffi::CString::new(paths[0].as_os_str().as_bytes()).unwrap();
                // SAFETY: this private test owns the NUL-terminated path.
                assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
            }
            3 => {
                fs::write(&paths[0], b"{}").unwrap();
                fs::set_permissions(&paths[0], fs::Permissions::from_mode(0o644)).unwrap();
            }
            _ => unreachable!(),
        }
        let before = data::Identity::at(&paths[0]).unwrap();
        assert!(Reserved::open(&reserved.binding, &paths, OWNER_MASKS).is_err());
        assert!(before.unchanged(&paths[0]));
        assert_eq!(
            fs::metadata(&retained).unwrap().ino(),
            reserved.binding.identity.inode
        );
    }
}

#[test]
fn complete_public_slots_never_use_prefix_completion() {
    let (_temp, owner, reserved) = fixture();
    let paths = owner_slots(&owner, "result").unwrap();
    let bytes = data::encode(&json!({"complete":true}));
    fs::write(&paths[0], &bytes[..5]).unwrap();
    fs::rename(&paths[0], &paths[1]).unwrap();
    let before = data::Identity::at(&paths[1]).unwrap();
    assert!(
        reserved
            .publish_owner(&owner, "result", &bytes, &mut || Ok(()))
            .is_err()
    );
    assert!(before.unchanged(&paths[1]));
    assert_eq!(fs::read(&paths[1]).unwrap(), bytes[..5]);
}

#[test]
fn swapped_reservation_directory_cannot_be_accepted_via_same_inode() {
    let (_temp, owner, reserved) = fixture();
    let paths = owner_slots(&owner, "result").unwrap();
    let directory = owner.join(DIRECTORY);
    let old = owner.join("retained-directory");
    fs::rename(&directory, &old).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    fs::hard_link(old.join("result.bin"), &paths[0]).unwrap();
    fs::remove_file(old.join("result.bin")).unwrap();
    assert!(Reserved::open(&reserved.binding, &paths, OWNER_MASKS).is_err());
    assert!(fs::metadata(&paths[0]).unwrap().len() == 0);
}

#[test]
fn owner_binding_has_exact_stems_and_distinct_empty_private_files() {
    let temp = tempfile::tempdir().unwrap();
    let owner = fs::canonicalize(temp.path()).unwrap();
    let publications = Owner::prepare(&owner).unwrap();
    publications.verify_empty().unwrap();
    let bindings = publications.bindings();
    bindings.verify_empty(&owner, None).unwrap();
    let mut inodes = std::collections::BTreeSet::new();
    for file in bindings.files.values() {
        assert!(inodes.insert(file.identity.inode));
    }
    let mut missing = bindings.clone();
    missing.files.remove("terminal");
    assert!(missing.validate(&owner).is_err());
    let mut wrong = bindings.clone();
    wrong
        .files
        .insert("terminal".into(), bindings.files["result"].clone());
    assert!(wrong.validate(&owner).is_err());
    let mut extra = bindings;
    extra
        .files
        .insert("unknown".into(), extra.files["result"].clone());
    assert!(extra.validate(&owner).is_err());
    let bytes = data::encode(&json!({"original":true}));
    publications
        .publish(&owner, "result", &bytes, &mut || Ok(()))
        .unwrap();
    assert_eq!(fs::read(owner.join("result.json")).unwrap(), bytes);
}

#[test]
fn duplicate_json_is_rejected_before_touching_empty_reservation() {
    let (_temp, owner, reserved) = fixture();
    let paths = owner_slots(&owner, "result").unwrap();
    let before = data::Identity::at(&paths[0]).unwrap();
    assert!(
        reserved
            .publish_owner(&owner, "result", br#"{"x":1,"x":2}"#, &mut || Ok(()))
            .is_err()
    );
    assert!(before.unchanged(&paths[0]));
    assert_eq!(
        inspect(&reserved.binding, &paths, OWNER_MASKS).unwrap(),
        (1, vec![])
    );
}

#[test]
fn reservation_namespace_rejects_unknown_entries_and_unsigned_control() {
    let temp = tempfile::tempdir().unwrap();
    let owner = fs::canonicalize(temp.path()).unwrap();
    let publications = Owner::prepare(&owner).unwrap();
    let bindings = publications.bindings();
    bindings.check_namespace(&owner, None).unwrap();
    let control = Reserved::prepare(&owner, CONTROL).unwrap();
    assert!(bindings.check_namespace(&owner, None).is_err());
    bindings
        .check_namespace(&owner, Some(&control.binding))
        .unwrap();
    let foreign = owner.join(DIRECTORY).join("unknown.bin");
    fs::write(&foreign, b"retain").unwrap();
    let before = data::Identity::at(&foreign).unwrap();
    assert!(
        bindings
            .check_namespace(&owner, Some(&control.binding))
            .is_err()
    );
    assert!(before.unchanged(&foreign));
    assert_eq!(fs::read(&foreign).unwrap(), b"retain");
}

#[test]
fn failed_owner_closure_requires_its_unused_diagnostic_to_remain_empty() {
    let temp = tempfile::tempdir().unwrap();
    let owner = fs::canonicalize(temp.path()).unwrap();
    let publications = Owner::prepare(&owner).unwrap();
    let bindings = publications.bindings();
    let bytes = data::encode(&json!({"failure":true,"acceptance_eligible":false}));
    for stem in ["result", "publication", "terminal"] {
        publications
            .publish(&owner, stem, &bytes, &mut || Ok(()))
            .unwrap();
    }
    bindings.verify_closed(&owner, false).unwrap();
    assert!(bindings.verify_closed(&owner, true).is_err());
    let diagnostic = reservation(&owner, "native-same-posix-session-diagnostic");
    fs::write(&diagnostic, b"unpublished").unwrap();
    assert!(bindings.verify_closed(&owner, false).is_err());
    assert_eq!(fs::read(&diagnostic).unwrap(), b"unpublished");
}

/// The stages a fresh owner publication enters, in first-entry order.
const FRESH_OWNER_STAGES: &[Stage] = &[
    Stage::ReservedBinding,
    Stage::ReservedSlots,
    Stage::ReservedInput,
    Stage::ReservedView,
    Stage::ReservedDescriptor,
    Stage::ReservedPrefix,
    Stage::ReservedSeek,
    Stage::ReservedChunkView,
    Stage::ReservedChunkWrite,
    Stage::ReservedChunkReread,
    Stage::ReservedSync,
    Stage::ReservedLinkView,
    Stage::ReservedLink,
    Stage::ReservedLinkSync,
    Stage::ReservedLinkedBytes,
    Stage::ReservedRetireView,
    Stage::ReservedRetire,
    Stage::ReservedRetireSync,
    Stage::ReservedPublishedBytes,
    Stage::FixedOwner,
    Stage::FixedInput,
    Stage::ReservedFixedInspect,
    Stage::ReservedFixedDescriptor,
    Stage::ReservedFixedBytes,
    Stage::FixedTopology,
    Stage::FixedForeign,
    Stage::FixedRename,
    Stage::FixedRenameSync,
    Stage::FixedFinalRead,
    Stage::FixedFinalCompare,
];

fn traced(
    owner: &Path,
    reserved: &Reserved,
    bytes: &[u8],
    fail_at: Option<Stage>,
) -> (io::Result<String>, Vec<Stage>, Stage) {
    let trace = crate::publication_failure::Trace::default();
    let seen = std::cell::RefCell::new(Vec::new());
    let armed = std::cell::Cell::new(fail_at);
    let result = reserved.publish_owner_traced(owner, "result", bytes, &mut || Ok(()), &|stage| {
        trace.enter(stage);
        seen.borrow_mut().push(stage);
        if armed.get() == Some(stage) {
            armed.set(None);
            return Err(io::Error::other(format!("injected:{}", stage.name())));
        }
        Ok(())
    });
    (result, seen.into_inner(), trace.stage())
}

#[test]
fn a_fresh_owner_publication_enters_every_traced_stage_in_protocol_order() {
    let (_temp, owner, reserved) = fixture();
    let bytes = expected();
    let (result, seen, _) = traced(&owner, &reserved, &bytes, None);
    assert_eq!(result.unwrap(), fsio::sha256_label(&bytes));
    let mut first = Vec::new();
    for stage in seen {
        if !first.contains(&stage) {
            first.push(stage);
        }
    }
    assert_eq!(first, FRESH_OWNER_STAGES);
    // The observer changes nothing: the same bytes, one published inode.
    let paths = owner_slots(&owner, "result").unwrap();
    assert_eq!(
        inspect(&reserved.binding, &paths, OWNER_MASKS).unwrap(),
        (8, bytes)
    );
}

/// Each stage of a fresh owner publication, failed by injection at its first
/// entry, is the stage the trace attributes; the original error propagates
/// unchanged and a later untraced retry still publishes the same bytes.
#[test]
fn an_injected_failure_at_each_traced_stage_is_attributed_to_that_stage() {
    for &stage in FRESH_OWNER_STAGES {
        let (_temp, owner, reserved) = fixture();
        let bytes = expected();
        let (result, _, attributed) = traced(&owner, &reserved, &bytes, Some(stage));
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), format!("injected:{}", stage.name()));
        assert_eq!(attributed, stage);
        let paths = owner_slots(&owner, "result").unwrap();
        let reopened = Reserved::open(&reserved.binding, &paths, OWNER_MASKS).unwrap();
        assert_eq!(
            reopened
                .publish_owner(&owner, "result", &bytes, &mut || Ok(()))
                .unwrap(),
            fsio::sha256_label(&bytes),
            "{}",
            stage.name()
        );
    }
}

/// Real faults keep their OS error and land on the step that raised them:
/// the n-th durability sync of a fresh owner publication fails with EIO.
#[test]
fn a_failed_durability_sync_is_attributed_to_its_own_stage_with_its_errno() {
    use crate::publication_failure::{PublicationFailure, Step};
    for (nth, stage) in [
        (1, Stage::ReservedSync),
        (2, Stage::ReservedLinkSync),
        (3, Stage::ReservedRetireSync),
        (4, Stage::FixedRenameSync),
    ] {
        let (_temp, owner, reserved) = fixture();
        let bytes = expected();
        fsio::sync_fault::fail_nth(nth);
        let (result, _, attributed) = traced(&owner, &reserved, &bytes, None);
        fsio::sync_fault::clear();
        let error = result.unwrap_err();
        assert_eq!(attributed, stage, "sync {nth}");
        let record = PublicationFailure::observed(Step::DiagnosticPublish, attributed, &error);
        assert_eq!(record.raw_os_error, Some(libc::EIO), "sync {nth}");
        assert_eq!(record.stage, stage);
    }
}

/// Foreign bytes already published under the owner name stop at the
/// published-bytes check.
#[test]
fn foreign_published_bytes_are_attributed_to_the_published_bytes_check() {
    let (_temp, owner, reserved) = fixture();
    let bytes = expected();
    reserved
        .publish_owner(&owner, "result", &bytes, &mut || Ok(()))
        .unwrap();
    let other = data::encode(&json!({"foreign":true}));
    let (result, _, attributed) = traced(&owner, &reserved, &other, None);
    assert_eq!(
        result.unwrap_err().to_string(),
        "native_publication_foreign_published_bytes"
    );
    assert_eq!(attributed, Stage::ReservedPublishedBytes);
}
