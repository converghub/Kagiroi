//! Filesystem fixtures for PrebuiltXtaskOriginV2 over real v1 publications
//! (the v1 publisher of `prebuilt_tests.rs`). Not Cargo execution,
//! containment, or acceptance evidence.
use super::*;
use crate::prebuilt::tests::{A, B, Fixture, SA, SB, SEMANTIC_ENV, test_identity, toolchain};

/// The key inputs of the fixture producer: its sealed toolchain "a".
fn inputs(base: &str) -> OriginKeyInputs {
    OriginKeyInputs {
        input_identity: test_identity(base),
        profile: Profile::Debug,
        semantic_env_digest: SEMANTIC_ENV.into(),
        toolchain: toolchain("a"),
    }
}

/// A store root outside every producer checkout.
struct TempStore {
    _temporary: tempfile::TempDir,
    root: PathBuf,
}
fn temp_store() -> TempStore {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap().join("origins");
    TempStore {
        _temporary: temporary,
        root,
    }
}
/// A producer checkout whose current v1 materialization was built at SA and
/// whose flight sealed toolchain "a".
fn producer(action: &str) -> Fixture {
    let mut fixture = Fixture::new();
    fixture.produce(action, SA, &toolchain("a"));
    fixture
}
/// Claims the key of `inputs` and publishes the fixture's origin for the
/// request part of `inputs` (the toolchain comes from the sealed record).
fn claim_and_publish(
    store: &Path,
    fixture: &Fixture,
    inputs: &OriginKeyInputs,
) -> (OriginOwner, Result<OriginPublication, OriginError>) {
    let owner = claim_origin(store, &inputs.key().unwrap()).unwrap();
    let result = publish_origin(store, &fixture.root, &inputs.request(), &owner);
    (owner, result)
}
fn published(result: Result<OriginPublication, OriginError>) -> VerifiedOrigin {
    match result.unwrap() {
        OriginPublication::Published(origin) => origin,
        other => panic!("expected a new publication, got {other:?}"),
    }
}
fn stop_at(edge: &'static str) -> impl FnMut(&str) -> Result<(), OriginError> {
    move |at| {
        if at == edge {
            Err(OriginError::Io(format!("fixture stop at {at}")))
        } else {
            Ok(())
        }
    }
}
fn entries(root: &Path) -> BTreeSet<String> {
    fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}
/// Every path under `root` (recursively, relative to it) with the bytes of
/// each regular file (`None` for a directory).
fn tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let kind = fs::symlink_metadata(&path).unwrap().file_type();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            if kind.is_dir() {
                found.insert(relative, None);
                pending.push(path);
            } else {
                assert!(kind.is_file(), "{}", path.display());
                found.insert(relative, Some(fs::read(&path).unwrap()));
            }
        }
    }
    found
}
fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}
/// Rewrites a store file in place (same inode, same mode).
fn rewrite(path: &Path, payload: &[u8]) {
    let mode = fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    set_mode(path, 0o600);
    fs::write(path, payload).unwrap();
    set_mode(path, mode);
}
fn edit_origin(dir: &Path, edit: impl FnOnce(&mut Value)) {
    let path = dir.join(ORIGIN_RECORD);
    let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    edit(&mut value);
    rewrite(&path, &data::encode(&value));
}
/// Edits an evidence file and re-binds its digest in origin.json, so only
/// the cross-record bindings can notice.
fn rebind(dir: &Path, role: &str, file: &str, payload: &[u8]) {
    rewrite(&dir.join(EVIDENCE).join(file), payload);
    edit_origin(dir, |v| {
        v["evidence"][role]["sha256"] = json!(fsio::sha256_label(payload));
        v["evidence"][role]["size"] = json!(payload.len());
    });
}

#[test]
fn origin_key_is_explicit_complete_and_sensitive_to_every_input() {
    let base = inputs(SA);
    let key = base.key().unwrap();
    assert_eq!(key, base.key().unwrap());
    assert!(hex64(key.as_str()));
    assert_eq!(OriginKeyInputs::from_value(&base.to_value()).unwrap(), base);
    let variants: [fn(&mut OriginKeyInputs); 4] = [
        |v| v.input_identity = test_identity(SB),
        |v| {
            v.profile = Profile::Release;
            v.input_identity.manifest["profile"] = json!("release");
            v.input_identity.manifest["depinfo"] = json!("out/cargo/release/xtask.d");
        },
        |v| v.semantic_env_digest = text_digest(b"other semantic env"),
        |v| v.toolchain = toolchain("b"),
    ];
    let mut seen = BTreeSet::from([key]);
    for change in variants {
        let mut changed = base.clone();
        change(&mut changed);
        assert!(seen.insert(changed.key().unwrap()), "{changed:?}");
    }
    // Every observed toolchain field is part of the key.
    let other = |pointer: &str| -> Value {
        if pointer.ends_with("triple") {
            json!("x86_64-apple-darwin")
        } else if pointer.ends_with("sha256") || pointer.ends_with("digest") {
            json!(text_digest(pointer.as_bytes()))
        } else {
            json!("/elsewhere/Developer")
        }
    };
    for pointer in [
        "/rustc/sha256",
        "/cargo/sha256",
        "/rustc_version_verbose_sha256",
        "/cargo_version_sha256",
        "/host_triple",
        "/sysroot/digest",
        "/apple_developer_dir",
        "/apple_sdk/canonical_path",
        "/apple_sdk/settings_sha256",
        "/linker/sha256",
        "/linker/resolved_sha256",
        "/linker/ld_sha256",
    ] {
        let mut value = base.toolchain.value().clone();
        *value.pointer_mut(pointer).unwrap() = other(pointer);
        let mut changed = base.clone();
        changed.toolchain = Toolchain::from_value(&value).unwrap();
        assert!(seen.insert(changed.key().unwrap()), "{pointer}");
    }
    // A missing or malformed input forms no key at all.
    let invalid: [(&str, fn(&mut OriginKeyInputs)); 4] = [
        ("input_identity", |v| v.input_identity.digest.clear()),
        ("input_identity", |v| v.input_identity.digest = SA.into()),
        ("semantic_env_digest", |v| v.semantic_env_digest.clear()),
        ("semantic_env_digest", |v| v.semantic_env_digest = SA.into()),
    ];
    for (field, change) in invalid {
        let mut changed = base.clone();
        change(&mut changed);
        assert_eq!(changed.key(), Err(OriginError::KeyInput(field)));
        assert!(OriginKeyInputs::from_value(&changed.to_value()).is_err());
    }
    // A toolchain observation is exact: no partial or relabeled identity.
    let toolchains: [(&str, fn(&mut Value)); 6] = [
        ("toolchain_fields", |v| v["rust_flags"] = json!("")),
        ("toolchain_rustc", |v| {
            v["rustc"]["path"] = json!("/elsewhere/bin/rustc")
        }),
        ("toolchain_cargo", |v| v["cargo"]["size"] = json!(0)),
        ("toolchain_host_triple", |v| {
            v["host_triple"] = json!("AArch64-Apple")
        }),
        ("toolchain_apple_sdk", |v| {
            v["apple_sdk"]["path"] = json!("sdk/MacOSX.sdk")
        }),
        ("toolchain_linker", |v| v["linker"]["ld_sha256"] = json!(SA)),
    ];
    for (reason, change) in toolchains {
        let mut value = base.toolchain.value().clone();
        change(&mut value);
        assert_eq!(Toolchain::from_value(&value), Err(reason));
        let mut recorded = base.to_value();
        recorded["toolchain"] = value;
        assert_eq!(
            OriginKeyInputs::from_value(&recorded),
            Err(OriginError::KeyInput("toolchain"))
        );
    }
    // The recorded form is exact: an unknown or missing field is no input.
    let mut extra = base.to_value();
    extra["rust_flags"] = json!("");
    let mut missing = base.to_value();
    missing.as_object_mut().unwrap().remove("toolchain");
    let mut profile = base.to_value();
    profile["profile"] = json!("test");
    assert_eq!(
        OriginKeyInputs::from_value(&extra),
        Err(OriginError::KeyInput("fields"))
    );
    assert_eq!(
        OriginKeyInputs::from_value(&missing),
        Err(OriginError::KeyInput("fields"))
    );
    assert_eq!(
        OriginKeyInputs::from_value(&profile),
        Err(OriginError::KeyInput("profile"))
    );
}

#[test]
fn published_origin_verifies_after_the_producer_checkout_is_removed() {
    for keep_child in [true, false] {
        let store = temp_store();
        let fixture = producer(A);
        let receipts = fixture.root.join(CHILD_RECEIPTS);
        if !keep_child {
            // A reclaimed receipt directory: the digest stays bound.
            fs::remove_dir_all(&receipts).unwrap();
        }
        let binary = fs::read(fixture.root.join(Profile::Debug.binary())).unwrap();
        let materialization = current(&fixture.root, Profile::Debug).unwrap();
        let terminal = fs::read(
            Path::new(materialization["materialization"]["path"].as_str().unwrap())
                .with_file_name("terminal.json"),
        )
        .unwrap();
        let (_, result) = claim_and_publish(&store.root, &fixture, &inputs(SA));
        let origin = published(result);
        let checkout = fixture.root.clone();
        drop(fixture);
        assert!(!checkout.exists(), "the producer checkout is gone");

        let verified = verify_origin(&origin.dir).unwrap();
        assert_eq!(verified.key, inputs(SA).key().unwrap());
        assert_eq!(verified.dir, store.root.join(verified.key.as_str()));
        assert_eq!(verified.origin_digest, origin.origin_digest);
        assert_eq!(fs::read(&verified.binary_path).unwrap(), binary);
        assert_eq!(verified.binary_sha256, fsio::sha256_label(&binary));
        assert_eq!(
            fs::read(verified.dir.join(EVIDENCE).join("terminal.json")).unwrap(),
            terminal,
            "the original terminal bytes are preserved"
        );
        assert_eq!(
            verified.producer["source_generation"],
            format!("sha256:{SA}")
        );
        assert_eq!(
            verified.producer["source_checkout"],
            checkout.to_str().unwrap()
        );
        assert_eq!(verified.producer["child_receipt_preserved"], keep_child);
        assert_eq!(
            verified
                .dir
                .join(EVIDENCE)
                .join("child-receipt.json")
                .exists(),
            keep_child
        );
        assert_eq!(verified.publication.generation, 1);
        let found = lookup_origin(&store.root, &verified.key).unwrap().unwrap();
        assert_eq!(found.origin_digest, verified.origin_digest);
        assert_eq!(
            entries(&store.root),
            BTreeSet::from([".lock".into(), "claims".into(), verified.key.to_string()]),
            "no staging is left behind"
        );
    }
}

#[test]
fn staged_origin_must_still_match_the_verified_files_at_publication() {
    let producer = producer(A);
    let base = inputs(SA);
    let key = base.key().unwrap();
    for change in ["binary", "record", "evidence", "extra"] {
        let store = temp_store();
        let claim = claim_origin(&store.root, &key).unwrap();
        let staged = Store::open(&store.root).unwrap().staging(&claim);
        let result = publish_with(
            &store.root,
            &producer.root,
            &base.request(),
            &claim,
            &mut |edge| {
                if edge == "staged" {
                    match change {
                        "binary" => {
                            rewrite(&staged.join(base.profile.tool().executable()), b"new build")
                        }
                        "record" => rewrite(&staged.join(ORIGIN_RECORD), b"unfinished"),
                        "evidence" => {
                            let first = std::fs::read_dir(staged.join(EVIDENCE))?
                                .next()
                                .unwrap()?
                                .path();
                            rewrite(&first, b"unfinished");
                        }
                        "extra" => std::fs::write(staged.join("partial"), b"in progress")?,
                        _ => unreachable!(),
                    }
                }
                Ok(())
            },
        );
        assert_eq!(
            result.unwrap_err(),
            OriginError::Roster("staging_changed_before_publish"),
            "{change}"
        );
        assert!(staged.is_dir(), "{change}");
        assert!(
            lookup_origin(&store.root, &key).unwrap().is_none(),
            "{change}"
        );
    }
}

#[test]
fn staging_without_or_with_a_mismatching_origin_record_is_never_a_hit() {
    let store = temp_store();
    let fixture = producer(A);
    let base = inputs(SA);
    let key = base.key().unwrap();
    // Interrupted before origin.json: an evidence-only staging.
    let first = claim_origin(&store.root, &key).unwrap();
    let stopped = publish_with(
        &store.root,
        &fixture.root,
        &base.request(),
        &first,
        &mut stop_at("evidence_copied"),
    );
    assert!(matches!(stopped, Err(OriginError::Io(_))));
    let partial = store.root.join(format!(
        "{STAGING_PREFIX}{key}.{}.{}",
        first.generation, first.nonce
    ));
    assert!(partial.join(EVIDENCE).join("terminal.json").exists());
    assert!(!partial.join(ORIGIN_RECORD).exists());
    assert_eq!(
        verify_origin(&partial).unwrap_err(),
        OriginError::RecordMissing
    );
    assert!(lookup_origin(&store.root, &key).unwrap().is_none());
    // Interrupted after a complete, verified staging: still not the key.
    let second = claim_origin(&store.root, &key).unwrap();
    let stopped = publish_with(
        &store.root,
        &fixture.root,
        &base.request(),
        &second,
        &mut stop_at("staged"),
    );
    assert!(matches!(stopped, Err(OriginError::Io(_))));
    let complete = store.root.join(format!(
        "{STAGING_PREFIX}{key}.{}.{}",
        second.generation, second.nonce
    ));
    assert!(complete.join(ORIGIN_RECORD).exists());
    assert_eq!(
        verify_origin(&complete).unwrap_err(),
        OriginError::KeyMismatch
    );
    assert!(lookup_origin(&store.root, &key).unwrap().is_none());
    // The evidence-only staging moved under the key is not a hit, and a
    // publisher refuses it rather than overwriting it.
    fs::rename(&partial, store.root.join(key.as_str())).unwrap();
    assert_eq!(
        lookup_origin(&store.root, &key).unwrap_err(),
        OriginError::RecordMissing
    );
    let third = claim_origin(&store.root, &key).unwrap();
    assert_eq!(
        publish_origin(&store.root, &fixture.root, &base.request(), &third).unwrap_err(),
        OriginError::ExistingInvalid(Box::new(OriginError::RecordMissing))
    );
    assert!(!store.root.join(key.as_str()).join(ORIGIN_RECORD).exists());

    // A complete origin of another key under this key is not a hit either.
    let other_store = temp_store();
    let mut other_producer = Fixture::new();
    other_producer.produce(A, SA, &toolchain("other"));
    let mut other = base.clone();
    other.toolchain = toolchain("other");
    let foreign = published(claim_and_publish(&other_store.root, &other_producer, &other).1);
    let moved = other_store.root.join(key.as_str());
    fs::rename(&foreign.dir, &moved).unwrap();
    let record = fs::read(moved.join(ORIGIN_RECORD)).unwrap();
    assert_eq!(
        lookup_origin(&other_store.root, &key).unwrap_err(),
        OriginError::KeyMismatch
    );
    let owner = claim_origin(&other_store.root, &key).unwrap();
    assert_eq!(
        publish_origin(&other_store.root, &fixture.root, &base.request(), &owner).unwrap_err(),
        OriginError::ExistingInvalid(Box::new(OriginError::KeyMismatch))
    );
    assert_eq!(fs::read(moved.join(ORIGIN_RECORD)).unwrap(), record);
}

#[test]
fn tampered_origins_fail_verification_with_distinct_reasons() {
    let mut reasons = BTreeSet::new();
    let sealed = |dir: &Path| -> Value {
        serde_json::from_slice(&fs::read(dir.join(EVIDENCE).join("inputs.json")).unwrap()).unwrap()
    };
    for case in 0..12 {
        let store = temp_store();
        let fixture = producer(A);
        let origin = published(claim_and_publish(&store.root, &fixture, &inputs(SA)).1);
        drop(fixture);
        let dir = &origin.dir;
        let evidence = dir.join(EVIDENCE);
        let appended = |file: &str| {
            let mut payload = fs::read(evidence.join(file)).unwrap();
            payload.push(b' ');
            payload
        };
        let expected = match case {
            0 => {
                let path = dir.join(ORIGIN_BINARY);
                let mut payload = fs::read(&path).unwrap();
                payload[0] ^= 1;
                rewrite(&path, &payload);
                OriginError::BinaryMismatch
            }
            1 => {
                rewrite(&evidence.join("terminal.json"), &appended("terminal.json"));
                OriginError::EvidenceMismatch("terminal")
            }
            2 => {
                rewrite(&evidence.join("result.json"), &appended("result.json"));
                OriginError::EvidenceMismatch("result")
            }
            3 => {
                rebind(dir, "terminal", "terminal.json", &appended("terminal.json"));
                OriginError::Binding("terminal_digest")
            }
            4 => {
                let payload = appended("child-receipt.json");
                rebind(dir, "child_receipt", "child-receipt.json", &payload);
                OriginError::Binding("child_receipt_bytes")
            }
            5 => {
                fs::write(evidence.join("notes.txt"), b"extra").unwrap();
                OriginError::Roster("entries")
            }
            6 => {
                edit_origin(dir, |v| {
                    v["key_inputs"]["toolchain"]["host_triple"] = json!("x86_64-apple-darwin")
                });
                OriginError::KeyMismatch
            }
            7 => {
                edit_origin(dir, |v| v["acceptance_eligible"] = json!(true));
                OriginError::RecordInvalid("header")
            }
            8 => {
                edit_origin(dir, |v| {
                    v["producer"]["source_checkout"] = json!("/elsewhere")
                });
                OriginError::Binding("source_paths")
            }
            9 => {
                rewrite(&evidence.join("inputs.json"), &appended("inputs.json"));
                OriginError::EvidenceMismatch("inputs")
            }
            10 => {
                // A consistent record of another toolchain is not the key's.
                let mut record = sealed(dir);
                record["toolchain"] = toolchain("b").value().clone();
                record["toolchain_digest"] = json!(toolchain("b").digest());
                rebind(dir, "inputs", "inputs.json", &data::encode(&record));
                OriginError::Binding("inputs_toolchain_key")
            }
            11 => {
                let mut record = sealed(dir);
                record["producer"]["lease_epoch"] = json!(99);
                rebind(dir, "inputs", "inputs.json", &data::encode(&record));
                OriginError::Binding("inputs_producer")
            }
            _ => unreachable!(),
        };
        assert_eq!(verify_origin(dir).unwrap_err(), expected, "case {case}");
        assert_eq!(
            lookup_origin(&store.root, &origin.key).unwrap_err(),
            expected,
            "case {case}"
        );
        reasons.insert(expected.reason());
    }
    assert_eq!(reasons.len(), 12);
}

#[test]
fn another_base_generation_or_toolchain_is_another_key_and_a_miss() {
    let store = temp_store();
    let fixture = producer(A);
    let base = inputs(SA);
    let origin = published(claim_and_publish(&store.root, &fixture, &base).1);
    let mut other_toolchain = base.clone();
    other_toolchain.toolchain = toolchain("b");
    let mut other_base = base.clone();
    other_base.input_identity = test_identity(SB);
    for other in [&other_toolchain, &other_base] {
        let key = other.key().unwrap();
        assert_ne!(key, origin.key);
        assert!(lookup_origin(&store.root, &key).unwrap().is_none());
    }
    // An identity whose manifest is not this build's dep-info is no origin.
    let mut other_files = base.clone();
    other_files.input_identity.manifest["depinfo_files"] = json!(["src/lib.rs"]);
    let (_, refused) = claim_and_publish(&store.root, &fixture, &other_files);
    assert_eq!(
        refused.unwrap_err(),
        OriginError::ProducerInputMismatch("input_identity")
    );
    assert!(
        !store
            .root
            .join(other_files.key().unwrap().as_str())
            .exists()
    );
    // The key's semantic env must be the one the producer flight recorded.
    let mut env = base.clone();
    env.semantic_env_digest = text_digest(b"another semantic env");
    let (_, refused) = claim_and_publish(&store.root, &fixture, &env);
    assert_eq!(
        refused.unwrap_err(),
        OriginError::ProducerInputMismatch("semantic_env_digest")
    );
    // A checkout without a sealed materialization is not a producer.
    let unsealed = Fixture::new();
    let (_, refused) = claim_and_publish(&store.root, &unsealed, &base);
    assert!(matches!(
        refused.unwrap_err(),
        OriginError::ProducerNotCurrent(_)
    ));
    // The key's toolchain is the producer's sealed one: a claim formed from
    // another observation publishes nothing.
    let (_, refused) = claim_and_publish(&store.root, &fixture, &other_toolchain);
    assert_eq!(
        refused.unwrap_err(),
        OriginError::ProducerInputMismatch("toolchain")
    );
    assert!(
        !store
            .root
            .join(other_toolchain.key().unwrap().as_str())
            .exists()
    );
    // A v1 producer without sealed inputs, or with inputs that no longer
    // bind its owner, is no origin.
    let mut bare = Fixture::new();
    let terminal = bare.publish(A, SA, crate::prebuilt::tests::genesis());
    let (_, refused) = claim_and_publish(&store.root, &bare, &base);
    assert_eq!(
        refused.unwrap_err(),
        OriginError::ProducerEvidence("inputs_missing")
    );
    inputs::seal(
        &bare.root,
        &terminal,
        Profile::Debug,
        &toolchain("a"),
        &mut || Ok(()),
    )
    .unwrap();
    let path = terminal.with_file_name(inputs::RECORD);
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["producer"]["lease_epoch"] = json!(99);
    fs::write(&path, data::encode(&record)).unwrap();
    let (_, refused) = claim_and_publish(&store.root, &bare, &base);
    assert_eq!(
        refused.unwrap_err(),
        OriginError::ProducerEvidence("inputs")
    );
    assert_eq!(
        verify_origin(&origin.dir).unwrap().origin_digest,
        origin.origin_digest
    );
}

#[test]
fn two_publishers_of_the_same_key_and_bytes_publish_once() {
    let store = temp_store();
    let first = producer(A);
    let second = producer(A);
    assert_eq!(
        fs::read(first.root.join(Profile::Debug.binary())).unwrap(),
        fs::read(second.root.join(Profile::Debug.binary())).unwrap()
    );
    let (first_owner, result) = claim_and_publish(&store.root, &first, &inputs(SA));
    let origin = published(result);
    let record = fs::read(origin.dir.join(ORIGIN_RECORD)).unwrap();
    let (second_owner, result) = claim_and_publish(&store.root, &second, &inputs(SA));
    assert_eq!(second_owner.generation, first_owner.generation + 1);
    let OriginPublication::Hit(hit) = result.unwrap() else {
        panic!("the second publisher must hit");
    };
    assert_eq!(hit.origin_digest, origin.origin_digest);
    assert_eq!(
        hit.producer["source_checkout"],
        first.root.to_str().unwrap()
    );
    // The first owner, now fenced, repeating its publish is a hit as well:
    // equal bytes publish nothing.
    let again = publish_origin(
        &store.root,
        &first.root,
        &inputs(SA).request(),
        &first_owner,
    )
    .unwrap();
    assert!(matches!(again, OriginPublication::Hit(_)));
    assert_eq!(fs::read(origin.dir.join(ORIGIN_RECORD)).unwrap(), record);
    assert_eq!(
        entries(&store.root),
        BTreeSet::from([".lock".into(), "claims".into(), origin.key.to_string()])
    );
}

#[test]
fn the_same_key_with_other_bytes_records_a_conflict_and_keeps_the_original() {
    let store = temp_store();
    let first = producer(A);
    let second = producer(B); // the same key inputs, other executable bytes
    let origin = published(claim_and_publish(&store.root, &first, &inputs(SA)).1);
    let record = fs::read(origin.dir.join(ORIGIN_RECORD)).unwrap();
    let binary = fs::read(&origin.binary_path).unwrap();
    let other = fs::read(second.root.join(Profile::Debug.binary())).unwrap();
    assert_ne!(binary, other);
    // The key's current claim publishing other bytes records the conflict.
    let (claimant, result) = claim_and_publish(&store.root, &second, &inputs(SA));
    let OriginError::Conflict { key, record: path } = result.unwrap_err() else {
        panic!("expected a conflict");
    };
    assert_eq!(key, origin.key);
    assert_eq!(path.parent(), Some(store.root.as_path()));
    assert!(
        path.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(&format!("{key}.conflict."))
    );
    let conflict: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(conflict["schema"], CONFLICT_SCHEMA);
    assert_eq!(conflict["overwritten"], false);
    assert_eq!(conflict["published"]["binary_sha256"], origin.binary_sha256);
    assert_eq!(conflict["published"]["origin_digest"], origin.origin_digest);
    assert_eq!(
        conflict["attempted"]["binary_sha256"],
        fsio::sha256_label(&other)
    );
    assert_eq!(
        conflict["attempted"]["producer"]["source_checkout"],
        second.root.to_str().unwrap()
    );
    assert_eq!(
        conflict["attempted"]["claim"],
        json!({"generation": claimant.generation, "nonce": claimant.nonce})
    );
    assert_eq!(
        claimant,
        Store::open(&store.root)
            .unwrap()
            .read_claim(key.as_str())
            .unwrap()
            .unwrap(),
        "the record was written by the key's current claim"
    );
    assert_eq!(fs::read(origin.dir.join(ORIGIN_RECORD)).unwrap(), record);
    assert_eq!(fs::read(&origin.binary_path).unwrap(), binary);
    assert_eq!(
        verify_origin(&origin.dir).unwrap().origin_digest,
        origin.origin_digest
    );
    assert!(
        !entries(&store.root)
            .iter()
            .any(|name| name.starts_with(STAGING_PREFIX))
    );
}

#[test]
fn a_superseded_owner_with_other_bytes_writes_no_conflict_record() {
    let store = temp_store();
    let first = producer(A);
    let second = producer(B); // the same key inputs, other executable bytes
    let base = inputs(SA);
    let key = base.key().unwrap();
    let origin = published(claim_and_publish(&store.root, &first, &base).1);
    let record = fs::read(origin.dir.join(ORIGIN_RECORD)).unwrap();
    let binary = fs::read(&origin.binary_path).unwrap();
    assert_ne!(
        binary,
        fs::read(second.root.join(Profile::Debug.binary())).unwrap()
    );
    // The second producer's claim is fenced by a newer claim of the key
    // before it publishes.
    let old = claim_origin(&store.root, &key).unwrap();
    let newer = claim_origin(&store.root, &key).unwrap();
    assert_eq!(newer.generation, old.generation + 1);
    let before = tree(&store.root);
    assert_eq!(
        publish_origin(&store.root, &second.root, &base.request(), &old).unwrap_err(),
        OriginError::OwnerSuperseded
    );
    assert_eq!(
        tree(&store.root),
        before,
        "a fenced owner with other bytes writes nothing"
    );
    assert_eq!(fs::read(origin.dir.join(ORIGIN_RECORD)).unwrap(), record);
    assert_eq!(fs::read(&origin.binary_path).unwrap(), binary);
    assert!(
        !entries(&store.root)
            .iter()
            .any(|name| name.contains(".conflict."))
    );
    // The same fenced owner with the published bytes is a hit that writes
    // nothing.
    assert!(matches!(
        publish_origin(&store.root, &first.root, &base.request(), &old).unwrap(),
        OriginPublication::Hit(_)
    ));
    assert_eq!(tree(&store.root), before);
    // The key's current claim with the other bytes writes exactly one
    // conflict record and keeps the original.
    let OriginError::Conflict { record: path, .. } =
        publish_origin(&store.root, &second.root, &base.request(), &newer).unwrap_err()
    else {
        panic!("expected a conflict");
    };
    let conflict: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        conflict["attempted"]["claim"],
        json!({"generation": newer.generation, "nonce": newer.nonce})
    );
    let mut expected = before;
    expected.insert(
        path.strip_prefix(&store.root).unwrap().to_path_buf(),
        Some(fs::read(&path).unwrap()),
    );
    assert_eq!(tree(&store.root), expected);
    assert_eq!(fs::read(origin.dir.join(ORIGIN_RECORD)).unwrap(), record);
    assert_eq!(fs::read(&origin.binary_path).unwrap(), binary);
}

#[test]
fn a_superseded_owner_cannot_publish_and_only_dead_staging_is_collected() {
    let store = temp_store();
    let fixture = producer(A);
    let base = inputs(SA);
    let key = base.key().unwrap();
    let staging = |owner: &OriginOwner| {
        store.root.join(format!(
            "{STAGING_PREFIX}{key}.{}.{}",
            owner.generation, owner.nonce
        ))
    };
    // The first owner crashes after a complete staging, before the rename.
    let first = claim_origin(&store.root, &key).unwrap();
    assert!(
        publish_with(
            &store.root,
            &fixture.root,
            &base.request(),
            &first,
            &mut stop_at("staged")
        )
        .is_err()
    );
    assert!(staging(&first).join(ORIGIN_RECORD).exists());
    // A retry takes the next generation; a later one crashes mid-copy.
    let second = claim_origin(&store.root, &key).unwrap();
    assert!(
        publish_with(
            &store.root,
            &fixture.root,
            &base.request(),
            &second,
            &mut stop_at("evidence_copied")
        )
        .is_err()
    );
    // The fenced first owner can neither publish nor collect.
    assert_eq!(
        publish_origin(&store.root, &fixture.root, &base.request(), &first).unwrap_err(),
        OriginError::OwnerSuperseded
    );
    assert_eq!(
        collect_stale_staging(&store.root, &first).unwrap_err(),
        OriginError::OwnerSuperseded
    );
    assert!(!store.root.join(key.as_str()).exists());
    // Collection removes the superseded staging only: the current claim's
    // (possibly live) staging and unknown entries stay.
    let unknown = store.root.join(format!("{STAGING_PREFIX}unrelated"));
    fs::create_dir(&unknown).unwrap();
    assert_eq!(
        collect_stale_staging(&store.root, &second).unwrap(),
        vec![staging(&first)]
    );
    assert!(staging(&second).exists() && unknown.exists());
    // The next claimant collects the second staging and publishes.
    let third = claim_origin(&store.root, &key).unwrap();
    assert_eq!(
        collect_stale_staging(&store.root, &third).unwrap(),
        vec![staging(&second)]
    );
    let origin = published(publish_origin(
        &store.root,
        &fixture.root,
        &base.request(),
        &third,
    ));
    assert_eq!(origin.publication, third);
    let record = fs::read(origin.dir.join(ORIGIN_RECORD)).unwrap();
    // A fenced owner's late retry publishes nothing.
    assert!(matches!(
        publish_origin(&store.root, &fixture.root, &base.request(), &first).unwrap(),
        OriginPublication::Hit(_)
    ));
    assert_eq!(fs::read(origin.dir.join(ORIGIN_RECORD)).unwrap(), record);

    // A takeover between staging and the final edge fences the stager at
    // the rename; its own staging is discarded and nothing is published.
    let late = temp_store();
    let stager = claim_origin(&late.root, &key).unwrap();
    let mut successor = None;
    let refused = publish_with(
        &late.root,
        &fixture.root,
        &base.request(),
        &stager,
        &mut |at: &str| {
            if at == "staged" {
                successor = Some(claim_origin(&late.root, &key)?);
            }
            Ok(())
        },
    );
    assert_eq!(refused.unwrap_err(), OriginError::OwnerSuperseded);
    assert!(!late.root.join(key.as_str()).exists());
    assert!(
        !entries(&late.root)
            .iter()
            .any(|name| name.starts_with(STAGING_PREFIX))
    );
    let successor = successor.unwrap();
    let origin = published(publish_origin(
        &late.root,
        &fixture.root,
        &base.request(),
        &successor,
    ));
    assert_eq!(origin.publication.generation, stager.generation + 1);
}

#[test]
fn materialization_v2_binds_origin_consumer_base_and_its_own_inode() {
    let store = temp_store();
    let fixture = producer(A);
    let origin = published(claim_and_publish(&store.root, &fixture, &inputs(SA)).1);
    drop(fixture);
    let place = |source: &Path| {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let binary = root.join(Profile::Debug.binary());
        fsio::create_private_dirs(binary.parent().unwrap()).unwrap();
        fs::copy(source, &binary).unwrap();
        (temporary, root)
    };
    let (_consumer, consumer) = place(&origin.binary_path);
    let observed = observe_consumer(&consumer, Profile::Debug, SA).unwrap();
    let owner = LocalOwner {
        lease_epoch: 1,
        owner_nonce: "e".repeat(64),
    };
    let record = materialization_v2(&origin, &observed, &owner);
    validate_materialization_v2(&record, &origin, &observed).unwrap();
    let invalid = OriginError::Materialization;

    let edits: [(&str, fn(&mut Value)); 9] = [
        ("header", |r| r["unknown"] = json!(true)),
        ("header", |r| r["acceptance_eligible"] = json!(true)),
        ("runtime_context_version", |r| {
            r["runtime_context_version"] = json!(2)
        }),
        ("origin", |r| {
            r["origin"]["origin_digest"] = json!(format!("sha256:{}", "0".repeat(64)))
        }),
        ("base_source_generation", |r| {
            r["base_source_generation"] = json!(format!("sha256:{SB}"))
        }),
        ("input_identity", |r| {
            r["input_identity"] = json!(format!("sha256:{SB}"))
        }),
        ("consumer", |r| {
            r["consumer"]["checkout_root"] = json!("/elsewhere")
        }),
        ("local_binary", |r| {
            r["local_binary"]["inode"] = json!(r["local_binary"]["inode"].as_u64().unwrap() + 1)
        }),
        ("publication_owner", |r| {
            r["publication_owner"]["owner_nonce"] = json!("not-a-nonce")
        }),
    ];
    for (reason, edit) in edits {
        let mut changed = record.clone();
        edit(&mut changed);
        assert_eq!(
            validate_materialization_v2(&changed, &origin, &observed),
            Err(invalid(reason)),
            "{reason}"
        );
    }
    // The consumer's HEAD moved after its placement: the record is of
    // another clean base and no longer binds.
    let other_base = observe_consumer(&consumer, Profile::Debug, SB).unwrap();
    assert_eq!(
        validate_materialization_v2(&record, &origin, &other_base),
        Err(invalid("base_source_generation"))
    );
    // The same bytes placed again under a new inode are another placement.
    let binary = consumer.join(Profile::Debug.binary());
    let replacement = binary.with_file_name("replacement");
    fs::copy(&binary, &replacement).unwrap();
    fs::rename(&replacement, &binary).unwrap();
    let replaced = observe_consumer(&consumer, Profile::Debug, SA).unwrap();
    assert_eq!(
        validate_materialization_v2(&record, &origin, &replaced),
        Err(invalid("local_binary"))
    );
    // Other bytes are not the origin's executable.
    let (_tampered, tampered) = place(&origin.binary_path);
    let other = tampered.join(Profile::Debug.binary());
    let mut payload = fs::read(&other).unwrap();
    payload.push(b'\n');
    rewrite(&other, &payload);
    let changed = observe_consumer(&tampered, Profile::Debug, SA).unwrap();
    assert_eq!(
        validate_materialization_v2(
            &materialization_v2(&origin, &changed, &owner),
            &origin,
            &changed
        ),
        Err(invalid("local_binary"))
    );
    // The store's own inode is never a consumer placement.
    let shared = ConsumerObservation {
        binary_device: origin.binary_device,
        binary_inode: origin.binary_inode,
        ..observed.clone()
    };
    assert_eq!(
        validate_materialization_v2(
            &materialization_v2(&origin, &shared, &owner),
            &origin,
            &shared
        ),
        Err(invalid("shares_origin_inode"))
    );
    let linked = tempfile::tempdir().unwrap();
    let linked_root = fs::canonicalize(linked.path()).unwrap();
    let link = linked_root.join(Profile::Debug.binary());
    fsio::create_private_dirs(link.parent().unwrap()).unwrap();
    fs::hard_link(&origin.binary_path, &link).unwrap();
    assert_eq!(
        observe_consumer(&linked_root, Profile::Debug, SA).unwrap_err(),
        invalid("consumer_binary")
    );
    fs::remove_file(&link).unwrap();
    assert!(verify_origin(&origin.dir).is_ok());
}

/// #195 PR2c review (backported to PR2b): an older owner of a checkout (a resumed one, or the
/// cleanup of its failed placement) can neither replace nor release a newer
/// owner's pin; a newer owner takes over, and a checkout replaced at the same
/// path (another inode) is another checkout.
#[test]
fn an_older_owner_cannot_replace_or_release_a_newer_owners_pin() {
    let store = temp_store();
    let fixture = producer(A);
    let origin = published(claim_and_publish(&store.root, &fixture, &inputs(SA)).1);
    let checkout = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(checkout.path()).unwrap();
    let metadata = fs::symlink_metadata(&root).unwrap();
    let pin = |epoch: u64, nonce: char| OriginPin {
        key: origin.key.clone(),
        checkout_root: root.clone(),
        checkout_device: metadata.dev(),
        checkout_inode: metadata.ino(),
        owner: LocalOwner {
            lease_epoch: epoch,
            owner_nonce: nonce.to_string().repeat(64),
        },
    };
    let newer = pin(3, 'c');
    pin_origin(&store.root, &newer).unwrap();
    for older in [pin(2, 'b'), pin(3, 'd')] {
        assert_eq!(
            pin_origin(&store.root, &older).unwrap_err(),
            OriginError::Pin("superseded")
        );
        assert!(!release_pin(&store.root, &older).unwrap());
        assert_eq!(
            read_pin(&store.root, &origin.key, &root).unwrap(),
            Some(newer.clone())
        );
    }
    // The same owner pins again idempotently; a newer one takes over.
    pin_origin(&store.root, &newer).unwrap();
    let newest = pin(4, 'e');
    pin_origin(&store.root, &newest).unwrap();
    assert_eq!(
        read_pin(&store.root, &origin.key, &root).unwrap(),
        Some(newest.clone())
    );
    assert!(!release_pin(&store.root, &newer).unwrap());
    let replaced = OriginPin {
        checkout_inode: metadata.ino() + 1,
        owner: LocalOwner {
            lease_epoch: 1,
            owner_nonce: "f".repeat(64),
        },
        ..newest.clone()
    };
    pin_origin(&store.root, &replaced).unwrap();
    assert!(release_pin(&store.root, &replaced).unwrap());
}
