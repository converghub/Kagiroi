use super::*;
use crate::containerization_producer::{Kind, asset::Asset, plan_auth, seal};
use std::{
    cell::Cell,
    os::unix::fs::{MetadataExt, PermissionsExt},
};

// Existing effect-frontier tests have no synthetic timer. New scan-budget
// tests below inspect Observe explicitly; it must never re-enter asset checks.
fn test_effect<W>(check: Check<W>) -> Option<Option<W>> {
    match check {
        Check::Full => Some(None),
        Check::Observe => None,
        Check::Changed(witness) => Some(Some(witness)),
    }
}

const PLAN: &[u8] = b"unit fixture plan identity, not a signed native owner";
const RECEIPT: &[u8] = b"{\"unit_fixture\":true}\n";

struct Fixture {
    _temp: tempfile::TempDir,
    binding: Binding,
    asset: Asset,
    payload: PathBuf,
}
fn fixture(kind: Kind, previous: bool) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let source = "a".repeat(64);
    let action = "b".repeat(64);
    let nonce = "c".repeat(64);
    let owner = root
        .join("out/run/build-broker/owner-artifacts-v2")
        .join(&action)
        .join(format!("1.{nonce}"));
    fsio::create_private_dirs(&owner).unwrap();
    let destination = kind.destination(&root, &source).unwrap();
    fsio::create_private_dirs(destination.parent().unwrap()).unwrap();
    if previous {
        fs::write(&destination, b"{\"unit_previous\":true}\n").unwrap();
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let key = plan_auth::Signer::new().unwrap();
    let binding = Binding::prepare(
        kind,
        &root,
        &source,
        &action,
        1,
        &nonce,
        &owner,
        key.verification_key(),
        &mut |_| Ok(()),
    )
    .unwrap();
    let payload = destination.parent().unwrap().join("held-payload.bin");
    fs::write(&payload, vec![0x37; 1 << 20]).unwrap();
    fs::set_permissions(&payload, fs::Permissions::from_mode(0o400)).unwrap();
    let (asset, _) = Asset::open(&root, &payload, 1 << 20, Some(0o400), false, false).unwrap();
    Fixture {
        _temp: temp,
        binding,
        asset,
        payload,
    }
}
fn accept(asset: &Asset, transition: Transition) -> io::Result<()> {
    transition.require_current(&mut || Ok(()))?;
    asset.check_transition(&transition)?;
    transition.require_current(&mut || Ok(()))?;
    asset.retain_transition(&transition);
    asset.verify()
}

#[test]
fn only_the_successful_receipt_link_preserves_the_original_asset_observation() {
    let f = fixture(Kind::BoundaryPolicyWorkload, false);
    let original = f.asset.reference();
    let mut links = 0;
    seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
        let Some(witness) = test_effect(check) else {
            return Ok(());
        };
        if let Some(witness) = witness {
            links += 1;
            accept(
                &f.asset,
                witness.consume(&f.binding, PLAN, RECEIPT, &mut || Ok(()))?,
            )?;
        }
        f.asset.verify()
    })
    .unwrap();
    assert_eq!(links, 1);
    assert_eq!(f.asset.reference(), original);
    let metadata = fs::metadata(&f.binding.destination).unwrap();
    assert_eq!(
        (metadata.ino(), metadata.nlink(), metadata.mode() & 0o777),
        (f.binding.reservation.identity.inode, 1, 0o400)
    );
    seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
        let Some(witness) = test_effect(check) else {
            return Ok(());
        };
        assert!(
            witness.is_none(),
            "a closed/no-op frontier cannot mint a witness"
        );
        f.asset.verify()
    })
    .unwrap();
}

#[test]
fn swift_unlink_and_replacement_link_are_two_separate_original_bound_observations() {
    let f = fixture(Kind::SwiftRunner, true);
    let previous = f.binding.previous.as_ref().unwrap();
    let original = f.asset.reference();
    let old = fs::metadata(&f.binding.destination).unwrap().ino();
    let mut unlinks = 0;
    previous
        .preserve_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
            let Some(witness) = test_effect(check) else {
                return Ok(());
            };
            if let Some(witness) = witness {
                unlinks += 1;
                accept(
                    &f.asset,
                    witness.consume(&f.binding, PLAN, RECEIPT, &mut || Ok(()))?,
                )?;
            }
            f.asset.verify()
        })
        .unwrap();
    assert_eq!(unlinks, 1);
    assert!(!f.binding.destination.exists());
    let archive = f
        .binding
        .reservation
        .directory
        .path
        .parent()
        .unwrap()
        .join("native-containerization-producer-preimage/previous-swift-stamp.json");
    assert_eq!(fs::metadata(&archive).unwrap().ino(), old);
    seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
        let Some(witness) = test_effect(check) else {
            return Ok(());
        };
        if let Some(witness) = witness {
            accept(
                &f.asset,
                witness.consume(&f.binding, PLAN, RECEIPT, &mut || Ok(()))?,
            )?;
        }
        f.asset.verify()
    })
    .unwrap();
    assert_eq!(f.asset.reference(), original);
    previous
        .verify_archived(&f.binding.reservation, RECEIPT)
        .unwrap();
}

#[test]
fn a_witness_cannot_cross_owner_kind_path_key_plan_or_receipt() {
    for changed in [
        "owner",
        "source",
        "kind",
        "path",
        "key",
        "reservation",
        "plan",
        "receipt",
    ] {
        let f = fixture(Kind::BoundaryPolicyWorkload, false);
        let mut foreign = f.binding.clone();
        match changed {
            "owner" => foreign.owner_nonce = "d".repeat(64),
            "source" => foreign.source_generation = "d".repeat(64),
            "kind" => foreign.kind = Kind::SwiftRunner,
            "path" => foreign.destination = foreign.destination.with_file_name("other.json"),
            "key" => foreign.plan_verification_key = "d".repeat(64),
            "reservation" => foreign.reservation = foreign.publication_plan.clone(),
            _ => (),
        }
        let result = seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
            let Some(witness) = test_effect(check) else {
                return Ok(());
            };
            if let Some(witness) = witness {
                let transition = witness.consume(
                    &foreign,
                    if changed == "plan" { b"other" } else { PLAN },
                    if changed == "receipt" {
                        b"other"
                    } else {
                        RECEIPT
                    },
                    &mut || Ok(()),
                )?;
                accept(&f.asset, transition)?;
            }
            f.asset.verify()
        });
        assert!(result.is_err(), "{changed}");
        assert!(
            f.asset.verify().is_err(),
            "no memo qualification for {changed}"
        );
        assert_eq!(fs::read(&f.binding.destination).unwrap(), RECEIPT);
        assert!(f.binding.reservation.path.exists());
    }
}

#[test]
fn stopped_after_link_requires_a_fresh_full_read_and_cannot_replay_a_witness() {
    let f = fixture(Kind::BoundaryPolicyWorkload, false);
    let mut held = None;
    let stopped = seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
        let Some(witness) = test_effect(check) else {
            return Ok(());
        };
        if witness.is_some() {
            held = witness;
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "before witness consumption",
            ));
        }
        f.asset.verify()
    });
    assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(f.asset.verify().is_err());
    let (fresh, _) = Asset::open(
        &f.binding.workspace,
        &f.payload,
        1 << 20,
        Some(0o400),
        false,
        false,
    )
    .unwrap();
    let transition = held
        .take()
        .unwrap()
        .consume(&f.binding, PLAN, RECEIPT, &mut || Ok(()))
        .unwrap();
    assert!(
        fresh.check_transition(&transition).is_err(),
        "old before is not the fresh observation"
    );
    seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
        let Some(witness) = test_effect(check) else {
            return Ok(());
        };
        assert!(witness.is_none());
        fresh.verify()
    })
    .unwrap();
    assert!(held.is_none());
}

#[test]
fn observed_foreign_namespace_or_entry_changes_never_receive_a_delta_witness() {
    for mutation in [
        "create",
        "unlink",
        "rename",
        "symlink",
        "same_bytes_inode",
        "write_restore_mtime",
        "parent_replace",
    ] {
        let f = fixture(Kind::BoundaryPolicyWorkload, false);
        let directory = f.binding.destination.parent().unwrap();
        let capture = Capture::open(&f.binding.destination, &mut || Ok(())).unwrap();
        fs::hard_link(&f.binding.reservation.path, &f.binding.destination).unwrap();
        let linked = data::Identity::at(&f.binding.destination).unwrap();
        let retained = f
            .binding
            .reservation
            .directory
            .path
            .join("retained-original");
        match mutation {
            "create" => fs::write(directory.join("foreign"), b"keep").unwrap(),
            "unlink" => fs::remove_file(&f.payload).unwrap(),
            "rename" => fs::rename(&f.payload, directory.join("renamed")).unwrap(),
            "symlink" => {
                std::os::unix::fs::symlink(&f.payload, directory.join("foreign-link")).unwrap()
            }
            "same_bytes_inode" => {
                fs::rename(&f.payload, &retained).unwrap();
                fs::copy(&retained, &f.payload).unwrap();
            }
            "write_restore_mtime" => {
                let m = fs::metadata(&f.payload).unwrap();
                let bytes = fs::read(&f.payload).unwrap();
                fs::set_permissions(&f.payload, fs::Permissions::from_mode(0o600)).unwrap();
                fs::write(&f.payload, bytes).unwrap();
                OpenOptions::new()
                    .write(true)
                    .open(&f.payload)
                    .unwrap()
                    .set_times(fs::FileTimes::new().set_modified(m.modified().unwrap()))
                    .unwrap();
                fs::set_permissions(&f.payload, fs::Permissions::from_mode(0o400)).unwrap();
            }
            "parent_replace" => {
                let retained = directory.with_file_name("original-parent");
                fs::rename(directory, &retained).unwrap();
                fs::create_dir(directory).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(
            capture
                .linked(&linked, f.binding.reservation.created_unix_ns, &mut || Ok(
                    ()
                ))
                .is_err(),
            "{mutation}"
        );
        assert!(f.asset.verify().is_err(), "{mutation}");
        if mutation == "same_bytes_inode" {
            assert!(retained.exists());
        }
    }
}

#[test]
fn unknown_create_then_remove_gap_cannot_be_adopted_as_a_new_before() {
    let f = fixture(Kind::BoundaryPolicyWorkload, false);
    let extra = f.binding.destination.with_file_name("unknown");
    crate::test_files::next_file_time();
    fs::write(&extra, b"unknown").unwrap();
    fs::remove_file(&extra).unwrap();
    crate::test_files::next_file_time();
    let capture = Capture::open(&f.binding.destination, &mut || Ok(())).unwrap();
    fs::hard_link(&f.binding.reservation.path, &f.binding.destination).unwrap();
    let transition = capture
        .linked(
            &data::Identity::at(&f.binding.destination).unwrap(),
            f.binding.reservation.created_unix_ns,
            &mut || Ok(()),
        )
        .unwrap();
    assert!(f.asset.check_transition(&transition).is_err());
    assert!(f.asset.verify().is_err());
}

#[test]
fn after_consumption_unknown_effects_are_still_rejected_and_original_files_remain() {
    let f = fixture(Kind::BoundaryPolicyWorkload, false);
    let accepted = Cell::new(false);
    let unknown = f.binding.destination.with_file_name("unrelated");
    let result = seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
        let Some(witness) = test_effect(check) else {
            return Ok(());
        };
        if let Some(witness) = witness {
            accept(
                &f.asset,
                witness.consume(&f.binding, PLAN, RECEIPT, &mut || Ok(()))?,
            )?;
            accepted.set(true);
            return Ok(());
        }
        if accepted.get() && !unknown.exists() {
            crate::test_files::next_file_time();
            fs::write(&unknown, b"keep original unknown")?;
        }
        f.asset.verify()
    });
    assert!(accepted.get());
    assert!(result.is_err());
    assert_eq!(fs::read(&unknown).unwrap(), b"keep original unknown");
    assert!(f.binding.reservation.path.exists());
    assert_eq!(fs::read(&f.binding.destination).unwrap(), RECEIPT);
}

#[test]
fn stopped_swift_unlink_keeps_the_old_inode_and_requires_a_fresh_read() {
    let f = fixture(Kind::SwiftRunner, true);
    let previous = f.binding.previous.as_ref().unwrap();
    let original = fs::read(&f.binding.destination).unwrap();
    let inode = fs::metadata(&f.binding.destination).unwrap().ino();
    let stopped = previous.preserve_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
        let Some(witness) = test_effect(check) else {
            return Ok(());
        };
        if witness.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "after unlink before consumption",
            ));
        }
        f.asset.verify()
    });
    assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(!f.binding.destination.exists());
    assert!(f.asset.verify().is_err());
    let archive = f
        .binding
        .reservation
        .directory
        .path
        .parent()
        .unwrap()
        .join("native-containerization-producer-preimage/previous-swift-stamp.json");
    assert_eq!(fs::read(&archive).unwrap(), original);
    assert_eq!(fs::metadata(&archive).unwrap().ino(), inode);
    let (fresh, _) = Asset::open(
        &f.binding.workspace,
        &f.payload,
        1 << 20,
        Some(0o400),
        false,
        false,
    )
    .unwrap();
    previous
        .preserve_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
            let Some(witness) = test_effect(check) else {
                return Ok(());
            };
            assert!(
                witness.is_none(),
                "already unlinked is not a new success syscall"
            );
            fresh.verify()
        })
        .unwrap();
    seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| {
        let Some(witness) = test_effect(check) else {
            return Ok(());
        };
        if let Some(witness) = witness {
            accept(
                &fresh,
                witness.consume(&f.binding, PLAN, RECEIPT, &mut || Ok(()))?,
            )?;
        }
        fresh.verify()
    })
    .unwrap();
    previous
        .verify_archived(&f.binding.reservation, RECEIPT)
        .unwrap();
}

#[test]
fn unlink_observation_rejects_an_additional_create_rename_or_symlink() {
    for mutation in ["create", "rename", "symlink"] {
        let f = fixture(Kind::SwiftRunner, true);
        let directory = f.binding.destination.parent().unwrap();
        let capture = Capture::open(&f.binding.destination, &mut || Ok(())).unwrap();
        let original = data::Identity::at(&f.binding.destination).unwrap();
        let created = birth(&fs::metadata(&f.binding.destination).unwrap()).unwrap();
        // This unit checks only the observer's exact -1 predicate. Actual
        // preimage preserve/archival and owner signature are covered above
        // and by the native Swift integration fixture.
        fs::remove_file(&f.binding.destination).unwrap();
        match mutation {
            "create" => fs::write(directory.join("foreign"), b"keep").unwrap(),
            "rename" => fs::rename(&f.payload, directory.join("retained-original")).unwrap(),
            "symlink" => {
                std::os::unix::fs::symlink(&f.payload, directory.join("foreign-link")).unwrap()
            }
            _ => unreachable!(),
        }
        assert!(
            capture
                .unlinked(&original, created, &mut || Ok(()))
                .is_err()
        );
        assert!(f.asset.verify().is_err());
    }
}

#[test]
fn expired_post_link_scan_grants_no_witness_and_preserves_both_original_links() {
    let f = fixture(Kind::BoundaryPolicyWorkload, false);
    let changed = Cell::new(0);
    let result = seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| match check {
        Check::Observe if f.binding.destination.exists() => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "original deadline after link",
        )),
        Check::Observe => Ok(()),
        Check::Full => f.asset.verify(),
        Check::Changed(_) => {
            changed.set(changed.get() + 1);
            Ok(())
        }
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(changed.get(), 0);
    assert!(
        f.asset.verify().is_err(),
        "no changed-parent qualification was installed"
    );
    for path in [&f.binding.reservation.path, &f.binding.destination] {
        let m = fs::metadata(path).unwrap();
        assert_eq!(
            (m.ino(), m.nlink()),
            (f.binding.reservation.identity.inode, 2)
        );
        assert_eq!(fs::read(path).unwrap(), RECEIPT);
    }
    let (fresh, _) = Asset::open(
        &f.binding.workspace,
        &f.payload,
        1 << 20,
        Some(0o400),
        false,
        false,
    )
    .unwrap();
    seal::publish_receipt(&f.binding, PLAN, RECEIPT, &mut |check| match check {
        Check::Changed(_) => panic!("existing link cannot mint a witness"),
        Check::Observe => Ok(()),
        Check::Full => fresh.verify(),
    })
    .unwrap();
}

#[test]
fn interrupted_post_unlink_scan_keeps_the_archived_original_without_qualification() {
    let f = fixture(Kind::SwiftRunner, true);
    let previous = f.binding.previous.as_ref().unwrap();
    let original = fs::read(&f.binding.destination).unwrap();
    let inode = fs::metadata(&f.binding.destination).unwrap().ino();
    let result = previous.preserve_receipt(&f.binding, PLAN, RECEIPT, &mut |check| match check {
        Check::Observe if !f.binding.destination.exists() => Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "original interrupt after unlink",
        )),
        Check::Observe => Ok(()),
        Check::Full => f.asset.verify(),
        Check::Changed(_) => panic!("interrupted observation must not mint a witness"),
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(f.asset.verify().is_err());
    assert!(!f.binding.destination.exists());
    let archive = f
        .binding
        .reservation
        .directory
        .path
        .parent()
        .unwrap()
        .join("native-containerization-producer-preimage/previous-swift-stamp.json");
    assert_eq!(fs::metadata(&archive).unwrap().ino(), inode);
    assert_eq!(fs::read(&archive).unwrap(), original);
    assert_eq!(fs::read(&f.binding.reservation.path).unwrap(), b"");
}
