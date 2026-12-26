//! Consumer placement and PrebuiltIsolatedCycleOwnerV2 over a real v1
//! producer (the v1 publisher of `prebuilt_tests.rs`) with sealed inputs, a
//! real origin store and real Git consumer checkouts in temporary
//! directories. Not Cargo execution, containment or acceptance evidence.
use super::*;
use crate::policy::testing::checkout_policy;
use crate::prebuilt::identity::{self, InputIdentity};
use crate::prebuilt::isolated_owner;
use crate::prebuilt::origin::{
    EVIDENCE, OriginPublication, claim_origin, publish_origin, verify_origin,
};
use crate::prebuilt::tests::{
    A, Fixture, SEMANTIC_ENV, fixture_manifest, toolchain, write_sources,
};
use std::collections::BTreeSet;

fn git() -> Git {
    Git::new(&checkout_policy().policy, Path::new("/usr/bin/git"))
}
fn run_git(root: &Path, args: &[&str]) {
    let output = git()
        .command(root)
        .args(args)
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        // Fixed dates: equal content is the same commit in every checkout.
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}
fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}
/// Rewrites a file in place (same inode, same mode).
fn rewrite(path: &Path, payload: &[u8]) {
    let mode = fs::metadata(path).unwrap().mode() & 0o7777;
    set_mode(path, 0o600);
    fs::write(path, payload).unwrap();
    set_mode(path, mode);
}

/// A Git checkout with one commit of `content` and the private owner
/// directory of a consumer flight (lease `epoch`).
struct Consumer {
    _temporary: tempfile::TempDir,
    root: PathBuf,
    owner_root: PathBuf,
    owner: LocalOwner,
}
/// The environment a consumer's producer child would get in these fixtures.
fn env() -> crate::envscan::Env {
    vec![(b"HOME".to_vec(), b"/var/empty".to_vec())]
}
fn consumer(content: &str, epoch: u64) -> Consumer {
    consumer_with(content, None, epoch)
}
/// `main` replaces the fixture build's `src/main.rs` (another input).
fn consumer_with(content: &str, main: Option<&str>, epoch: u64) -> Consumer {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap().join("checkout");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("seed.txt"), content).unwrap();
    if let Some(main) = main {
        fsio::create_private_dirs(&root.join("src")).unwrap();
        fs::write(root.join("src/main.rs"), main).unwrap();
    }
    write_sources(&root);
    run_git(&root, &["init", "-q"]);
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-q", "-m", "consumer fixture"]);
    let owner = LocalOwner {
        lease_epoch: epoch,
        owner_nonce: format!("{:064x}", 0xc0de + epoch),
    };
    let owner_root = root
        .join(OWNER_BASE)
        .join("c".repeat(64))
        .join(format!("{}.{}", owner.lease_epoch, owner.owner_nonce));
    fsio::create_private_dirs(&owner_root).unwrap();
    Consumer {
        _temporary: temporary,
        root,
        owner_root,
        owner,
    }
}

/// A published origin of a producer sealed at `base` with toolchain "a",
/// whose producer checkout has been deleted.
struct Published {
    _temporary: tempfile::TempDir,
    store: PathBuf,
    inputs: OriginKeyInputs,
    origin: VerifiedOrigin,
}
/// The input identity every checkout with the fixture build's sources has.
fn fixture_identity() -> InputIdentity {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    write_sources(&root);
    let manifest = fixture_manifest();
    InputIdentity {
        digest: identity::digest(&root, &manifest, &env(), &git()).unwrap(),
        manifest,
    }
}
fn publish_at(base: &str) -> Published {
    let temporary = tempfile::tempdir().unwrap();
    let store = fs::canonicalize(temporary.path()).unwrap().join("origins");
    let inputs = OriginKeyInputs {
        input_identity: fixture_identity(),
        profile: Profile::Debug,
        semantic_env_digest: SEMANTIC_ENV.into(),
        toolchain: toolchain("a"),
    };
    let mut producer = Fixture::new();
    producer.produce(A, base, &toolchain("a"));
    let owner = claim_origin(&store, &inputs.key().unwrap()).unwrap();
    let origin = match publish_origin(&store, &producer.root, &inputs.request(), &owner).unwrap() {
        OriginPublication::Published(origin) => origin,
        other => panic!("expected a publication, got {other:?}"),
    };
    let checkout = producer.root.clone();
    drop(producer);
    assert!(!checkout.exists(), "the producer checkout is gone");
    Published {
        _temporary: temporary,
        store,
        inputs,
        origin,
    }
}
fn place(published: &Published, consumer: &Consumer) -> Result<Placement, OriginError> {
    place_origin(
        &published.store,
        &published.inputs,
        &consumer.root,
        &consumer.owner_root,
        &consumer.owner,
        &git(),
        &env(),
        &mut || Ok(()),
    )
}
fn head(root: &Path) -> String {
    sourcegen::clean_head_generation(&git(), root).unwrap()
}
fn admitted(root: &Path) -> Result<Value, String> {
    isolated_owner(root, Profile::Debug.binary().as_bytes(), &head(root))
}

#[test]
fn a_consumer_at_the_producer_commit_places_the_origin_and_owns_the_cycle() {
    let b = consumer("base\n", 1);
    let base = head(&b.root);
    let published = publish_at(&base);
    let origin = &published.origin;
    let placement = place(&published, &b).unwrap();
    // The origin's bytes under the consumer's own single-link inode.
    let binary = b.root.join(Profile::Debug.binary());
    assert_eq!(
        fs::read(&binary).unwrap(),
        fs::read(&origin.binary_path).unwrap()
    );
    let metadata = fs::symlink_metadata(&binary).unwrap();
    assert_eq!(metadata.nlink(), 1);
    assert_eq!(metadata.mode() & 0o7777, 0o500);
    assert_ne!(
        (metadata.dev(), metadata.ino()),
        (origin.binary_device, origin.binary_inode)
    );
    assert_eq!(
        fs::symlink_metadata(&origin.binary_path).unwrap().nlink(),
        1
    );
    // The consumer's record is sealed under its own owner, and it pins.
    assert_eq!(placement.record_path, b.owner_root.join(RECORD));
    let record: Value = serde_json::from_slice(&fs::read(&placement.record_path).unwrap()).unwrap();
    assert_eq!(record["origin"]["origin_digest"], origin.origin_digest);
    assert_eq!(record["base_source_generation"], format!("sha256:{base}"));
    assert_eq!(record["acceptance_eligible"], false);
    let pin = read_pin(&published.store, &origin.key, &b.root)
        .unwrap()
        .unwrap();
    assert_eq!(pin.owner, b.owner);
    assert_eq!(pin.checkout_root, b.root);
    // PrebuiltIsolatedCycleOwnerV2 admits it (the v1 stamp is absent).
    let owner = admitted(&b.root).unwrap();
    assert_eq!(owner["contract"], OWNER_CONTRACT);
    assert_eq!(owner["origin"]["key"], origin.key.as_str());
    assert_eq!(owner["base_source_generation"], format!("sha256:{base}"));
    assert_eq!(owner["materialization"]["sha256"], placement.record_digest);
    assert_eq!(owner["acceptance_eligible"], false);
    assert_eq!(owner["release_proof"], false);
    verify_origin(&origin.dir).unwrap();
    // Retirement removes the placement and releases the pin; the consumer no
    // longer owns a cycle.
    assert_eq!(
        retire_placement(&b.root, Profile::Debug).unwrap(),
        Retired {
            binary_removed: true,
            pin_released: true
        }
    );
    assert!(!binary.exists());
    assert!(!pointer_path(&b.root, Profile::Debug).exists());
    assert!(placement.record_path.exists(), "owner history stays");
    assert_eq!(
        read_pin(&published.store, &origin.key, &b.root).unwrap(),
        None
    );
    assert!(admitted(&b.root).is_err());
    // The storage lifecycle collects an origin that no live consumer pins.
    fs::remove_dir_all(&origin.dir).unwrap();
    assert_eq!(
        lookup_origin(&published.store, &origin.key)
            .unwrap()
            .map(|o| o.key),
        None
    );
}

/// Every refusal keeps a distinct reason, and none admits the consumer.
#[test]
fn placement_and_admission_refusals_have_distinct_reasons() {
    let mut reasons = BTreeSet::new();
    let mut refused = |reason: String| {
        assert!(reasons.insert(reason.clone()), "duplicate reason {reason}");
    };
    // A consumer whose build inputs differ cannot place the origin.
    let b = consumer("base\n", 1);
    let published = publish_at(&head(&b.root));
    let c = consumer_with("base\n", Some("fn main() { println!(); }\n"), 1);
    assert_ne!(head(&c.root), head(&b.root));
    let error = place(&published, &c).unwrap_err();
    assert_eq!(error, OriginError::Placement("input_identity"));
    assert!(!c.root.join(Profile::Debug.binary()).exists());
    assert!(
        read_pin(&published.store, &published.origin.key, &c.root)
            .unwrap()
            .is_none()
    );
    refused(error.reason());
    // Another toolchain digest is another key: a miss.
    let mut other = published.inputs.clone();
    other.toolchain = toolchain("b");
    let error = place_origin(
        &published.store,
        &other,
        &b.root,
        &b.owner_root,
        &b.owner,
        &git(),
        &env(),
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(error, OriginError::Missing);
    refused(error.reason());
    // An owner directory that is not this owner's lease seals nothing.
    let stranger = LocalOwner {
        lease_epoch: 9,
        owner_nonce: b.owner.owner_nonce.clone(),
    };
    let error = place_origin(
        &published.store,
        &published.inputs,
        &b.root,
        &b.owner_root,
        &stranger,
        &git(),
        &env(),
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(error, OriginError::Placement("owner"));
    refused(error.reason());
    // A local executable is never overwritten.
    let local = consumer("base\n", 1);
    let local_binary = local.root.join(Profile::Debug.binary());
    fsio::create_private_dirs(local_binary.parent().unwrap()).unwrap();
    fs::write(&local_binary, b"#!/bin/sh\nexit 0\n").unwrap();
    let error = place(&published, &local).unwrap_err();
    assert_eq!(error, OriginError::Placement("consumer_output_exists"));
    assert_eq!(fs::read(&local_binary).unwrap(), b"#!/bin/sh\nexit 0\n");
    refused(error.reason());

    // Tampered input evidence in the store: neither placed nor admitted.
    let b = consumer("base\n", 1);
    let published = publish_at(&head(&b.root));
    place(&published, &b).unwrap();
    let evidence = published.origin.dir.join(EVIDENCE).join("inputs.json");
    let original = fs::read(&evidence).unwrap();
    let mut tampered = original.clone();
    tampered.push(b' ');
    rewrite(&evidence, &tampered);
    let error = OriginError::EvidenceMismatch("inputs");
    assert_eq!(admitted(&b.root).unwrap_err(), error.reason());
    let fresh = consumer("base\n", 2);
    assert_eq!(place(&published, &fresh).unwrap_err(), error);
    assert!(!fresh.root.join(Profile::Debug.binary()).exists());
    refused(error.reason());
    rewrite(&evidence, &original);
    admitted(&b.root).unwrap();
    // A tampered placed executable (same inode, other bytes).
    let binary = b.root.join(Profile::Debug.binary());
    let bytes = fs::read(&binary).unwrap();
    let mut changed = bytes.clone();
    changed.push(b'\n');
    rewrite(&binary, &changed);
    let error = OriginError::Materialization("local_binary");
    assert_eq!(admitted(&b.root).unwrap_err(), error.reason());
    refused(error.reason());
    rewrite(&binary, &bytes);
    admitted(&b.root).unwrap();
    // A tampered consumer record no longer has the pointer's digest.
    let record = b.owner_root.join(RECORD);
    let sealed = fs::read(&record).unwrap();
    let mut value: Value = serde_json::from_slice(&sealed).unwrap();
    value["runtime_context_version"] = json!(2);
    rewrite(&record, &data::encode(&value));
    let error = OriginError::Placement("record_digest");
    assert_eq!(admitted(&b.root).unwrap_err(), error.reason());
    refused(error.reason());
    rewrite(&record, &sealed);
    admitted(&b.root).unwrap();
    // A missing pin.
    let pin = read_pin(&published.store, &published.origin.key, &b.root)
        .unwrap()
        .unwrap();
    assert!(release_pin(&published.store, &pin).unwrap());
    let error = OriginError::Pin("missing");
    assert_eq!(admitted(&b.root).unwrap_err(), error.reason());
    refused(error.reason());
    // A stale pin: another lease of this checkout took the pin over.
    let newer = OriginPin {
        owner: LocalOwner {
            lease_epoch: 2,
            owner_nonce: "d".repeat(64),
        },
        ..pin.clone()
    };
    pin_origin(&published.store, &newer).unwrap();
    let error = OriginError::Pin("stale");
    assert_eq!(admitted(&b.root).unwrap_err(), error.reason());
    refused(error.reason());
    // An older owner cannot take the pin back from the newer one (#195
    // PR2c review, backported to PR2b): only the newer owner's release gives
    // it back.
    let error = pin_origin(&published.store, &pin).unwrap_err();
    assert_eq!(error, OriginError::Pin("superseded"));
    refused(error.reason());
    assert!(!release_pin(&published.store, &pin).unwrap());
    assert!(release_pin(&published.store, &newer).unwrap());
    pin_origin(&published.store, &pin).unwrap();
    admitted(&b.root).unwrap();
    // HEAD moved after the placement: the consumer's clean base is no
    // longer the origin's.
    fs::write(b.root.join("seed.txt"), "next\n").unwrap();
    run_git(&b.root, &["commit", "-q", "-am", "next"]);
    let error = OriginError::Materialization("base_source_generation");
    assert_eq!(admitted(&b.root).unwrap_err(), error.reason());
    refused(error.reason());
    // The collected origin is a miss for its consumer.
    retire_placement(&b.root, Profile::Debug).unwrap();
    fs::remove_dir_all(&published.origin.dir).unwrap();
    let again = consumer("base\n", 3);
    let error = place(&published, &again).unwrap_err();
    assert_eq!(error, OriginError::Missing);
    assert_eq!(reasons.len(), 11, "{reasons:?}");
}

/// A v1 stamp keeps the v1 path: a placement pointer does not change it.
#[test]
fn a_v1_stamp_keeps_the_v1_admission() {
    let b = consumer("base\n", 1);
    let published = publish_at(&head(&b.root));
    place(&published, &b).unwrap();
    admitted(&b.root).unwrap();
    let stamp = b.root.join(Profile::Debug.stamp());
    fs::write(&stamp, b"{}\n").unwrap();
    set_mode(&stamp, 0o600);
    let refused = admitted(&b.root).unwrap_err();
    assert!(
        refused.starts_with("prebuilt_") && !refused.starts_with("prebuilt_origin_"),
        "{refused}"
    );
    fs::remove_file(&stamp).unwrap();
    admitted(&b.root).unwrap();
}
