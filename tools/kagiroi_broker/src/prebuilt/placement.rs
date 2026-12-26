//! Consumer placement of a verified origin and PrebuiltIsolatedCycleOwnerV2
//! (Issue #195 PR2b).
//!
//! [`place_origin`] runs in a consumer checkout under that consumer's own
//! broker owner (its owner directory and lease, with the owner's publication
//! fence). It verifies the origin, requires the consumer's clean HEAD
//! generation to be the origin's base, pins the origin in the store, places
//! the executable at the profile's local path as an APFS clone
//! (`std::fs::copy` uses `fclonefileat`; never a hard link: the placed file
//! is its own single-link inode), observes it and seals a
//! PrebuiltXtaskMaterializationV2 record in the owner directory with the
//! existing no-replace owner protocol. A pointer beside the executable names
//! the store, the key, the record and its owner; [`retire_placement`]
//! removes the placement and releases the pin.
//!
//! [`admit`] is the v2 path of [`super::isolated_owner`]: the placed bytes of
//! another checkout's producer own a DevelopmentCycle only when the origin
//! verifies, its base is the consumer's clean HEAD, the record validates
//! against the present executable (digest, size, device, inode) and the
//! consumer's pin is present and names this placement's lease.
//!
//! The v1 producer/materialization records and readers are unchanged; a v1
//! stamp next to the executable keeps the v1 path. Diagnostic records only.

use super::origin::{
    ConsumerObservation, LocalOwner, OriginError, OriginKeyInputs, OriginKeyV2, OriginPin,
    VerifiedOrigin, create_file, lookup_origin, materialization_v2, observe_consumer, path_text,
    pin_origin, read_pin, release_pin, validate_materialization_v2,
};
use super::{Profile, hex64, keys};
use crate::{
    fsio, gitio::Git, hostproc, native_recovery::publication::Fixed, protected_data as data,
    sourcegen,
};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The consumer's sealed PrebuiltXtaskMaterializationV2 in its owner directory.
pub const RECORD: &str = "prebuilt-xtask-materialization-v2.json";
pub const POINTER_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_placement.v1";
pub const POINTER_CONTRACT: &str = "BuildFlightBrokerV1.PrebuiltXtaskPlacementV1";
pub const OWNER_CONTRACT: &str = "PrebuiltIsolatedCycleOwnerV2";
const OWNER_BASE: &str = "out/run/build-broker/owner-artifacts-v2";
const MAX_RECORD: usize = 1 << 20;
const POINTER_KEYS: &[&str] = &[
    "schema",
    "contract",
    "store_root",
    "key",
    "materialization",
    "publication_owner",
    "role",
    "acceptance_eligible",
    "release_proof",
    "direct_merge",
];

/// The placement pointer beside the profile's executable.
pub fn pointer_path(root: &Path, profile: Profile) -> PathBuf {
    root.join(format!(
        "{}.kagiroi-origin-placement.json",
        profile.binary()
    ))
}

fn io_error(error: io::Error) -> OriginError {
    OriginError::Io(error.to_string())
}
fn owner_value(owner: &LocalOwner) -> Value {
    json!({"lease_epoch": owner.lease_epoch, "owner_nonce": owner.owner_nonce})
}
/// `<root>/out/run/build-broker/owner-artifacts-v2/<action>/<epoch>.<nonce>`.
fn owner_directory(root: &Path, dir: &Path, owner: &LocalOwner) -> bool {
    let action = dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or("");
    hex64(action)
        && hex64(&owner.owner_nonce)
        && owner.lease_epoch > 0
        && dir
            == root
                .join(OWNER_BASE)
                .join(action)
                .join(format!("{}.{}", owner.lease_epoch, owner.owner_nonce))
}

/// A sealed consumer placement.
#[derive(Clone, Debug)]
pub struct Placement {
    pub origin: VerifiedOrigin,
    pub observed: ConsumerObservation,
    pub record_path: PathBuf,
    /// `sha256:` of the sealed record bytes.
    pub record_digest: String,
    pub pointer_path: PathBuf,
    pub pin_path: PathBuf,
}

/// Places the origin of `inputs` (with the consumer's own toolchain
/// observation, so another toolchain is another key and a miss) into
/// `consumer_root` under the consumer's owner `owner_root` / `owner`.
/// `fence` is that owner's publication fence and `env` the environment the
/// consumer's producer child would get. Refuses unless the origin verifies,
/// the consumer's checkout hashes the origin's input manifest to the origin's
/// input identity ([`super::identity::digest`]) and the consumer has no local
/// executable, stamp or pointer at the profile's path.
#[allow(clippy::too_many_arguments)]
pub fn place_origin(
    store_root: &Path,
    inputs: &OriginKeyInputs,
    consumer_root: &Path,
    owner_root: &Path,
    owner: &LocalOwner,
    git: &Git,
    env: &crate::envscan::Env,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> Result<Placement, OriginError> {
    let base = sourcegen::clean_head_generation(git, consumer_root)
        .map_err(|_| OriginError::Placement("consumer_head"))?;
    let identity =
        super::identity::digest(consumer_root, &inputs.input_identity.manifest, env, git)
            .map_err(|_| OriginError::Placement("input_identity_unobservable"))?;
    place_at(
        store_root,
        inputs,
        consumer_root,
        &base,
        &identity,
        owner_root,
        owner,
        fence,
    )
}

/// [`place_origin`] with the consumer's clean HEAD generation and its digest
/// of the origin's input manifest already taken.
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_at(
    store_root: &Path,
    inputs: &OriginKeyInputs,
    consumer_root: &Path,
    clean_base: &str,
    consumer_identity: &str,
    owner_root: &Path,
    owner: &LocalOwner,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> Result<Placement, OriginError> {
    let invalid = OriginError::Placement;
    let key = inputs.key()?;
    if fs::canonicalize(consumer_root).ok().as_deref() != Some(consumer_root) {
        return Err(invalid("consumer_checkout"));
    }
    if fs::canonicalize(store_root).ok().as_deref() != Some(store_root)
        || store_root.starts_with(consumer_root)
        || consumer_root.starts_with(store_root)
    {
        return Err(invalid("store_root"));
    }
    if !owner_directory(consumer_root, owner_root, owner) {
        return Err(invalid("owner"));
    }
    let origin = lookup_origin(store_root, &key)?.ok_or(OriginError::Missing)?;
    if origin.inputs != *inputs {
        return Err(OriginError::KeyMismatch);
    }
    if consumer_identity != origin.inputs.input_identity.digest {
        return Err(invalid("input_identity"));
    }
    let profile = inputs.profile;
    let binary = consumer_root.join(profile.binary());
    let pointer = pointer_path(consumer_root, profile);
    if [&binary, &pointer, &consumer_root.join(profile.stamp())]
        .iter()
        .any(|path| fsio::lexists(path))
    {
        return Err(invalid("consumer_output_exists"));
    }
    fence().map_err(io_error)?;
    let checkout = fs::symlink_metadata(consumer_root)?;
    let pin = OriginPin {
        key: key.clone(),
        checkout_root: consumer_root.into(),
        checkout_device: checkout.dev(),
        checkout_inode: checkout.ino(),
        owner: owner.clone(),
    };
    // Pinned before the clone: collection of the key refuses from here on.
    let pin_path = pin_origin(store_root, &pin)?;
    let mut placed = None;
    let result = (|| -> Result<Placement, OriginError> {
        let pinned = lookup_origin(store_root, &key)?.ok_or(OriginError::Missing)?;
        if pinned.origin_digest != origin.origin_digest {
            return Err(invalid("origin_changed"));
        }
        placed = Some(clone(&pinned.binary_path, &binary)?);
        let observed = observe_consumer(consumer_root, profile, clean_base)?;
        let record = materialization_v2(&pinned, &observed, owner);
        validate_materialization_v2(&record, &pinned, &observed)?;
        fence().map_err(io_error)?;
        let fixed = Fixed::new(owner_root, RECORD)?;
        let record_path = fixed.path.clone();
        let sealed = fixed.publish(&data::encode(&record), &mut *fence)?;
        let value = json!({
            "schema": POINTER_SCHEMA,
            "contract": POINTER_CONTRACT,
            "store_root": path_text(store_root),
            "key": key.as_str(),
            "materialization": {"path": path_text(&record_path), "sha256": sealed.digest},
            "publication_owner": owner_value(owner),
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
            "direct_merge": false,
        });
        fence().map_err(io_error)?;
        write_new(&pointer, &data::encode(&value))?;
        Ok(Placement {
            origin: pinned,
            observed,
            record_path,
            record_digest: sealed.digest,
            pointer_path: pointer.clone(),
            pin_path: pin_path.clone(),
        })
    })();
    if result.is_err() {
        // Undo only what this call created: its own inode and its own pin.
        if let Some(identity) = placed
            && fsio::device_inode(&binary).ok() == Some(identity)
        {
            let _ = fs::remove_file(&binary);
        }
        let _ = release_pin(store_root, &pin);
    }
    result
}

/// A private clone of `source` at `destination` (which must not exist) under
/// a fresh single-link inode, mode 0500. Returns its (device, inode).
fn clone(source: &Path, destination: &Path) -> Result<(u64, u64), OriginError> {
    let parent = destination
        .parent()
        .ok_or(OriginError::Placement("binary_path"))?;
    fsio::create_private_dirs(parent)?;
    let token = hostproc::random_hex(16).ok_or(OriginError::Store("nonce_unavailable"))?;
    let staged = parent.join(format!(".xtask.placement.{token}"));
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
    let parent = path.parent().ok_or(OriginError::Placement("pointer"))?;
    let token = hostproc::random_hex(16).ok_or(OriginError::Store("nonce_unavailable"))?;
    let staged = parent.join(format!(".xtask.placement-pointer.{token}"));
    let written = create_file(&staged, payload, 0o600)
        .and_then(|()| crate::devcycle::snapshot::rename_exclusive(&staged, path));
    if let Err(error) = written {
        let _ = fs::remove_file(&staged);
        return Err(error.into());
    }
    fsio::fsync_dir(parent)?;
    Ok(())
}

/// The pointer's exact recorded form.
struct Pointer {
    store_root: PathBuf,
    key: OriginKeyV2,
    record_path: PathBuf,
    record_digest: String,
    owner: LocalOwner,
}
fn read_pointer(root: &Path, profile: Profile) -> Result<Pointer, OriginError> {
    let invalid = || OriginError::Placement("pointer");
    let blob = data::Blob::read(&pointer_path(root, profile), 64 << 10, Some(0o600))
        .map_err(|_| invalid())?;
    let value = blob.json().map_err(|_| invalid())?;
    let record = &value["materialization"];
    let owner = &value["publication_owner"];
    if blob.bytes != data::encode(&value)
        || !keys(&value, POINTER_KEYS)
        || value["schema"] != POINTER_SCHEMA
        || value["contract"] != POINTER_CONTRACT
        || value["role"] != "diagnostic_fallback"
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
        || value["direct_merge"] != false
        || !keys(record, &["path", "sha256"])
        || !record["sha256"]
            .as_str()
            .is_some_and(super::inputs::digest_text)
        || !keys(owner, &["lease_epoch", "owner_nonce"])
    {
        return Err(invalid());
    }
    let owner = LocalOwner {
        lease_epoch: owner["lease_epoch"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(invalid)?,
        owner_nonce: owner["owner_nonce"]
            .as_str()
            .filter(|s| hex64(s))
            .ok_or_else(invalid)?
            .into(),
    };
    let store_root = PathBuf::from(value["store_root"].as_str().unwrap_or(""));
    if fs::canonicalize(&store_root).ok().as_ref() != Some(&store_root)
        || store_root.starts_with(root)
    {
        return Err(OriginError::Placement("store_root"));
    }
    let record_path = PathBuf::from(record["path"].as_str().unwrap_or(""));
    if record_path.file_name().and_then(|n| n.to_str()) != Some(RECORD)
        || !record_path
            .parent()
            .is_some_and(|dir| owner_directory(root, dir, &owner))
    {
        return Err(OriginError::Placement("record_path"));
    }
    Ok(Pointer {
        store_root,
        key: value["key"]
            .as_str()
            .and_then(OriginKeyV2::recorded)
            .ok_or_else(invalid)?,
        record_path,
        record_digest: record["sha256"].as_str().unwrap_or("").into(),
        owner,
    })
}

/// PrebuiltIsolatedCycleOwnerV2: the debug executable placed in `root` from
/// another checkout's origin may own a DevelopmentCycle whose working tree
/// holds a candidate applied as data, only when
/// * the placement pointer, the consumer's sealed MaterializationV2 record
///   (by digest, in its owner directory) and the origin all verify;
/// * the origin's base generation is `base_generation`, the consumer's clean
///   HEAD generation, and the record is for this checkout (device, inode);
/// * the present executable is the record's: the origin's digest and size
///   under the record's own single-link device/inode (not the store's);
/// * the consumer's pin of the origin is present and names this checkout and
///   the record's owner lease.
///
/// The cycle code is then base code produced by a verified broker producer
/// flight of the same commit; candidate code runs only in the isolated gate
/// lane. A host diagnostic: no containment, acceptance or release claim.
pub fn admit(root: &Path, base_generation: &str, profile: Profile) -> Result<Value, OriginError> {
    let pointer = read_pointer(root, profile)?;
    let origin = lookup_origin(&pointer.store_root, &pointer.key)?.ok_or(OriginError::Missing)?;
    let record = data::Blob::read(&pointer.record_path, MAX_RECORD, Some(0o600))
        .map_err(|_| OriginError::Placement("record"))?;
    if record.digest != pointer.record_digest {
        return Err(OriginError::Placement("record_digest"));
    }
    let value = record
        .json()
        .map_err(|_| OriginError::Placement("record"))?;
    if record.bytes != data::encode(&value) {
        return Err(OriginError::Placement("record"));
    }
    if value["publication_owner"] != owner_value(&pointer.owner) {
        return Err(OriginError::Placement("publication_owner"));
    }
    let observed = observe_consumer(root, profile, base_generation)?;
    validate_materialization_v2(&value, &origin, &observed)?;
    let expected = OriginPin {
        key: pointer.key.clone(),
        checkout_root: root.into(),
        checkout_device: observed.checkout_device,
        checkout_inode: observed.checkout_inode,
        owner: pointer.owner.clone(),
    };
    match read_pin(&pointer.store_root, &pointer.key, root)? {
        None => return Err(OriginError::Pin("missing")),
        Some(pin) if pin != expected => return Err(OriginError::Pin("stale")),
        Some(_) => {}
    }
    Ok(json!({
        "contract": OWNER_CONTRACT,
        "origin": {"key": origin.key.as_str(), "origin_digest": origin.origin_digest, "producer": origin.producer},
        "materialization": {"path": path_text(&pointer.record_path), "sha256": pointer.record_digest},
        "binary": value["local_binary"],
        "base_source_generation": format!("sha256:{base_generation}"),
        "input_identity": origin.inputs.input_identity.digest,
        "candidate_execution": "seatbelt-cargo",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

/// What [`retire_placement`] removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retired {
    /// The placed executable was the record's inode and was removed; a file
    /// that is no longer the placement (e.g. a later local build) is kept.
    pub binary_removed: bool,
    pub pin_released: bool,
}

/// Retires the consumer placement in `root`: removes the placed executable
/// (only the record's own inode), the pointer, and releases the pin when it is
/// still this placement's. The sealed record stays as owner history.
pub fn retire_placement(root: &Path, profile: Profile) -> Result<Retired, OriginError> {
    let pointer = read_pointer(root, profile)?;
    let record = data::Blob::read(&pointer.record_path, MAX_RECORD, Some(0o600))
        .ok()
        .filter(|record| record.digest == pointer.record_digest)
        .and_then(|record| record.json().ok());
    let binary = root.join(profile.binary());
    let checkout = fs::symlink_metadata(root)?;
    let (device, inode) = match &record {
        Some(value) => (
            value["consumer"]["device"].as_u64().unwrap_or(0),
            value["consumer"]["inode"].as_u64().unwrap_or(0),
        ),
        None => (checkout.dev(), checkout.ino()),
    };
    let placed = record.as_ref().map(|value| {
        (
            value["local_binary"]["device"].as_u64().unwrap_or(0),
            value["local_binary"]["inode"].as_u64().unwrap_or(0),
        )
    });
    let binary_removed = placed.is_some() && fsio::device_inode(&binary).ok() == placed;
    if binary_removed {
        fs::remove_file(&binary)?;
    }
    fs::remove_file(pointer_path(root, profile))?;
    fsio::fsync_dir(
        binary
            .parent()
            .ok_or(OriginError::Placement("binary_path"))?,
    )?;
    let pin = OriginPin {
        key: pointer.key,
        checkout_root: root.into(),
        checkout_device: device,
        checkout_inode: inode,
        owner: pointer.owner,
    };
    let pin_released = release_pin(&pointer.store_root, &pin)?;
    Ok(Retired {
        binary_removed,
        pin_released,
    })
}

#[cfg(test)]
#[path = "placement_tests.rs"]
mod tests;
