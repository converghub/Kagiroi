//! Forward of a complete original decision, with a real gated controller
//! wait and explicitly synthetic guest records. The owner liveness is the
//! only seam: the test process is the signing owner and cannot be stale.
use super::*;
use crate::native_guest::{
    failure::tests::{self as failure, Exit},
    observed_result, owner_failure, owner_success,
};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::atomic::AtomicI32};

fn stale(_: &Active) -> bool {
    true
}
fn live(_: &Active) -> bool {
    false
}
fn active_file(active: &Active) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(temp.path()).unwrap().join("active.json");
    fs::write(&path, &active.payload).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    (temp, path)
}
fn deadline() -> u64 {
    hostproc::monotonic_ms() + 10_000
}

/// A failed owner that published only its result (and optionally its
/// publication) before it stopped.
fn failed_result_only(kind: Exit, with_publication: bool) -> (failure::Fixture, Vec<u8>) {
    let f = failure::fixture(kind);
    let failed = failure::publish(&f);
    let result = data::encode(&observed_result::tests::render(
        &f.active,
        &f.frozen,
        &f.launch,
        observed_result::Custody::Failed(&failed),
        f.deadline,
    ));
    let owner = f.frozen.owner().to_path_buf();
    let digest = f
        .publications
        .publish(&owner, "result", &result, &mut || Ok(()))
        .unwrap();
    if with_publication {
        let publication = evidence::publication(&evidence::Publication {
            snapshot: None,
            action_id: &f.active.action,
            source_generation: &f.active.generation,
            epoch: f.active.epoch,
            nonce: &f.active.nonce,
            result_path: &owner.join("result.json").to_string_lossy(),
            result_digest_hex: digest.strip_prefix("sha256:").unwrap(),
            terminal_path: &owner.join("terminal.json").to_string_lossy(),
            transition: &docgen::Evidence::default().transition,
        });
        f.publications
            .publish(&owner, "publication", &publication, &mut || Ok(()))
            .unwrap();
    }
    (f, result)
}

#[test]
fn a_complete_original_failure_is_forwarded_once_and_readable() {
    for (kind, with_publication) in [
        (Exit::Nonzero, false),
        (Exit::Timeout, true),
        (Exit::Signal, false),
    ] {
        let (f, result) = failed_result_only(kind, with_publication);
        assert!(eligible(&f.active));
        let (_t, path) = active_file(&f.active);
        assert!(owner_failure::Chain::open(&f.active, deadline()).is_err());
        // A live owner keeps its frontier.
        assert!(complete_with(&path, &f.active, &AtomicI32::new(0), &live).is_err());
        assert!(!f.active.owner_evidence_root.join("terminal.json").exists());
        complete_with(&path, &f.active, &AtomicI32::new(0), &stale).unwrap();
        let chain = owner_failure::Chain::open(&f.active, deadline()).unwrap();
        assert_eq!(chain.result().bytes, result);
        let first = chain.adoption_digest();
        // Re-entry renders the same bytes; nothing is replaced.
        complete_with(&path, &f.active, &AtomicI32::new(0), &stale).unwrap();
        assert_eq!(
            owner_failure::Chain::open(&f.active, deadline())
                .unwrap()
                .adoption_digest(),
            first
        );
        // The success reader never accepts the forwarded failure.
        assert!(owner_success::Chain::open(&f.active, deadline()).is_err());
    }
}

#[test]
fn a_foreign_or_partial_result_and_an_interrupted_actor_are_preserved() {
    // A result that is not this custody's decision.
    let f = failure::fixture(Exit::Nonzero);
    let failed = failure::publish(&f);
    let mut value = observed_result::tests::render(
        &f.active,
        &f.frozen,
        &f.launch,
        observed_result::Custody::Failed(&failed),
        f.deadline,
    );
    value["status"] = json!("done");
    value["blocked"] = json!(false);
    let owner = f.frozen.owner().to_path_buf();
    f.publications
        .publish(&owner, "result", &data::encode(&value), &mut || Ok(()))
        .unwrap();
    let (_t, path) = active_file(&f.active);
    assert!(complete_with(&path, &f.active, &AtomicI32::new(0), &stale).is_err());
    assert!(!owner.join("publication.json").exists());
    assert!(!owner.join("terminal.json").exists());
    // A partial (non-JSON) reservation prefix is not a decision.
    let f = failure::fixture(Exit::Nonzero);
    failure::publish(&f);
    let owner = f.frozen.owner().to_path_buf();
    let reservation = reserved_publication::reservation(&owner, "result");
    fs::write(&reservation, b"{\"schema\":").unwrap();
    assert!(
        !eligible(&f.active) || {
            let (_t, path) = active_file(&f.active);
            complete_with(&path, &f.active, &AtomicI32::new(0), &stale).is_err()
        }
    );
    assert!(!owner.join("terminal.json").exists());
    // An interrupted actor never publishes.
    let (f, _) = failed_result_only(Exit::Nonzero, false);
    let (_t, path) = active_file(&f.active);
    assert!(complete_with(&path, &f.active, &AtomicI32::new(libc::SIGTERM), &stale).is_err());
    assert!(!f.active.owner_evidence_root.join("terminal.json").exists());
    // Another Active at the scheduler path (other epoch) is not this owner.
    let mut other = f.active.clone();
    other.value["lease_epoch"] = json!(other.epoch + 1);
    fs::write(&path, data::encode(&other.value)).unwrap();
    assert!(complete_with(&path, &f.active, &AtomicI32::new(0), &stale).is_err());
    assert!(!f.active.owner_evidence_root.join("terminal.json").exists());
}

#[test]
fn a_complete_original_success_forwards_its_diagnostic_and_terminal() {
    crate::native_guest::prebound::writer::with_synthetic_result_only_owner(|active| {
        assert!(eligible(active));
        assert!(owner_success::Chain::open(active, deadline()).is_err());
        let (_t, path) = active_file(active);
        complete_with(&path, active, &AtomicI32::new(0), &stale).unwrap();
        let chain = owner_success::Chain::open(active, deadline()).unwrap();
        assert_eq!(chain.result().json().unwrap()["status"], "done");
        assert!(owner_failure::Chain::open(active, deadline()).is_err());
        complete_with(&path, active, &AtomicI32::new(0), &stale).unwrap();
    });
}
