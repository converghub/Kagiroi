//! BrokerEntryPlacementV1 refusals that need no published origin. The
//! producer/consumer path over real lanes is the Issue #195 A evidence
//! (`issue195_broker_entry` example); not containment or acceptance evidence.
use super::*;
use crate::policy::testing::checkout_policy;

fn git() -> Git {
    Git::new(&checkout_policy().policy, Path::new("/usr/bin/git"))
}

#[test]
fn broker_entry_profile_is_one_exact_native_producer() {
    let Some(target) = crate::prebuilt::BROKER_ENTRY_TARGET else {
        return;
    };
    let profile = Profile::BrokerEntry;
    assert_eq!(profile.tool(), crate::prebuilt::ToolKind::BrokerEntry);
    assert_eq!(
        profile.binary(),
        format!("out/cargo/{target}/broker-entry/kagiroi-broker")
    );
    let command: Vec<Vec<u8>> = profile
        .command()
        .iter()
        .map(|a| a.as_bytes().to_vec())
        .collect();
    assert_eq!(Profile::detect(&command), Some(profile));
    // The installer's argv is not the producer: no install root, no inline
    // config, no other target or feature.
    for (from, to) in [
        ("build", "install"),
        ("standard-entry", "standard-entry,x"),
        (target, "x86_64-unknown-none"),
        ("broker-entry", "release"),
    ] {
        let changed: Vec<Vec<u8>> = profile
            .command()
            .iter()
            .map(|a| if *a == from { to } else { *a }.as_bytes().to_vec())
            .collect();
        assert_eq!(Profile::detect(&changed), None, "{from}->{to}");
    }
    assert_eq!(
        Profile::from_parts("broker_entry", "broker-entry"),
        Some(profile)
    );
    assert_eq!(Profile::from_parts("broker_entry", "debug"), None);
    assert_eq!(Profile::from_parts("xtask", "broker-entry"), None);
    assert_eq!(
        crate::prebuilt::ToolKind::from_recorded(&json!("broker_entry")),
        Some(crate::prebuilt::ToolKind::BrokerEntry)
    );
    assert_eq!(
        crate::prebuilt::ToolKind::from_recorded(&json!("kagiroi_broker")),
        None
    );
}

#[test]
fn place_refuses_existing_entry_overlap_and_missing_origin_before_any_write() {
    let dir = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(dir.path()).unwrap();
    let consumer = base.join("consumer");
    let store = base.join("store");
    fs::create_dir(&consumer).unwrap();
    fsio::create_private_dirs(&store).unwrap();
    let key = OriginKeyV2::recorded(&"a".repeat(64)).unwrap();
    let owner = LocalOwner {
        lease_epoch: 1,
        owner_nonce: "b".repeat(64),
    };
    let toolchain = crate::prebuilt::tests::toolchain("fixture");
    let env: Env = vec![(b"HOME".to_vec(), b"/var/empty".to_vec())];
    let git = git();
    let text = json!({});
    let request = |store: &Path, consumer: &Path| {
        place(&Request {
            store_root: store,
            key: &key,
            consumer_root: consumer,
            owner: &owner,
            env: &env,
            git: &git,
            toolchain: &toolchain,
            toolchain_text: &text,
        })
    };
    // No origin of the key: a miss, nothing written.
    assert_eq!(
        request(&store, &consumer).unwrap_err(),
        OriginError::Missing
    );
    assert!(!fsio::lexists(&consumer.join("out")));
    // A store inside the consumer, or the consumer inside the store.
    let inner = consumer.join("store");
    fsio::create_private_dirs(&inner).unwrap();
    assert_eq!(
        request(&inner, &consumer).unwrap_err(),
        OriginError::Placement("store_root")
    );
    // An existing entry, lock or record is never replaced.
    let contract = Contract::compiled().unwrap();
    for path in [&contract.entry, &contract.lock, &RECORD.to_string()] {
        let file = consumer.join(path);
        fsio::create_private_dirs(file.parent().unwrap()).unwrap();
        fs::write(&file, b"x").unwrap();
        assert_eq!(
            request(&store, &consumer).unwrap_err(),
            OriginError::Placement("consumer_output_exists")
        );
        fs::remove_file(&file).unwrap();
    }
    // An install root that is a link to another checkout.
    fs::remove_dir_all(consumer.join("out/broker")).unwrap();
    let other = base.join("other");
    fsio::create_private_dirs(&other).unwrap();
    std::os::unix::fs::symlink(&other, consumer.join("out/broker")).unwrap();
    assert_eq!(
        request(&store, &consumer).unwrap_err(),
        OriginError::Placement("consumer_install_root")
    );
    // A non-canonical consumer path.
    assert_eq!(
        request(&store, &base.join("consumer/../consumer")).unwrap_err(),
        OriginError::Placement("consumer_checkout")
    );
}

#[test]
fn retire_and_verify_need_the_exact_sealed_record() {
    let dir = tempfile::tempdir().unwrap();
    let consumer = fs::canonicalize(dir.path()).unwrap();
    assert_eq!(
        verify(&consumer).unwrap_err(),
        OriginError::Placement("record")
    );
    assert_eq!(
        retire(&consumer).unwrap_err(),
        OriginError::Placement("record")
    );
    let record = consumer.join(RECORD);
    fsio::create_private_dirs(record.parent().unwrap()).unwrap();
    create_file(&record, b"{\"schema\":\"other\"}\n", 0o600).unwrap();
    assert_eq!(
        retire(&consumer).unwrap_err(),
        OriginError::Placement("record")
    );
    assert!(fsio::lexists(&record));
}
