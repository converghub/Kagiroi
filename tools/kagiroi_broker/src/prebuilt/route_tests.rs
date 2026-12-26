//! PrebuiltXtaskOriginRouteV1 over real v1 producers (the publisher of
//! `prebuilt_tests.rs`), a real origin store and real Git consumer checkouts
//! in temporary directories. Not Cargo execution, containment or acceptance
//! evidence.
use super::*;
use crate::envscan::Env;
use crate::gitio::Git;
use crate::policy::testing::checkout_policy;
use crate::prebuilt::inputs;
use crate::prebuilt::isolated_owner;
use crate::prebuilt::origin::{EVIDENCE, ORIGIN_BINARY, lookup_origin, read_pin};
use crate::prebuilt::tests::{A, Fixture, SEMANTIC_ENV, toolchain, write_sources};
use crate::sourcegen;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

const OWNER_BASE: &str = "out/run/build-broker/owner-artifacts-v2";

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
fn head(root: &Path) -> String {
    sourcegen::clean_head_generation(&git(), root).unwrap()
}

/// A private store directory and a checkout that opted into it.
struct Opted {
    _temporary: tempfile::TempDir,
    store: PathBuf,
    root: PathBuf,
}
fn opted(content: &str) -> Opted {
    let temporary = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temporary.path()).unwrap();
    let store = base.join("store");
    fs::create_dir(&store).unwrap();
    set_mode(&store, 0o700);
    let root = base.join("checkout");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("seed.txt"), content).unwrap();
    write_sources(&root);
    run_git(&root, &["init", "-q"]);
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-q", "-m", "fixture"]);
    opt_in(&root, &store);
    Opted {
        _temporary: temporary,
        store,
        root,
    }
}
fn opt_in(root: &Path, store: &Path) {
    let path = root.join(CONFIG);
    fsio::create_private_dirs(path.parent().unwrap()).unwrap();
    let _ = fs::remove_file(&path);
    fs::write(&path, config_bytes(store)).unwrap();
    set_mode(&path, 0o600);
}
fn owner(root: &Path, epoch: u64) -> (PathBuf, LocalOwner) {
    let owner = LocalOwner {
        lease_epoch: epoch,
        owner_nonce: format!("{:064x}", 0xfeed + epoch),
    };
    let dir = root
        .join(OWNER_BASE)
        .join("d".repeat(64))
        .join(format!("{epoch}.{}", owner.owner_nonce));
    fsio::create_private_dirs(&dir).unwrap();
    (dir, owner)
}
fn env() -> Env {
    vec![(b"HOME".to_vec(), b"/var/empty".to_vec())]
}
fn planned(root: &Path, base: &str) -> Planned {
    plan(
        root,
        "authority-free-local-diagnostic",
        base,
        SEMANTIC_ENV,
        Ok(&toolchain("a")),
        Profile::Debug,
        || Ok(base.to_string()),
    )
    .unwrap()
    .unwrap()
}

/// The Task runtime writes the opt-in with this exact literal
/// (`canonical::origin_opt_in_bytes`, asserted there too).
#[test]
fn the_opt_in_bytes_are_the_task_runtime_literal() {
    assert_eq!(
        config_bytes(Path::new("/lanes/.xtask-origins")),
        b"{\"schema\":\"kagiroi.build_flight_broker.xtask_origin_store_config.v1\",\"store_root\":\"/lanes/.xtask-origins\"}\n"
    );
}

#[test]
fn the_opt_in_is_exact_and_names_a_private_store_outside_the_checkout() {
    let checkout = opted("base\n");
    let root = &checkout.root;
    assert_eq!(config(root).unwrap(), Some(checkout.store.clone()));
    let path = root.join(CONFIG);
    let reason = |root: &Path| config(root).unwrap_err();
    // Not opted in: no route at all.
    fs::remove_file(&path).unwrap();
    assert_eq!(config(root).unwrap(), None);
    // Group/other readable, non-canonical or extra fields: refused.
    fs::write(&path, config_bytes(&checkout.store)).unwrap();
    set_mode(&path, 0o644);
    assert_eq!(reason(root), "prebuilt_origin_route_config_invalid");
    set_mode(&path, 0o600);
    fs::write(
        &path,
        format!(
            "{{\"store_root\":{:?},\"schema\":{CONFIG_SCHEMA:?}}}\n",
            checkout.store
        ),
    )
    .unwrap();
    assert_eq!(reason(root), "prebuilt_origin_route_config_invalid");
    fs::write(
        &path,
        data::encode(
            &json!({"schema": CONFIG_SCHEMA, "store_root": checkout.store, "extra": true}),
        ),
    )
    .unwrap();
    assert_eq!(reason(root), "prebuilt_origin_route_config_invalid");
    // A linked opt-in is not this checkout's.
    let elsewhere = checkout.store.parent().unwrap().join("elsewhere.json");
    fs::write(&elsewhere, config_bytes(&checkout.store)).unwrap();
    set_mode(&elsewhere, 0o600);
    fs::remove_file(&path).unwrap();
    symlink(&elsewhere, &path).unwrap();
    assert_eq!(reason(root), "prebuilt_origin_route_config_invalid");
    // The store must be a private directory outside the checkout.
    opt_in(root, &checkout.store);
    set_mode(&checkout.store, 0o750);
    assert_eq!(reason(root), "prebuilt_origin_route_store_not_private");
    set_mode(&checkout.store, 0o700);
    let inside = root.join("out/store");
    fsio::create_private_dirs(&inside).unwrap();
    opt_in(root, &inside);
    assert_eq!(
        reason(root),
        "prebuilt_origin_route_store_overlaps_checkout"
    );
    opt_in(root, &checkout.store.parent().unwrap().join("absent"));
    assert_eq!(reason(root), "prebuilt_origin_route_store_not_private");
    opt_in(root, &checkout.store);
    assert_eq!(config(root).unwrap(), Some(checkout.store.clone()));
}

#[test]
fn only_an_opted_in_clean_authority_free_producer_plans() {
    let checkout = opted("base\n");
    let root = &checkout.root;
    let base = head(root);
    let plan_with = |class: &str, tool: Result<&inputs::Toolchain, &str>, clean: &str| {
        let clean = clean.to_string();
        plan(
            root,
            class,
            &base,
            SEMANTIC_ENV,
            tool,
            Profile::Debug,
            move || Ok(clean),
        )
    };
    let free = "authority-free-local-diagnostic";
    let a = toolchain("a");
    let planned = plan_with(free, Ok(&a), &base).unwrap().unwrap();
    assert_eq!(planned.store, checkout.store);
    assert_eq!(planned.toolchain, a);
    assert_eq!(planned.clean_base, base);
    assert_eq!(
        plan_with("descendant-contained", Ok(&a), &base).unwrap_err(),
        "prebuilt_origin_route_class_unsupported"
    );
    assert_eq!(
        plan_with(
            free,
            Err("prebuilt_inputs_unobservable:toolchain_override"),
            &base
        )
        .unwrap_err(),
        "prebuilt_origin_route_inputs_unobservable:prebuilt_inputs_unobservable:toolchain_override"
    );
    assert_eq!(
        plan_with(free, Ok(&a), &"e".repeat(64)).unwrap_err(),
        "prebuilt_origin_route_source_not_clean_head"
    );
    // Without an opt-in nothing is read or formed, whatever else holds.
    fs::remove_file(root.join(CONFIG)).unwrap();
    assert!(
        plan_with("descendant-contained", Err("x"), "y")
            .unwrap()
            .is_none()
    );
}

/// The whole route on one input identity: a producer misses, builds and
/// publishes; a consumer at another commit with the same build inputs places
/// the origin and owns the cycle as PrebuiltIsolatedCycleOwnerV2; one whose
/// inputs differ misses; a tampered origin is refused with its reason.
#[test]
fn a_miss_publishes_a_same_input_hit_places_and_a_tampered_origin_is_refused() {
    let consumer = opted("another commit\n");
    let base = head(&consumer.root);
    let mut producer = Fixture::new();
    producer.produce(A, &"1".repeat(64), &toolchain("a"));
    opt_in(&producer.root, &consumer.store);
    let plan_a = planned(&producer.root, &"1".repeat(64));
    let (producer_owner_root, producer_owner) = owner(&producer.root, 7);
    let git = git();
    let decided = decide(
        &plan_a,
        &producer.root,
        &producer_owner_root,
        &producer_owner,
        &env(),
        &git,
        &mut || Ok(()),
    );
    assert!(
        matches!(decided.decision, Decision::Miss { compared: 0 }),
        "{:?}",
        decided.decision
    );
    let (route, detail) = publish(&plan_a, &producer.root, &env(), &git);
    assert_eq!(route, PUBLISHED, "{detail}");
    assert_eq!(detail["stale_staging_collected"], 0);
    assert_eq!(detail["input_identity"]["files"], 1);
    let key = detail["key"].as_str().unwrap().to_string();
    let origin = verify_origin_at(&consumer.store, &key);
    assert_eq!(detail["origin"]["origin_digest"], origin.origin_digest);
    // Publishing the same build again is a hit that writes nothing.
    let (route, _) = publish(&plan_a, &producer.root, &env(), &git);
    assert_eq!(route, PUBLISHED_HIT);

    // A consumer at another commit with the same build inputs: placed.
    let plan_b = planned(&consumer.root, &base);
    let (owner_root, local) = owner(&consumer.root, 1);
    let decided = decide(
        &plan_b,
        &consumer.root,
        &owner_root,
        &local,
        &env(),
        &git,
        &mut || Ok(()),
    );
    let Decision::Placed(placed) = decided.decision else {
        panic!("same inputs place: {:?}", decided.decision);
    };
    assert_eq!(placed.origin.origin_digest, origin.origin_digest);
    let value = record(
        None,
        Some(&plan_b),
        PLACED,
        placed_value(&placed, decided.elapsed_ms),
    );
    assert_eq!(value["acceptance_eligible"], false);
    assert_eq!(value["key"], key.as_str());
    let sealed = seal(&owner_root, &value, &mut || Ok(())).unwrap();
    assert_eq!(sealed, owner_root.join(RECORD));
    let parts = placed_components(&owner_root).unwrap().unwrap();
    assert_eq!(parts[0], data::encode(&value));
    assert_eq!(parts[1], fs::read(&placed.record_path).unwrap());
    // Sealing is once: the same bytes again are the same record, other bytes
    // never replace it.
    seal(&owner_root, &value, &mut || Ok(())).unwrap();
    let mut other = value.clone();
    other["route"] = json!(BUILT_REFUSED);
    assert!(seal(&owner_root, &other, &mut || Ok(())).is_err());
    assert_eq!(fs::read(&sealed).unwrap(), data::encode(&value));
    let admitted =
        isolated_owner(&consumer.root, Profile::Debug.binary().as_bytes(), &base).unwrap();
    assert_eq!(admitted["contract"], placement::OWNER_CONTRACT);
    assert_eq!(
        admitted["input_identity"],
        origin.inputs.input_identity.digest.as_str()
    );
    assert!(
        read_pin(&consumer.store, &origin.key, &consumer.root)
            .unwrap()
            .is_some()
    );
    // A producer that built (no route record, or a route other than
    // placed) contributes no placement components.
    let (other_root, _) = owner(&consumer.root, 2);
    assert!(placed_components(&other_root).unwrap().is_none());
    let built = record(Some(&consumer.store), Some(&plan_b), PUBLISHED, json!({}));
    seal(&other_root, &built, &mut || Ok(())).unwrap();
    assert!(placed_components(&other_root).unwrap().is_none());

    // Other build inputs (another src/main.rs): compared, and a miss.
    let changed = opted("base\n");
    fs::write(
        changed.root.join("src/main.rs"),
        "fn main() { println!(); }\n",
    )
    .unwrap();
    run_git(&changed.root, &["commit", "-q", "-am", "another input"]);
    opt_in(&changed.root, &consumer.store);
    let plan_c = planned(&changed.root, &head(&changed.root));
    let (changed_owner_root, changed_owner) = owner(&changed.root, 1);
    let decided = decide(
        &plan_c,
        &changed.root,
        &changed_owner_root,
        &changed_owner,
        &env(),
        &git,
        &mut || Ok(()),
    );
    assert!(
        matches!(decided.decision, Decision::Miss { compared: 1 }),
        "{:?}",
        decided.decision
    );
    // Another toolchain is not compared at all.
    let mut plan_t = plan_c.clone();
    plan_t.toolchain = toolchain("b");
    let decided = decide(
        &plan_t,
        &changed.root,
        &changed_owner_root,
        &changed_owner,
        &env(),
        &git,
        &mut || Ok(()),
    );
    assert!(
        matches!(decided.decision, Decision::Miss { compared: 0 }),
        "{:?}",
        decided.decision
    );

    // A tampered origin binary: a fresh consumer with the same inputs is
    // refused with the verification reason and nothing is placed or pinned.
    let binary = origin.dir.join(ORIGIN_BINARY);
    let bytes = fs::read(&binary).unwrap();
    set_mode(&binary, 0o700);
    fs::write(&binary, [bytes.as_slice(), b"\n"].concat()).unwrap();
    set_mode(&binary, 0o500);
    let fresh = opted("third commit\n");
    opt_in(&fresh.root, &consumer.store);
    let plan_d = planned(&fresh.root, &head(&fresh.root));
    let (fresh_owner_root, fresh_owner) = owner(&fresh.root, 1);
    let decide_fresh = || {
        decide(
            &plan_d,
            &fresh.root,
            &fresh_owner_root,
            &fresh_owner,
            &env(),
            &git,
            &mut || Ok(()),
        )
    };
    match decide_fresh().decision {
        Decision::Refused(reason) => assert_eq!(
            reason,
            "prebuilt_origin_placement_refused:prebuilt_origin_binary_mismatch"
        ),
        other => panic!("a tampered origin is refused: {other:?}"),
    }
    assert!(!fresh.root.join(Profile::Debug.binary()).exists());
    assert!(
        read_pin(&consumer.store, &origin.key, &fresh.root)
            .unwrap()
            .is_none()
    );
    // Evidence tampering is refused the same way, with its own reason.
    set_mode(&binary, 0o700);
    fs::write(&binary, &bytes).unwrap();
    set_mode(&binary, 0o500);
    let evidence = origin.dir.join(EVIDENCE).join("inputs.json");
    let original = fs::read(&evidence).unwrap();
    set_mode(&evidence, 0o600);
    fs::write(&evidence, [original.as_slice(), b" "].concat()).unwrap();
    set_mode(&evidence, 0o400);
    match decide_fresh().decision {
        Decision::Refused(reason) => assert_eq!(
            reason,
            "prebuilt_origin_placement_refused:prebuilt_origin_evidence_mismatch:inputs"
        ),
        other => panic!("tampered evidence is refused: {other:?}"),
    }
}

fn verify_origin_at(store: &Path, key: &str) -> origin::VerifiedOrigin {
    lookup_origin(store, &origin::OriginKeyV2::recorded(key).unwrap())
        .unwrap()
        .unwrap()
}

/// A build whose inputs cannot be observed exactly is not published; a
/// consumer that cannot hash its checkout is refused, never a miss.
#[test]
fn unobservable_inputs_are_unshareable_and_refused() {
    let consumer = opted("base\n");
    let mut producer = Fixture::new();
    producer.produce(A, &"1".repeat(64), &toolchain("a"));
    opt_in(&producer.root, &consumer.store);
    let plan_a = planned(&producer.root, &"1".repeat(64));
    let git = git();
    // A Cargo configuration with `include` cannot be observed exactly.
    let config = producer.root.join(".cargo/config.toml");
    fsio::create_private_dirs(config.parent().unwrap()).unwrap();
    fs::write(&config, "include = [\"other.toml\"]\n").unwrap();
    let (route, detail) = publish(&plan_a, &producer.root, &env(), &git);
    assert_eq!(route, UNSHAREABLE, "{detail}");
    assert_eq!(
        detail["reason"],
        "prebuilt_origin_inputs_unshareable:cargo_config_include_unobserved:checkout:.cargo/config.toml"
    );
    assert!(origin::candidates(&consumer.store, 8).is_empty());
    fs::remove_file(&config).unwrap();
    // A dep-info naming a file outside the checkout is unshareable too.
    let depinfo = producer.root.join(identity::depinfo_path(Profile::Debug));
    let original = fs::read(&depinfo).unwrap();
    set_mode(&depinfo, 0o600);
    fs::write(
        &depinfo,
        format!(
            "{}: {} /etc/hosts\n",
            producer.root.join(Profile::Debug.binary()).display(),
            producer.root.join("src/main.rs").display()
        ),
    )
    .unwrap();
    let (route, detail) = publish(&plan_a, &producer.root, &env(), &git);
    assert_eq!(route, UNSHAREABLE, "{detail}");
    assert_eq!(
        detail["reason"],
        "prebuilt_origin_inputs_unshareable:input_outside_checkout:/etc/hosts"
    );
    fs::write(&depinfo, &original).unwrap();
    assert_eq!(publish(&plan_a, &producer.root, &env(), &git).0, PUBLISHED);
    // A consumer whose own Cargo configuration cannot be observed is refused.
    let config = consumer.root.join(".cargo/config.toml");
    fsio::create_private_dirs(config.parent().unwrap()).unwrap();
    fs::write(&config, "include = [\"other.toml\"]\n").unwrap();
    let base = head(&consumer.root);
    let plan_b = planned(&consumer.root, &base);
    let (owner_root, local) = owner(&consumer.root, 1);
    match decide(
        &plan_b,
        &consumer.root,
        &owner_root,
        &local,
        &env(),
        &git,
        &mut || Ok(()),
    )
    .decision
    {
        Decision::Refused(reason) => assert!(
            reason.starts_with(
                "prebuilt_origin_input_identity_unobservable:cargo_config_include_unobserved"
            ),
            "{reason}"
        ),
        other => panic!("refused: {other:?}"),
    }
}
