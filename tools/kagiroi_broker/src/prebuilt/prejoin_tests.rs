//! PrebuiltXtaskOriginPrejoinV1 over real v1 producers (the publisher of
//! `prebuilt_tests.rs`), a real origin store, real Git checkouts in
//! temporary directories and concurrent producer flights as threads (one
//! process: liveness of a stopped producer is a real child process that is
//! killed). Not Cargo execution, the shared execution path of real Tasks,
//! containment or acceptance evidence.
use super::*;
use crate::policy::testing::checkout_policy;
use crate::prebuilt::Profile;
use crate::prebuilt::origin::LocalOwner;
use crate::prebuilt::route::{self, CONFIG, PUBLISHED as ROUTE_PUBLISHED, config_bytes};
use crate::prebuilt::tests::{A, Fixture, SEMANTIC_ENV, toolchain, write_sources};
use crate::sourcegen;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Barrier, Mutex};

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
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}
fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}
fn env() -> Env {
    vec![(b"HOME".to_vec(), b"/var/empty".to_vec())]
}
/// The fixture's workspace package directories ([`graph`] of the fixture).
fn packages() -> Vec<String> {
    vec!["src".to_string()]
}
/// A waiter whose own limit is a minute away.
fn wait_fast() -> Wait {
    wait_until(60_000)
}
/// A waiter whose own limit is `ms` away.
fn wait_until(ms: u64) -> Wait {
    Wait {
        poll_ms: 20,
        until_epoch_ms: Some(hostproc::epoch_ms() + ms),
        producer_grace_ms: PRODUCER_GRACE_MS,
    }
}
/// A claimant whose permitted deadline is ten minutes away.
fn claimant(owner: Owner, reserving: bool) -> Claimant {
    Claimant {
        owner,
        reserving,
        deadline_epoch_ms: Some(hostproc::epoch_ms() + 600_000),
    }
}

struct Store {
    _temporary: tempfile::TempDir,
    root: PathBuf,
}
fn store() -> Store {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap().join("store");
    fs::create_dir(&root).unwrap();
    set_mode(&root, 0o700);
    Store {
        _temporary: temporary,
        root,
    }
}

/// A Git checkout opted into `store`: `src/main.rs` is `main`, `docs/goal.md`
/// (outside every package) is `goal`, `README.md` is `readme`.
struct Checkout {
    _temporary: tempfile::TempDir,
    root: PathBuf,
}
fn checkout(store: &Path, main: &str, goal: &str, readme: &str) -> Checkout {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap().join("checkout");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("src/main.rs"), main).unwrap();
    fs::write(root.join("docs/goal.md"), goal).unwrap();
    fs::write(root.join("README.md"), readme).unwrap();
    write_sources(&root);
    run_git(&root, &["init", "-q"]);
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-q", "-m", "fixture"]);
    let path = root.join(CONFIG);
    fsio::create_private_dirs(path.parent().unwrap()).unwrap();
    fs::write(&path, config_bytes(store)).unwrap();
    set_mode(&path, 0o600);
    Checkout {
        _temporary: temporary,
        root,
    }
}
fn planned(root: &Path) -> Planned {
    let base = sourcegen::clean_head_generation(&git(), root).unwrap();
    route::plan(
        root,
        "authority-free-local-diagnostic",
        &base,
        SEMANTIC_ENV,
        Ok(&toolchain("a")),
        Profile::Debug,
        || Ok(base.clone()),
    )
    .unwrap()
    .unwrap()
}
fn local_owner(root: &Path, epoch: u64) -> (PathBuf, LocalOwner) {
    let owner = LocalOwner {
        lease_epoch: epoch,
        owner_nonce: format!("{:064x}", 0xbeef + epoch),
    };
    let dir = root
        .join("out/run/build-broker/owner-artifacts-v2")
        .join("d".repeat(64))
        .join(format!("{epoch}.{}", owner.owner_nonce));
    fsio::create_private_dirs(&dir).unwrap();
    (dir, owner)
}
fn owner(root: &Path, epoch: u64) -> Owner {
    Owner::current(epoch, &format!("{:064x}", 0xbeef + epoch), root).unwrap()
}
fn key(root: &Path) -> Prekey {
    prekey(&planned(root), root, &packages(), &env(), &git()).unwrap()
}

/// The v1 build of a producer flight in `root`, then its publication. With
/// `goal`, the build also read `docs/goal.md` (an `include_str!` outside the
/// packages, recorded by its dep-info).
fn build_and_publish(root: &Path, goal: bool) -> (&'static str, Value) {
    let mut fixture = Fixture::at(root);
    fixture.produce(A, &"1".repeat(64), &toolchain("a"));
    if goal {
        let binary = root.join(Profile::Debug.binary());
        let line = format!(
            "{}: {} {}\n",
            binary.display(),
            root.join("src/main.rs").display(),
            root.join("docs/goal.md").display()
        );
        for path in [
            root.join(identity::depinfo_path(Profile::Debug)),
            root.join("out/cargo/debug/deps/xtask-00000000000000a1.d"),
        ] {
            fs::write(path, &line).unwrap();
        }
    }
    route::publish(&planned(root), root, &env(), &git())
}

/// One producer flight's route and join phase, as `decide_origin_route`
/// and `publish_origin_route` run it.
#[derive(Debug, PartialEq, Eq)]
enum Flight {
    Built(&'static str),
    Placed,
    Unclaimed(String),
    Stopped(String),
}
/// Points the fixture can observe without changing the production join protocol.
#[derive(Copy, Clone, PartialEq, Eq)]
enum FlightProgress {
    Claimed,
    Waiting,
}

fn flight(store: &Path, root: &Path, epoch: u64, wait: &Wait, goal: bool) -> (Flight, Value) {
    flight_with(store, root, epoch, wait, goal, None)
}
/// Simulate the host admission delay for a managed producer. Only the
/// claimant can ask for admission before marking its build started.
fn flight_with(
    store: &Path,
    root: &Path,
    epoch: u64,
    wait: &Wait,
    goal: bool,
    admit: Option<&dyn Fn(&Claim)>,
) -> (Flight, Value) {
    flight_observed(store, root, epoch, wait, goal, admit, |event| {
        // Other concurrency fixtures model a build long enough for their waiters to join.
        if event == FlightProgress::Claimed {
            std::thread::sleep(Duration::from_secs(1));
        }
    })
}

fn flight_observed(
    store: &Path,
    root: &Path,
    epoch: u64,
    wait: &Wait,
    goal: bool,
    admit: Option<&dyn Fn(&Claim)>,
    progress: impl Fn(FlightProgress),
) -> (Flight, Value) {
    let planned = planned(root);
    let (owner_root, local) = local_owner(root, epoch);
    let mut check = || {
        route::decide(
            &planned,
            root,
            &owner_root,
            &local,
            &env(),
            &git(),
            &mut || Ok(()),
        )
    };
    if let Decision::Placed(_) = check().decision {
        return (Flight::Placed, Value::Null);
    }
    let prekey = prekey(&planned, root, &packages(), &env(), &git()).unwrap();
    match join(
        store,
        &prekey,
        &claimant(owner(root, epoch), admit.is_some()),
        wait,
        &mut check,
        &|| {
            // join reaches this callback only after observing a running marker.
            progress(FlightProgress::Waiting);
            false
        },
    ) {
        Joined::Build { claim, record } => {
            if let Some(admit) = admit {
                admit(&claim);
                assert!(started(store, &claim).unwrap());
            }
            progress(FlightProgress::Claimed);
            let (route, detail) = build_and_publish(root, goal);
            let state = if route == ROUTE_PUBLISHED {
                PUBLISHED
            } else {
                FAILED
            };
            assert!(
                finish(
                    store,
                    &claim,
                    state,
                    json!({"route": route, "detail": detail})
                )
                .unwrap()
            );
            (Flight::Built(route), record)
        }
        Joined::Decided { decided, record } => match decided.decision {
            Decision::Placed(_) => (Flight::Placed, record),
            other => panic!("joined and refused: {other:?} {record}"),
        },
        Joined::Solo { record } => (
            Flight::Unclaimed(record["reason"].as_str().unwrap_or("").into()),
            record,
        ),
        Joined::Stop { reason, record } => (Flight::Stopped(reason), record),
    }
}

#[test]
fn the_graph_is_the_path_packages_of_xtask_normal_and_build_dependencies() {
    let root = Path::new("/w");
    let package = |id: &str, name: &str, source: Value, dir: &str| json!({"id": id, "name": name, "source": source, "manifest_path": format!("{dir}/Cargo.toml")});
    let dep = |pkg: &str, kinds: Value| json!({"pkg": pkg, "dep_kinds": kinds});
    let normal = json!([{"kind": null, "target": null}]);
    let metadata = json!({
        "packages": [
            package("x", "xtask", Value::Null, "/w/xtask"),
            package("a", "lib_a", Value::Null, "/w/crates/a"),
            package("b", "dev_only", Value::Null, "/w/crates/b"),
            package("c", "build_dep", Value::Null, "/w/tools/c"),
            package("d", "deep", Value::Null, "/w/crates/d"),
            package("r", "serde", json!("registry+https://github.com/rust-lang/crates.io-index"), "/home/.cargo/registry/serde"),
            package("u", "unrelated", Value::Null, "/w/apps/u"),
        ],
        "workspace_members": ["x", "a", "b", "c", "d", "u"],
        "resolve": {"nodes": [
            {"id": "x", "deps": [dep("a", normal.clone()), dep("b", json!([{"kind": "dev", "target": null}])),
                                 dep("c", json!([{"kind": "build", "target": null}])), dep("r", normal.clone())]},
            {"id": "a", "deps": [dep("d", json!([{"kind": "dev", "target": null}, {"kind": null, "target": "cfg(unix)"}]))]},
            {"id": "b", "deps": [dep("u", normal.clone())]},
            {"id": "c", "deps": []}, {"id": "d", "deps": []}, {"id": "r", "deps": []}, {"id": "u", "deps": []},
        ]},
    });
    let bytes = serde_json::to_vec(&metadata).unwrap();
    assert_eq!(
        graph(root, &bytes, Profile::Debug).unwrap(),
        vec!["crates/a", "crates/d", "tools/c", "xtask"]
    );
    let mut controller = metadata.clone();
    controller["packages"].as_array_mut().unwrap().push(package(
        "controller",
        "kagiroi_dev_controller",
        Value::Null,
        "/w/tools/kagiroi_dev_controller",
    ));
    controller["workspace_members"]
        .as_array_mut()
        .unwrap()
        .push(json!("controller"));
    controller["resolve"]["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"controller", "deps":[dep("a", normal.clone())]}));
    assert_eq!(
        graph(
            root,
            &serde_json::to_vec(&controller).unwrap(),
            Profile::ControllerDebug
        )
        .unwrap(),
        vec![
            "crates/a",
            "crates/d",
            "tools/kagiroi_dev_controller",
            "xtask"
        ]
    );
    // A path package outside the checkout cannot be hashed in place.
    let mut outside = metadata.clone();
    outside["packages"][1]["manifest_path"] = json!("/elsewhere/a/Cargo.toml");
    assert_eq!(
        graph(root, &serde_json::to_vec(&outside).unwrap(), Profile::Debug).unwrap_err(),
        "prejoin_package_outside_checkout:lib_a"
    );
    let mut no_xtask = metadata;
    no_xtask["packages"][0]["name"] = json!("other");
    assert_eq!(
        graph(
            root,
            &serde_json::to_vec(&no_xtask).unwrap(),
            Profile::Debug
        )
        .unwrap_err(),
        "prejoin_metadata_invalid:xtask_member"
    );
}

/// The pre-build key binds the packages' tracked files, the fixed files and
/// what the newest origin's build read outside the packages; a change
/// elsewhere (a README) keeps the key, so such a Task joins.
#[test]
fn the_prekey_binds_what_could_change_the_build_and_nothing_else() {
    let store = store();
    let first = checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n");
    let same = checkout(&store.root, "fn main() {}\n", "goal\n", "other readme\n");
    let original = key(&first.root);
    assert_eq!(key(&same.root).key, original.key, "a README change joins");
    let mut seen = BTreeSet::from([original.key.clone()]);
    let mut changed = |label: &str, root: &Path| {
        assert!(seen.insert(key(root).key), "{label} did not change the key");
    };
    fs::write(first.root.join("src/main.rs"), "fn main() { 1; }\n").unwrap();
    changed("a package file", &first.root);
    fs::write(first.root.join("src/new.rs"), "\n").unwrap();
    run_git(&first.root, &["add", "-A"]);
    changed("a new tracked package file", &first.root);
    fs::write(first.root.join("Cargo.lock"), "version = 4\n# other\n").unwrap();
    changed("the lock file", &first.root);
    // No origin read docs/goal.md yet: it is not bound (a joiner whose goal
    // differs waits and then misses the exact check).
    let goal = checkout(&store.root, "fn main() {}\n", "other goal\n", "readme\n");
    assert_eq!(key(&goal.root).key, original.key);
    // Once an origin whose build read it is published, it is bound.
    let producer = checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n");
    assert_eq!(build_and_publish(&producer.root, true).0, ROUTE_PUBLISHED);
    let bound = key(&goal.root);
    assert_ne!(bound.key, original.key);
    assert_eq!(bound.summary["origin_files_outside_packages"], 1);
    assert_ne!(key(&same.root).key, bound.key);
    // Another toolchain is another key.
    let mut other = planned(&same.root);
    other.toolchain = toolchain("b");
    assert_ne!(
        prekey(&other, &same.root, &packages(), &env(), &git())
            .unwrap()
            .key,
        key(&same.root).key
    );
}

/// N = 4 producer flights of one pre-build key at the same time: exactly one
/// builds, three join it and place its origin after the exact check; a
/// flight of another key at the same time builds independently.
#[test]
fn concurrent_producers_of_one_key_build_once_and_the_others_join() {
    let store = store();
    let checkouts: Vec<Checkout> = (0..4)
        .map(|_| checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n"))
        .collect();
    let other = checkout(
        &store.root,
        "fn main() { other(); }\n",
        "goal\n",
        "readme\n",
    );
    assert_eq!(key(&checkouts[0].root).key, key(&checkouts[3].root).key);
    assert_ne!(key(&checkouts[0].root).key, key(&other.root).key);
    let barrier = Barrier::new(5);
    let builds = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for (index, root) in checkouts
            .iter()
            .map(|c| &c.root)
            .chain([&other.root])
            .enumerate()
        {
            let (store, barrier, builds, results) = (&store.root, &barrier, &builds, &results);
            scope.spawn(move || {
                barrier.wait();
                let (flight, record) = flight(store, root, index as u64 + 1, &wait_fast(), false);
                if matches!(flight, Flight::Built(_)) {
                    builds.fetch_add(1, Ordering::SeqCst);
                }
                results.lock().unwrap().push((index, flight, record));
            });
        }
    });
    let results = results.into_inner().unwrap();
    assert_eq!(builds.load(Ordering::SeqCst), 2, "{results:#?}");
    let same_key: Vec<_> = results.iter().filter(|(i, _, _)| *i < 4).collect();
    let built: Vec<_> = same_key
        .iter()
        .filter(|(_, f, _)| *f == Flight::Built(ROUTE_PUBLISHED))
        .collect();
    assert_eq!(built.len(), 1, "{results:#?}");
    assert_eq!(built[0].2["outcome"], IN_FLIGHT_PRODUCER);
    let producer_generation = built[0].2["claim"]["generation"].clone();
    let joined: Vec<_> = same_key
        .iter()
        .filter(|(_, f, _)| *f == Flight::Placed)
        .collect();
    assert_eq!(joined.len(), 3, "{results:#?}");
    for (_, _, record) in &joined {
        assert_eq!(record["outcome"], JOINED, "{record}");
        assert_eq!(record["exact_hit"], true);
        assert_eq!(record["producer"]["generation"], producer_generation);
        assert!(record["waited_ms"].as_u64().is_some());
    }
    let (_, other_flight, other_record) = results.iter().find(|(i, _, _)| *i == 4).unwrap();
    assert_eq!(*other_flight, Flight::Built(ROUTE_PUBLISHED));
    assert_eq!(other_record["outcome"], IN_FLIGHT_PRODUCER);
    // Both keys' markers are terminal and published.
    for root in [&checkouts[0].root, &other.root] {
        let marker = origin::locked(&store.root, |s| read_marker(s, &key(root).key))
            .unwrap()
            .unwrap();
        assert_eq!(marker.state, PUBLISHED);
    }
}

/// Broker death alone retains the claim. A confirmed terminal transition
/// allows exactly one waiter to take over and build; the others join it.
#[test]
fn a_dead_broker_keeps_its_claim_until_confirmed_closure_then_one_waiter_takes_over() {
    let store = store();
    let checkouts: Vec<Checkout> = (0..3)
        .map(|_| checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n"))
        .collect();
    let prekey = key(&checkouts[0].root);
    // The killed producer: a real process whose start token is recorded.
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    let dead = Owner {
        pid: i64::from(pid),
        start_token: hostproc::pid_identity(pid).unwrap(),
        ..owner(&checkouts[0].root, 99)
    };
    let first = origin::locked(&store.root, |s| {
        claim(s, &prekey.key, &claimant(dead.clone(), false), None)
    })
    .unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    // PID death is not a child-exit witness. Even with spare capacity no
    // follower asks for a reservation, builds, or replaces the claim.
    let before = fs::read(
        store
            .root
            .join(IN_FLIGHT)
            .join(format!("{}.json", prekey.key)),
    )
    .unwrap();
    for (index, c) in checkouts.iter().enumerate() {
        let (outcome, record) = flight_with(
            &store.root,
            &c.root,
            index as u64 + 1,
            &wait_until(100),
            false,
            Some(&|_| panic!("follower asked for host RAM")),
        );
        assert!(matches!(outcome, Flight::Stopped(_)), "{outcome:?}");
        assert_eq!(record["outcome"], JOIN_DEADLINE);
        assert!(!c.root.join(Profile::Debug.binary()).exists());
    }
    assert_eq!(
        fs::read(
            store
                .root
                .join(IN_FLIGHT)
                .join(format!("{}.json", prekey.key))
        )
        .unwrap(),
        before
    );
    // This store-level test models the confirmed terminal transition. The
    // Flight lifecycle regression separately exercises actual recovery.
    assert!(
        finish(
            &store.root,
            &first,
            FAILED,
            json!({"reason":"confirmed_closure"})
        )
        .unwrap()
    );
    let barrier = Barrier::new(3);
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for (index, c) in checkouts.iter().enumerate() {
            let (store, barrier, results) = (&store.root, &barrier, &results);
            scope.spawn(move || {
                barrier.wait();
                let outcome = flight(store, &c.root, index as u64 + 1, &wait_fast(), false);
                results.lock().unwrap().push(outcome);
            });
        }
    });
    let results = results.into_inner().unwrap();
    let takeovers: Vec<_> = results
        .iter()
        .filter(|(_, r)| r["outcome"] == TAKEOVER)
        .collect();
    assert_eq!(takeovers.len(), 1, "{results:#?}");
    assert_eq!(takeovers[0].0, Flight::Built(ROUTE_PUBLISHED));
    assert_eq!(
        takeovers[0].1["takeover_from"],
        json!({"generation": first.generation, "state": FAILED, "reason": "producer_failed:confirmed_closure"})
    );
    assert_eq!(takeovers[0].1["claim"]["generation"], first.generation + 1);
    let joined: Vec<_> = results
        .iter()
        .filter(|(f, _)| *f == Flight::Placed)
        .collect();
    assert_eq!(joined.len(), 2, "{results:#?}");
    for (_, record) in joined {
        assert_eq!(record["outcome"], JOINED);
        assert_eq!(record["exact_hit"], true);
    }
    // The killed producer's claim is fenced: its terminal record is refused.
    assert!(!finish(&store.root, &first, FAILED, json!({})).unwrap());
}

/// Another boot session is insufficient closure evidence. Only a confirmed
/// failure allows takeover, and the generation/nonce still fence old owners.
#[test]
fn another_boot_session_keeps_the_claim_and_only_a_confirmed_failure_is_taken_over() {
    let store = store();
    let c = checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n");
    let prekey = key(&c.root);
    let stale = Owner {
        boot_session: "another-boot".into(),
        ..owner(&c.root, 50)
    };
    let first = origin::locked(&store.root, |s| {
        claim(s, &prekey.key, &claimant(stale.clone(), false), None)
    })
    .unwrap();
    let (outcome, record) = flight(&store.root, &c.root, 51, &wait_until(100), false);
    assert!(matches!(outcome, Flight::Stopped(_)), "{outcome:?}");
    assert_eq!(record["outcome"], JOIN_DEADLINE);
    assert!(
        finish(
            &store.root,
            &first,
            FAILED,
            json!({"reason":"confirmed_closure"})
        )
        .unwrap()
    );
    let joined = join(
        &store.root,
        &prekey,
        &claimant(owner(&c.root, 51), false),
        &wait_fast(),
        &mut || Decided {
            decision: Decision::Miss { compared: 0 },
            elapsed_ms: 0,
        },
        &|| false,
    );
    let Joined::Build {
        claim: second,
        record,
    } = joined
    else {
        panic!("taken over: {joined:?}");
    };
    assert_eq!(record["outcome"], TAKEOVER);
    assert_eq!(
        record["takeover_from"]["reason"],
        "producer_failed:confirmed_closure"
    );
    assert!(!finish(&store.root, &first, PUBLISHED, json!({})).unwrap());
    assert!(
        finish(
            &store.root,
            &second,
            FAILED,
            json!({"reason": "child_exit_101"})
        )
        .unwrap()
    );
    assert!(!finish(&store.root, &second, PUBLISHED, json!({})).unwrap());
    let joined = join(
        &store.root,
        &prekey,
        &claimant(owner(&c.root, 52), false),
        &wait_fast(),
        &mut || Decided {
            decision: Decision::Miss { compared: 0 },
            elapsed_ms: 0,
        },
        &|| false,
    );
    let Joined::Build {
        claim: third,
        record,
    } = joined
    else {
        panic!("taken over: {joined:?}");
    };
    assert_eq!(
        record["takeover_from"]["reason"],
        "producer_failed:child_exit_101"
    );
    assert_eq!(third.generation, 3);
}

/// A waiter never becomes a second producer while the producer runs: three
/// followers of a live owner whose own deadline comes first stop with the
/// typed reason, ask for no reservation and build nothing, and the owner's
/// claim is untouched; a producer past its own permitted deadline (and its
/// grace) is not waited for either, and still not duplicated; an interrupt
/// or a lost owner stops a wait the same way.
#[test]
fn a_live_owner_past_the_waiters_deadline_is_never_duplicated() {
    let store = store();
    let owner_checkout = checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n");
    let followers: Vec<Checkout> = (0..3)
        .map(|_| checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n"))
        .collect();
    let prekey = key(&owner_checkout.root);
    // The live owner (this process), building, with ten minutes to go.
    let first = origin::locked(&store.root, |s| {
        claim(
            s,
            &prekey.key,
            &claimant(owner(&owner_checkout.root, 90), false),
            None,
        )
    })
    .unwrap();
    let barrier = Barrier::new(followers.len());
    let results = Mutex::new(Vec::new());
    let started = hostproc::monotonic_ms();
    std::thread::scope(|scope| {
        for (index, follower) in followers.iter().enumerate() {
            let (store, barrier, results) = (&store.root, &barrier, &results);
            scope.spawn(move || {
                barrier.wait();
                let outcome = flight_with(
                    store,
                    &follower.root,
                    index as u64 + 1,
                    &wait_until(400),
                    false,
                    Some(&|_| panic!("follower asked for host RAM")),
                );
                results.lock().unwrap().push(outcome);
            });
        }
    });
    let results = results.into_inner().unwrap();
    assert!(hostproc::monotonic_ms() - started >= 300);
    for (flight, record) in &results {
        let Flight::Stopped(reason) = flight else {
            panic!("a follower built or placed: {results:#?}");
        };
        assert!(
            reason.starts_with("prebuilt_origin_join_deadline:own:generation=1:"),
            "{reason}"
        );
        assert_eq!(record["outcome"], JOIN_DEADLINE);
        assert_eq!(record["producer"]["generation"], 1);
    }
    // No follower asked for a reservation; the owner's claim is as it was.
    let marker = origin::locked(&store.root, |s| read_marker(s, &prekey.key))
        .unwrap()
        .unwrap();
    assert_eq!(
        (marker.claim.clone(), marker.state.as_str()),
        (first.clone(), BUILDING)
    );

    // A producer past its permitted deadline and its grace, still running:
    // the waiter does not wait, and does not build either.
    let late_checkout = checkout(&store.root, "fn main() { late(); }\n", "goal\n", "readme\n");
    let late_key = key(&late_checkout.root);
    let mut overran = claimant(owner(&late_checkout.root, 91), false);
    overran.deadline_epoch_ms = Some(hostproc::epoch_ms() - PRODUCER_GRACE_MS - 1_000);
    origin::locked(&store.root, |s| claim(s, &late_key.key, &overran, None)).unwrap();
    let miss = || Decided {
        decision: Decision::Miss { compared: 0 },
        elapsed_ms: 0,
    };
    let stopped = join(
        &store.root,
        &late_key,
        &claimant(owner(&late_checkout.root, 92), false),
        &wait_fast(),
        &mut || miss(),
        &|| false,
    );
    let Joined::Stop { reason, .. } = &stopped else {
        panic!("not duplicated: {stopped:?}");
    };
    assert!(
        reason.starts_with("prebuilt_origin_join_deadline:producer:"),
        "{reason}"
    );
    // An interrupt (or a lost owner) ends the wait without a build.
    let interrupted = join(
        &store.root,
        &prekey,
        &claimant(owner(&owner_checkout.root, 93), false),
        &wait_fast(),
        &mut || miss(),
        &|| true,
    );
    assert!(
        matches!(&interrupted, Joined::Stop { reason, .. } if reason == "prebuilt_origin_join_stopped")
    );
    assert_eq!(interrupted.record()["outcome"], STOPPED);
    assert!(finish(&store.root, &first, PUBLISHED, json!({})).unwrap());
}

fn supervised(exit_code: i32) -> supervise::Supervised {
    let now = supervise::Sample::now();
    supervise::Supervised {
        pid: 4242,
        start_token: "f".repeat(64),
        spawned: true,
        spawn_error: None,
        exit_code,
        timed_out: false,
        interrupted_by: None,
        started: now,
        launched: Some(now),
        exited: Some(now),
        finished: now,
        started_epoch_secs: 0,
        finished_epoch_secs: 0,
        session_members_terminated: 0,
        surviving_members: vec![],
        cleanup_error: None,
        output: None,
    }
}

/// The `cargo metadata` child is classified by how it ended: only a
/// confirmed end (exited, or stopped at its timeout, its session drained;
/// or never started) is a failure after which the flight may build alone;
/// members left in its session or a cleanup that could not be observed are
/// an unknown end (exit 0 included) that stops the flight before its build,
/// recorded with the run; an interrupt is the flight's own.
#[test]
fn a_metadata_end_that_cannot_be_confirmed_never_lets_the_flight_build() {
    assert!(classify(&supervised(0)).is_none());
    let failed = |run: supervise::Supervised| match classify(&run) {
        Some(Metadata::Failed(reason)) => reason,
        other => panic!("a confirmed failure: {other:?}"),
    };
    assert_eq!(failed(supervised(101)), "prejoin_metadata_failed:exit_101");
    let mut timed_out = supervised(137);
    timed_out.timed_out = true;
    assert_eq!(failed(timed_out), "prejoin_metadata_failed:timed_out");
    let mut never = supervised(127);
    never.spawned = false;
    assert_eq!(failed(never), "prejoin_metadata_failed:not_started");
    // Survivors or an unobserved cleanup: not confirmed, whatever the exit.
    for (survivors, error) in [
        (vec![4243], None),
        (vec![], Some("drain_unobserved".to_string())),
    ] {
        let mut unknown = supervised(0);
        unknown.surviving_members = survivors.clone();
        unknown.cleanup_error = error.clone();
        let Some(Metadata::EndUnknown { reason, run }) = classify(&unknown) else {
            panic!("an unknown end");
        };
        assert_eq!(
            reason,
            format!(
                "prebuilt_origin_join_metadata_end_unknown:survivors={}:cleanup_error={}",
                survivors.len(),
                error.is_some()
            )
        );
        let record = metadata_record(&reason, &run);
        assert_eq!(record["build_started"], false);
        assert_eq!(record["cleanup_complete"], false);
        assert_eq!(record["surviving_members"], json!(survivors));
        assert_eq!(record["acceptance_eligible"], false);
    }
    let mut interrupted = supervised(130);
    interrupted.interrupted_by = Some(libc::SIGINT);
    assert!(matches!(
        classify(&interrupted),
        Some(Metadata::Interrupted { .. })
    ));
    interrupted.surviving_members = vec![4244];
    assert!(matches!(
        classify(&interrupted),
        Some(Metadata::EndUnknown { .. })
    ));
    let mut missing_exit = supervised(0);
    missing_exit.exited = None;
    assert!(matches!(
        classify(&missing_exit),
        Some(Metadata::EndUnknown { .. })
    ));
}

/// A joiner whose own build reads something the pre-build key did not bind
/// (docs/goal.md before any origin listed it): it waits for the producer,
/// its exact check then misses, and it takes the key over and builds
/// itself; nothing it did not hash in its own checkout is placed.
#[test]
fn a_joiner_whose_exact_check_misses_after_joining_builds_itself() {
    exact_miss_after_claim(false);
}

#[test]
fn a_producer_delayed_until_its_joiner_is_ready_still_claims_first() {
    exact_miss_after_claim(true);
}

fn exact_miss_after_claim(delay_producer: bool) {
    use std::sync::{Once, mpsc};
    const DEADLINE: Duration = Duration::from_secs(60);
    let store = store();
    let producer = checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n");
    let joiner = checkout(&store.root, "fn main() {}\n", "other goal\n", "readme\n");
    assert_eq!(key(&producer.root).key, key(&joiner.root).key);
    let (ready, joiner_ready) = mpsc::channel();
    let (claimed, producer_claimed) = mpsc::channel();
    let (observed, joiner_waiting) = mpsc::channel();
    let store_root = &store.root;
    let ((flight_p, record_p), (flight_j, record_j)) = std::thread::scope(|scope| {
        let first = scope.spawn(move || {
            if delay_producer {
                joiner_ready
                    .recv_timeout(DEADLINE)
                    .expect("joiner was not ready");
            }
            flight_observed(
                store_root,
                &producer.root,
                1,
                &wait_fast(),
                true,
                None,
                |event| {
                    if event == FlightProgress::Claimed {
                        claimed.send(()).unwrap();
                        joiner_waiting
                            .recv_timeout(DEADLINE)
                            .expect("joiner did not observe the running claim");
                    }
                },
            )
        });
        if delay_producer {
            ready.send(()).unwrap();
        }
        producer_claimed
            .recv_timeout(DEADLINE)
            .expect("producer did not claim the key");
        let first_wait = Once::new();
        let second = flight_observed(
            store_root,
            &joiner.root,
            2,
            &wait_fast(),
            true,
            None,
            move |event| {
                if event == FlightProgress::Waiting {
                    first_wait.call_once(|| observed.send(()).unwrap());
                }
            },
        );
        (first.join().unwrap(), second)
    });
    assert_eq!(flight_p, Flight::Built(ROUTE_PUBLISHED), "{record_p}");
    assert_eq!(record_p["outcome"], IN_FLIGHT_PRODUCER);
    assert_eq!(flight_j, Flight::Built(ROUTE_PUBLISHED), "{record_j}");
    assert_eq!(record_j["outcome"], TAKEOVER);
    assert_eq!(record_j["exact_hit"], false);
    assert_eq!(
        record_j["takeover_from"]["reason"],
        "exact_miss_after_publication"
    );
    assert_eq!(record_j["producer"]["generation"], 1);
    // Two origins now: one per input identity.
    assert_eq!(published(&store.root).len(), 2);
}

/// A producer whose build is unshareable releases its waiters: they build on
/// their own (nothing could be placed), and a later flight does not wait.
#[test]
fn an_unshareable_producer_releases_its_waiters() {
    let store = store();
    let c = checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n");
    let prekey = key(&c.root);
    let first = origin::locked(&store.root, |s| {
        claim(
            s,
            &prekey.key,
            &claimant(owner(&c.root, 70).clone(), false),
            None,
        )
    })
    .unwrap();
    let miss = || Decided {
        decision: Decision::Miss { compared: 0 },
        elapsed_ms: 0,
    };
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| {
            join(
                &store.root,
                &prekey,
                &claimant(owner(&c.root, 71), false),
                &wait_fast(),
                &mut || miss(),
                &|| false,
            )
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            finish(
                &store.root,
                &first,
                UNSHAREABLE,
                json!({"reason": "location_dependent_env:CARGO_MANIFEST_DIR"})
            )
            .unwrap()
        );
        let joined = waiter.join().unwrap();
        let Joined::Solo { record } = joined else {
            panic!("released: {joined:?}");
        };
        assert_eq!(record["outcome"], JOINED);
        assert_eq!(record["exact_hit"], false);
        assert_eq!(
            record["reason"],
            "prebuilt_origin_join_producer_unshareable"
        );
    });
    let later = join(
        &store.root,
        &prekey,
        &claimant(owner(&c.root, 72), false),
        &wait_fast(),
        &mut || miss(),
        &|| false,
    );
    assert_eq!(later.record()["outcome"], UNJOINED);
}

/// The marker is exactly its recorded form; another form is a store
/// failure, and the flight stops without a build.
#[test]
fn a_tampered_marker_is_refused_and_the_flight_stops_without_a_build() {
    let store = store();
    let c = checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n");
    let prekey = key(&c.root);
    origin::locked(&store.root, |s| {
        claim(
            s,
            &prekey.key,
            &claimant(owner(&c.root, 80).clone(), false),
            None,
        )
    })
    .unwrap();
    let path = marker_path(&store.root, &prekey.key);
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, [bytes.as_slice(), b" "].concat()).unwrap();
    let joined = join(
        &store.root,
        &prekey,
        &claimant(owner(&c.root, 81), false),
        &wait_fast(),
        &mut || Decided {
            decision: Decision::Miss { compared: 0 },
            elapsed_ms: 0,
        },
        &|| false,
    );
    // Nothing is known about a producer of the key: no second build.
    assert!(matches!(joined, Joined::Stop { .. }), "{joined:?}");
    assert_eq!(joined.record()["outcome"], STOPPED);
    assert_eq!(
        joined.record()["reason"],
        "prebuilt_origin_join_store_failed:prebuilt_origin_store_invalid:in_flight_marker_invalid"
    );
    // A failed claim drops its notification. A peer cannot mistake the failure
    // for permission to start, and it never has to wait for the whole deadline.
    let (notify, claimed) = std::sync::mpsc::channel();
    let (flight, failure) = flight_observed(
        &store.root,
        &c.root,
        82,
        &wait_fast(),
        false,
        None,
        move |event| {
            if event == FlightProgress::Claimed {
                notify.send(()).unwrap();
            }
        },
    );
    assert!(matches!(flight, Flight::Stopped(_)), "{failure}");
    assert_eq!(failure["reason"], joined.record()["reason"]);
    assert_eq!(
        claimed.recv_timeout(Duration::from_secs(60)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
}

/// N = 4 flights of one pre-build key and one of another key make exactly
/// one admission request per key. The three joiners wait through a long
/// admission delay, then place only after their exact check.
#[test]
fn only_the_owner_asks_for_the_producer_build_reservation() {
    let store = store();
    let checkouts: Vec<Checkout> = (0..4)
        .map(|_| checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n"))
        .collect();
    let other = checkout(
        &store.root,
        "fn main() { other(); }\n",
        "goal\n",
        "readme\n",
    );
    let roots: Vec<&Path> = checkouts
        .iter()
        .map(|c| c.root.as_path())
        .chain([other.root.as_path()])
        .collect();
    let wait = wait_until(60_000);
    const GRANT_DELAY_MS: u64 = 3_000;
    let requests = Mutex::new(Vec::<(usize, String)>::new());
    let barrier = Barrier::new(roots.len());
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        let flights: Vec<_> = roots
            .iter()
            .enumerate()
            .map(|(index, root)| {
                let requests = &requests;
                let (store, barrier, results, wait) = (&store.root, &barrier, &results, &wait);
                scope.spawn(move || {
                    barrier.wait();
                    let admit = |claim: &Claim| {
                        requests.lock().unwrap().push((index, claim.key.clone()));
                        std::thread::sleep(Duration::from_millis(GRANT_DELAY_MS));
                    };
                    let outcome =
                        flight_with(store, root, index as u64 + 1, wait, false, Some(&admit));
                    results.lock().unwrap().push((index, outcome));
                })
            })
            .collect();
        for flight in flights {
            flight.join().unwrap();
        }
    });
    let requests = requests.into_inner().unwrap();
    let results = results.into_inner().unwrap();
    // Exactly one reservation per key.
    assert_eq!(
        requests.iter().filter(|(index, _)| *index < 4).count(),
        1,
        "{requests:?} {results:#?}"
    );
    assert_eq!(requests.iter().filter(|(index, _)| *index == 4).count(), 1);
    assert_ne!(requests[0].1, requests[1].1);
    let owner = requests.iter().find(|(index, _)| *index < 4).unwrap().0;
    for (index, (flight, record)) in &results {
        if *index == owner || *index == 4 {
            assert_eq!(*flight, Flight::Built(ROUTE_PUBLISHED), "{record}");
            assert_eq!(record["outcome"], IN_FLIGHT_PRODUCER);
            assert_eq!(record["reserving"], true);
        } else {
            // Joined while the owner waited for its reservation and built;
            // never asked, never timed out.
            assert_eq!(*flight, Flight::Placed, "{record}");
            assert_eq!(record["outcome"], JOINED);
            assert_eq!(record["exact_hit"], true);
            assert!(record["waited_ms"].as_u64().unwrap() >= GRANT_DELAY_MS - 1_000);
            assert!(!requests.iter().any(|(i, _)| i == index));
        }
    }
}

#[test]
fn discovery_failure_keeps_not_started_ended_unknown_and_interrupted_distinct() {
    use crate::cargo_tool::{ObservationFailure, ObservationState, observation_error};
    let mut never = supervised(127);
    never.spawned = false;
    never.exited = None;
    let mut unknown = supervised(0);
    unknown.cleanup_error = Some("unobserved".into());
    let mut interrupted = supervised(130);
    interrupted.interrupted_by = Some(libc::SIGINT);
    let mut both = interrupted.clone();
    both.surviving_members = vec![4244];
    for (run, expected) in [
        (None, ObservationState::NotStarted),
        (Some(never), ObservationState::NotStarted),
        (Some(supervised(101)), ObservationState::Ended),
        (Some(unknown), ObservationState::EndUnknown),
        (Some(interrupted), ObservationState::Interrupted),
        (Some(both), ObservationState::EndUnknown),
    ] {
        let error = observation_error(
            std::io::Error::other("discovery failed"),
            &[b"rustup", b"which", b"cargo"],
            run.as_ref(),
        );
        let observed = ObservationFailure::from_error(&error).unwrap();
        assert_eq!(observed.state, expected);
        assert_eq!(
            observed.record()["argv"],
            json!(["rustup", "which", "cargo"])
        );
        assert_eq!(
            observed.state.stops_build(),
            matches!(
                expected,
                ObservationState::EndUnknown | ObservationState::Interrupted
            )
        );
    }
}

#[test]
fn legacy_marker_never_hides_a_possible_live_producer_under_a_new_key() {
    let store = store();
    let c = checkout(&store.root, "fn main() {}\n", "goal\n", "readme\n");
    let prekey = key(&c.root);
    let first = origin::locked(&store.root, |s| {
        claim(s, &prekey.key, &claimant(owner(&c.root, 1), false), None)
    })
    .unwrap();
    let path = store
        .root
        .join(IN_FLIGHT)
        .join(format!("{}.json", first.key));
    let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value["schema"] = json!("kagiroi.build_flight_broker.prebuilt_xtask_in_flight.v1");
    let before = data::encode(&value);
    fsio::atomic_write(&path, &before, ".legacy.").unwrap();
    let (outcome, _) = flight(&store.root, &c.root, 2, &wait_until(100), false);
    assert!(matches!(outcome, Flight::Stopped(_)), "{outcome:?}");
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(!c.root.join(Profile::Debug.binary()).exists());
}
