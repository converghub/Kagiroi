//! Gate target seeds (#239 P4): an immutable dependency seed for one
//! isolated Cargo gate, built once and placed into the gate target of every
//! later lane of the same inputs, through a store beside the lanes
//! ([`crate::sealed_store`]).
//!
//! Enabled only by an explicit opt-in the Task runtime writes into a lane
//! (`.git/kagiroi/gate-target-seed-store.json`, outside the source
//! generation) when its runner is configured for it
//! ([`GateSeedConfig`], an isolated evaluation setting; the canonical
//! default has none). Without the opt-in nothing here runs and no record
//! changes.
//!
//! Inputs and identity ([`seed_key`]): the dependency area (key, vendor and
//! lockfile digests), the base commit's Cargo inputs read from its objects
//! ([`crate::gate_seed_tree::base_layout`]; never the candidate), the
//! prepared gate command's tool, toolchain and SDK contents, argv,
//! environment and Seatbelt profile, normalized to the lane's roles
//! ([`crate::verification_reuse_context::capture_prepared_inputs`]), and the
//! artifact policy decision of the gate argv.
//!
//! Flow for the gate's first run in a lane:
//! * a published, unquarantined key is pinned, re-hashed against its seal,
//!   cloned into the empty gate target and hashed again (`placed`);
//! * otherwise the lane joins the broker's in-flight marker of the key
//!   (`prejoin::join_with`): one producer builds while the others wait. The
//!   producer is admitted under the store's cap, writes its intent before
//!   its child, builds the stub workspace inside its own gate lane root in
//!   the same Seatbelt Cargo domain (its write roots are the lane's, as for
//!   every gate), and only then does this trusted process clone the
//!   allowlisted crates.io units into the store staging, seal it, make it
//!   read-only and publish it (rename, never replacing a key);
//! * eligibility is decided first, before anything is joined or built: a
//!   lane places one seed, into its first run's empty target; a run after
//!   another gate wrote the target, or after the lane's seed was used, is a
//!   typed miss (`seed_target_not_empty`, `seed_target_used_in_lane`);
//! * typed misses (`absent:<reason>`): the store cannot be used, a confirmed
//!   producer failure, the cap (a selection beyond one reservation is
//!   recorded and not built again), another volume, an ineligible placement.
//!   The gate then builds as before, in its own target. Typed blocks
//!   (`blocked:<reason>`): any detected corruption (the key is quarantined
//!   and kept), an authority or store anomaly, an unknown input, a producer
//!   whose end is not confirmed, a wait that reached its limit (the waiter's
//!   own limit is `seed_join_deadline_own`, the producer's
//!   `seed_producer_termination_unknown`). The gate does not run.
//!
//! A claim's records (intent, pending record, reservation, staging) are
//! released only after the broker's marker no longer holds the claim as
//! building; when the marker cannot be written they all stay and the lane
//! keeps the producer's receipt. A claim whose producer's end was not
//! confirmed, or whose end could not be written, stays held until the Task
//! runtime finds the child's original supervisor receipt bound to that
//! claim's intent confirming the child and its descendants ended
//! ([`close_lane_claims`]); a record that the cycle ended is not enough.
//!
//! Diagnostic records only: no acceptance, release proof or direct merge.
use crate::TaskError;
use crate::cargo_domain::CargoSandbox;
use crate::domain::{regular, rejected};
use crate::durable_fs as durable;
use crate::gate_seed_tree::{self as tree, BaseLayout, PlaceError};
use crate::sealed_store::{
    self as store, ArtifactFamily, ClaimId, Intent, LaneBinding, SealedStore, owner_alive,
    owner_value,
};
use kagiroi_broker::prebuilt::prejoin;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// A lane's opt-in, written by the Task runtime before the cycle.
pub(crate) const OPT_IN: &str = ".git/kagiroi/gate-target-seed-store.json";
const OPT_IN_SCHEMA: &str = "kagiroi.gate_target_seed.opt_in.v1";
pub(crate) const CONTRACT: &str = "kagiroi.gate_target_seed.v1";
pub(crate) const SEAL_SCHEMA: &str = "kagiroi.gate_target_seed.seal.v1";
const RECORD_SCHEMA: &str = "kagiroi.gate_target_seed.lane.v1";
pub(crate) const CLOSE_SCHEMA: &str = "kagiroi.gate_target_seed.claim_close.v1";
pub(crate) const OPT_IN_RECEIPT_SCHEMA: &str = "kagiroi.gate_target_seed.opt_in_receipt.v1";
/// #239 P4 (review R259-2): the lane's retention pin, written before its
/// opt-in and removed only by a claim close that keeps nothing. While it
/// exists (whatever its bytes: a corrupt or half-written pin holds too), the
/// lane, its gate lane roots and every original supervisor receipt in them
/// are kept: by Task closeout ([`lane_retention_hold`]) and by the storage
/// lifecycle helper (`seed_claim_present`). The store's own files
/// are beside the lanes, never inside one.
pub const LANE_PIN: &str = ".git/kagiroi/gate-seed-claims.v1.json";
const LANE_PIN_SCHEMA: &str = "kagiroi.gate_target_seed.lane_pin.v1";
/// The typed keep of a lane whose seed claims or pins are not resolved.
pub const RETENTION_REASON: &str = "gate_seed_claim_pinned";

/// Whether the lane's retention pin is there (#160 E11a §32.3, §32.4; PR
/// #259 review 2, P3-1): the one observation behind every hold of it (Task
/// closeout's [`lane_retention_hold`], the lane retirement's
/// `lane_sweep::seed_claim_held`; the helper's `seed_claim_present` mirrors
/// it). Its presence alone (its bytes are not read) is `Ok(true)`, its
/// absence (`NotFound`) alone `Ok(false)`; any other error, `ENOTDIR`
/// included, could not check it and is returned (callers hold the lane).
pub(crate) fn lane_pin_observed(lane: &Path) -> std::io::Result<bool> {
    match fs::symlink_metadata(lane.join(LANE_PIN)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The isolated evaluation setting of a runner (never derived from a Task
/// request): the one gate whose lanes use a seed, and the store's explicit
/// byte cap, per-claim reservation and free floor. `None` in
/// `RunnerConfig` keeps every lane without seeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateSeedConfig {
    pub retain_bytes_cap: u64,
    pub reserve_bytes: u64,
    pub min_free_bytes: u64,
    /// One planned gate command (`cargo test ...`), as the plan writes it.
    pub gate_command: String,
}

impl GateSeedConfig {
    /// The isolated argv of the gate: a `cargo test`, never the power
    /// contract gate (whose runs may become reuse evidence).
    pub(crate) fn gate_args(&self) -> Result<Vec<String>, TaskError> {
        if self.gate_command == crate::verification_reuse::POWER_COMMAND {
            return Err(rejected("gate_seed_gate_is_reuse_gate"));
        }
        let args = crate::isolated::cargo_gate_args(&self.gate_command)
            .ok_or_else(|| rejected("gate_seed_gate_not_isolatable"))?;
        if args.first().map(String::as_str) != Some("test") {
            return Err(rejected("gate_seed_gate_not_cargo_test"));
        }
        Ok(args)
    }
}

fn encode(value: &Value) -> Vec<u8> {
    kagiroi_broker::protected_data::encode(value)
}

/// The opt-in a lane carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OptIn {
    pub store_root: PathBuf,
    pub policy_sha256: String,
    pub gate_args: Vec<String>,
}

impl OptIn {
    fn value(&self) -> Value {
        json!({"schema": OPT_IN_SCHEMA, "store_root": self.store_root,
               "policy_sha256": self.policy_sha256, "gate_args": self.gate_args})
    }
}

/// Why the Task runtime did not opt a lane in.
#[derive(Debug)]
pub(crate) enum OptInRefusal {
    /// The store cannot be used (its volume is full, read-only or over
    /// quota): the lane runs without a seed (a typed miss).
    Unusable(String),
    /// A setting, the store or the lane is not what it must be (an existing
    /// store that is not private, canonical or of this policy, a lock or
    /// identity anomaly, an opt-in that cannot be written): a typed block.
    Anomaly(String),
}

impl OptInRefusal {
    /// The typed outcome the Task records.
    pub(crate) fn outcome(&self) -> String {
        match self {
            Self::Unusable(reason) => format!("absent:gate_seed_store_unusable:{reason}"),
            Self::Anomaly(reason) => format!("blocked:gate_seed_opt_in_refused:{reason}"),
        }
    }
}

/// The Task runtime's side: makes (or opens) the store of `lanes_root` with
/// `config`'s settings and writes the lane's opt-in (a new private file).
pub(crate) fn opt_in_lane(
    lanes_root: &Path,
    lane: &Path,
    config: &GateSeedConfig,
) -> Result<Value, OptInRefusal> {
    let anomaly = |error: TaskError| OptInRefusal::Anomaly(error.to_string());
    let gate_args = config.gate_args().map_err(anomaly)?;
    let store = SealedStore::ensure(
        lanes_root,
        config.retain_bytes_cap,
        config.reserve_bytes,
        config.min_free_bytes,
    )
    .map_err(|error| match error {
        store::EnsureError::Unusable(reason) => OptInRefusal::Unusable(reason),
        store::EnsureError::Anomaly(error) => anomaly(error),
    })?;
    let opt_in = OptIn {
        store_root: store.root.clone(),
        policy_sha256: store.policy_sha256.clone(),
        gate_args,
    };
    // What this opt-in may remove when it fails: only files it created (a
    // pin or opt-in that existed before is not its own; with an earlier
    // opt-in present the pin stays too, so no opt-in is left without one).
    let absent = |relative: &str| {
        matches!(fs::symlink_metadata(lane.join(relative)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    };
    let own_opt_in = absent(OPT_IN);
    let own_pin = own_opt_in && absent(LANE_PIN);
    // The retention pin first: no opt-in (and so no claim of this lane)
    // exists without it.
    let written = write_lane_setting(lane, LANE_PIN, &lane_pin_bytes(&opt_in))
        .and_then(|()| write_lane_setting(lane, OPT_IN, &encode(&opt_in.value())));
    if let Err(error) = written {
        // #239 P4 (PR #259 review 2, P2-2): the Task stops before its cycle,
        // so no claim of the lane exists; a pin left here would hold the
        // lane for good. What cannot be removed is reported; the closeout
        // then closes the lane from the pin's own bytes.
        return Err(match undo_opt_in(lane, own_opt_in, own_pin) {
            Ok(()) => anomaly(error),
            Err(cleanup) => OptInRefusal::Anomaly(format!("{error};{cleanup}")),
        });
    }
    Ok(
        json!({"schema": OPT_IN_RECEIPT_SCHEMA, "opt_in": opt_in.value(), "policy": store.policy,
              "lane_pin": LANE_PIN, "acceptance_eligible": false, "release_proof": false}),
    )
}

/// Writes a lane's private gate seed setting (its retention pin or opt-in)
/// at `relative` under `.git/kagiroi` (PR #259 external review 8):
/// `.git/kagiroi` exists, private, its entry in `.git` synced by this call
/// (made now or by an earlier call whose sync failed), then the new file
/// synced and its directory synced.
fn write_lane_setting(lane: &Path, relative: &str, bytes: &[u8]) -> Result<(), TaskError> {
    const PREFIX: &str = "gate_seed_opt_in";
    let path = lane.join(relative);
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(rejected(format!("{PREFIX}_path")));
    };
    let dir = durable::ensure_private_dir(parent, PREFIX)?;
    durable::write_new_private(&dir, &name.to_string_lossy(), bytes, PREFIX).map(|_| ())
}

/// Removes what a failed opt-in wrote (the opt-in, then the pin; already
/// gone is fine), each removal synced in its directory. Every removal is
/// tried (a sync that fails for the first does not leave the second
/// behind); the first failure is returned.
fn undo_opt_in(lane: &Path, opt_in: bool, pin: bool) -> Result<(), String> {
    let mut failed = None;
    for (remove, relative) in [(opt_in, OPT_IN), (pin, LANE_PIN)] {
        if !remove {
            continue;
        }
        if let Err(error) = durable::remove_file(&lane.join(relative)) {
            failed.get_or_insert(format!(
                "gate_seed_opt_in_cleanup_failed:{relative}:{error}"
            ));
        }
    }
    failed.map_or(Ok(()), Err)
}

/// The store root and policy a lane pin names, when its bytes are exactly
/// a pin's canonical encoding.
fn read_lane_pin(lane: &Path) -> Option<(PathBuf, String)> {
    let bytes = regular(&lane.join(LANE_PIN), 64 << 10).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let opt_in = OptIn {
        store_root: PathBuf::from(value["store_root"].as_str()?),
        policy_sha256: value["policy_sha256"]
            .as_str()
            .filter(|d| store::hex64(d))?
            .into(),
        gate_args: Vec::new(),
    };
    (value["schema"] == LANE_PIN_SCHEMA && lane_pin_bytes(&opt_in) == bytes)
        .then_some((opt_in.store_root, opt_in.policy_sha256))
}

fn lane_pin_bytes(opt_in: &OptIn) -> Vec<u8> {
    encode(
        &json!({"schema": LANE_PIN_SCHEMA, "store_root": opt_in.store_root,
        "policy_sha256": opt_in.policy_sha256, "reason": RETENTION_REASON,
        "released_by": "claim_close_keeping_nothing",
        "acceptance_eligible": false, "release_proof": false}),
    )
}

/// The lane's opt-in, when it has one: a private file of this user whose
/// bytes are exactly its canonical encoding. A checkout without its own
/// `.git` directory (a linked worktree, whose `.git` is a file, or no
/// repository) has none, as for every `.git/kagiroi` setting the broker
/// reads (`host_admission::CONFIG_PATH`, `prebuilt::route::CONFIG`); so has
/// one whose `.git/kagiroi` is not a directory.
pub(crate) fn read_opt_in(checkout: &Path) -> Result<Option<OptIn>, TaskError> {
    match fs::symlink_metadata(checkout.join(".git")) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(None),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    }
    let path = checkout.join(OPT_IN);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    // SAFETY: geteuid has no preconditions.
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o7777 != 0o600
    {
        return Err(rejected("gate_seed_opt_in_not_private"));
    }
    let bytes = regular(&path, 64 << 10)?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| rejected("gate_seed_opt_in_unreadable"))?;
    let opt_in = OptIn {
        store_root: PathBuf::from(
            value["store_root"]
                .as_str()
                .ok_or_else(|| rejected("gate_seed_opt_in_unreadable"))?,
        ),
        policy_sha256: value["policy_sha256"]
            .as_str()
            .filter(|d| store::hex64(d))
            .ok_or_else(|| rejected("gate_seed_opt_in_unreadable"))?
            .into(),
        gate_args: serde_json::from_value(value["gate_args"].clone())
            .map_err(|_| rejected("gate_seed_opt_in_unreadable"))?,
    };
    if value["schema"] != OPT_IN_SCHEMA || encode(&opt_in.value()) != bytes {
        return Err(rejected("gate_seed_opt_in_unreadable"));
    }
    Ok(Some(opt_in))
}

/// A seed outcome of one gate run.
#[derive(Debug)]
pub(crate) enum Outcome {
    Placed(Value),
    Absent(String, Value),
    Blocked(String, Value),
}

impl Outcome {
    pub(crate) fn record(&self) -> Value {
        let (outcome, record) = match self {
            Self::Placed(record) => ("placed".to_string(), record),
            Self::Absent(reason, record) => (format!("absent:{reason}"), record),
            Self::Blocked(reason, record) => (format!("blocked:{reason}"), record),
        };
        let mut value = record.clone();
        if !value.is_object() {
            value = json!({});
        }
        value["outcome"] = json!(outcome);
        value["acceptance_eligible"] = json!(false);
        value["release_proof"] = json!(false);
        value
    }
}

/// A seed-enabled gate lane: its opt-in, store, Task lane, base inputs and
/// the record of what it did.
pub(crate) struct SeedLane {
    /// The checkout the opt-in was read from (canonical): the lane's
    /// candidate checkout, whose prepared gate command the key observes.
    pub checkout: PathBuf,
    pub opt_in: OptIn,
    pub store: SealedStore,
    pub lane: LaneBinding,
    pub base: BaseLayout,
    pub used: bool,
    /// The cycle's plan contains the opted-in gate and its seed is not yet
    /// decided: it is decided before the first isolated gate, whichever it
    /// is, while the target is still empty.
    pub early_due: bool,
    /// The outcome decided before the first isolated gate, until the
    /// opted-in gate's own run records it.
    pub early_outcome: Option<Value>,
}

/// The paths of the producer's child, inside the gate lane's root.
pub(crate) struct ProducerFiles {
    pub profile: PathBuf,
    pub receipt: PathBuf,
}

/// What a child about to launch is: its supervised argv and receipt (from
/// the prepared supervisor spec) and its host admission nonce.
pub(crate) struct PreparedChild {
    pub expected_argv: Value,
    pub receipt: PathBuf,
    pub host_admission_nonce: Option<String>,
}

impl PreparedChild {
    /// Reads the supervisor spec of a prepared tree-supervised command.
    pub(crate) fn of(command: &Command) -> Result<Self, TaskError> {
        let spec = command
            .get_args()
            .nth(5)
            .and_then(|s| s.to_str())
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .ok_or_else(|| rejected("gate_seed_child_spec_unreadable"))?;
        Ok(Self {
            expected_argv: spec["argv"].clone(),
            receipt: PathBuf::from(
                spec["receipt"]
                    .as_str()
                    .ok_or_else(|| rejected("gate_seed_child_spec_unreadable"))?,
            ),
            host_admission_nonce: spec[kagiroi_broker::host_admission::CARGO_NONCE_KEY]
                .as_str()
                .map(String::from),
        })
    }
}

/// How the producer's child ended.
#[derive(Debug)]
pub(crate) enum ChildEnd {
    /// Refused before it started: there is no child.
    NotStarted(String),
    /// Its end (and its descendants') was confirmed.
    Confirmed {
        exit_code: Option<i32>,
        outcome: String,
        survivors: bool,
        stdout: Vec<u8>,
        record: Value,
    },
    /// Its end was not confirmed.
    Unknown(String, Value),
}

/// Runs the producer's child: prepares it in `sandbox`, calls `prepared`
/// (which records the intent; an error there leaves the child unstarted),
/// then launches and supervises it.
pub(crate) trait SeedChild {
    fn run(
        &mut self,
        sandbox: &CargoSandbox,
        argv: &[String],
        files: &ProducerFiles,
        deadline: Instant,
        prepared: &mut dyn FnMut(&PreparedChild) -> Result<(), TaskError>,
    ) -> ChildEnd;
}

/// What one gate run gives the seed: the lane, its prepared gate command and
/// where the producer may build.
pub(crate) struct RunInputs<'a> {
    pub checkout: &'a Path,
    pub root: &'a Path,
    pub target: &'a Path,
    pub gate_args: &'a [String],
    pub gate_command: &'a Command,
    pub test_runner: Option<&'a crate::cargo_domain::InputTestRunner>,
    pub dependencies: &'a Value,
    pub vendor: &'a Path,
    pub vendor_digest: &'a str,
    pub toolchain: &'a Path,
    pub deadline: Instant,
    /// Ends a wait for another producer early (an interrupt).
    pub stop: &'a dyn Fn() -> bool,
}

/// A seed's identity and what it binds.
#[derive(Debug, Clone)]
pub(crate) struct SeedKey {
    pub key: String,
    pub preimage: Value,
}

/// The seed key of a gate run.
pub(crate) fn seed_key(
    gate_args: &[String],
    dependencies: &Value,
    vendor_digest: &str,
    base: &BaseLayout,
    prepared: &crate::verification_reuse_context::PreparedInputs,
) -> Result<SeedKey, TaskError> {
    let area = &dependencies["area"]["key"];
    let lock = &dependencies["lock_sha256"];
    if !area.is_string() || !lock.is_string() || vendor_digest.len() != 64 {
        return Err(rejected("gate_seed_input_unknown:dependency_area"));
    }
    let preimage = json!({
        "contract": CONTRACT,
        "stub_rule": tree::STUB_RULE,
        "allowlist_rule": tree::ALLOWLIST_RULE,
        "dependency_area": {"key": area, "vendor_sha256": vendor_digest, "lock_sha256": lock},
        "base_layout_sha256": base.digest,
        "toolchain_sha256": crate::sha256(&encode(&json!(prepared.tools))),
        "argv": prepared.argv,
        "env": prepared.env,
        "profile_sha256": prepared.profile_sha256,
        "cargo_artifact_policy": {
            "summary": crate::cargo_artifact_policy::summary(),
            "decision": crate::cargo_artifact_policy::for_cargo_args(gate_args).record(),
        },
    });
    Ok(SeedKey {
        key: crate::sha256(&encode(&preimage)),
        preimage,
    })
}

/// The producer's argv: the gate argv before `--`, building its tests
/// without running them, with Cargo's JSON messages.
pub(crate) fn producer_args(gate_args: &[String]) -> Vec<String> {
    let mut args: Vec<String> = gate_args
        .iter()
        .take_while(|arg| *arg != "--")
        .cloned()
        .collect();
    args.extend(["--no-run".to_string(), "--message-format=json".to_string()]);
    args
}

fn epoch_deadline(deadline: Instant) -> u64 {
    kagiroi_broker::hostproc::epoch_ms().saturating_add(
        deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64,
    )
}

fn nonce() -> Result<String, TaskError> {
    kagiroi_broker::hostproc::random_hex(32).ok_or_else(|| rejected("gate_seed_nonce_unavailable"))
}

/// What a placement decided.
enum Placement {
    Placed(Value),
    Miss(String, Value),
    Block(String, Value),
}

impl Placement {
    fn outcome(self) -> Outcome {
        match self {
            Self::Placed(v) => Outcome::Placed(v),
            Self::Miss(r, v) => Outcome::Absent(r, v),
            Self::Block(r, v) => Outcome::Blocked(r, v),
        }
    }
}

/// The typed miss of a key whose selection did not fit a reservation.
const OVERSIZE_MISS: &str = "seed_store_cap_exceeded:selection_exceeds_reservation";

/// Quarantines `key` (call under the lock): the key is kept as it is and
/// never reclaimed or built again.
fn quarantine(
    seed: &SeedLane,
    locked: &store::Locked,
    key: &str,
    reason: &str,
    detail: Value,
) -> Result<(), TaskError> {
    seed.store.quarantine(
        locked,
        key,
        &json!({"reason": reason, "detail": detail, "lane": seed.lane}),
    )
}

/// Places the published `key` into the empty `target` (see the module
/// documentation). `None`: nothing is published under the key and nothing
/// decides it yet. Every corruption it detects (a writable or foreign
/// published entry, an unreadable seal or one of another schema or key, a
/// content mismatch) quarantines the key and blocks.
fn place_published(
    seed: &SeedLane,
    key: &str,
    target: &Path,
    pin_record: &Value,
) -> Result<Option<Placement>, TaskError> {
    let started = Instant::now();
    let pin_id = nonce()?;
    let published = {
        let locked = seed.store.lock()?;
        // PR #259 external review (P2-1): a quarantine record that cannot be
        // looked up blocks before any pin, placement or producer.
        match seed.store.quarantined(&locked, key) {
            Ok(false) => {}
            Ok(true) => {
                return Ok(Some(Placement::Block(
                    "seed_key_quarantined".into(),
                    json!({"key": key}),
                )));
            }
            Err(error) => {
                return Ok(Some(Placement::Block(
                    "seed_quarantine_unconfirmed".into(),
                    json!({"key": key, "error": error.to_string()}),
                )));
            }
        }
        let published = match seed.store.published(&locked, key)? {
            store::Opened::Published(published) => published,
            store::Opened::Corrupt(reason) => {
                quarantine(
                    seed,
                    &locked,
                    key,
                    &format!("seed_published_corrupt:{reason}"),
                    Value::Null,
                )?;
                return Ok(Some(Placement::Block(
                    format!("seed_published_corrupt:{reason}"),
                    json!({"key": key, "quarantined": true}),
                )));
            }
            store::Opened::Absent => {
                return Ok(Some(match seed.store.oversize(&locked, key) {
                    Ok(false) => return Ok(None),
                    Ok(true) => Placement::Miss(OVERSIZE_MISS.into(), json!({"key": key})),
                    Err(error) => Placement::Block(
                        "seed_oversize_unconfirmed".into(),
                        json!({"key": key, "error": error.to_string()}),
                    ),
                }));
            }
        };
        if published.family() != Some(ArtifactFamily::GateTargetSeed) {
            quarantine(
                seed,
                &locked,
                key,
                "seed_seal_unreadable",
                json!({"schema": published.seal["schema"], "contract": published.seal["contract"],
                       "seal_sha256": published.seal_sha256}),
            )?;
            return Ok(Some(Placement::Block(
                "seed_seal_unreadable".into(),
                json!({"key": key, "seal_sha256": published.seal_sha256, "quarantined": true}),
            )));
        }
        seed.store.pin(&locked, key, &pin_id, pin_record)?;
        published
    };
    // PR #259 review 2 (P3-2): a release that fails is recorded, never an
    // error that drops the placement: the close releases a pin left once
    // its holder ended. PR #259 external review (P1-2): a corrupt seed's pin
    // is released only once its quarantine is durable; while that cannot be
    // written the pin stays and preserves the key, and the close releases
    // it only after it quarantines the key itself ([`release_stale_pin`]).
    let settle = |record: &mut Value, quarantine_reason: Option<(&str, Value)>| {
        let locked = match seed.store.lock() {
            Ok(locked) => locked,
            Err(error) => {
                if quarantine_reason.is_some() {
                    record["quarantined"] = json!(false);
                    record["quarantine_error"] = json!(error.to_string());
                }
                record["pin_released"] = json!(false);
                record["pin_release_error"] = json!(error.to_string());
                return;
            }
        };
        if let Some((reason, detail)) = quarantine_reason {
            match quarantine(seed, &locked, key, reason, detail) {
                Ok(()) => record["quarantined"] = json!(true),
                Err(error) => {
                    record["quarantined"] = json!(false);
                    record["quarantine_error"] = json!(error.to_string());
                    record["pin_released"] = json!(false);
                    record["pin_kept"] = json!("seed_corrupt_quarantine_unrecorded");
                    return;
                }
            }
        }
        let unpinned = seed.store.unpin(&locked, key, &pin_id);
        record["pin_released"] = json!(unpinned.is_ok());
        if let Err(error) = unpinned {
            record["pin_release_error"] = json!(error.to_string());
        }
    };
    let tree_dir = published.dir.join(store::TREE);
    let base = json!({"key": key, "seal_sha256": published.seal_sha256,
        "store": seed.store.root, "units": published.seal["units"].as_object().map(|u| u.len()),
        "files": published.seal["files"].as_array().map(Vec::len)});
    let verified = Instant::now();
    if let Err(error) = tree::verify(&tree_dir, &published.seal) {
        let mut record = base;
        let mismatch = match error {
            TaskError::Corrupt(mismatch) => mismatch,
            other => {
                record["observation_error"] = json!(other.to_string());
                record["pin_released"] = json!(false);
                record["pin_kept"] = json!("seed_tree_unconfirmed");
                return Ok(Some(Placement::Block(
                    "seed_tree_unconfirmed".into(),
                    record,
                )));
            }
        };
        record["mismatch"] = json!(mismatch);
        settle(
            &mut record,
            Some((
                "seed_seal_mismatch",
                json!({"mismatch": mismatch, "seal_sha256": published.seal_sha256}),
            )),
        );
        return Ok(Some(Placement::Block("seed_seal_mismatch".into(), record)));
    }
    let rehash_ms = verified.elapsed().as_millis() as u64;
    let cloning = Instant::now();
    let placed = tree::place(&tree_dir, &published.seal, target);
    let mut record = base;
    record["rehash_ms"] = json!(rehash_ms);
    record["place_ms"] = json!(cloning.elapsed().as_millis() as u64);
    // A placed file that differs from the seal after its clone: the store
    // changed between the check and the clone, so the key is quarantined
    // (the target was emptied again).
    let differs = match &placed {
        Err(PlaceError::Other(reason)) if reason.starts_with("placed_file_differs:") => {
            Some(reason.clone())
        }
        _ => None,
    };
    settle(
        &mut record,
        differs.as_ref().map(|reason| {
            (
                "seed_placed_mismatch",
                json!({"mismatch": reason, "seal_sha256": published.seal_sha256}),
            )
        }),
    );
    record["total_ms"] = json!(started.elapsed().as_millis() as u64);
    Ok(Some(match placed {
        Ok(placement) => {
            record["placement"] = placement;
            Placement::Placed(record)
        }
        Err(PlaceError::CrossDevice(reason)) => {
            record["reason"] = json!(reason);
            Placement::Miss("seed_store_cross_device".into(), record)
        }
        // Something wrote the target since the lane found it empty: the
        // placement is not eligible (nothing was placed).
        Err(PlaceError::TargetNotEmpty) => Placement::Miss("seed_target_not_empty".into(), record),
        Err(PlaceError::Other(reason)) if differs.is_some() => {
            record["mismatch"] = json!(reason);
            Placement::Block("seed_placed_mismatch".into(), record)
        }
        Err(PlaceError::Other(reason)) => {
            record["reason"] = json!(reason);
            Placement::Block("seed_place_failed".into(), record)
        }
    }))
}

/// The seed of a gate run (see the module documentation). `Err` is a
/// failure of the store itself (an anomaly the caller blocks on).
pub(crate) fn ensure(
    seed: &mut SeedLane,
    inputs: &RunInputs<'_>,
    child: &mut dyn SeedChild,
) -> Outcome {
    let started = Instant::now();
    let mut record = json!({"gate_args": inputs.gate_args, "base": seed.base.record()});
    let result = ensure_inner(seed, inputs, child, &mut record);
    let outcome = settled_outcome(result, &record);
    let mut outcome = merged(outcome, &record);
    let (Outcome::Placed(detail) | Outcome::Absent(_, detail) | Outcome::Blocked(_, detail)) =
        &mut outcome;
    detail["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
    outcome
}

/// The outcome of a run's result: `Err` (a failure of the store itself) is
/// a typed block. A claim the run took and did not end (its records may
/// all still be in the store) is held (`claim_held`), whichever early
/// return the failure took: the lane then keeps its directory and the
/// producer's original receipt in it, from which the Task runtime's close
/// ends the claim (#239 P4, PR #259 review 2, P2-1).
pub(crate) fn settled_outcome(result: Result<Outcome, TaskError>, record: &Value) -> Outcome {
    match result {
        Ok(outcome) => outcome,
        Err(error) => {
            let mut detail = json!({"error": error.to_string()});
            if claim_unended(record) {
                detail["claim_held"] = json!(true);
            }
            Outcome::Blocked(format!("seed_store_anomaly:{error}"), detail)
        }
    }
}

/// Whether the run's record names a claim that was not ended with all its
/// records released: no claim end, or one that kept the claim or failed.
fn claim_unended(record: &Value) -> bool {
    let end = &record["claim_end"];
    record["claim"].is_object()
        && !(end.is_object() && end["claim_held"] != true && end.get("error").is_none())
}

/// The outcome with the run's record (key, join, claim, timings) added.
pub(crate) fn merged(mut outcome: Outcome, record: &Value) -> Outcome {
    let (Outcome::Placed(detail) | Outcome::Absent(_, detail) | Outcome::Blocked(_, detail)) =
        &mut outcome;
    if let (Some(target), Some(extra)) = (detail.as_object_mut(), record.as_object()) {
        for (k, v) in extra {
            target.entry(k.clone()).or_insert(v.clone());
        }
    }
    outcome
}

/// Whether this run may receive a seed at all, decided before anything is
/// joined, claimed or built: a lane places one seed, into its first
/// eligible run's empty target. A run after another gate wrote the target,
/// or after the lane's seed was already used, is a typed miss (the gate
/// builds as before), never a block.
fn ineligible(seed: &SeedLane, target: &Path) -> Result<Option<Outcome>, TaskError> {
    if seed.used {
        return Ok(Some(Outcome::Absent(
            "seed_target_used_in_lane".into(),
            json!({"reason": "the lane's seed was already used by an earlier run"}),
        )));
    }
    let mut entries =
        fs::read_dir(target).map_err(|e| rejected(format!("gate_seed_target_unreadable:{e}")))?;
    if entries.next().is_some() {
        return Ok(Some(Outcome::Absent(
            "seed_target_not_empty".into(),
            json!({"reason": "an earlier run of the lane wrote the gate target"}),
        )));
    }
    Ok(None)
}

fn ensure_inner(
    seed: &mut SeedLane,
    inputs: &RunInputs<'_>,
    child: &mut dyn SeedChild,
    record: &mut Value,
) -> Result<Outcome, TaskError> {
    if let Some(miss) = ineligible(seed, inputs.target)? {
        return Ok(miss);
    }
    // The seed's identity, from the prepared gate command.
    let capture_started = Instant::now();
    let prepared = match crate::verification_reuse_context::capture_prepared_inputs(
        inputs.checkout,
        inputs.gate_command,
        inputs.test_runner,
        inputs.gate_args,
        inputs.vendor,
        inputs.deadline,
    ) {
        Ok(prepared) => prepared,
        Err(refusal) => {
            seed.used = true;
            return Ok(Outcome::Blocked(
                format!("seed_input_unknown:{refusal:?}"),
                json!({}),
            ));
        }
    };
    let key = match seed_key(
        inputs.gate_args,
        inputs.dependencies,
        inputs.vendor_digest,
        &seed.base,
        &prepared,
    ) {
        Ok(key) => key,
        Err(error) => {
            seed.used = true;
            return Ok(Outcome::Blocked(error.to_string(), json!({})));
        }
    };
    record["key_capture_ms"] = json!(capture_started.elapsed().as_millis() as u64);
    // What the key leaves out on purpose (jobs and memory stop of this run).
    record["key_excluded_limits"] = prepared.limits.clone();
    record["key_capture_bytes"] = json!(prepared.capture_bytes);
    if let Some(observed) = prepared.test_runner_observation {
        record["test_runner_observation"] = observed;
    }
    ensure_keyed(seed, inputs, &key, child, record)
}

/// [`ensure`] once the key is known: eligibility, placement, join,
/// production.
pub(crate) fn ensure_keyed(
    seed: &mut SeedLane,
    inputs: &RunInputs<'_>,
    key: &SeedKey,
    child: &mut dyn SeedChild,
    record: &mut Value,
) -> Result<Outcome, TaskError> {
    if let Some(miss) = ineligible(seed, inputs.target)? {
        return Ok(miss);
    }
    seed.used = true;
    let seed = &*seed;
    record["key"] = json!(key.key);
    record["key_preimage"] = key.preimage.clone();
    let target_meta = fs::symlink_metadata(inputs.target)?;
    let store_meta = fs::symlink_metadata(&seed.store.root)?;
    // The current volumes, compared in this process only.
    if store::device(&target_meta) != store::device(&store_meta) {
        return Ok(Outcome::Absent("seed_store_cross_device".into(), json!({})));
    }
    let owner =
        prejoin::Owner::current(seed.lane.lease_generation, &nonce()?, &seed.lane.lane_path)
            .map_err(|reason| rejected(format!("gate_seed_owner_unavailable:{reason}")))?;
    let owner_json = owner_value(&owner);
    // The gate lane root's identity a restart keeps (never its device
    // number: PR #259 external review 2, P1-A).
    let root_identity = store::dir_identity(&fs::symlink_metadata(inputs.root)?)?;
    let pin_record = json!({"lane": seed.lane, "owner": owner_json,
        "gate_lane_root": {"path": inputs.root, "identity": root_identity}});
    if let Some(placement) = place_published(seed, &key.key, inputs.target, &pin_record)? {
        return Ok(placement.outcome());
    }
    // Not published: join the key's in-flight marker.
    {
        let locked = seed.store.lock()?;
        seed.store
            .write_pending(&locked, &key.key, &owner_json, &seed.lane)?;
    }
    let deadline_epoch_ms = epoch_deadline(inputs.deadline);
    let prekey = prejoin::Prekey {
        key: key.key.clone(),
        summary: json!({"key": key.key, "purpose": "gate_target_seed"}),
    };
    let claimant = prejoin::Claimant {
        owner,
        reserving: false,
        deadline_epoch_ms: Some(deadline_epoch_ms),
    };
    let mut check = || -> Option<(bool, Placement)> {
        match place_published(seed, &key.key, inputs.target, &pin_record) {
            Ok(None) => None,
            Ok(Some(placement)) => Some((matches!(placement, Placement::Placed(_)), placement)),
            Err(error) => Some((
                false,
                Placement::Block(format!("seed_store_anomaly:{error}"), json!({})),
            )),
        }
    };
    let joined = prejoin::join_with(
        &seed.store.root,
        &prekey,
        &claimant,
        &prejoin::Wait::for_flight(Some(deadline_epoch_ms)),
        &mut check,
        inputs.stop,
    );
    record["join"] = joined.record().clone();
    let claim = match joined {
        prejoin::Joined::Build {
            claim,
            record: join,
        } => {
            if let Some(reason) = join["takeover_from"]["reason"].as_str()
                && reason.starts_with("producer_failed:")
            {
                record["previous_producer"] = json!(reason);
            }
            claim
        }
        prejoin::Joined::Decided { decided, .. } => {
            drop_pending(seed, &key.key, &owner_json);
            return Ok(decided.outcome());
        }
        prejoin::Joined::Solo { .. } => {
            drop_pending(seed, &key.key, &owner_json);
            return Ok(Outcome::Blocked(
                "seed_join_unexpected_solo".into(),
                json!({}),
            ));
        }
        // PR #259 external review 7 (P2-1): a stop does not say that no
        // claim was made. The broker's claim renames this producer's
        // building marker into place and then syncs `in-flight/`; a sync
        // that fails is an error, so the join stops while the marker exists
        // for this producer. The pending record is what the close recovers
        // that claim from (its marker, building for this owner), so it is
        // kept: the close settles it once the producer has ended, or removes
        // it (`no_claim`) when the marker holds no claim of this producer.
        // The broker's stops are not typed by whether a claim was tried
        // (only by their reason text), so every stop keeps it. A decision
        // and a solo build hold no claim of this producer: their pending
        // record goes.
        prejoin::Joined::Stop { reason, .. } => {
            record["pending_kept"] = json!(true);
            return Ok(Outcome::Blocked(stop_reason(&reason), json!({})));
        }
    };
    produce(
        seed,
        inputs,
        child,
        record,
        key,
        ClaimId::from_claim(&claim),
        owner_json,
        &pin_record,
    )
}

/// The typed block of a join that stopped without a build. The waiter's
/// own limit (its gate deadline less the broker's margin) is not a finding
/// about the producer; the producer's permitted deadline and grace passing
/// while it is still building is (its end is not confirmed).
fn stop_reason(reason: &str) -> String {
    let typed = if reason.contains("join_deadline:own") {
        "seed_join_deadline_own"
    } else if reason.contains("join_deadline:producer") || reason.contains("join_unbounded") {
        "seed_producer_termination_unknown"
    } else if reason.contains("join_stopped") {
        "seed_join_interrupted"
    } else {
        "seed_store_anomaly"
    };
    format!("{typed}:{reason}")
}

/// Drops the pending record of a producer that did not claim. One that
/// cannot be removed stays; its owner is this process, so a later close
/// finds it ended, with no claim and no intent, and removes it.
fn drop_pending(seed: &SeedLane, key: &str, owner: &Value) {
    if let Ok(locked) = seed.store.lock() {
        let _ = seed.store.remove_pending(&locked, key, owner);
    }
}

/// Ends this process's claim with `state` in the broker's marker.
/// `Ok(true)`: written; `Ok(false)`: the marker no longer held this claim
/// as building (fenced); `Err`: nothing is known to be written, so the
/// claim's records stay for [`close_lane_claims`].
fn finish(
    seed: &SeedLane,
    claim: &ClaimId,
    state: &'static str,
    reason: &str,
) -> (Value, Result<bool, String>) {
    match prejoin::finish(
        &seed.store.root,
        &claim.claim(),
        state,
        json!({"reason": reason, "purpose": "gate_target_seed"}),
    ) {
        Ok(written) => (
            json!({"state": state, "reason": reason, "written": written}),
            Ok(written),
        ),
        Err(error) => (
            json!({"state": state, "reason": reason, "error": error.reason(), "claim_held": true}),
            Err(error.reason()),
        ),
    }
}

fn private_dir(path: &Path) -> Result<PathBuf, TaskError> {
    fs::create_dir(path).map_err(|e| rejected(format!("gate_seed_dir_unavailable:{e}")))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(fs::canonicalize(path)?)
}

/// What the producer's claim ended as, and the outcome of its run.
struct Ended {
    record: Value,
    outcome: Outcome,
}

/// Ends a claim whose producer's end was confirmed without a publication
/// (or that never launched one): the broker's marker records the failure
/// first; only once it is written (or no longer holds the claim) are the
/// claim's staging, reservation, intent and pending record released. When
/// the marker cannot be written, all of them stay, the run is a typed
/// block and the lane keeps the producer's receipt
/// (`claim_held`): [`close_lane_claims`] closes the claim later from that
/// receipt. `outcome` is the run's outcome once the claim is ended.
fn end_failed(
    seed: &SeedLane,
    claim: &ClaimId,
    owner: &Value,
    reason: &str,
    outcome: Outcome,
) -> Ended {
    let (mut record, written) = finish(seed, claim, prejoin::FAILED, reason);
    if let Err(error) = written {
        return Ended {
            record,
            outcome: Outcome::Blocked(
                format!("seed_store_anomaly:claim_finish_failed:{error}"),
                json!({"claim_held": true}),
            ),
        };
    }
    // PR #259 external review 5: released only once the marker, observed
    // again in the same locked section, has released the claim
    // ([`settlement_allowed`]); otherwise the claim is held for the close.
    let released = (|| -> Result<Result<(), Value>, TaskError> {
        let locked = seed.store.lock()?;
        if let Err(why) = settlement_allowed(&seed.store, &locked, claim, owner, false) {
            return Ok(Err(why));
        }
        seed.store.abandon(&locked, claim)?;
        seed.store.remove_pending(&locked, &claim.key, owner)?;
        Ok(Ok(()))
    })();
    match released {
        Ok(Ok(())) => {}
        Ok(Err(why)) => {
            let reason = why["reason"].as_str().unwrap_or("unknown").to_string();
            record["claim_held"] = json!(true);
            record["settlement"] = why;
            return Ended {
                record,
                outcome: Outcome::Blocked(
                    format!("seed_store_anomaly:claim_settlement_unconfirmed:{reason}"),
                    json!({"claim_held": true}),
                ),
            };
        }
        Err(error) => {
            // The marker no longer holds the claim; its records stay until
            // `close_lane_claims` releases them (the lane keeps the receipt).
            record["claim_held"] = json!(true);
            record["release_error"] = json!(error.to_string());
        }
    }
    Ended { record, outcome }
}

#[allow(clippy::too_many_arguments)]
fn produce(
    seed: &SeedLane,
    inputs: &RunInputs<'_>,
    child: &mut dyn SeedChild,
    record: &mut Value,
    key: &SeedKey,
    claim: ClaimId,
    owner_json: Value,
    pin_record: &Value,
) -> Result<Outcome, TaskError> {
    record["claim"] = json!({"generation": claim.generation, "nonce": claim.nonce});
    let mut end = |record: &mut Value, reason: &str, outcome: Outcome| -> Outcome {
        let ended = end_failed(seed, &claim, &owner_json, reason, outcome);
        record["claim_end"] = ended.record;
        ended.outcome
    };
    // PR #259 external review 2 (P2-A): the claim is named durably in this
    // producer's pending record before anything of it (its reservation, its
    // staging) exists, so a close finds it from the record whatever the
    // marker says by then. A record that cannot be written ends the claim
    // (nothing was admitted).
    let recorded = seed.store.lock().and_then(|locked| {
        seed.store
            .record_pending_claim(&locked, &key.key, &owner_json, &claim)
    });
    if let Err(error) = recorded {
        return Ok(end(
            record,
            &format!("seed_pending_claim_unrecorded:{error}"),
            Outcome::Blocked(
                format!("seed_store_anomaly:pending_claim:{error}"),
                json!({}),
            ),
        ));
    }
    // Admission under the cap, reclaiming once when it does not fit. A store
    // failure here ends the claim (nothing was launched) like any other
    // failure after the claim (#239 P4, PR #259 review 2, P2-1).
    let admitted = (|| -> Result<_, TaskError> {
        let mut admitted = {
            let locked = seed.store.lock()?;
            seed.store.admit(&locked, &claim)?
        };
        if admitted.is_err() {
            record["reclaim"] = seed.store.reclaim(seed.store.policy.reserve_bytes)?;
            let locked = seed.store.lock()?;
            admitted = seed.store.admit(&locked, &claim)?;
        }
        Ok(admitted)
    })();
    let admitted = match admitted {
        Ok(admitted) => admitted,
        Err(error) => {
            return Ok(end(
                record,
                &format!("seed_admission_failed:{error}"),
                Outcome::Blocked(format!("seed_store_anomaly:admission:{error}"), json!({})),
            ));
        }
    };
    match admitted {
        Ok(census) => record["admission"] = census.record(&seed.store.policy),
        Err(census) => {
            record["admission"] = census.record(&seed.store.policy);
            let outcome = if census.unknown.is_empty() {
                Outcome::Absent("seed_store_cap_exceeded".into(), json!({}))
            } else {
                Outcome::Blocked("seed_store_growth_owner_unknown".into(), json!({}))
            };
            return Ok(end(record, "seed_store_cap_exceeded", outcome));
        }
    }
    // The producer's own directories, inside the gate lane's root.
    let setup = (|| -> Result<(CargoSandbox, Value), TaskError> {
        let workspace = private_dir(&inputs.root.join("seed-src"))?;
        let stub = tree::write_stub_workspace(&seed.base, &workspace)?;
        let cargo_home = private_dir(&inputs.root.join("seed-home"))?;
        crate::domain::write_new(
            &cargo_home.join("config.toml"),
            crate::deps::cargo_config(inputs.vendor)?.as_bytes(),
        )?;
        Ok((
            CargoSandbox {
                workspace,
                target_dir: private_dir(&inputs.root.join("seed-target"))?,
                tmp_dir: private_dir(&inputs.root.join("seed-tmp"))?,
                cargo_home,
                toolchain: inputs.toolchain.to_path_buf(),
                read_only: vec![inputs.vendor.to_path_buf()],
            },
            stub,
        ))
    })();
    let (sandbox, stub) = match setup {
        Ok(setup) => setup,
        Err(error) => {
            return Ok(end(
                record,
                "seed_producer_setup_failed",
                Outcome::Absent(format!("producer_failed:setup:{error}"), json!({})),
            ));
        }
    };
    record["stub"] = stub;
    let argv = producer_args(inputs.gate_args);
    if crate::cargo_artifact_policy::for_cargo_args(&argv).env
        != crate::cargo_artifact_policy::for_cargo_args(inputs.gate_args).env
    {
        return Ok(end(
            record,
            "seed_policy_decision_differs",
            Outcome::Blocked("seed_policy_decision_differs".into(), json!({})),
        ));
    }
    let files = ProducerFiles {
        profile: inputs.root.join("seed-1.sb"),
        receipt: inputs.root.join("seed-1.supervisor.json"),
    };
    let build_started = Instant::now();
    let store_ref = &seed.store;
    let lane_ref = &seed.lane;
    let mut intent_written = false;
    let mut on_prepared = |prepared: &PreparedChild| -> Result<(), TaskError> {
        let intent = Intent {
            schema: store::INTENT_SCHEMA.into(),
            claim: claim.clone(),
            owner: owner_json.clone(),
            lane: lane_ref.clone(),
            reserve_bytes: store_ref.policy.reserve_bytes,
            receipt: prepared.receipt.clone(),
            expected_argv: prepared.expected_argv.clone(),
            host_admission_nonce: prepared.host_admission_nonce.clone(),
        };
        let locked = store_ref.lock()?;
        store_ref.write_intent(&locked, &intent)?;
        intent_written = true;
        Ok(())
    };
    let child_end = child.run(&sandbox, &argv, &files, inputs.deadline, &mut on_prepared);
    record["producer_build_ms"] = json!(build_started.elapsed().as_millis() as u64);
    record["intent_written"] = json!(intent_written);
    let stdout = match child_end {
        ChildEnd::Unknown(reason, child_record) => {
            // The claim, reservation, staging and intent stay: only the
            // original supervisor receipt closes them.
            record["producer"] = child_record;
            return Ok(Outcome::Blocked(
                format!("seed_producer_termination_unknown:{reason}"),
                json!({"claim_held": true}),
            ));
        }
        ChildEnd::NotStarted(reason) => {
            return Ok(end(
                record,
                "seed_producer_not_started",
                Outcome::Absent(format!("producer_failed:not_started:{reason}"), json!({})),
            ));
        }
        ChildEnd::Confirmed {
            exit_code,
            outcome,
            survivors,
            stdout,
            record: child_record,
        } => {
            record["producer"] = child_record;
            if exit_code != Some(0) || outcome != "exited" || survivors {
                let reason = if survivors {
                    "descendants_survived_exit".to_string()
                } else {
                    format!("{outcome}:{exit_code:?}")
                };
                return Ok(end(
                    record,
                    &format!("seed_producer_failed:{reason}"),
                    Outcome::Absent(format!("producer_failed:{reason}"), json!({})),
                ));
            }
            stdout
        }
    };
    // The child ended, confirmed: select, stage, seal, publish.
    let staging = seed.store.staging(&claim);
    let sealing = Instant::now();
    let selection = match tree::select_units(&sandbox.target_dir, &stdout) {
        Ok(selection) => selection,
        Err(error) => {
            return Ok(end(
                record,
                &format!("seed_staging_failed:{error}"),
                Outcome::Absent(format!("producer_failed:staging:{error}"), json!({})),
            ));
        }
    };
    // What the selection would allocate, known before anything is staged:
    // a selection beyond one claim's reservation is recorded (no later
    // request builds the key again) and is a typed miss.
    let selection_bytes = tree::allocated_bytes(&sandbox.target_dir, &selection);
    record["selection_allocated_bytes"] = json!(selection_bytes.as_ref().ok());
    match selection_bytes {
        Ok(bytes) if bytes > seed.store.policy.reserve_bytes => {
            return Ok(oversize(seed, record, &mut end, &claim.key, bytes));
        }
        Ok(_) => {}
        Err(error) => {
            return Ok(end(
                record,
                &format!("seed_staging_failed:{error}"),
                Outcome::Absent(format!("producer_failed:staging:{error}"), json!({})),
            ));
        }
    }
    let staged = (|| -> Result<Value, (bool, String)> {
        let staged_bytes = tree::stage(&sandbox.target_dir, &selection, &staging.join(store::TREE))
            .map_err(|e| {
                (
                    matches!(e, PlaceError::CrossDevice(_)),
                    e.reason().to_string(),
                )
            })?;
        let (files, dirs, tree_sha256) =
            tree::seal_entries(&staging.join(store::TREE)).map_err(|e| (false, e.to_string()))?;
        let seal = json!({
            "schema": SEAL_SCHEMA, "contract": CONTRACT, "key": key.key,
            "claim": {"generation": claim.generation, "nonce": claim.nonce},
            "key_preimage": key.preimage, "units": selection.units,
            "selection": selection.record(), "files": files, "directories": dirs,
            "tree_sha256": tree_sha256, "staged_logical_bytes": staged_bytes,
            "producer": {"argv": argv, "lane": seed.lane, "base_commit": seed.base.commit},
            "published_epoch_ms": kagiroi_broker::hostproc::epoch_ms(),
            "acceptance_eligible": false, "release_proof": false,
        });
        durable::ensure_dir(&staging)
            .and_then(|dir| durable::write_new(&dir, store::SEAL, &encode(&seal)))
            .map_err(|e| (false, e.to_string()))?;
        durable::make_read_only(&staging).map_err(|e| (false, e.to_string()))?;
        // Durable before the publication's rename (PR #259 review 2, P2-4):
        // a power loss after it never leaves a key whose tree differs from
        // its seal (quarantined, and a block for every Task of the key).
        let synced = tree::sync_tree(&staging).map_err(|e| (false, e.to_string()))?;
        Ok(
            json!({"selection": selection.record(), "staged_logical_bytes": staged_bytes,
                  "tree_sha256": tree_sha256, "synced": synced}),
        )
    })();
    let staged = match staged {
        Ok(staged) => staged,
        Err((cross_device, reason)) => {
            let outcome = if cross_device {
                Outcome::Absent("seed_store_cross_device".into(), json!({"reason": reason}))
            } else {
                Outcome::Absent(format!("producer_failed:staging:{reason}"), json!({}))
            };
            return Ok(end(
                record,
                &format!("seed_staging_failed:{reason}"),
                outcome,
            ));
        }
    };
    record["staged"] = staged;
    // A lock that cannot be taken publishes nothing: the claim ends as a
    // failure (its records kept and held when the end cannot release them).
    let published = seed
        .store
        .lock()
        .and_then(|locked| seed.store.publish(&locked, &claim));
    match published {
        Ok(Ok(bytes)) => record["published_allocated_bytes"] = json!(bytes),
        Ok(Err(bytes)) => return Ok(oversize(seed, record, &mut end, &claim.key, bytes)),
        Err(error) => {
            return Ok(end(
                record,
                &format!("seed_publish_failed:{error}"),
                Outcome::Blocked(format!("seed_store_anomaly:publish:{error}"), json!({})),
            ));
        }
    }
    record["seal_ms"] = json!(sealing.elapsed().as_millis() as u64);
    // The marker records the publication; only then is the intent removed
    // (until then the claim is held for `close_lane_claims`).
    let (mut claim_end, written) = finish(seed, &claim, prejoin::PUBLISHED, "published");
    match written {
        Err(error) => {
            record["claim_end"] = claim_end;
            return Ok(Outcome::Blocked(
                format!("seed_store_anomaly:claim_finish_failed_after_publication:{error}"),
                json!({"claim_held": true}),
            ));
        }
        Ok(written) => {
            // PR #259 external review 5: settled only once the marker,
            // observed again in the same locked section, has released the
            // claim ([`settlement_allowed`]); otherwise the intent stays for
            // the close.
            let removed = seed.store.lock().and_then(|locked| {
                if let Err(why) =
                    settlement_allowed(&seed.store, &locked, &claim, &owner_json, true)
                {
                    return Ok(Err(why));
                }
                seed.store.settle_published(&locked, &claim)?;
                Ok(Ok(()))
            });
            match removed {
                Ok(Ok(())) => {}
                Ok(Err(why)) => {
                    let reason = why["reason"].as_str().unwrap_or("unknown").to_string();
                    claim_end["claim_held"] = json!(true);
                    claim_end["settlement"] = why;
                    record["claim_end"] = claim_end;
                    return Ok(Outcome::Blocked(
                        format!(
                            "seed_store_anomaly:claim_settlement_unconfirmed_after_publication:{reason}"
                        ),
                        json!({"claim_held": true}),
                    ));
                }
                Err(error) => {
                    claim_end["claim_held"] = json!(true);
                    claim_end["release_error"] = json!(error.to_string());
                }
            }
            record["claim_end"] = claim_end;
            if !written {
                return Ok(Outcome::Blocked(
                    "seed_authority_mismatch:claim_fenced_at_publication".into(),
                    json!({}),
                ));
            }
        }
    }
    record["built"] = json!(true);
    match place_published(seed, &key.key, inputs.target, pin_record)? {
        Some(placement) => Ok(placement.outcome()),
        None => Ok(Outcome::Blocked(
            "seed_store_anomaly:published_key_missing".into(),
            json!({}),
        )),
    }
}

/// A selection beyond the reservation: recorded under the key before the
/// claim ends (so the waiter that sees the failure finds the record and
/// does not build again), then a typed miss.
fn oversize(
    seed: &SeedLane,
    record: &mut Value,
    end: &mut dyn FnMut(&mut Value, &str, Outcome) -> Outcome,
    key: &str,
    bytes: u64,
) -> Outcome {
    let detail = json!({"selection_allocated_bytes": bytes,
        "reserve_bytes": seed.store.policy.reserve_bytes});
    let recorded = seed
        .store
        .lock()
        .and_then(|locked| seed.store.record_oversize(&locked, key, &detail));
    record["oversize"] = json!({"detail": detail, "recorded": recorded.is_ok(),
        "error": recorded.err().map(|e| e.to_string())});
    end(
        record,
        "seed_selection_exceeds_reservation",
        Outcome::Absent(OVERSIZE_MISS.into(), detail),
    )
}

/// The Task runtime's side after a lane's cycle (#239 P4, supplement 1):
/// closes the claims of the lane's producers whose child's end is
/// confirmed by its original supervisor receipt (the one its intent named
/// before launch) and whose process is proven ended ([`owner_alive`]: an
/// owner that cannot be observed is still running); a claim whose producer died
/// before it launched anything is closed from its pending record and the
/// broker's marker. Everything else is kept and listed, a record that
/// cannot be read included (it never stops the others). `cycle_confirmed`
/// (the cycle flight's own supervised end) only releases stale pins, never
/// a claim. The store is the one the lane's opt-in bound: its policy must
/// still be `policy_sha256`.
pub(crate) fn close_lane_claims(
    store_root: &Path,
    policy_sha256: &str,
    task_id: &str,
    lane: &Path,
    lane_identity: store::DirIdentity,
    cycle_confirmed: bool,
) -> Result<Value, TaskError> {
    close_lane_claims_with(
        store_root,
        policy_sha256,
        task_id,
        lane,
        lane_identity,
        cycle_confirmed,
        &owner_alive,
    )
}

/// [`close_lane_claims`] with the owner liveness check given (a fixture
/// states a producer process that ended).
pub(crate) fn close_lane_claims_with(
    store_root: &Path,
    policy_sha256: &str,
    task_id: &str,
    lane: &Path,
    lane_identity: store::DirIdentity,
    cycle_confirmed: bool,
    alive: &dyn Fn(&Value) -> bool,
) -> Result<Value, TaskError> {
    let seed_store = SealedStore::open(store_root, policy_sha256)?;
    let mut closed = Vec::new();
    let mut pins_released = Vec::new();
    let records = {
        let locked = seed_store.lock()?;
        seed_store.intents_of(&locked, task_id, lane, lane_identity)?
    };
    // PR #259 external review (P1-1): what the close keeps, by record. A
    // record that cannot be read is kept unless another lane's note
    // attributes it (listed in `other_lane_unreadable`); a record whose lane
    // binding and lane note disagree is kept; a record this lane noted is
    // never left unresolved (the notes' sweep below).
    let mut unresolved = records.unresolved;
    for intent in records.intents {
        let claim = intent.claim.clone();
        let record = store::intent_record(&claim);
        // PR #259 external review 4 (P2-1): the intent is settled only on
        // the owner the broker's marker records for its claim; its receipt
        // and owner decide the end only once they are that claim's.
        let marker = {
            let locked = seed_store.lock()?;
            seed_store.observe_marker(&locked, &claim.key)
        };
        if let Err(mut why) = intent_agrees_with_marker(&intent, marker) {
            why["claim"] = json!(claim);
            unresolved.keep(&record, why);
            continue;
        }
        let confirmed = receipt_confirms(&intent);
        let owner_alive = alive(&intent.owner);
        if confirmed.is_err() || owner_alive {
            let reason = match &confirmed {
                Err(reason) => reason.clone(),
                Ok(_) => "producer_process_alive".to_string(),
            };
            unresolved.keep(&record, json!({"claim": claim, "reason": reason}));
            continue;
        }
        let receipt = confirmed.unwrap_or_default();
        let published = {
            let locked = seed_store.lock()?;
            seed_store.published(&locked, &claim.key)
        };
        let published = match published {
            Ok(store::Opened::Published(p))
                if p.family() != Some(ArtifactFamily::GateTargetSeed) =>
            {
                // The key exists. Its matching claim fields alone cannot
                // establish that this producer published a gate target seed.
                unresolved.keep(
                    &record,
                    json!({"claim": claim, "reason": "published_seal_family_unconfirmed",
                    "seal_sha256": p.seal_sha256}),
                );
                continue;
            }
            Ok(store::Opened::Published(p)) => {
                p.seal["claim"] == json!({"generation": claim.generation, "nonce": claim.nonce})
            }
            Ok(store::Opened::Absent | store::Opened::Corrupt(_)) => false,
            // A key that cannot be looked up may be this claim's
            // publication: its end is not written as a failure.
            Err(error) => {
                unresolved.keep(
                    &record,
                    json!({"claim": claim, "reason": "published_unconfirmed",
                           "error": error.to_string()}),
                );
                continue;
            }
        };
        let state = if published {
            prejoin::PUBLISHED
        } else {
            prejoin::FAILED
        };
        // The marker first; the claim's records only once it no longer
        // holds the claim as building.
        let written = prejoin::finish(
            &seed_store.root,
            &claim.claim(),
            state,
            json!({"reason": if published { "published_before_end" } else { "producer_closed_without_publication" },
                   "completion_source": "original_seed_supervisor_receipt", "receipt": receipt}),
        );
        let written = match written {
            Ok(written) => written,
            Err(error) => {
                unresolved.keep(
                    &record,
                    json!({"claim": claim, "reason": "claim_finish_failed",
                           "error": error.reason()}),
                );
                continue;
            }
        };
        // A published claim's reservation is released (a publication stopped
        // after its rename may have left it) before its intent goes; a
        // failed claim's staging, reservation and intent go together. A
        // release that fails keeps the claim listed (its records stay for
        // the next close). PR #259 external review 5: only once the marker,
        // observed again in the same locked section, has released the claim
        // ([`settlement_allowed`]): `finish` reads a marker it cannot look
        // up as "not this claim" (`Ok(false)`).
        let released = seed_store.lock().and_then(|locked| {
            if let Err(why) =
                settlement_allowed(&seed_store, &locked, &claim, &intent.owner, published)
            {
                return Ok(Err(why));
            }
            if published {
                seed_store.settle_published(&locked, &claim)?;
            } else {
                seed_store.abandon(&locked, &claim)?;
            }
            seed_store.remove_pending(&locked, &claim.key, &intent.owner)?;
            Ok(Ok(()))
        });
        match released {
            Ok(Ok(())) => {}
            Ok(Err(mut why)) => {
                why["claim"] = json!(claim);
                why["state"] = json!(state);
                why["written"] = json!(written);
                why["after_finish"] = json!(true);
                unresolved.keep(&record, why);
                continue;
            }
            Err(error) => {
                unresolved.keep(
                    &record,
                    json!({"claim": claim, "reason": "claim_release_failed",
                           "state": state, "error": error.to_string()}),
                );
                continue;
            }
        }
        closed.push(json!({"claim": claim, "state": state, "written": written}));
    }
    for pending in records.pending {
        let key = pending.key.clone();
        let owner = pending.owner.clone();
        let path = store::pending_record(&key, &owner);
        if alive(&owner) {
            unresolved.keep(
                &path,
                json!({"pending": key, "reason": "producer_process_alive"}),
            );
            continue;
        }
        // A pending record is evidence that its producer never launched
        // only while no intent of that producer (or of its claim) exists:
        // the producer writes its intent before its child and only then
        // removes the pending record, so both may be there. Then the intent
        // decides (above: its original receipt); an intent that cannot be
        // read, or a name that cannot be attributed, may be the producer's,
        // so the pending record is kept too (#239 P4, R259-1).
        // PR #259 external review (P2-3): a marker that cannot be looked up
        // or read is not "no claim": the pending record (and with it the
        // claim's reservation and staging, and the lane's pin) stays. So
        // does a readable marker that breaks the broker's marker contract
        // (PR #259 external review 2, P2-B).
        // PR #259 external review 2 (P2-A): the producer's claim is the one
        // its pending record names, once recorded (the marker may be
        // terminal by now, or at a later generation); before that, the one
        // the marker holds as building for this owner. A recorded claim is
        // one of this record's key (checked when the record was read, PR
        // #259 external review 3, P2: a record that contradicts itself is
        // kept, never settled on the claim it names).
        let looked = {
            let locked = seed_store.lock()?;
            match seed_store.observe_marker(&locked, &key) {
                store::Observed::Unconfirmed(detail) => Err(detail),
                observed => {
                    let marker = match observed {
                        store::Observed::Present(marker) => Some(marker),
                        _ => None,
                    };
                    let building = marker
                        .as_ref()
                        .filter(|marker| marker.state == "building")
                        .map(|marker| ClaimId {
                            key: key.clone(),
                            generation: marker.generation,
                            nonce: marker.nonce.clone(),
                        });
                    let owners = marker.as_ref().is_some_and(|m| m.owner == owner);
                    let claim = match (&pending.claim, &building) {
                        (Some(recorded), _) => Some(recorded.clone()),
                        (None, Some(held)) if owners => Some(held.clone()),
                        _ => None,
                    };
                    let presence = seed_store.intent_for(&locked, &key, &owner, claim.as_ref());
                    Ok((claim, building, owners, presence))
                }
            }
        };
        let (claim, building, owners, presence) = match looked {
            Ok(looked) => looked,
            Err(detail) => {
                unresolved.keep(
                    &path,
                    json!({"pending": key, "reason": "marker_unconfirmed",
                           "error": format!("gate_seed_marker_unconfirmed:{detail}")}),
                );
                continue;
            }
        };
        // The marker holds this producer's claim as building: it must name
        // this owner; and a marker building for this owner must hold the
        // claim the pending record names (one join, one claim).
        let holds = claim.is_some() && building == claim;
        if (holds && !owners) || (owners && building.is_some() && !holds) {
            unresolved.keep(
                &path,
                json!({"pending": key, "claim": claim, "marker_claim": building,
                       "reason": "pending_claim_contradicts_marker"}),
            );
            continue;
        }
        match presence {
            store::IntentPresence::Absent => {}
            store::IntentPresence::Present(intent) => {
                unresolved.keep(
                    &path,
                    json!({"pending": key, "claim": claim, "reason": "intent_present",
                    "intent": intent}),
                );
                continue;
            }
            store::IntentPresence::Ambiguous(detail) => {
                unresolved.keep(
                    &path,
                    json!({"pending": key, "claim": claim, "reason": "intent_ambiguous",
                    "detail": detail}),
                );
                continue;
            }
        }
        let Some(claim) = claim else {
            let removed = seed_store
                .lock()
                .and_then(|locked| seed_store.remove_pending(&locked, &key, &owner));
            match removed {
                Ok(()) => closed.push(json!({"pending": key, "state": "no_claim"})),
                Err(error) => unresolved.keep(
                    &path,
                    json!({"pending": key, "reason": "pending_unremovable",
                           "error": error.to_string()}),
                ),
            }
            continue;
        };
        // The claim is named durably in the pending record before the
        // marker's end: a settlement that fails after it is retried from
        // the record, never taken as "no claim".
        if pending.claim.is_none() {
            let recorded = seed_store
                .lock()
                .and_then(|locked| seed_store.record_pending_claim(&locked, &key, &owner, &claim));
            if let Err(error) = recorded {
                unresolved.keep(
                    &path,
                    json!({"pending": key, "claim": claim,
                           "reason": "pending_claim_unrecorded", "error": error.to_string()}),
                );
                continue;
            }
        }
        // The marker's end first, while it holds the claim as building; a
        // marker that no longer does (terminal, a later generation, none)
        // has released it already. Then the settlement, idempotent: the
        // staging, the reservation, and only then the pending record.
        let written = if holds {
            match prejoin::finish(
                &seed_store.root,
                &claim.claim(),
                prejoin::FAILED,
                json!({"reason": "producer_closed_before_launch",
                       "completion_source": "pending_record_without_intent"}),
            ) {
                Ok(written) => json!(written),
                Err(error) => {
                    unresolved.keep(
                        &path,
                        json!({"pending": key, "claim": claim,
                               "reason": "claim_finish_failed", "error": error.reason()}),
                    );
                    continue;
                }
            }
        } else {
            Value::Null
        };
        // PR #259 external review 5: settled only once the marker, observed
        // again in the same locked section, has released the claim
        // ([`settlement_allowed`]).
        let released = seed_store.lock().and_then(|locked| {
            if let Err(why) = settlement_allowed(&seed_store, &locked, &claim, &owner, false) {
                return Ok(Err(why));
            }
            seed_store.abandon(&locked, &claim)?;
            seed_store.remove_pending(&locked, &key, &owner)?;
            Ok(Ok(()))
        });
        match released {
            Ok(Ok(())) => closed.push(
                json!({"claim": claim, "state": prejoin::FAILED, "before_launch": true,
                       "written": written, "marker_released_before": !holds}),
            ),
            Ok(Err(mut why)) => {
                why["pending"] = json!(key);
                why["claim"] = json!(claim);
                why["written"] = written;
                why["after_finish"] = json!(holds);
                unresolved.keep(&path, why);
            }
            Err(error) => unresolved.keep(
                &path,
                json!({"pending": key, "claim": claim,
                       "reason": "claim_release_failed", "error": error.to_string()}),
            ),
        }
    }
    let pins = {
        let locked = seed_store.lock()?;
        seed_store.pins_of(&locked, task_id, lane, lane_identity)?
    };
    unresolved.merge(pins.unresolved);
    for (key, id, pin) in pins.pins {
        let record = store::pin_record(&key, &id);
        if cycle_confirmed && !alive(&pin["pin"]["owner"]) {
            let locked = seed_store.lock()?;
            match release_stale_pin(&seed_store, &locked, &key, &id) {
                Ok(None) => pins_released.push(json!({"key": key, "pin": id})),
                Ok(Some(mut why)) => {
                    why["pin"] = json!(format!("{key}/{id}"));
                    unresolved.keep(&record, why);
                }
                // PR #259 external review (P2-4): an unlink whose sync
                // failed is not a release; the sync is owed (below, and by
                // a later close) before the lane's pin may go.
                Err(error) => unresolved.keep(
                    &record,
                    json!({"pin": format!("{key}/{id}"), "reason": "pin_release_unsynced",
                           "error": error.to_string()}),
                ),
            }
        } else {
            unresolved.keep(
                &record,
                json!({"pin": format!("{key}/{id}"), "reason": "holder_end_unconfirmed"}),
            );
        }
    }
    // Settled means removed durably: the removals of this close and of an
    // earlier one whose directory sync failed (its records are no longer
    // listed) are synced again; until that succeeds the close keeps the
    // lane (#239 P4). Then every note of this lane is accounted for.
    let swept = seed_store.lock().and_then(|locked| {
        seed_store.sync_settled(&locked, task_id, lane, lane_identity)?;
        Ok(seed_store.sweep_notes(&locked, task_id, lane, lane_identity, &mut unresolved))
    });
    let notes_left = match swept {
        Ok(left) => left,
        Err(error) => {
            unresolved.keep(
                "store",
                json!({"record": "store", "reason": "removal_unsynced",
                       "error": error.to_string()}),
            );
            Vec::new()
        }
    };
    Ok(json!({
        "schema": CLOSE_SCHEMA, "store": seed_store.root,
        "closed": closed, "kept": unresolved.kept, "pins_released": pins_released,
        "other_lane_unreadable": unresolved.other_lanes, "notes_left": notes_left,
        "acceptance_eligible": false, "release_proof": false,
    }))
}

/// How the broker's marker of a claim's key stands to that claim and its
/// owner ([`marker_relation`]).
#[derive(Debug, PartialEq, Eq)]
enum MarkerRelation {
    /// The marker holds the claim (its generation and nonce) for its owner;
    /// `building` while the claim's end is not written.
    Holds { building: bool },
    /// The marker moved on to a later generation: the claim was released
    /// (taken over after its end).
    Released,
}

/// The one reading of a claim's marker for the close and the producer's
/// settlement (PR #259 external review 4, P2-1, and 5). `Ok`: the marker
/// holds the claim for `owner` ([`MarkerRelation::Holds`]), or moved on to a
/// later generation ([`MarkerRelation::Released`]). `Err(why)`, kept typed:
/// a missing marker (`marker_absent`: the broker never removes one), one
/// that cannot be looked up or read or breaks the broker's marker contract
/// (`marker_unconfirmed`), the claim held for another owner
/// (`claim_owner_contradicts_marker`), and the same generation with another
/// nonce or an earlier generation (`claim_contradicts_marker`).
fn marker_relation(
    marker: store::Observed<store::Marker>,
    claim: &ClaimId,
    owner: &Value,
) -> Result<MarkerRelation, Value> {
    let marker = match marker {
        store::Observed::Present(marker) => marker,
        store::Observed::Absent => return Err(json!({"reason": "marker_absent"})),
        store::Observed::Unconfirmed(detail) => {
            return Err(json!({"reason": "marker_unconfirmed",
                "error": format!("gate_seed_marker_unconfirmed:{detail}")}));
        }
    };
    if marker.generation == claim.generation && marker.nonce == claim.nonce {
        if marker.owner != *owner {
            return Err(json!({"reason": "claim_owner_contradicts_marker",
                "marker_owner_nonce": marker.owner["owner_nonce"],
                "claim_owner_nonce": owner["owner_nonce"]}));
        }
        return Ok(MarkerRelation::Holds {
            building: marker.state == "building",
        });
    }
    if marker.generation > claim.generation {
        return Ok(MarkerRelation::Released);
    }
    Err(json!({"reason": "claim_contradicts_marker",
        "marker_claim": {"generation": marker.generation, "nonce": marker.nonce}}))
}

/// Whether an intent may be decided on what it names, before its end is
/// written (PR #259 external review 4, P2-1): the marker holds its claim for
/// its owner, building or terminal, or released it ([`marker_relation`]).
fn intent_agrees_with_marker(
    intent: &Intent,
    marker: store::Observed<store::Marker>,
) -> Result<(), Value> {
    marker_relation(marker, &intent.claim, &intent.owner).map(|_| ())
}

/// Whether a claim's records may be settled (its staging moved to reclaim,
/// its reservation, intent and pending record removed) after
/// `prejoin::finish` (PR #259 external review 5), decided on the marker
/// observed again under the store lock `locked` the settlement then holds,
/// so the check and the settlement are one locked section. `finish` reads a
/// marker it cannot look up as "not this claim" and returns `Ok(false)`, so
/// its result alone never settles: only a marker that holds the claim for
/// `owner` with its end written (published, unshareable, failed), or that
/// moved on to a later generation (an earlier settlement retried), allows
/// it. A marker that still holds the claim as building
/// (`claim_still_building`), and everything [`marker_relation`] refuses,
/// keeps the records. Shared by the close's intent and pending settlements
/// and the producer's own end and publication. `prejoin::finish` takes the
/// same store lock, so it is never called while `locked` is held.
///
/// PR #259 external review 6: a marker that can be read is not a durable
/// one (an earlier `finish` may have renamed the terminal marker and failed
/// its directory sync; `finish` writes nothing when it finds the claim
/// already terminal, so nothing else syncs it again). Before the marker is
/// taken as the settlement's basis, the in-flight directory is synced under
/// `locked` (`marker_unsynced` when it cannot be), and for a published
/// claim (`published`) the store root, which holds the key's rename
/// (`publication_unsynced`): re-observe, confirm released, make the basis
/// durable, then settle ([`store::durable_basis`]).
fn settlement_allowed(
    seed_store: &SealedStore,
    locked: &store::Locked,
    claim: &ClaimId,
    owner: &Value,
    published: bool,
) -> Result<(), Value> {
    match marker_relation(seed_store.observe_marker(locked, &claim.key), claim, owner)? {
        MarkerRelation::Holds { building: true } => {
            return Err(json!({"reason": "claim_still_building"}));
        }
        MarkerRelation::Holds { building: false } | MarkerRelation::Released => {}
    }
    seed_store
        .durable_markers(locked)
        .map_err(|error| json!({"reason": "marker_unsynced", "error": error.to_string()}))?;
    if published {
        seed_store.durable_root(locked).map_err(
            |error| json!({"reason": "publication_unsynced", "error": error.to_string()}),
        )?;
    }
    Ok(())
}

/// Releases a stale pin of `key` whose holder ended (call under the lock),
/// only when the key is gone, durably quarantined, or verified intact
/// against its seal (PR #259 external review, P1-2): a pin is what
/// preserves a seed its placement found corrupt but could not quarantine,
/// so the end of its holder alone never releases it. A key found corrupt
/// here is quarantined first; while that cannot be written, or the key
/// cannot be checked, the pin stays. `Ok(None)`: released; `Ok(Some(why))`:
/// kept.
fn release_stale_pin(
    seed_store: &SealedStore,
    locked: &store::Locked,
    key: &str,
    id: &str,
) -> Result<Option<Value>, TaskError> {
    let quarantine = |reason: &str, detail: Value| {
        seed_store.quarantine(
            locked,
            key,
            &json!({"reason": reason, "detail": detail, "found_by": "claim_close"}),
        )
    };
    match seed_store.quarantined(locked, key) {
        // Already quarantined: its record is made durable (again) first.
        Ok(true) => {
            if let Err(error) = quarantine("seed_quarantined", Value::Null) {
                return Ok(Some(json!({"reason": "seed_quarantine_unsynced",
                    "error": error.to_string()})));
            }
        }
        Ok(false) => match seed_store.check_published(locked, key) {
            store::KeyCheck::Absent | store::KeyCheck::Intact => {}
            store::KeyCheck::Unconfirmed(error) => {
                return Ok(Some(json!({"reason": "seed_unconfirmed", "error": error})));
            }
            store::KeyCheck::Corrupt(reason, detail) => {
                if let Err(error) = quarantine(&reason, detail) {
                    return Ok(Some(json!({"reason": "seed_corrupt_quarantine_unrecorded",
                        "seed": reason, "error": error.to_string()})));
                }
            }
        },
        Err(error) => {
            return Ok(Some(json!({"reason": "quarantine_unconfirmed",
                "error": error.to_string()})));
        }
    }
    seed_store.unpin(locked, key, id)?;
    Ok(None)
}

/// The formal claim close of a lane and its retention pin (#239 P4, review
/// R259-2): closes what the original receipts confirm
/// ([`close_lane_claims`]); when nothing is kept the lane's pin is removed
/// (`outcome: closed`), otherwise the pin stays (written again if it is
/// missing) and the lane is held (`outcome: held`, [`RETENTION_REASON`]).
/// Only a store root confirmed absent (`NotFound`), its parent synced (PR
/// #259 external review 6), was discarded (the recovery of decision Q1):
/// nothing of it can hold the lane (PR #259 external review 2, P1-A). A root that is not a directory (a link, a
/// regular file), that cannot be looked up, or whose policy does not carry
/// `store_id` (the store the lane's opt-in recorded, when known) is not a
/// discarded store: the lane is held, typed (`store_identity_unconfirmed`),
/// and the one recovery is to discard the store root
/// ([`store::STORE_RECOVERY`]). A store of a retired format is refused
/// (typed) and holds the lane until it is discarded.
pub(crate) fn close_and_settle_lane(
    store_root: &Path,
    policy_sha256: &str,
    store_id: Option<&str>,
    task_id: &str,
    lane: &Path,
    lane_identity: store::DirIdentity,
    cycle_confirmed: bool,
) -> Result<Value, TaskError> {
    let unconfirmed = |detail: Value| {
        json!({"schema": CLOSE_SCHEMA, "store": store_root, "store_discarded": false,
               "closed": [], "pins_released": [],
               "kept": [{"record": "store", "reason": "store_identity_unconfirmed",
                         "detail": detail, "recovery": store::STORE_RECOVERY}],
               "acceptance_eligible": false, "release_proof": false})
    };
    let mut record = match store::observe(store_root) {
        // PR #259 external review 6: the root's absence is the basis only
        // once its parent, which holds the removal, is synced.
        store::Observed::Absent => match store_root.parent().map(store::durable_basis) {
            // PR #259 external review 7: the absence acted on is the one the
            // sync covered: still absent after it.
            Some(Ok(())) if matches!(store::observe(store_root), store::Observed::Absent) => {
                json!({"schema": CLOSE_SCHEMA, "store": store_root, "store_discarded": true,
                       "closed": [], "kept": [], "pins_released": [],
                       "acceptance_eligible": false, "release_proof": false})
            }
            Some(Ok(())) => unconfirmed(json!({"store_root": "reappeared_after_sync"})),
            Some(Err(error)) => unconfirmed(json!({"store_root": "absence_unsynced",
                "error": error.to_string()})),
            None => unconfirmed(json!({"store_root": "absence_unsynced"})),
        },
        store::Observed::Unconfirmed(detail) => unconfirmed(json!({"store_root": detail})),
        store::Observed::Present(meta) if !meta.is_dir() => unconfirmed(json!({
            "store_root": if meta.file_type().is_symlink() { "symlink" } else { "not_a_directory" },
        })),
        store::Observed::Present(_) => {
            // The store's policy names the store the opt-in recorded, when
            // the opt-in recorded one (the policy digest binds it too).
            let confirmed = match store_id {
                None => Ok(()),
                Some(recorded) => match store::store_id_at(store_root) {
                    store::Observed::Present(found) if found == recorded => Ok(()),
                    store::Observed::Present(found) => {
                        Err(json!({"store_id": "differs", "recorded": recorded, "found": found}))
                    }
                    store::Observed::Absent => {
                        Err(json!({"store_id": "policy_missing", "recorded": recorded}))
                    }
                    store::Observed::Unconfirmed(detail) => {
                        Err(json!({"store_id": detail, "recorded": recorded}))
                    }
                },
            };
            match confirmed {
                Ok(()) => close_lane_claims(
                    store_root,
                    policy_sha256,
                    task_id,
                    lane,
                    lane_identity,
                    cycle_confirmed,
                )?,
                Err(detail) => unconfirmed(detail),
            }
        }
    };
    let resolved = record["kept"].as_array().is_some_and(Vec::is_empty);
    if resolved {
        remove_lane_pin(lane)?;
        record["outcome"] = json!("closed");
        record["lane_pin"] = json!({"path": LANE_PIN, "released": true});
    } else {
        let opt_in = OptIn {
            store_root: store_root.into(),
            policy_sha256: policy_sha256.into(),
            gate_args: Vec::new(),
        };
        // Only a missing pin is written again; one that cannot be looked up
        // stays as it is (the closeout's own observation holds the lane).
        let rewritten = match lane_pin_observed(lane) {
            Ok(true) => json!(false),
            Ok(false) => {
                write_lane_setting(lane, LANE_PIN, &lane_pin_bytes(&opt_in))?;
                json!(true)
            }
            Err(error) => json!(format!("lane_pin_unconfirmed:{error}")),
        };
        record["outcome"] = json!("held");
        record["reason"] = json!(RETENTION_REASON);
        record["lane_pin"] = json!({"path": LANE_PIN, "held": true, "rewritten": rewritten});
    }
    Ok(record)
}

/// Removes the lane's retention pin (already gone is fine) and syncs its
/// directory.
fn remove_lane_pin(lane: &Path) -> Result<(), TaskError> {
    durable::remove_file(&lane.join(LANE_PIN))
        .map_err(|error| rejected(format!("gate_seed_lane_pin_unremovable:{error}")))
}

/// Task closeout's seed hold of a terminal Task's lane (#239 P4, review
/// R259-2): `None` when the lane may be retired. A Task that opted the lane
/// in (its recorded `gate-seed-opt-in` receipt names the store and policy)
/// runs the formal claim close again first, so a claim whose marker write
/// failed before is closed from its original receipt once the marker can be
/// written; the lane is held while anything is kept. The cycle's end is
/// confirmed here (the caller found no retirement hold in the Task's log),
/// so stale pins whose holder ended are released. A lane pin without a
/// recorded opt-in holds the lane too.
pub(crate) fn lane_retention_hold(snapshot: &crate::TaskSnapshotV1, lane: &Path) -> Option<String> {
    let opted = snapshot
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            crate::TaskEventV1::ToolCompleted { step, receipt }
                if step == "gate-seed-opt-in" && receipt["schema"] == OPT_IN_RECEIPT_SCHEMA =>
            {
                Some(receipt.clone())
            }
            _ => None,
        });
    // PR #259 review 2 (P3-1): only a missing pin is "none", by the same
    // observation as the lane retirement's own check (#160 E11a §32.3) and
    // the lifecycle helper; a pin that cannot be looked up holds the lane.
    let pinned = lane_pin_observed(lane);
    let Some(receipt) = opted else {
        match pinned {
            Ok(true) => {}
            Ok(false) => return None,
            Err(error) => {
                return Some(format!("{RETENTION_REASON}:lane_pin_unconfirmed:{error}"));
            }
        }
        // #239 P4 (PR #259 review 2, P2-2): a pin without a recorded opt-in
        // (an opt-in that failed or stopped after its pin) is closed from
        // its own bytes, which name the store; one whose bytes name none
        // holds the lane.
        return match read_lane_pin(lane) {
            Some((store_root, policy)) => settle_lane(snapshot, lane, &store_root, &policy, None),
            None => Some(format!("{RETENTION_REASON}:opt_in_unrecorded")),
        };
    };
    let (Some(store_root), Some(policy)) = (
        receipt["opt_in"]["store_root"].as_str(),
        receipt["opt_in"]["policy_sha256"].as_str(),
    ) else {
        return Some(format!("{RETENTION_REASON}:opt_in_receipt_unreadable"));
    };
    // The store the opt-in made or opened: its policy's random store id
    // (PR #259 external review 2, P1-A; a receipt without one names no
    // store id, and the policy digest still binds the store).
    let store_id = receipt["policy"]["store_id"].as_str();
    settle_lane(snapshot, lane, Path::new(store_root), policy, store_id)
}

/// The formal close of the lane's claims in `store_root` at closeout: `None`
/// when it closed (the pin is released).
fn settle_lane(
    snapshot: &crate::TaskSnapshotV1,
    lane: &Path,
    store_root: &Path,
    policy: &str,
    store_id: Option<&str>,
) -> Option<String> {
    let settled = (|| {
        let path = fs::canonicalize(lane)?;
        let meta = fs::symlink_metadata(&path)?;
        close_and_settle_lane(
            store_root,
            policy,
            store_id,
            &snapshot.task_id,
            &path,
            store::dir_identity(&meta)?,
            true,
        )
    })();
    match settled {
        Ok(record) if record["outcome"] == "closed" => None,
        Ok(_) => Some(RETENTION_REASON.into()),
        Err(error) => Some(format!("{RETENTION_REASON}:close_failed:{error}")),
    }
}

/// The intent's original supervisor receipt, when it confirms that the
/// child and its descendants ended (and is bound to the intent's host
/// admission nonce): its digest.
fn receipt_confirms(intent: &Intent) -> Result<Value, String> {
    let bytes = regular(&intent.receipt, 1 << 20).map_err(|_| "receipt_missing".to_string())?;
    let receipt: Value =
        serde_json::from_slice(&bytes).map_err(|_| "receipt_unreadable".to_string())?;
    if !crate::domain::supervisor_termination_confirmed(
        &receipt,
        crate::cargo_domain::TREE_SUPERVISOR_SCHEMA,
        &intent.expected_argv,
    ) {
        return Err("receipt_termination_unconfirmed".into());
    }
    if let Some(nonce) = &intent.host_admission_nonce
        && receipt[kagiroi_broker::host_admission::CARGO_NONCE_KEY] != nonce.as_str()
    {
        return Err("receipt_nonce_mismatch".into());
    }
    Ok(json!({"path": intent.receipt, "sha256": crate::sha256(&bytes)}))
}

/// What the gate's run did with the placed seed of `key` (see
/// [`crate::gate_seed_tree::after_run`]).
pub(crate) fn after_run(seed: &SeedLane, key: &str, target: &Path) -> Value {
    match regular(&seed.store.key_dir(key).join(store::SEAL), 64 << 20)
        .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| rejected(e.to_string())))
    {
        Ok(seal) => tree::after_run(target, &seal),
        Err(error) => json!({"error": error.to_string()}),
    }
}

/// The lane record of a seed-enabled gate lane.
pub(crate) fn lane_record(seed: &SeedLane) -> Value {
    json!({"schema": RECORD_SCHEMA, "enabled": true, "store": seed.store.root,
           "policy_sha256": seed.store.policy_sha256, "policy": seed.store.policy,
           "gate_args": seed.opt_in.gate_args, "base": seed.base.record(), "lane": seed.lane,
           "acceptance_eligible": false, "release_proof": false})
}

#[cfg(test)]
#[path = "gate_seed_tests.rs"]
pub(crate) mod tests;
