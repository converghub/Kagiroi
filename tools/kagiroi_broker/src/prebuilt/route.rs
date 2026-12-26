//! PrebuiltXtaskOriginRouteV1 (Issue #195 PR2c): which xtask the prebuilt
//! debug/release producer flight leaves in a checkout whose creator opted it
//! into an origin store.
//!
//! Opt-in: `.git/kagiroi/xtask-origin-store.json` in the checkout, written by
//! whoever created the checkout (the Task runtime writes it into the lanes it
//! creates). It names one private store directory outside the checkout. It
//! is not part of the source generation and changes no argv, class, policy
//! entry or action identity. Without it nothing here runs and the producer
//! flight is exactly the v1 producer.
//!
//! With it, under its own owner (lease, owner directory and publication
//! fence), before any child, the producer flight compares its checkout with
//! the published origins: an origin whose profile, semantic env digest and
//! toolchain observation equal this flight's, and whose input manifest this
//! checkout hashes to the origin's input identity ([`super::identity`]), is
//! the same build, whatever the commit:
//! * hit: the origin is placed ([`super::placement::place_at`], which
//!   verifies it from the store alone, pins it and seals a
//!   PrebuiltXtaskMaterializationV2) and no child runs. The cycle owner is
//!   then PrebuiltIsolatedCycleOwnerV2;
//! * miss: the child builds as v1; after the v1 materialization and the
//!   inputs record are sealed, the flight derives the input identity of its
//!   own build from Cargo's dep-info, claims the key ([`origin::claim_origin`],
//!   fencing every earlier claim) and publishes ([`origin::publish_origin`]).
//!   A build whose inputs cannot be observed exactly is not published
//!   (`unshareable` with the reason). The checkout keeps its own v1
//!   executable and the v1 cycle owner;
//! * refused (a matching origin does not verify, the placement failed, or
//!   this checkout cannot be hashed): the child builds as v1 and nothing is
//!   published.
//!
//! The route record in the owner directory says which, with the typed reason.
//! Before a miss builds, the producer joins a producer of the same pre-build
//! key that is already building in another checkout
//! ([`super::prejoin`], PrebuiltXtaskOriginPrejoinV1): it waits (bounded),
//! then runs this exact check again, and only that check places. A producer
//! that builds holds the key's in-flight claim and records its terminal
//! state; a waiter takes over only a provably stopped or failed producer.
//! The route record's `join` says what the join phase did. Producers that
//! still build the same identity concurrently (different pre-build keys, a
//! join timeout) are settled by the origin claim: the later claim fences the
//! earlier one, which then publishes nothing. A producer that stops before
//! publishing is never resumed (broker recovery replays no workload) and a
//! newer claim fences it.
//!
//! Diagnostic records only: no acceptance, release proof or direct merge.

use super::Profile;
use super::identity;
use super::inputs::Toolchain;
use super::origin::{
    self, LocalOwner, OriginError, OriginOwner, OriginPublication, OriginRequest, VerifiedOrigin,
};
use super::placement::{self, Placement};
use crate::envscan::Env;
use crate::gitio::Git;
use crate::native_recovery::publication::Fixed;
use crate::{fsio, hostproc, protected_data as data};
use serde_json::{Value, json};
use std::io;
use std::path::{Path, PathBuf};

/// The checkout's opt-in, relative to its root.
pub const CONFIG: &str = ".git/kagiroi/xtask-origin-store.json";
pub const CONFIG_SCHEMA: &str = "kagiroi.build_flight_broker.xtask_origin_store_config.v1";
/// The route record in the producer's owner directory.
pub const RECORD: &str = "prebuilt-xtask-origin-route.json";
pub const SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_origin_route.v1";
pub const CONTRACT: &str = "BuildFlightBrokerV1.PrebuiltXtaskOriginRouteV1";
const EFFECT_CLASS: &str = "place_or_publish_prebuilt_xtask_origin";
const AUTHORIZATION_MODE: &str = "checkout_creator_opt_in_under_owner_lease";
const ROLLBACK_POSTURE: &str = "retire_placement_or_collect_unpinned_origin";
const MAX_CONFIG: usize = 4096;
const MAX_RECORD: usize = 1 << 20;

/// The routes a record names.
pub const PLACED: &str = "placed";
pub const PUBLISHED: &str = "published";
pub const PUBLISHED_HIT: &str = "published_hit";
pub const PUBLICATION_CONFLICT: &str = "publication_conflict";
pub const PUBLICATION_SUPERSEDED: &str = "publication_superseded";
pub const PUBLICATION_REFUSED: &str = "publication_refused";
pub const BUILT_REFUSED: &str = "built_refused";
pub const UNROUTED: &str = "unrouted";
pub const UNSHAREABLE: &str = "unshareable";

/// The store directory the checkout opted into: `None` when the checkout has
/// no opt-in. `Err` is a typed reason; the producer then builds as v1.
pub fn config(root: &Path) -> Result<Option<PathBuf>, String> {
    let path = root.join(CONFIG);
    if !fsio::lexists(&path) {
        return Ok(None);
    }
    let invalid = || "prebuilt_origin_route_config_invalid".to_string();
    let blob = data::Blob::read(&path, MAX_CONFIG, Some(0o600)).map_err(|_| invalid())?;
    let value = blob.json().map_err(|_| invalid())?;
    if blob.bytes != data::encode(&value)
        || !super::keys(&value, &["schema", "store_root"])
        || value["schema"] != CONFIG_SCHEMA
    {
        return Err(invalid());
    }
    let store = PathBuf::from(value["store_root"].as_str().ok_or_else(invalid)?);
    if !super::inputs::absolute_text(&super::origin::path_text(&store))
        || data::Directory::private(&store).is_err()
    {
        return Err("prebuilt_origin_route_store_not_private".into());
    }
    if store.starts_with(root) || root.starts_with(&store) {
        return Err("prebuilt_origin_route_store_overlaps_checkout".into());
    }
    Ok(Some(store))
}

/// The bytes of an opt-in naming `store_root`.
pub fn config_bytes(store_root: &Path) -> Vec<u8> {
    data::encode(&json!({"schema": CONFIG_SCHEMA, "store_root": store_root}))
}

/// What a producer flight compares and publishes besides its input
/// identity: its profile, semantic env digest and toolchain observation.
#[derive(Clone, Debug)]
pub struct Planned {
    pub store: PathBuf,
    pub profile: Profile,
    pub semantic_env_digest: String,
    pub toolchain: Toolchain,
    /// The clean HEAD generation, which is the flight's source generation.
    pub clean_base: String,
}
/// Published origins compared per decision, newest first.
const CANDIDATES: usize = 64;

/// The producer flight's route plan: `Ok(None)` without an opt-in; `Err` is
/// the typed reason an opted-in producer builds as v1 without an origin.
/// `toolchain` is the flight's own pre-lease observation and
/// `semantic_env_digest` its own; `clean_base` reads the clean HEAD
/// generation, which must be `source_before` (the checkout hashes its
/// working tree, which is then its HEAD).
pub fn plan(
    root: &Path,
    class: &str,
    source_before: &str,
    semantic_env_digest: &str,
    toolchain: Result<&Toolchain, &str>,
    profile: Profile,
    clean_base: impl FnOnce() -> Result<String, String>,
) -> Result<Option<Planned>, String> {
    let Some(store) = config(root)? else {
        return Ok(None);
    };
    if class != "authority-free-local-diagnostic" {
        return Err("prebuilt_origin_route_class_unsupported".into());
    }
    let toolchain = toolchain
        .map_err(|reason| format!("prebuilt_origin_route_inputs_unobservable:{reason}"))?;
    let base = clean_base().map_err(|_| "prebuilt_origin_route_head_unreadable".to_string())?;
    if base != source_before {
        return Err("prebuilt_origin_route_source_not_clean_head".into());
    }
    if !super::inputs::digest_text(semantic_env_digest) {
        return Err("prebuilt_origin_route_semantic_env_invalid".into());
    }
    Ok(Some(Planned {
        store,
        profile,
        semantic_env_digest: semantic_env_digest.into(),
        toolchain: toolchain.clone(),
        clean_base: base,
    }))
}

/// What the producer does before its child.
#[derive(Debug)]
pub enum Decision {
    /// A published origin was placed under this owner: no child runs.
    Placed(Box<Placement>),
    /// No published origin is this build: the child builds and publishes.
    Miss {
        /// Candidates of this profile, env and toolchain that were compared.
        compared: usize,
    },
    /// The child builds as v1 and nothing is published.
    Refused(String),
}

#[derive(Debug)]
pub struct Decided {
    pub decision: Decision,
    pub elapsed_ms: u64,
}

/// Decides under the producer's owner `owner` (its directory `owner_root`,
/// `fence` its publication fence) with `env`, the environment its child would
/// get. The first candidate whose input manifest this checkout hashes to the
/// candidate's input identity is placed; the placement verifies it from the
/// store alone, so a matching origin that does not verify is a refusal with
/// that reason, never a miss.
pub fn decide(
    planned: &Planned,
    root: &Path,
    owner_root: &Path,
    owner: &LocalOwner,
    env: &Env,
    git: &Git,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> Decided {
    let started = hostproc::monotonic_ms();
    let mut compared = 0usize;
    let mut decision = None;
    for (_, inputs) in origin::candidates(&planned.store, CANDIDATES) {
        if inputs.profile != planned.profile
            || inputs.semantic_env_digest != planned.semantic_env_digest
            || inputs.toolchain != planned.toolchain
            || identity::shareable(&inputs.input_identity.manifest).is_err()
        {
            continue;
        }
        compared += 1;
        let digest = match identity::digest(root, &inputs.input_identity.manifest, env, git) {
            Ok(digest) => digest,
            Err(reason) => {
                decision = Some(Decision::Refused(format!(
                    "prebuilt_origin_input_identity_unobservable:{reason}"
                )));
                break;
            }
        };
        if digest != inputs.input_identity.digest {
            continue;
        }
        decision = Some(
            match placement::place_at(
                &planned.store,
                &inputs,
                root,
                &planned.clean_base,
                &digest,
                owner_root,
                owner,
                fence,
            ) {
                Ok(placed) => Decision::Placed(Box::new(placed)),
                Err(error) => Decision::Refused(format!(
                    "prebuilt_origin_placement_refused:{}",
                    error.reason()
                )),
            },
        );
        break;
    }
    Decided {
        decision: decision.unwrap_or(Decision::Miss { compared }),
        elapsed_ms: hostproc::monotonic_ms().saturating_sub(started),
    }
}

/// After a successful v1 build of a miss: derives the input identity of this
/// build, claims its key and publishes the origin from the producer
/// checkout's sealed v1 materialization and inputs record. Returns the route
/// and the record detail; collects the staging of superseded claims after a
/// publication (the claim is still current).
pub fn publish(planned: &Planned, root: &Path, env: &Env, git: &Git) -> (&'static str, Value) {
    let started = hostproc::monotonic_ms();
    let elapsed = || hostproc::monotonic_ms().saturating_sub(started);
    let identity = match identity::producer(root, planned.profile, env, git) {
        Ok(identity) => identity,
        Err(reason) => {
            return (
                UNSHAREABLE,
                json!({"reason": format!("prebuilt_origin_inputs_unshareable:{reason}"), "publish_ms": elapsed()}),
            );
        }
    };
    if let Err(reason) = identity::shareable(&identity.manifest) {
        return (
            UNSHAREABLE,
            json!({"reason": format!("prebuilt_origin_inputs_unshareable:{reason}"),
                   "input_identity": {"digest": identity.digest,
                                      "files": identity.manifest["depinfo_files"].as_array().map_or(0, Vec::len),
                                      "location_env": identity.manifest["location_env"]},
                   "publish_ms": elapsed()}),
        );
    }
    let request = OriginRequest {
        input_identity: identity.clone(),
        profile: planned.profile,
        semantic_env_digest: planned.semantic_env_digest.clone(),
    };
    let inputs = request.with(planned.toolchain.clone());
    let summary = json!({
        "digest": identity.digest,
        "files": identity.manifest["depinfo_files"].as_array().map_or(0, Vec::len),
        "build_script_packages": identity.manifest["build_script_packages"],
        "env": identity.manifest["env"],
        "location_env": identity.manifest["location_env"],
    });
    let key = match inputs.key() {
        Ok(key) => key,
        Err(error) => {
            return (
                PUBLICATION_REFUSED,
                json!({"reason": error.reason(), "input_identity": summary, "publish_ms": elapsed()}),
            );
        }
    };
    let claim = match origin::claim_origin(&planned.store, &key) {
        Ok(claim) => claim,
        Err(error) => {
            return (
                PUBLICATION_REFUSED,
                json!({"reason": format!("prebuilt_origin_claim_failed:{}", error.reason()), "key": key.as_str(), "input_identity": summary, "publish_ms": elapsed()}),
            );
        }
    };
    let staging = planned.store.join(format!(
        ".staging.{key}.{}.{}",
        claim.generation, claim.nonce
    ));
    let published = origin::publish_origin(&planned.store, root, &request, &claim);
    let common = |mut detail: Value| {
        detail["key"] = json!(key.as_str());
        detail["claim"] = claim_value(&claim);
        detail["input_identity"] = summary.clone();
        detail["staging"] = json!(staging);
        detail["publish_ms"] = json!(elapsed());
        detail
    };
    match published {
        Ok(OriginPublication::Published(found)) => {
            let collected = origin::collect_stale_staging(&planned.store, &claim)
                .map(|removed| json!(removed.len()))
                .unwrap_or_else(|error| json!(error.reason()));
            (
                PUBLISHED,
                common(
                    json!({"origin": origin_value(&found), "stale_staging_collected": collected}),
                ),
            )
        }
        Ok(OriginPublication::Hit(found)) => (
            PUBLISHED_HIT,
            common(json!({"origin": origin_value(&found)})),
        ),
        Err(error @ OriginError::Conflict { .. }) => {
            let record = match &error {
                OriginError::Conflict { record, .. } => json!(record),
                _ => Value::Null,
            };
            (
                PUBLICATION_CONFLICT,
                common(json!({"reason": error.reason(), "conflict_record": record})),
            )
        }
        Err(OriginError::OwnerSuperseded) => (
            PUBLICATION_SUPERSEDED,
            common(json!({"reason": OriginError::OwnerSuperseded.reason()})),
        ),
        Err(error) => (
            PUBLICATION_REFUSED,
            common(json!({"reason": error.reason()})),
        ),
    }
}

fn origin_value(origin: &VerifiedOrigin) -> Value {
    json!({"key": origin.key.as_str(), "dir": origin.dir, "origin_digest": origin.origin_digest,
           "binary_sha256": origin.binary_sha256, "binary_size": origin.binary_size,
           "producer": origin.producer})
}
fn claim_value(claim: &OriginOwner) -> Value {
    json!({"generation": claim.generation, "nonce": claim.nonce})
}

/// The record detail of a placement.
pub fn placed_value(placed: &Placement, elapsed_ms: u64) -> Value {
    json!({
        "origin": origin_value(&placed.origin),
        "input_identity": {"digest": placed.origin.inputs.input_identity.digest,
                           "files": placed.origin.inputs.input_identity.manifest["depinfo_files"].as_array().map_or(0, Vec::len),
                           "location_env": placed.origin.inputs.input_identity.manifest["location_env"]},
        "placement": {"record_path": placed.record_path, "record_digest": placed.record_digest,
                      "pointer_path": placed.pointer_path, "pin_path": placed.pin_path,
                      "binary_sha256": placed.observed.binary_sha256,
                      "binary_device": placed.observed.binary_device,
                      "binary_inode": placed.observed.binary_inode},
        "place_ms": elapsed_ms,
    })
}

/// The route record: what the producer flight did with the origin store
/// (`planned` absent for an opted-in producer that could not plan).
pub fn record(
    store: Option<&Path>,
    planned: Option<&Planned>,
    route: &str,
    detail: Value,
) -> Value {
    let key = detail["key"]
        .as_str()
        .or(detail["origin"]["key"].as_str())
        .map(str::to_string);
    json!({
        "schema": SCHEMA,
        "contract": CONTRACT,
        "store_root": store.or(planned.map(|p| p.store.as_path())),
        "key": key,
        "profile": planned.map(|p| p.profile.name()),
        "semantic_env_digest": planned.map(|p| p.semantic_env_digest.clone()),
        "toolchain_digest": planned.map(|p| p.toolchain.digest()),
        "route": route,
        "detail": detail,
        "effect_class": EFFECT_CLASS,
        "authorization_mode": AUTHORIZATION_MODE,
        "rollback_posture": ROLLBACK_POSTURE,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    })
}

/// Seals `value` once in the owner directory with the owner's fence.
pub fn seal(
    owner_root: &Path,
    value: &Value,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<PathBuf> {
    let fixed = Fixed::new(owner_root, RECORD)?;
    let path = fixed.path.clone();
    fixed.publish(&data::encode(value), fence)?;
    Ok(path)
}

/// For a completed owner directory: `None` unless its route record says the
/// origin was placed; then the original bytes of the route record and of the
/// MaterializationV2 record it names, which bind that owner's result. A
/// route record that is present but invalid is an error.
pub fn placed_components(owner_dir: &Path) -> io::Result<Option<Vec<Vec<u8>>>> {
    let path = owner_dir.join(RECORD);
    if !fsio::lexists(&path) {
        return Ok(None);
    }
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "prebuilt_origin_route_record_invalid",
        )
    };
    let blob = data::Blob::read(&path, MAX_RECORD, Some(0o600))?;
    let value = blob.json()?;
    if blob.bytes != data::encode(&value)
        || value["schema"] != SCHEMA
        || value["contract"] != CONTRACT
    {
        return Err(invalid());
    }
    if value["route"] != PLACED {
        return Ok(None);
    }
    let placement = &value["detail"]["placement"];
    let record_path = owner_dir.join(placement::RECORD);
    if placement["record_path"] != super::origin::path_text(&record_path).as_str() {
        return Err(invalid());
    }
    let materialization = data::Blob::read(&record_path, MAX_RECORD, Some(0o600))?;
    if placement["record_digest"] != materialization.digest.as_str() {
        return Err(invalid());
    }
    Ok(Some(vec![blob.bytes, materialization.bytes]))
}

#[cfg(test)]
#[path = "route_tests.rs"]
mod tests;
