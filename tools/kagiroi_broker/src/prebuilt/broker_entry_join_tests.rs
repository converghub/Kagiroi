//! #195 R1: the install join of the standard broker entry over a real origin
//! store and its in-flight markers, with concurrent consumers as threads.
//! The exact check is a stand-in for [`find`] (the store holds no real
//! BrokerEntry origin here); placement itself is [`place`]'s own corpus.
//! Not Cargo execution, the real Task path, containment or acceptance
//! evidence.
use super::*;
use crate::prebuilt::prejoin::{
    self, Claimant, JOIN_DEADLINE, JOINED, Joined, Owner, Prekey, TAKEOVER, Wait,
};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Barrier, Mutex};

struct Store {
    _temporary: tempfile::TempDir,
    root: PathBuf,
}
fn store() -> Store {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap().join("store");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    Store {
        _temporary: temporary,
        root,
    }
}
fn prekey() -> Prekey {
    Prekey {
        key: "4".repeat(64),
        summary: json!({"purpose": INSTALL_JOIN_PURPOSE}),
    }
}
fn origin_key() -> OriginKeyV2 {
    OriginKeyV2::recorded(&"5".repeat(64)).unwrap()
}
fn claimant(lane: u64) -> Claimant {
    Claimant {
        owner: Owner::current(lane, &format!("{lane:064x}"), Path::new("/lanes/t")).unwrap(),
        reserving: false,
        deadline_epoch_ms: Some(hostproc::epoch_ms() + 600_000),
    }
}
fn wait_until(ms: u64) -> Wait {
    Wait {
        poll_ms: 20,
        until_epoch_ms: Some(hostproc::epoch_ms() + ms),
        producer_grace_ms: prejoin::PRODUCER_GRACE_MS,
    }
}
fn marker(store: &Path) -> Value {
    let path = store
        .join(prejoin::IN_FLIGHT)
        .join(format!("{}.json", prekey().key));
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// What one consumer did.
#[derive(Debug, PartialEq, Eq)]
enum Did {
    Installed,
    Placed,
    Refused(String),
    Stopped(String),
    Solo,
}

/// One consumer of the join: `published` stands in for the store's
/// publication of the claimant's origin; the claimant installs (`install`
/// says whether its install and producer flight succeed) and records its
/// end with [`finish_install`].
fn consumer(
    store: &Path,
    lane: u64,
    published: &AtomicBool,
    install: &dyn Fn() -> bool,
    wait: &Wait,
) -> (Did, Value) {
    let joined = join_install(
        store,
        &prekey(),
        &claimant(lane),
        wait,
        &mut || Ok(published.load(Ordering::SeqCst).then(origin_key)),
        &|| false,
    );
    let record = joined.record().clone();
    let did = match joined {
        Joined::Build { claim, .. } => {
            let ok = install();
            if ok {
                published.store(true, Ordering::SeqCst);
            }
            let reason = if ok {
                "published"
            } else {
                "lane_broker_install_failed"
            };
            assert!(finish_install(store, &claim, ok, reason).unwrap());
            Did::Installed
        }
        Joined::Decided {
            decided: Ok(key), ..
        } => {
            assert_eq!(key, origin_key());
            Did::Placed
        }
        Joined::Decided {
            decided: Err(reason),
            ..
        } => Did::Refused(reason),
        Joined::Solo { .. } => Did::Solo,
        Joined::Stop { reason, .. } => Did::Stopped(reason),
    };
    (did, record)
}

/// N = 4 lanes that miss at the same time: one installs and publishes, three
/// wait without installing and place its publication.
#[test]
fn four_lanes_that_miss_at_once_install_once_and_place_three_times() {
    let store = store();
    let published = AtomicBool::new(false);
    let installs = AtomicUsize::new(0);
    let barrier = Barrier::new(4);
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for lane in 1..=4u64 {
            let (store, published, installs, barrier, results) =
                (&store.root, &published, &installs, &barrier, &results);
            scope.spawn(move || {
                barrier.wait();
                let install = || {
                    installs.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    true
                };
                let result = consumer(store, lane, published, &install, &wait_until(60_000));
                results.lock().unwrap().push(result);
            });
        }
    });
    let results = results.into_inner().unwrap();
    assert_eq!(installs.load(Ordering::SeqCst), 1, "{results:#?}");
    let built: Vec<_> = results
        .iter()
        .filter(|(d, _)| *d == Did::Installed)
        .collect();
    let placed: Vec<_> = results.iter().filter(|(d, _)| *d == Did::Placed).collect();
    assert_eq!((built.len(), placed.len()), (1, 3), "{results:#?}");
    assert_eq!(built[0].1["outcome"], prejoin::IN_FLIGHT_PRODUCER);
    for (_, record) in &placed {
        assert_eq!(record["outcome"], JOINED, "{record}");
        assert_eq!(record["exact_hit"], true);
        assert_eq!(record["producer"]["generation"], 1);
    }
    let marker = marker(&store.root);
    assert_eq!(marker["state"], prejoin::PUBLISHED);
    assert_eq!(
        marker["terminal"]["detail"]["purpose"],
        INSTALL_JOIN_PURPOSE
    );
}

/// A claimant whose install failed releases exactly one waiter, which
/// installs itself with the failure's reason; the other places that one's
/// publication.
#[test]
fn a_failed_claimant_releases_one_waiter_to_install_with_its_reason() {
    let store = store();
    let published = AtomicBool::new(false);
    let first = join_install(
        &store.root,
        &prekey(),
        &claimant(1),
        &wait_until(60_000),
        &mut || Ok(None),
        &|| false,
    );
    let Joined::Build { claim, .. } = first else {
        panic!("{first:?}")
    };
    let installs = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for lane in 2..=3u64 {
            let (store, published, installs, results) =
                (&store.root, &published, &installs, &results);
            scope.spawn(move || {
                let install = || {
                    installs.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    true
                };
                let result = consumer(store, lane, published, &install, &wait_until(60_000));
                results.lock().unwrap().push(result);
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(installs.load(Ordering::SeqCst), 0, "waiters never install");
        assert!(finish_install(&store.root, &claim, false, "lane_broker_install_failed").unwrap());
    });
    let results = results.into_inner().unwrap();
    assert_eq!(installs.load(Ordering::SeqCst), 1, "{results:#?}");
    let (_, takeover) = results.iter().find(|(d, _)| *d == Did::Installed).unwrap();
    assert_eq!(takeover["outcome"], TAKEOVER);
    assert_eq!(
        takeover["takeover_from"]["reason"],
        "producer_failed:lane_broker_install_failed"
    );
    assert_eq!(takeover["takeover_from"]["generation"], 1);
    assert_eq!(takeover["claim"]["generation"], 2);
    assert!(
        results.iter().any(|(d, _)| *d == Did::Placed),
        "{results:#?}"
    );
    // The fenced first claim can no longer write its end.
    assert!(!finish_install(&store.root, &claim, true, "published").unwrap());
    assert_eq!(marker(&store.root)["generation"], 2);
}

/// A claimant whose end is unknown (no end recorded) keeps its claim: its
/// waiter stops at its deadline without installing, and the marker is the
/// claimant's, unchanged.
#[test]
fn an_unknown_claimant_end_keeps_the_claim_and_the_waiter_stops_without_installing() {
    let store = store();
    let first = join_install(
        &store.root,
        &prekey(),
        &claimant(1),
        &wait_until(60_000),
        &mut || Ok(None),
        &|| false,
    );
    assert!(matches!(first, Joined::Build { .. }));
    let before = marker(&store.root);
    let published = AtomicBool::new(false);
    let install = || panic!("a waiter of an unknown end never installs");
    let (did, record) = consumer(&store.root, 2, &published, &install, &wait_until(300));
    let Did::Stopped(reason) = did else {
        panic!("{did:?}")
    };
    assert!(
        reason.starts_with("prebuilt_origin_join_deadline:own:generation=1"),
        "{reason}"
    );
    assert_eq!(record["outcome"], JOIN_DEADLINE);
    assert_eq!(marker(&store.root), before);
}

/// A publication the exact check refuses (a changed or tampered origin) is
/// a typed refusal: the waiter neither places nor installs.
#[test]
fn a_refused_publication_is_neither_placed_nor_reinstalled() {
    let store = store();
    let first = join_install(
        &store.root,
        &prekey(),
        &claimant(1),
        &wait_until(60_000),
        &mut || Ok(None),
        &|| false,
    );
    let Joined::Build { claim, .. } = first else {
        panic!("{first:?}")
    };
    assert!(finish_install(&store.root, &claim, true, "published").unwrap());
    let joined = join_install(
        &store.root,
        &prekey(),
        &claimant(2),
        &wait_until(60_000),
        &mut || Err(OriginError::Placement("prebuilt_origin_binary_mismatch")),
        &|| panic!("a decided waiter does not wait"),
    );
    let record = joined.record().clone();
    let Joined::Decided {
        decided: Err(reason),
        ..
    } = joined
    else {
        panic!("{joined:?}")
    };
    assert_eq!(
        reason,
        "prebuilt_origin_placement_invalid:prebuilt_origin_binary_mismatch"
    );
    assert_eq!(record["exact_hit"], false);
    assert_eq!(marker(&store.root)["state"], prejoin::PUBLISHED);
}

fn commit(root: &Path, files: &[(&str, &str)]) {
    for (path, body) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    for args in [
        vec!["add", "-A"],
        vec!["commit", "-q", "--allow-empty", "-m", "fixture"],
    ] {
        let status = std::process::Command::new("/usr/bin/git")
            .args(&args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    }
}

/// The install join's key binds the entry contract's source inputs at HEAD,
/// the toolchain and its text under its own purpose: another file of the
/// checkout joins, a changed input or toolchain is another key.
#[test]
fn the_install_prekey_binds_the_source_inputs_and_the_toolchain() {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let status = std::process::Command::new("/usr/bin/git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(status.success());
    commit(
        &root,
        &[
            ("Cargo.toml", "[workspace]\n"),
            ("tools/kagiroi_broker/src/lib.rs", "\n"),
            ("README.md", "readme\n"),
        ],
    );
    let git = Git::new(
        &crate::policy::testing::checkout_policy().policy,
        Path::new("/usr/bin/git"),
    );
    let env: Env = vec![(b"HOME".to_vec(), b"/var/empty".to_vec())];
    let text = json!({"cargo": "cargo 1", "rustc": "rustc 1"});
    let toolchain = crate::prebuilt::tests::toolchain("a");
    let key = |toolchain: &Toolchain, text: &Value| {
        install_prekey(&root, toolchain, text, &env, &git).unwrap()
    };
    let original = key(&toolchain, &text);
    assert_eq!(original.summary["purpose"], INSTALL_JOIN_PURPOSE);
    commit(&root, &[("README.md", "other readme\n")]);
    assert_eq!(
        key(&toolchain, &text).key,
        original.key,
        "a README change joins"
    );
    commit(
        &root,
        &[("tools/kagiroi_broker/src/lib.rs", "// changed\n")],
    );
    let changed = key(&toolchain, &text);
    assert_ne!(changed.key, original.key, "a source input change");
    commit(&root, &[("Cargo.toml", "[workspace]\nmembers = []\n")]);
    assert_ne!(key(&toolchain, &text).key, changed.key, "the manifest");
    let current = key(&toolchain, &text).key;
    assert_ne!(
        key(&crate::prebuilt::tests::toolchain("b"), &text).key,
        current
    );
    assert_ne!(
        key(&toolchain, &json!({"cargo": "cargo 2", "rustc": "rustc 1"})).key,
        current
    );
    // An edit that is not committed is not HEAD: the key is HEAD's (the
    // placement itself refuses a checkout that is not a clean HEAD).
    fs::write(root.join("Cargo.toml"), "dirty\n").unwrap();
    assert_eq!(key(&toolchain, &text).key, current);
}
