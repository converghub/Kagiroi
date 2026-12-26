//! BrokerEntryPlacementV1 (Issue #195): the standard broker entry of a Task
//! checkout from a verified BrokerEntry origin, instead of its own
//! `cargo install`.
//!
//! Producer: an anchor checkout installs its entry with
//! `scripts/kagiroi_broker_install.py` (the broker-free bootstrap, unchanged),
//! then its own entry runs the exact BrokerEntry producer flight
//! ([`super::Profile::BrokerEntry`]): the same `[profile.broker-entry]`
//! build with `cargo build`, which Cargo finds fresh, so it seals the very
//! bytes the install produced. With the checkout opted into an origin store
//! the flight publishes them like any producer
//! ([`super::origin::publish_origin`]); the origin also preserves the
//! anchor's own entry lock and binds it to the origin's bytes. A BrokerEntry
//! origin therefore states: under these input files and this toolchain, the
//! installer's argv produced exactly these bytes.
//!
//! Consumer: [`place`] runs in a trusted coordinator (the Task runtime, from
//! the trusted base) for a checkout that has no entry yet, before any
//! candidate exists there (its working tree must be exactly HEAD). It
//! refuses unless the origin verifies from the
//! store alone, is of the BrokerEntry family, the consumer is a clean HEAD
//! whose files hash to the origin's input identity, its toolchain
//! observation and `cargo -V`/`rustc -vV` text equal the producer's, and its
//! own `git ls-tree` of the entry contract's source inputs equals the
//! anchor's. It pins the origin, clones the bytes into the consumer's
//! `out/broker/bin` (a fresh single-link inode, never a hard link), writes a
//! lock of exactly the standard form for the consumer's own checkout and
//! verifies it with [`crate::entry_lock::verify`] before it returns; the
//! sealed record beside the lock names the origin, pin and owner. Nothing
//! else changes: the consumer's entry then runs the ordinary standard-entry
//! check on every start, so a later commit, edit or replaced byte stops it
//! with the usual `broker_entry_*` exit 78.
//!
//! [`retire`] removes only what [`place`] created (by inode and digest) and
//! releases the pin. No new store, ledger, collector or schedule exists: the
//! origin store, its pins and its lifecycle are the existing ones.
//!
//! A consumer whose inputs do not match is a typed refusal; the caller then
//! runs the ordinary installer (an explicit miss, never a hidden fallback
//! over a broken origin). Diagnostic records only: no acceptance, release
//! proof, direct merge or authority.
//!
//! Install join (#195 R1): checkouts that miss at the same time do not all
//! install. [`install_prekey`] binds what the installer builds from (the
//! entry contract's source inputs at HEAD, the toolchain observation and
//! `cargo -V`/`rustc -vV` text, the Cargo configuration files and the
//! producer argv) under its own purpose, so it never equals a producer
//! flight's pre-build key. [`join_install`] is the producer flights' own
//! join ([`super::prejoin::join_with`]): the same in-flight markers in the
//! same store under the same lock. The first checkout claims the key and
//! installs, publishes through its BrokerEntry producer flight and records
//! the marker's end ([`finish_install`]); the others wait without any
//! reservation and place only what [`find`] and [`place`] verify. A failed
//! claimant releases one waiter to install itself (`takeover`, with the
//! failure's reason); a claimant whose end is unknown keeps its marker, and
//! its waiters stop at the deadline without installing.

use super::inputs::Toolchain;
use super::origin::{
    LocalOwner, OriginError, OriginKeyV2, OriginPin, VerifiedOrigin, create_file, lookup_origin,
    path_text, pin_origin, read_pin, release_pin,
};
use super::{Profile, identity};
use crate::entry_lock::{self, Contract};
use crate::envscan::Env;
use crate::{fsio, gitio::Git, hostproc, protected_data as data, sourcegen};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The sealed placement record, beside the lock.
pub const RECORD: &str = "out/broker/entry-placement.v1.json";
pub const SCHEMA: &str = "kagiroi.build_flight_broker.broker_entry_placement.v1";
pub const CONTRACT: &str = "BuildFlightBrokerV1.BrokerEntryPlacementV1";
const EFFECT_CLASS: &str = "place_broker_entry_origin";
const AUTHORIZATION_MODE: &str = "trusted_coordinator_before_candidate";
const ROLLBACK_POSTURE: &str = "retire_entry_placement_or_reinstall";
const MAX_RECORD: usize = 64 << 10;
/// An entry lock (`entry-lock.v1.json`, a few KiB).
const MAX_LOCK: usize = 1 << 20;

/// One `O_NOFOLLOW | O_NONBLOCK` open of a regular file of this uid with one
/// link, at most `MAX_LOCK` bytes (`fsio::stable_read`).
fn read_lock(path: &Path) -> std::io::Result<Vec<u8>> {
    fsio::stable_read(path, MAX_LOCK, &[1], None)
}
const RECORD_KEYS: &[&str] = &[
    "schema",
    "contract",
    "store_root",
    "key",
    "origin_digest",
    "producer",
    "base_source_generation",
    "input_identity",
    "consumer",
    "entry",
    "lock",
    "publication_owner",
    "effect_class",
    "authorization_mode",
    "rollback_posture",
    "role",
    "acceptance_eligible",
    "release_proof",
    "direct_merge",
];

/// What the coordinator observed in the consumer checkout. The toolchain is
/// the consumer's own [`super::inputs::observe`]; `toolchain_text` is the
/// installer's record of the same tools (`{"cargo": cargo -V, "rustc":
/// rustc -vV}`), run in the consumer.
pub struct Request<'a> {
    pub store_root: &'a Path,
    pub key: &'a OriginKeyV2,
    pub consumer_root: &'a Path,
    pub owner: &'a LocalOwner,
    pub env: &'a Env,
    pub git: &'a Git,
    pub toolchain: &'a Toolchain,
    pub toolchain_text: &'a Value,
}

/// A placed and verified entry.
#[derive(Clone, Debug)]
pub struct EntryPlacement {
    pub origin: VerifiedOrigin,
    pub entry: PathBuf,
    pub lock: PathBuf,
    pub record: PathBuf,
    /// `sha256:` of the sealed record bytes.
    pub record_digest: String,
    pub pin_path: PathBuf,
}

/// What [`retire`] removed. A file that is no longer the placement's (a
/// later install) is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retired {
    pub entry_removed: bool,
    pub lock_removed: bool,
    pub pin_released: bool,
}

fn invalid(reason: &'static str) -> OriginError {
    OriginError::Placement(reason)
}
fn contract() -> Result<Contract, OriginError> {
    Contract::compiled().ok_or(invalid("entry_contract"))
}

/// What [`place`] compares, observed in `consumer_root` with `env` (the
/// environment the consumer's installer would get): the toolchain
/// ([`super::inputs::observe`]) and the installer's `toolchain` record
/// (`cargo -V`, `rustc -vV`, resolved like the installer from `PATH` in the
/// consumer). A tool that cannot run is a typed refusal, never a guess.
pub fn observe_consumer(
    consumer_root: &Path,
    env: &Env,
    interrupt: &std::sync::atomic::AtomicI32,
) -> Result<(Toolchain, Value), OriginError> {
    use std::os::unix::ffi::OsStrExt;
    let observed = super::inputs::observe(consumer_root, env, interrupt)
        .map_err(|_| invalid("toolchain_unobservable"))?;
    let path = crate::envscan::lookup(env, "PATH").ok_or(invalid("toolchain_path"))?;
    let run = |program: &str, arg: &str| -> Result<String, OriginError> {
        let found = std::env::split_paths(std::ffi::OsStr::from_bytes(path))
            .map(|dir| dir.join(program))
            .find(|candidate| candidate.is_file())
            .ok_or(invalid("toolchain_text"))?;
        let mut command = std::process::Command::new(found);
        command
            .arg(arg)
            .current_dir(consumer_root)
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for (key, value) in env {
            command.env(
                std::ffi::OsStr::from_bytes(key),
                std::ffi::OsStr::from_bytes(value),
            );
        }
        let output = command.output().map_err(|_| invalid("toolchain_text"))?;
        if !output.status.success() {
            return Err(invalid("toolchain_text"));
        }
        String::from_utf8(output.stdout)
            .map(|text| text.trim().to_string())
            .map_err(|_| invalid("toolchain_text"))
    };
    let text = json!({"cargo": run("cargo", "-V")?, "rustc": run("rustc", "-vV")?});
    Ok((observed.toolchain().clone(), text))
}

/// The newest published BrokerEntry origin whose toolchain is `toolchain`
/// and whose input manifest `consumer_root` hashes to its input identity.
/// The producer flight's semantic env digest stays provenance: no flight
/// runs in the consumer, and the anchor lock binds the installer's argv.
pub fn find(
    store_root: &Path,
    consumer_root: &Path,
    toolchain: &Toolchain,
    env: &Env,
    git: &Git,
) -> Result<Option<OriginKeyV2>, OriginError> {
    for (key, inputs) in super::origin::candidates(store_root, 64) {
        if inputs.profile != Profile::BrokerEntry
            || inputs.toolchain != *toolchain
            || identity::shareable(&inputs.input_identity.manifest).is_err()
        {
            continue;
        }
        let digest = identity::digest(consumer_root, &inputs.input_identity.manifest, env, git)
            .map_err(|_| invalid("input_identity_unobservable"))?;
        if digest == inputs.input_identity.digest {
            return Ok(Some(key));
        }
    }
    Ok(None)
}

/// The purpose that keeps the install join's key apart from every producer
/// flight's pre-build key.
pub const INSTALL_JOIN_PURPOSE: &str = "broker_entry_install";

/// The install join's pre-build key of `consumer_root` (a clean HEAD): it
/// only decides whether to wait; [`find`] and [`place`] decide a placement.
pub fn install_prekey(
    consumer_root: &Path,
    toolchain: &Toolchain,
    toolchain_text: &Value,
    env: &Env,
    git: &Git,
) -> Result<super::prejoin::Prekey, OriginError> {
    let contract = contract()?;
    let listing = git
        .stdout(consumer_root, &contract.ls_tree_args())
        .ok_or(invalid("install_join_inputs_unlisted"))?;
    let configs = identity::cargo_configs(consumer_root, env)
        .map_err(|_| invalid("install_join_cargo_configs"))?;
    let listing_digest = fsio::sha256_label(&listing);
    let preimage = json!({
        "schema": super::prejoin::KEY_SCHEMA,
        "contract": super::prejoin::CONTRACT,
        "version": super::prejoin::VERSION,
        "purpose": INSTALL_JOIN_PURPOSE,
        "producer_argv": Profile::BrokerEntry.command(),
        "producer_binary_path": Profile::BrokerEntry.binary(),
        "build_profile": contract.build_profile,
        "source_inputs": contract.source_inputs,
        "source_inputs_ls_tree": listing_digest,
        "toolchain_digest": toolchain.digest(),
        "toolchain_text": toolchain_text,
        "cargo_configs": configs,
    });
    let key = fsio::sha256_hex(fsio::canonical_json(&preimage).as_bytes());
    Ok(super::prejoin::Prekey {
        summary: json!({"key": key, "purpose": INSTALL_JOIN_PURPOSE,
                        "source_inputs": contract.source_inputs.len(),
                        "source_inputs_ls_tree": listing_digest}),
        key,
    })
}

/// The install join of `consumer_root` under `prekey` ([`install_prekey`]).
/// `find` is the exact check ([`find`] of the consumer): a hit is
/// [`super::prejoin::Joined::Decided`] with `Ok(key)` (place it), a refusal
/// `Err(reason)`. [`super::prejoin::Joined::Build`] installs and holds the
/// claim until [`finish_install`]; [`super::prejoin::Joined::Solo`] installs
/// without one; [`super::prejoin::Joined::Stop`] must not install.
pub fn join_install(
    store_root: &Path,
    prekey: &super::prejoin::Prekey,
    claimant: &super::prejoin::Claimant,
    wait: &super::prejoin::Wait,
    find: &mut dyn FnMut() -> Result<Option<OriginKeyV2>, OriginError>,
    stop: &dyn Fn() -> bool,
) -> super::prejoin::Joined<Result<OriginKeyV2, String>> {
    super::prejoin::join_with(
        store_root,
        prekey,
        claimant,
        wait,
        &mut || match find() {
            Ok(Some(key)) => Some((true, Ok(key))),
            Ok(None) => None,
            Err(error) => Some((false, Err(error.reason()))),
        },
        stop,
    )
}

/// The claimant's end of its install join: `published` once its producer
/// flight published (its waiters then run the exact check), otherwise a
/// failure with `reason`, which releases one waiter to install itself.
/// `Ok(false)`: a newer claim fenced this one and nothing was written.
pub fn finish_install(
    store_root: &Path,
    claim: &super::prejoin::Claim,
    published: bool,
    reason: &str,
) -> Result<bool, OriginError> {
    let state = if published {
        super::prejoin::PUBLISHED
    } else {
        super::prejoin::FAILED
    };
    super::prejoin::finish(
        store_root,
        claim,
        state,
        json!({"reason": reason, "purpose": INSTALL_JOIN_PURPOSE}),
    )
}

/// Places the origin `request.key` as the consumer's standard entry.
pub fn place(request: &Request<'_>) -> Result<EntryPlacement, OriginError> {
    let contract = contract()?;
    let consumer = request.consumer_root;
    let store = request.store_root;
    if Profile::available().all(|p| p != Profile::BrokerEntry) {
        return Err(invalid("broker_entry_unavailable"));
    }
    if fs::canonicalize(consumer).ok().as_deref() != Some(consumer) {
        return Err(invalid("consumer_checkout"));
    }
    if fs::canonicalize(store).ok().as_deref() != Some(store)
        || store.starts_with(consumer)
        || consumer.starts_with(store)
    {
        return Err(invalid("store_root"));
    }
    let entry = consumer.join(&contract.entry);
    let lock = consumer.join(&contract.lock);
    let record = consumer.join(RECORD);
    // The install root and its `bin`, when present, are the consumer's own
    // private directories: never a link to another checkout.
    for dir in [
        consumer.join("out"),
        consumer
            .join(&contract.lock)
            .parent()
            .unwrap()
            .to_path_buf(),
        entry.parent().unwrap().to_path_buf(),
    ] {
        if fsio::lexists(&dir) && !fsio::protected_dir(&dir) {
            return Err(invalid("consumer_install_root"));
        }
    }
    if [&entry, &lock, &record].iter().any(|p| fsio::lexists(p)) {
        return Err(invalid("consumer_output_exists"));
    }
    let origin = lookup_origin(store, request.key)?.ok_or(OriginError::Missing)?;
    if origin.inputs.profile != Profile::BrokerEntry {
        return Err(invalid("tool_kind"));
    }
    let base = sourcegen::clean_head_generation(request.git, consumer)
        .map_err(|_| invalid("consumer_head"))?;
    // Before any candidate: the working tree is exactly HEAD (no staged,
    // unstaged or untracked change anywhere, not only in the broker inputs).
    let current = sourcegen::source_generation(request.git, consumer)
        .map_err(|_| invalid("consumer_source_unreadable"))?;
    if current.trim_start_matches("sha256:") != base.trim_start_matches("sha256:") {
        return Err(invalid("consumer_not_clean_head"));
    }
    if *request.toolchain != origin.inputs.toolchain {
        return Err(invalid("toolchain"));
    }
    let digest = identity::digest(
        consumer,
        &origin.inputs.input_identity.manifest,
        request.env,
        request.git,
    )
    .map_err(|_| invalid("input_identity_unobservable"))?;
    if digest != origin.inputs.input_identity.digest {
        return Err(invalid("input_identity"));
    }
    let anchor_bytes = read_lock(
        &origin
            .dir
            .join(super::origin::EVIDENCE)
            .join("entry-lock.json"),
    )
    .map_err(|_| invalid("anchor_lock"))?;
    let anchor = data::unique_json(&anchor_bytes).map_err(|_| invalid("anchor_lock"))?;
    let listing = request
        .git
        .stdout(consumer, &contract.ls_tree_args())
        .ok_or(invalid("source_unavailable"))?;
    if fsio::sha256_label(&listing) != anchor["source"]["ls_tree_sha256"].as_str().unwrap_or("") {
        return Err(invalid("source_stale"));
    }
    if *request.toolchain_text != anchor["toolchain"] {
        return Err(invalid("toolchain_text"));
    }
    let head = request
        .git
        .line(consumer, &["rev-parse", "--verify", "HEAD"])
        .and_then(|line| String::from_utf8(line).ok())
        .ok_or(invalid("consumer_head"))?;
    let mut lock_value = anchor.clone();
    lock_value["checkout_root"] = json!(path_text(consumer));
    lock_value["source"]["head"] = json!(head.trim());
    if !entry_lock::valid_lock(&contract, consumer, &lock_value) {
        return Err(invalid("lock_form"));
    }
    let checkout = fs::symlink_metadata(consumer)?;
    let pin = OriginPin {
        key: request.key.clone(),
        checkout_root: consumer.into(),
        checkout_device: checkout.dev(),
        checkout_inode: checkout.ino(),
        owner: request.owner.clone(),
    };
    // Pinned before the clone: collection of the key refuses from here on.
    let pin_path = pin_origin(store, &pin)?;
    let mut created_entry = None;
    let mut created_lock = None;
    let result = (|| -> Result<EntryPlacement, OriginError> {
        let pinned = lookup_origin(store, request.key)?.ok_or(OriginError::Missing)?;
        if pinned.origin_digest != origin.origin_digest {
            return Err(invalid("origin_changed"));
        }
        let placed = clone(&pinned.binary_path, &entry)?;
        created_entry = Some(placed);
        if fsio::hash_file(&entry).map(|hex| format!("sha256:{hex}"))? != pinned.binary_sha256 {
            return Err(OriginError::BinaryMismatch);
        }
        let lock_bytes = format!("{}\n", fsio::canonical_json(&lock_value)).into_bytes();
        write_new(&lock, &lock_bytes)?;
        created_lock = Some(fsio::sha256_label(&lock_bytes));
        // The consumer's own standard-entry check, exactly as its entry will
        // run it on every start.
        entry_lock::verify(&contract, &entry, consumer, || Some(listing.clone()))
            .map_err(|block| OriginError::Placement(block.key))?;
        let value = json!({
            "schema": SCHEMA,
            "contract": CONTRACT,
            "store_root": path_text(store),
            "key": request.key.as_str(),
            "origin_digest": pinned.origin_digest,
            "producer": pinned.producer,
            "base_source_generation": format!("sha256:{base}"),
            "input_identity": digest,
            "consumer": {"root": path_text(consumer), "device": checkout.dev(), "inode": checkout.ino()},
            "entry": {"path": contract.entry, "sha256": pinned.binary_sha256, "size": pinned.binary_size,
                      "device": placed.0, "inode": placed.1},
            "lock": {"path": contract.lock, "sha256": fsio::sha256_label(&lock_bytes)},
            "publication_owner": {"lease_epoch": request.owner.lease_epoch, "owner_nonce": request.owner.owner_nonce},
            "effect_class": EFFECT_CLASS,
            "authorization_mode": AUTHORIZATION_MODE,
            "rollback_posture": ROLLBACK_POSTURE,
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
            "direct_merge": false,
        });
        let bytes = data::encode(&value);
        write_new(&record, &bytes)?;
        Ok(EntryPlacement {
            origin: pinned,
            entry: entry.clone(),
            lock: lock.clone(),
            record: record.clone(),
            record_digest: fsio::sha256_label(&bytes),
            pin_path: pin_path.clone(),
        })
    })();
    if result.is_err() {
        // Undo only what this call created: its own inode, its own lock
        // bytes and its own pin.
        if created_entry.is_some() && fsio::device_inode(&entry).ok() == created_entry {
            let _ = fs::remove_file(&entry);
        }
        if let Some(digest) = created_lock
            && fsio::hash_file(&lock)
                .map(|hex| format!("sha256:{hex}"))
                .ok()
                == Some(digest)
        {
            let _ = fs::remove_file(&lock);
        }
        let _ = release_pin(store, &pin);
    }
    result
}

/// The sealed record of `consumer_root`, checked for its exact form.
fn read_record(consumer_root: &Path) -> Result<(Value, String), OriginError> {
    let blob = data::Blob::read(&consumer_root.join(RECORD), MAX_RECORD, Some(0o600))
        .map_err(|_| invalid("record"))?;
    let value = blob.json().map_err(|_| invalid("record"))?;
    if blob.bytes != data::encode(&value)
        || !super::keys(&value, RECORD_KEYS)
        || value["schema"] != SCHEMA
        || value["contract"] != CONTRACT
        || value["role"] != "diagnostic_fallback"
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
        || value["direct_merge"] != false
        || value["consumer"]["root"] != path_text(consumer_root).as_str()
    {
        return Err(invalid("record"));
    }
    Ok((value, blob.digest))
}

fn recorded_pin(consumer_root: &Path, value: &Value) -> Result<(PathBuf, OriginPin), OriginError> {
    let store = PathBuf::from(value["store_root"].as_str().unwrap_or(""));
    if fs::canonicalize(&store).ok().as_ref() != Some(&store) || store.starts_with(consumer_root) {
        return Err(invalid("store_root"));
    }
    let key = value["key"]
        .as_str()
        .and_then(OriginKeyV2::recorded)
        .ok_or(invalid("record"))?;
    let owner = &value["publication_owner"];
    let pin = OriginPin {
        key,
        checkout_root: consumer_root.into(),
        checkout_device: value["consumer"]["device"].as_u64().unwrap_or(0),
        checkout_inode: value["consumer"]["inode"].as_u64().unwrap_or(0),
        owner: LocalOwner {
            lease_epoch: owner["lease_epoch"].as_u64().unwrap_or(0),
            owner_nonce: owner["owner_nonce"].as_str().unwrap_or("").into(),
        },
    };
    Ok((store, pin))
}

/// Re-checks a placement: the record, the origin from the store alone, the
/// consumer's pin, the present entry (its own inode, the origin's bytes)
/// and the lock bytes. Diagnostic: the entry's own start-up check is the
/// standard lock check, which this neither replaces nor relaxes.
pub fn verify(consumer_root: &Path) -> Result<Value, OriginError> {
    let contract = contract()?;
    let (value, digest) = read_record(consumer_root)?;
    let (store, pin) = recorded_pin(consumer_root, &value)?;
    let origin = lookup_origin(&store, &pin.key)?.ok_or(OriginError::Missing)?;
    if value["origin_digest"] != origin.origin_digest.as_str()
        || origin.inputs.profile != Profile::BrokerEntry
    {
        return Err(invalid("origin_changed"));
    }
    match read_pin(&store, &pin.key, consumer_root)? {
        None => return Err(OriginError::Pin("missing")),
        Some(found) if found != pin => return Err(OriginError::Pin("stale")),
        Some(_) => {}
    }
    let entry = consumer_root.join(&contract.entry);
    let metadata = fs::symlink_metadata(&entry).map_err(|_| invalid("entry"))?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.dev() != value["entry"]["device"].as_u64().unwrap_or(0)
        || metadata.ino() != value["entry"]["inode"].as_u64().unwrap_or(0)
        || fsio::hash_file(&entry).map(|hex| format!("sha256:{hex}"))? != origin.binary_sha256
    {
        return Err(invalid("entry"));
    }
    let lock = read_lock(&consumer_root.join(&contract.lock)).map_err(|_| invalid("lock"))?;
    if value["lock"]["sha256"] != fsio::sha256_label(&lock).as_str() {
        return Err(invalid("lock"));
    }
    Ok(json!({
        "contract": CONTRACT,
        "record": {"path": path_text(&consumer_root.join(RECORD)), "sha256": digest},
        "origin": {"key": pin.key.as_str(), "origin_digest": origin.origin_digest, "producer": origin.producer},
        "entry": value["entry"],
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

/// Retires the placement of `consumer_root`: removes the entry (only its own
/// inode), the lock (only its own bytes) and the record, then releases the
/// pin when it is still this placement's.
pub fn retire(consumer_root: &Path) -> Result<Retired, OriginError> {
    let contract = contract()?;
    let (value, _) = read_record(consumer_root)?;
    let (store, pin) = recorded_pin(consumer_root, &value)?;
    let entry = consumer_root.join(&contract.entry);
    let lock = consumer_root.join(&contract.lock);
    let placed = (
        value["entry"]["device"].as_u64().unwrap_or(0),
        value["entry"]["inode"].as_u64().unwrap_or(0),
    );
    let entry_removed = fsio::device_inode(&entry).ok() == Some(placed);
    if entry_removed {
        fs::remove_file(&entry)?;
    }
    // A lock that cannot be read as this placement's bytes is not removed.
    let lock_removed = read_lock(&lock)
        .ok()
        .is_some_and(|bytes| value["lock"]["sha256"] == fsio::sha256_label(&bytes).as_str());
    if lock_removed {
        fs::remove_file(&lock)?;
    }
    fs::remove_file(consumer_root.join(RECORD))?;
    fsio::fsync_dir(lock.parent().ok_or(invalid("lock"))?)?;
    let pin_released = release_pin(&store, &pin)?;
    Ok(Retired {
        entry_removed,
        lock_removed,
        pin_released,
    })
}

/// A private clone of `source` at `destination` (which must not exist)
/// under a fresh single-link inode, mode 0500. Returns its (device, inode).
fn clone(source: &Path, destination: &Path) -> Result<(u64, u64), OriginError> {
    let parent = destination.parent().ok_or(invalid("entry_path"))?;
    fsio::create_private_dirs(parent)?;
    let token = hostproc::random_hex(16).ok_or(OriginError::Store("nonce_unavailable"))?;
    let staged = parent.join(format!(".kagiroi-broker.placement.{token}"));
    let copied = (|| {
        // std::fs::copy clones on APFS (fclonefileat) and copies elsewhere.
        fs::copy(source, &staged)?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o500))?;
        fsio::sync_file(&File::open(&staged)?)?;
        crate::devcycle::snapshot::rename_exclusive(&staged, destination)
    })();
    if let Err(error) = copied {
        let _ = fs::remove_file(&staged);
        return Err(error.into());
    }
    fsio::fsync_dir(parent)?;
    Ok(fsio::device_inode(destination)?)
}

fn write_new(path: &Path, payload: &[u8]) -> Result<(), OriginError> {
    let parent = path.parent().ok_or(invalid("record_path"))?;
    fsio::create_private_dirs(parent)?;
    let token = hostproc::random_hex(16).ok_or(OriginError::Store("nonce_unavailable"))?;
    let staged = parent.join(format!(".broker-entry.placement-write.{token}"));
    let written = create_file(&staged, payload, 0o600)
        .and_then(|()| crate::devcycle::snapshot::rename_exclusive(&staged, path));
    if let Err(error) = written {
        let _ = fs::remove_file(&staged);
        return Err(error.into());
    }
    fsio::fsync_dir(parent)?;
    Ok(())
}

#[cfg(test)]
#[path = "broker_entry_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "broker_entry_join_tests.rs"]
mod join_tests;
