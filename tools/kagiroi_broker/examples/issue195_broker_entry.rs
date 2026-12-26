//! Issue #195 A: the trusted coordinator side of BrokerEntryPlacementV1 for
//! real lanes (a diagnostic harness, not the Task runtime). Built and run
//! from a trusted checkout through its broker and hostslot; it acts only on
//! the explicitly named store and consumer checkouts.
//!
//! ```text
//! issue195_broker_entry opt-in <checkout> <store>
//! issue195_broker_entry find   <store> <consumer>
//! issue195_broker_entry place  <store> <key> <consumer>
//! issue195_broker_entry verify <consumer>
//! issue195_broker_entry retire <consumer>
//! issue195_broker_entry join   <store> <consumer> <wait-secs>
//! issue195_broker_entry finish <store> <key> <generation> <nonce> published|failed <reason>
//! ```
//! `join` (#195 R1) is the Task runtime's install join for one consumer that
//! missed: it places the verified publication it waited for, or reports the
//! claim it must install under (`build`, closed later by `finish`), `solo`,
//! or a typed stop.
//! Every result is one JSON line; refusals are typed and exit 78.
use kagiroi_broker::{
    cargo_tool, envscan::Env, fsio, gitio::Git, hostproc, policy, prebuilt, prebuilt::broker_entry,
    prebuilt::origin::LocalOwner,
};
use serde_json::{Value, json};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicI32;
use std::time::Instant;

fn environment() -> Env {
    let home = cargo_tool::account_home().expect("account home");
    vec![
        (
            b"PATH".to_vec(),
            format!(
                "{}/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin",
                home.display()
            )
            .into_bytes(),
        ),
        (b"HOME".to_vec(), home.as_os_str().as_bytes().to_vec()),
        (b"LC_ALL".to_vec(), b"C".to_vec()),
    ]
}
fn canonical(text: &str) -> PathBuf {
    std::fs::canonicalize(text).expect("canonical path")
}
fn git(root: &Path) -> Git {
    let loaded = policy::load_from(root).expect("policy");
    Git::new(&loaded.policy, Path::new("/usr/bin/git"))
}
fn emit(value: Value, ok: bool) -> ! {
    println!("{}", fsio::canonical_json(&value));
    std::process::exit(if ok { 0 } else { 78 })
}

fn main() {
    // The test durability request is decided first, as in every binary of
    // this package (`fsio::enforce_test_durability_request`).
    // SAFETY: the single startup thread; nothing else exists yet.
    unsafe { ::kagiroi_broker::fsio::enforce_test_durability_request("issue195_broker_entry") };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let env = environment();
    let started = Instant::now();
    let ms = |s: Instant| s.elapsed().as_millis() as u64;
    match args.as_slice() {
        ["opt-in", checkout, store] => {
            let (checkout, store) = (canonical(checkout), canonical(store));
            let path = checkout.join(prebuilt::route::CONFIG);
            fsio::create_private_dirs(path.parent().unwrap()).unwrap();
            {
                use std::io::Write;
                use std::os::unix::fs::OpenOptionsExt;
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)
                    .expect("opt-in");
                file.write_all(&prebuilt::route::config_bytes(&store))
                    .unwrap();
                file.sync_all().unwrap();
            }
            emit(json!({"opt_in": path, "store_root": store}), true)
        }
        ["find", store, consumer] => {
            let (store, consumer) = (canonical(store), canonical(consumer));
            let (toolchain, _) =
                match broker_entry::observe_consumer(&consumer, &env, &AtomicI32::new(0)) {
                    Ok(observed) => observed,
                    Err(error) => emit(json!({"refused": error.reason()}), false),
                };
            match broker_entry::find(&store, &consumer, &toolchain, &env, &git(&consumer)) {
                Ok(found) => emit(
                    json!({"key": found.as_ref().map(|k| k.as_str()), "elapsed_ms": ms(started)}),
                    true,
                ),
                Err(error) => emit(json!({"refused": error.reason()}), false),
            }
        }
        ["place", store, key, consumer] => {
            let (store, consumer) = (canonical(store), canonical(consumer));
            let key = match prebuilt::origin::candidates(&store, 256)
                .into_iter()
                .find(|(k, _)| k.as_str() == *key)
            {
                Some((k, _)) => k,
                None => emit(
                    json!({"refused": "prebuilt_origin_missing", "key": key}),
                    false,
                ),
            };
            let observe_started = Instant::now();
            let (toolchain, text) =
                match broker_entry::observe_consumer(&consumer, &env, &AtomicI32::new(0)) {
                    Ok(observed) => observed,
                    Err(error) => emit(json!({"refused": error.reason()}), false),
                };
            let observe_ms = ms(observe_started);
            let owner = LocalOwner {
                lease_epoch: 1,
                owner_nonce: hostproc::random_hex(32).expect("nonce"),
            };
            let git = git(&consumer);
            let place_started = Instant::now();
            match broker_entry::place(&broker_entry::Request {
                store_root: &store,
                key: &key,
                consumer_root: &consumer,
                owner: &owner,
                env: &env,
                git: &git,
                toolchain: &toolchain,
                toolchain_text: &text,
            }) {
                Ok(placed) => emit(
                    json!({"placed": {"entry": placed.entry, "lock": placed.lock, "record": placed.record,
                           "record_digest": placed.record_digest, "pin": placed.pin_path,
                           "origin_key": placed.origin.key.as_str(), "binary_sha256": placed.origin.binary_sha256},
                           "observe_ms": observe_ms, "place_ms": ms(place_started), "elapsed_ms": ms(started)}),
                    true,
                ),
                Err(error) => emit(
                    json!({"refused": error.reason(), "observe_ms": observe_ms, "elapsed_ms": ms(started)}),
                    false,
                ),
            }
        }
        ["join", store, consumer, wait_secs] => {
            use prebuilt::prejoin;
            let (store, consumer) = (canonical(store), canonical(consumer));
            let (toolchain, text) =
                match broker_entry::observe_consumer(&consumer, &env, &AtomicI32::new(0)) {
                    Ok(observed) => observed,
                    Err(error) => emit(json!({"refused": error.reason()}), false),
                };
            let git = git(&consumer);
            let deadline = hostproc::epoch_ms() + wait_secs.parse::<u64>().expect("wait") * 1000;
            let prekey =
                match broker_entry::install_prekey(&consumer, &toolchain, &text, &env, &git) {
                    Ok(prekey) => prekey,
                    Err(error) => emit(json!({"refused": error.reason()}), false),
                };
            let nonce = hostproc::random_hex(32).expect("nonce");
            let claimant = prejoin::Claimant {
                owner: prejoin::Owner::current(1, &nonce, &consumer).expect("owner"),
                reserving: false,
                deadline_epoch_ms: Some(deadline),
            };
            let mut find = || broker_entry::find(&store, &consumer, &toolchain, &env, &git);
            let joined = broker_entry::join_install(
                &store,
                &prekey,
                &claimant,
                &prejoin::Wait::for_flight(Some(deadline)),
                &mut find,
                &|| false,
            );
            let record = joined.record().clone();
            let key = match joined {
                prejoin::Joined::Build { claim, .. } => emit(
                    json!({"outcome": "build", "claim": {"key": claim.key, "generation": claim.generation,
                           "nonce": claim.nonce}, "join": record, "elapsed_ms": ms(started)}),
                    true,
                ),
                prejoin::Joined::Solo { .. } => emit(
                    json!({"outcome": "solo", "join": record, "elapsed_ms": ms(started)}),
                    true,
                ),
                prejoin::Joined::Stop { reason, .. } => emit(
                    json!({"outcome": "stopped", "refused": reason, "join": record}),
                    false,
                ),
                prejoin::Joined::Decided {
                    decided: Err(reason),
                    ..
                } => emit(
                    json!({"outcome": "refused", "refused": reason, "join": record}),
                    false,
                ),
                prejoin::Joined::Decided {
                    decided: Ok(key), ..
                } => key,
            };
            let owner = LocalOwner {
                lease_epoch: 1,
                owner_nonce: hostproc::random_hex(32).expect("nonce"),
            };
            match broker_entry::place(&broker_entry::Request {
                store_root: &store,
                key: &key,
                consumer_root: &consumer,
                owner: &owner,
                env: &env,
                git: &git,
                toolchain: &toolchain,
                toolchain_text: &text,
            }) {
                Ok(placed) => emit(
                    json!({"outcome": "placed", "join": record, "placed": {"entry": placed.entry,
                           "origin_key": placed.origin.key.as_str(), "binary_sha256": placed.origin.binary_sha256,
                           "pin": placed.pin_path}, "elapsed_ms": ms(started)}),
                    true,
                ),
                Err(error) => emit(
                    json!({"outcome": "refused", "refused": error.reason(), "join": record}),
                    false,
                ),
            }
        }
        ["finish", store, key, generation, nonce, state, reason] => {
            let claim = prebuilt::prejoin::Claim {
                key: key.to_string(),
                generation: generation.parse().expect("generation"),
                nonce: nonce.to_string(),
            };
            match broker_entry::finish_install(
                &canonical(store),
                &claim,
                *state == "published",
                reason,
            ) {
                Ok(written) => emit(json!({"written": written, "state": state}), true),
                Err(error) => emit(json!({"refused": error.reason()}), false),
            }
        }
        ["verify", consumer] => match broker_entry::verify(&canonical(consumer)) {
            Ok(value) => emit(value, true),
            Err(error) => emit(json!({"refused": error.reason()}), false),
        },
        ["retire", consumer] => match broker_entry::retire(&canonical(consumer)) {
            Ok(retired) => emit(
                json!({"entry_removed": retired.entry_removed, "lock_removed": retired.lock_removed,
                       "pin_released": retired.pin_released}),
                true,
            ),
            Err(error) => emit(json!({"refused": error.reason()}), false),
        },
        _ => {
            eprintln!("usage: see the module documentation");
            std::process::exit(64)
        }
    }
}
