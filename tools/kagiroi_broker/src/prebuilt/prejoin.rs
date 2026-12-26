//! PrebuiltXtaskOriginPrejoinV1 (Issue #195 PR2c): producer flights of one
//! build that start at the same time join the one in flight before building,
//! instead of every checkout building the same xtask.
//!
//! A producer flight whose route check ([`super::route::decide`]) misses
//! forms a *pre-build key* ([`prekey`]) before its child, from what it can
//! read without building:
//! * the producer argv and profile, the semantic env digest and the toolchain
//!   observation (the origin key's own non-identity inputs);
//! * the workspace `Cargo.toml`, `Cargo.lock`, `rust-toolchain(.toml)` and the
//!   Cargo configuration files the input identity reads
//!   ([`identity::cargo_configs`]);
//! * every tracked file of every workspace (path) package in the `xtask`
//!   package's normal and build dependency graph ([`graph`], from `cargo
//!   metadata --format-version 1 --offline --locked`, no build), manifests
//!   included;
//! * the files of the newest published origin of the same profile, env and
//!   toolchain that lie outside those packages (`include_*!` targets such as
//!   `docs/goal.md` that dep-info records), and the values of the variables it
//!   recorded as read.
//!
//! The pre-build key only decides whether to *wait*. It never decides a
//! placement: after waiting, the flight runs the exact route check again
//! (input identity, toolchain observation and semantic env digest), and only
//! that places an origin. A pre-build key that binds less than the build
//! reads costs a wait and then a build ("joined" with `exact_hit=false`), one
//! that binds more costs a build that could have joined; neither places a
//! wrong executable.
//!
//! In-flight marker (`<store>/in-flight/<key>.json`, written under the origin
//! store lock): the first producer of a key records its owner (pid, process
//! start token, boot session, lease epoch, owner nonce, checkout) with the
//! next generation and a fresh nonce, the same fence as an origin claim, and
//! builds (`in_flight_producer`). A flight that finds a BUILDING marker
//! waits even if its broker PID or boot identity disappeared: neither proves
//! that the child ended. Only a not-started failure, a confirmed publication,
//! or the original checkout's validated supervision/recovery terminal closes
//! the claim. Exactly one waiter then replaces the generation/nonce under the
//! lock. An unshareable, ended build releases waiters to build independently.
//! Unknown end retains the claim and ActiveV2. Legacy marker schemas fail
//! closed under the same prekey rather than hiding a possible live producer.
//!
//! A waiter never becomes a second producer while the producer runs: a live
//! producer, or one whose end cannot be confirmed, is waited for. The wait
//! ends at the waiter's own flight deadline or at the producer's permitted
//! deadline (its flight's, recorded in the marker) plus
//! [`PRODUCER_GRACE_MS`], whichever comes first; then the waiter stops
//! (`join_deadline`, typed) without asking for a reservation and without a
//! build. A store it cannot read or write, an interrupt or a lost owner stop
//! it the same way (`stopped`).
//!
//! A managed checkout claims the key before waiting for host RAM. Only
//! the claimant requests admission. The marker records a pending build until
//! [`started`] confirms the transition just before launch.
//!
//! The `cargo metadata` child is classified by how it ended ([`classify`]):
//! a confirmed failure is a typed reason (the flight may build alone, with
//! its reservation); an end that cannot be confirmed (survivors, a cleanup
//! error) or an interrupt stops the flight before its build, with the run
//! kept for its terminal.
//!
//! Diagnostic records only: no acceptance, release proof or direct merge.

use super::origin::{self, OriginError};
use super::route::{Decided, Decision, Planned};
use super::{Profile, identity};
use crate::cargo_tool::CargoTool;
use crate::envscan::{self, Env};
use crate::gitio::Git;
use crate::{fsio, hostproc, protected_data as data, supervise};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicI32;
use std::time::Duration;

pub const CONTRACT: &str = "BuildFlightBrokerV1.PrebuiltXtaskOriginPrejoinV1";
pub const KEY_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_prejoin_key.v1";
// Keep the prekey version unchanged: an older marker for the same inputs
// must block, not become an invisible producer under a different key.
pub const MARKER_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_in_flight.v2";
pub const CLAIM_RECORD: &str = "prebuilt-xtask-prejoin-claim.json";
const CLAIM_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_prejoin_claim.v1";
pub const METADATA_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_prejoin_metadata.v1";
/// The owner-directory record of a `cargo metadata` run that stopped the
/// flight ([`metadata_record`]).
pub const METADATA_RECORD: &str = "prebuilt-xtask-prejoin-metadata.json";
const OBSERVATION_INTENT: &str = "prebuilt-xtask-prejoin-observation-intent.json";
pub const VERSION: u64 = 1;
/// The store directory of the in-flight markers.
pub const IN_FLIGHT: &str = "in-flight";

/// What the join phase of a producer flight did (`join.outcome`).
pub const JOINED: &str = "joined";
pub const IN_FLIGHT_PRODUCER: &str = "in_flight_producer";
pub const TAKEOVER: &str = "takeover";
/// The wait reached its deadline while the producer still ran (or its end
/// could not be confirmed): no reservation, no build.
pub const JOIN_DEADLINE: &str = "join_deadline";
/// No join was attempted or possible; the flight may build alone (with its
/// reservation). The typed reason says why.
pub const UNJOINED: &str = "unjoined";
/// The join phase stopped the flight before its build (a store failure, an
/// interrupt, a lost owner, a `cargo metadata` end that is not confirmed).
pub const STOPPED: &str = "stopped";

/// Marker states: a build in flight, or its producer's terminal record.
const BUILDING: &str = "building";
pub const PUBLISHED: &str = "published";
pub const UNSHAREABLE: &str = "unshareable";
pub const FAILED: &str = "failed";

/// Past the producer's permitted deadline (its flight's timeout), the time
/// its broker may still take to stop its child and close its flight before
/// its waiters stop waiting. Not a build estimate.
pub const PRODUCER_GRACE_MS: u64 = 30_000;
/// How long before its own flight deadline a waiter stops waiting, so that
/// it closes its flight with the typed reason itself.
pub const OWN_MARGIN_MS: u64 = 30_000;
/// How often a waiter reads the marker.
pub const POLL_MS: u64 = 1_000;

const MAX_MARKER: usize = 64 << 10;
const MAX_METADATA: u64 = 64 << 20;
const MAX_FILES: usize = 50_000;
const METADATA_TIMEOUT_SECS: u64 = 120;
/// Published origins compared for the newest basis, newest first.
const CANDIDATES: usize = 64;
const FIXED: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "rust-toolchain",
];

/// How long and how often a waiter waits.
#[derive(Clone, Copy, Debug)]
pub struct Wait {
    pub poll_ms: u64,
    /// The waiter's own limit (wall clock): its flight's deadline less
    /// [`OWN_MARGIN_MS`]. `None`: its flight has no deadline.
    pub until_epoch_ms: Option<u64>,
    /// Added to the producer's permitted deadline.
    pub producer_grace_ms: u64,
}
impl Wait {
    /// The wait of a flight whose deadline is `deadline_epoch_ms`.
    pub fn for_flight(deadline_epoch_ms: Option<u64>) -> Self {
        Self {
            poll_ms: POLL_MS,
            until_epoch_ms: deadline_epoch_ms.map(|d| d.saturating_sub(OWN_MARGIN_MS)),
            producer_grace_ms: PRODUCER_GRACE_MS,
        }
    }
}

/// The checkout-relative directories (`""` for the root) of the workspace
/// and path packages in the normal and build dependency graph of the
/// workspace member `xtask`, from `cargo metadata --format-version 1`
/// output with its resolve graph. Registry and git packages are fixed by
/// `Cargo.lock` and are not listed. `Err` is a typed reason.
pub fn graph(root: &Path, metadata: &[u8], profile: Profile) -> Result<Vec<String>, String> {
    let invalid = |what: &str| format!("prejoin_metadata_invalid:{what}");
    let value: Value = serde_json::from_slice(metadata).map_err(|_| invalid("json"))?;
    let packages: BTreeMap<&str, &Value> = value["packages"]
        .as_array()
        .ok_or_else(|| invalid("packages"))?
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let nodes: BTreeMap<&str, &Value> = value["resolve"]["nodes"]
        .as_array()
        .ok_or_else(|| invalid("resolve"))?
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let xtask: Vec<&str> = value["workspace_members"]
        .as_array()
        .ok_or_else(|| invalid("workspace_members"))?
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| {
            packages
                .get(id)
                .is_some_and(|p| p["name"] == profile.tool().package())
        })
        .collect();
    let [xtask] = xtask.as_slice() else {
        return Err(invalid("xtask_member"));
    };
    let mut seen = BTreeSet::new();
    let mut stack = vec![*xtask];
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let node = nodes.get(id).ok_or_else(|| invalid("resolve_node"))?;
        for dep in node["deps"].as_array().ok_or_else(|| invalid("deps"))? {
            let kinds = dep["dep_kinds"]
                .as_array()
                .ok_or_else(|| invalid("dep_kinds"))?;
            if kinds
                .iter()
                .any(|k| k["kind"].is_null() || k["kind"] == "build")
            {
                stack.push(dep["pkg"].as_str().ok_or_else(|| invalid("dep_pkg"))?);
            }
        }
    }
    let mut dirs = BTreeSet::new();
    for id in seen {
        let package = packages.get(id).ok_or_else(|| invalid("package"))?;
        if !package["source"].is_null() {
            continue;
        }
        let manifest = package["manifest_path"]
            .as_str()
            .map(Path::new)
            .ok_or_else(|| invalid("manifest_path"))?;
        let dir = manifest
            .parent()
            .and_then(|dir| dir.strip_prefix(root).ok())
            .and_then(Path::to_str)
            .ok_or_else(|| {
                format!(
                    "prejoin_package_outside_checkout:{}",
                    package["name"].as_str().unwrap_or("?")
                )
            })?;
        if !dir.is_empty() && !identity::relative_text(dir) {
            return Err(invalid("package_dir"));
        }
        dirs.insert(dir.to_string());
    }
    // The first controller extraction shares audited production modules
    // with xtask via #[path]. Cargo metadata does not enumerate these reads;
    // include that tracked subtree conservatively before the first build.
    if profile.tool() == super::ToolKind::DevController {
        dirs.insert("xtask".into());
    }
    Ok(dirs.into_iter().collect())
}

/// What the `cargo metadata` child came to.
#[derive(Debug)]
pub enum Metadata {
    /// The workspace packages of xtask's graph ([`graph`]).
    Graph { packages: Vec<String> },
    /// No graph, and nothing left running: the child never started, or it
    /// ended (exited, timed out and was stopped) with its session drained.
    /// The typed reason; the flight may build alone, with its reservation.
    Failed(String),
    /// The child's end is not confirmed (members survived its session, or
    /// its cleanup could not be observed): the flight must not start its
    /// build; the run is kept for its terminal record.
    EndUnknown {
        reason: String,
        run: supervise::Supervised,
    },
    /// Interrupted: the flight's own interruption closes it.
    Interrupted { run: supervise::Supervised },
    /// Discovery itself launched a supervised child. Unknown or interrupted
    /// discovery cannot be downgraded to an ordinary missing graph.
    DiscoveryStopped {
        reason: String,
        observation: Value,
        end_unknown: bool,
    },
}

/// How a `cargo metadata` run ended: `None` for a clean exit 0, else what it
/// is. The order matters: an interrupt is the flight's; an unconfirmed end
/// is never treated as a failure that permits a build.
pub fn classify(run: &supervise::Supervised) -> Option<Metadata> {
    if !run.cleanup_complete() || (run.spawned && run.exited.is_none()) {
        return Some(Metadata::EndUnknown {
            reason: format!(
                "prebuilt_origin_join_metadata_end_unknown:survivors={}:cleanup_error={}",
                run.surviving_members.len(),
                run.cleanup_error.is_some()
            ),
            run: run.clone(),
        });
    }
    if run.interrupted_by.is_some() {
        return Some(Metadata::Interrupted { run: run.clone() });
    }
    let failed = |what: String| Some(Metadata::Failed(format!("prejoin_metadata_failed:{what}")));
    if !run.spawned {
        return failed("not_started".into());
    }
    if run.timed_out {
        return failed("timed_out".into());
    }
    if run.exit_code != 0 {
        return failed(format!("exit_{}", run.exit_code));
    }
    None
}

/// Runs `cargo metadata --format-version 1 --offline --locked` (the cargo of
/// the toolchain the child resolves, with the child's environment, in the
/// checkout; nothing is built or written there), supervised and
/// interruptible like the flight's other children, and returns [`graph`] or
/// how the child ended ([`classify`]). The output goes to an unlinked private
/// file in `store`.
pub fn observe_graph(
    root: &Path,
    store: &Path,
    env: &Env,
    interrupt: &AtomicI32,
    profile: Profile,
) -> Metadata {
    let failed = |what: &str| Metadata::Failed(format!("prejoin_metadata_unobservable:{what}"));
    let tool = match CargoTool::discover(root, env, interrupt) {
        Ok(tool) => tool,
        Err(error) => match crate::cargo_tool::ObservationFailure::from_error(&error) {
            Some(observed) if !observed.state.stops_build() => {
                return failed(&format!("cargo:{observed}"));
            }
            observed => {
                let end_unknown = observed
                    .is_none_or(|o| o.state == crate::cargo_tool::ObservationState::EndUnknown);
                return Metadata::DiscoveryStopped {
                    reason: if end_unknown { "prebuilt_origin_discovery_end_unknown" } else { "prebuilt_origin_discovery_interrupted" }.into(),
                    observation: observed.map_or_else(|| json!({"state":"end_unknown", "error":error.to_string(), "supervision_unavailable":true, "cleanup_complete":false}), |o| o.record()),
                    end_unknown,
                };
            }
        },
    };
    let Some(token) = hostproc::random_hex(16) else {
        return failed("nonce");
    };
    let path = store.join(format!(".prejoin-metadata.{token}"));
    let Ok(mut output) = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
    else {
        return failed("output");
    };
    let _ = fs::remove_file(&path);
    let Ok(writer) = output.try_clone() else {
        return failed("output");
    };
    let words: [&[u8]; 6] = [
        tool.executable.as_os_str().as_encoded_bytes(),
        b"metadata",
        b"--format-version",
        b"1",
        b"--offline",
        b"--locked",
    ];
    let argv: Vec<Vec<u8>> = words.iter().map(|word| word.to_vec()).collect();
    let run = supervise::run(
        &supervise::Spawn {
            argv,
            env: env.clone(),
            cwd: root.to_path_buf(),
            timeout_secs: Some(METADATA_TIMEOUT_SECS),
            stdout: Some(writer),
        },
        interrupt,
        |_| Ok(()),
    );
    if let Some(ended) = classify(&run) {
        return ended;
    }
    let mut bytes = Vec::new();
    if output.seek(SeekFrom::Start(0)).is_err()
        || (&mut output)
            .take(MAX_METADATA + 1)
            .read_to_end(&mut bytes)
            .is_err()
    {
        return failed("output");
    }
    if bytes.len() as u64 > MAX_METADATA {
        return failed("oversized");
    }
    match graph(root, &bytes, profile) {
        Ok(packages) => Metadata::Graph { packages },
        Err(reason) => Metadata::Failed(reason),
    }
}

/// The record of a `cargo metadata` run whose end decided the flight (an end
/// that is not confirmed, or an interrupt): sealed beside the owner's
/// artifacts, because the supervision terminal describes the flight's own
/// (never started) build.
pub fn metadata_record(reason: &str, run: &supervise::Supervised) -> Value {
    json!({
        "schema": METADATA_SCHEMA,
        "contract": CONTRACT,
        "reason": reason,
        "argv": ["cargo", "metadata", "--format-version", "1", "--offline", "--locked"],
        "pid": run.pid,
        "start_token": run.start_token,
        "spawned": run.spawned,
        "exit_code": run.exit_code,
        "timed_out": run.timed_out,
        "interrupted_by": run.interrupted_by,
        "session_members_terminated": run.session_members_terminated,
        "surviving_members": run.surviving_members,
        "cleanup_error": run.cleanup_error,
        "cleanup_complete": run.cleanup_complete(),
        "exit_observed": run.exited.is_some(),
        "build_started": false,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    })
}

fn observation_owner(active: &crate::scheduler::Active) -> Value {
    json!({"action_id":active.action, "lease_epoch":active.epoch,
           "owner_nonce":active.nonce, "active_digest":active.digest})
}

pub(crate) struct ObservationFiles {
    intent: &'static str,
    terminal: &'static str,
    intent_schema: &'static str,
    terminal_schema: &'static str,
}

const GRAPH_OBSERVATION: ObservationFiles = ObservationFiles {
    intent: OBSERVATION_INTENT,
    terminal: METADATA_RECORD,
    intent_schema: "kagiroi.build_flight_broker.prejoin_observation_intent.v1",
    terminal_schema: "kagiroi.build_flight_broker.prejoin_observation_terminal.v1",
};
pub(crate) fn begin_observation(
    active: &crate::scheduler::Active,
    fence: &mut dyn FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    GRAPH_OBSERVATION.begin(active, fence)
}

pub(crate) fn record_observation(
    active: &crate::scheduler::Active,
    result: &Metadata,
    fence: &mut dyn FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let (closed, detail) = match result {
        Metadata::Graph { .. } => (true, json!({"state":"closed", "graph_available":true})),
        Metadata::Failed(reason) => (
            true,
            json!({"state":"closed", "graph_available":false,"reason":reason}),
        ),
        Metadata::EndUnknown { reason, run } => (false, metadata_record(reason, run)),
        Metadata::Interrupted { run } => (
            true,
            metadata_record("prebuilt_origin_join_metadata_interrupted", run),
        ),
        Metadata::DiscoveryStopped {
            observation,
            end_unknown,
            ..
        } => (!end_unknown, observation.clone()),
    };
    GRAPH_OBSERVATION.finish(active, closed, detail, fence)
}

impl ObservationFiles {
    /// An intent precedes the first auxiliary child. If its broker dies before
    /// a confirmed end, prelaunch recovery must not mistake this for no child.
    pub(crate) fn begin(
        &self,
        active: &crate::scheduler::Active,
        fence: &mut dyn FnMut() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let value = json!({"schema": self.intent_schema,
                      "owner":observation_owner(active), "role":"diagnostic_fallback",
                      "acceptance_eligible":false, "release_proof":false});
        crate::native_recovery::publication::Fixed::new(&active.owner_evidence_root, self.intent)?
            .publish(&data::encode(&value), &mut || fence())?;
        Ok(())
    }

    pub(crate) fn finish(
        &self,
        active: &crate::scheduler::Active,
        closed: bool,
        detail: Value,
        fence: &mut dyn FnMut() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let value = json!({"schema":self.terminal_schema,
                      "owner":observation_owner(active), "child_end_confirmed":closed, "observation":detail,
                      "role":"diagnostic_fallback", "acceptance_eligible":false, "release_proof":false});
        crate::native_recovery::publication::Fixed::new(
            &active.owner_evidence_root,
            self.terminal,
        )?
        .publish(&data::encode(&value), &mut || fence())?;
        Ok(())
    }

    /// No recovery/replay authority is inferred from a missing auxiliary end.
    fn require_closed(&self, active: &crate::scheduler::Active) -> std::io::Result<()> {
        let root = &active.owner_evidence_root;
        let intent_path = root.join(self.intent);
        let terminal_path = root.join(self.terminal);
        if !fsio::lexists(&intent_path) && !fsio::lexists(&terminal_path) {
            return Ok(());
        }
        let intent = data::Blob::read(&intent_path, MAX_MARKER, Some(0o600))?;
        let terminal = data::Blob::read(&terminal_path, MAX_MARKER, Some(0o600))?;
        let iv = intent.json()?;
        let tv = terminal.json()?;
        if iv["schema"] != self.intent_schema
            || tv["schema"] != self.terminal_schema
            || tv["child_end_confirmed"] != true
            || [&iv, &tv].iter().any(|v| {
                v["owner"] != observation_owner(active)
                    || v["role"] != "diagnostic_fallback"
                    || v["acceptance_eligible"] != false
                    || v["release_proof"] != false
            })
            || intent.bytes != data::encode(&iv)
            || terminal.bytes != data::encode(&tv)
            || !intent.unchanged()
            || !terminal.unchanged()
        {
            return Err(data::invalid("prebuilt_origin_auxiliary_end_unconfirmed"));
        }
        Ok(())
    }
}
pub(crate) fn require_observation_closed(active: &crate::scheduler::Active) -> std::io::Result<()> {
    GRAPH_OBSERVATION.require_closed(active)
}

/// A pre-build key and what it bound (for the record).
#[derive(Clone, Debug)]
pub struct Prekey {
    /// 64 hex.
    pub key: String,
    pub summary: Value,
}

fn under(file: &str, dirs: &[String]) -> bool {
    dirs.iter().any(|dir| {
        dir.is_empty()
            || file
                .strip_prefix(dir.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// The pre-build key of `planned` in the checkout `root` (canonical, at its
/// clean HEAD) for the package directories `packages` ([`graph`]) and the
/// child environment `env`. `Err` is a typed reason: the flight then builds
/// without joining.
pub fn prekey(
    planned: &Planned,
    root: &Path,
    packages: &[String],
    env: &Env,
    git: &Git,
) -> Result<Prekey, String> {
    let mut files: BTreeSet<String> = FIXED.iter().map(|name| name.to_string()).collect();
    if !packages.is_empty() {
        let mut args = vec!["ls-files", "-z", "--full-name", "--"];
        args.extend(
            packages
                .iter()
                .map(|dir| if dir.is_empty() { "." } else { dir.as_str() }),
        );
        let listed = git.stdout(root, &args).ok_or("prejoin_packages_unlisted")?;
        files.extend(
            listed
                .split(|b| *b == 0)
                .filter(|p| !p.is_empty())
                .map(|p| String::from_utf8_lossy(p).into_owned()),
        );
    }
    // The newest published origin of this profile, env and toolchain: the
    // files its build read outside the packages, and its variables.
    let basis = origin::candidates(&planned.store, CANDIDATES)
        .into_iter()
        .find(|(_, inputs)| {
            inputs.profile == planned.profile
                && inputs.semantic_env_digest == planned.semantic_env_digest
                && inputs.toolchain == planned.toolchain
        });
    let mut outside = 0usize;
    let mut variables = Map::new();
    if let Some((_, inputs)) = &basis {
        let manifest = &inputs.input_identity.manifest;
        for field in ["depinfo_files", "package_manifests", "fixed_files"] {
            for file in manifest[field].as_array().into_iter().flatten() {
                let file = file.as_str().unwrap_or_default();
                if !under(file, packages) && files.insert(file.to_string()) {
                    outside += 1;
                }
            }
        }
        for name in manifest["env"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let value = envscan::lookup(env, name).map(fsio::sha256_label);
            variables.insert(name.to_string(), json!(value));
        }
    }
    if files.len() > MAX_FILES {
        return Err("prejoin_files_exceeded".into());
    }
    let mut digests = Map::new();
    for file in &files {
        digests.insert(file.clone(), identity::file_digest(root, file)?);
    }
    let preimage = json!({
        "schema": KEY_SCHEMA,
        "contract": CONTRACT,
        "version": VERSION,
        "producer_argv": planned.profile.command(),
        "producer_binary_path": planned.profile.binary(),
        "semantic_env_digest": planned.semantic_env_digest,
        "toolchain_digest": planned.toolchain.digest(),
        "packages": packages,
        "files": digests,
        "cargo_configs": identity::cargo_configs(root, env)?,
        "env": variables,
    });
    let key = fsio::sha256_hex(fsio::canonical_json(&preimage).as_bytes());
    Ok(Prekey {
        summary: json!({
            "key": key,
            "packages": packages.len(),
            "files": files.len(),
            "origin_basis": basis.as_ref().map(|(key, _)| key.as_str().to_string()),
            "origin_files_outside_packages": outside,
            "origin_env": variables.len(),
        }),
        key,
    })
}

/// Who builds a key: the producer flight's process and broker owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub pid: i64,
    /// [`hostproc::pid_identity`] of the process (64 hex).
    pub start_token: String,
    pub boot_session: String,
    pub lease_epoch: u64,
    pub owner_nonce: String,
    pub checkout_root: PathBuf,
}
impl Owner {
    /// This process as the owner `lease_epoch`/`owner_nonce` of `checkout`.
    pub fn current(lease_epoch: u64, owner_nonce: &str, checkout: &Path) -> Result<Self, String> {
        let pid = std::process::id() as i32;
        Ok(Self {
            pid: i64::from(pid),
            start_token: hostproc::pid_identity(pid).ok_or("prejoin_owner_identity_unavailable")?,
            boot_session: hostproc::boot_session().ok_or("prejoin_boot_session_unavailable")?,
            lease_epoch,
            owner_nonce: owner_nonce.into(),
            checkout_root: checkout.into(),
        })
    }
    fn value(&self) -> Value {
        json!({"pid": self.pid, "start_token": self.start_token, "boot_session": self.boot_session,
               "lease_epoch": self.lease_epoch, "owner_nonce": self.owner_nonce,
               "checkout_root": origin::path_text(&self.checkout_root)})
    }
    fn from_value(value: &Value) -> Option<Self> {
        let owner = Self {
            pid: value["pid"].as_i64().filter(|pid| *pid > 0)?,
            start_token: value["start_token"].as_str()?.into(),
            boot_session: value["boot_session"].as_str()?.into(),
            lease_epoch: value["lease_epoch"].as_u64()?,
            owner_nonce: value["owner_nonce"].as_str()?.into(),
            checkout_root: PathBuf::from(value["checkout_root"].as_str()?),
        };
        (owner.value() == *value).then_some(owner)
    }
}

/// A producer's claim of a pre-build key: its fencing token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub key: String,
    pub generation: u64,
    pub nonce: String,
}

#[derive(Clone, Debug)]
struct Marker {
    claim: Claim,
    state: String,
    owner: Owner,
    claimed_at_epoch_ms: u64,
    /// When the claimant's build started (its reservation granted); `None`
    /// while it waits for the reservation.
    build_started_epoch_ms: Option<u64>,
    /// The claimant's permitted deadline (its flight's), `None` without one.
    deadline_epoch_ms: Option<u64>,
    terminal: Value,
}
impl Marker {
    fn value(&self) -> Value {
        json!({
            "schema": MARKER_SCHEMA,
            "contract": CONTRACT,
            "key": self.claim.key,
            "generation": self.claim.generation,
            "nonce": self.claim.nonce,
            "state": self.state,
            "owner": self.owner.value(),
            "claimed_at_epoch_ms": self.claimed_at_epoch_ms,
            "build_started_epoch_ms": self.build_started_epoch_ms,
            "deadline_epoch_ms": self.deadline_epoch_ms,
            "terminal": self.terminal,
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
            "direct_merge": false,
        })
    }
    /// The producer a waiter joined (for its record).
    fn producer(&self) -> Value {
        json!({"generation": self.claim.generation, "nonce": self.claim.nonce,
               "pid": self.owner.pid, "checkout_root": origin::path_text(&self.owner.checkout_root),
               "claimed_at_epoch_ms": self.claimed_at_epoch_ms,
               "build_started_epoch_ms": self.build_started_epoch_ms,
               "deadline_epoch_ms": self.deadline_epoch_ms})
    }
}

fn hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
fn marker_path(store: &Path, key: &str) -> PathBuf {
    store.join(IN_FLIGHT).join(format!("{key}.json"))
}
/// Must be called under the store lock.
fn read_marker(store: &Path, key: &str) -> Result<Option<Marker>, OriginError> {
    let path = marker_path(store, key);
    if !fsio::lexists(&path) {
        return Ok(None);
    }
    let invalid = || OriginError::Store("in_flight_marker_invalid");
    let blob = data::Blob::read(&path, MAX_MARKER, Some(0o600)).map_err(|_| invalid())?;
    let value = blob.json().map_err(|_| invalid())?;
    let marker = Marker {
        claim: Claim {
            key: key.into(),
            generation: value["generation"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(invalid)?,
            nonce: value["nonce"]
                .as_str()
                .filter(|n| hex64(n))
                .ok_or_else(invalid)?
                .into(),
        },
        state: value["state"]
            .as_str()
            .filter(|s| [BUILDING, PUBLISHED, UNSHAREABLE, FAILED].contains(s))
            .ok_or_else(invalid)?
            .into(),
        owner: Owner::from_value(&value["owner"]).ok_or_else(invalid)?,
        claimed_at_epoch_ms: value["claimed_at_epoch_ms"].as_u64().ok_or_else(invalid)?,
        build_started_epoch_ms: match &value["build_started_epoch_ms"] {
            Value::Null => None,
            started => Some(started.as_u64().ok_or_else(invalid)?),
        },
        deadline_epoch_ms: match &value["deadline_epoch_ms"] {
            Value::Null => None,
            deadline => Some(deadline.as_u64().ok_or_else(invalid)?),
        },
        terminal: value["terminal"].clone(),
    };
    if blob.bytes != data::encode(&marker.value()) {
        return Err(invalid());
    }
    Ok(Some(marker))
}
/// Must be called under the store lock.
fn write_marker(store: &Path, marker: &Marker) -> Result<(), OriginError> {
    let directory = store.join(IN_FLIGHT);
    match fs::DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => fsio::fsync_dir(store)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    data::Directory::private(&directory)
        .map_err(|_| OriginError::Store("in_flight_not_private"))?;
    let path = marker_path(store, &marker.claim.key);
    fsio::atomic_write(&path, &data::encode(&marker.value()), ".in-flight.")?;
    fsio::fsync_dir(&directory)?;
    Ok(())
}
/// A flight that may claim a key: its owner, whether its build waits for a
/// producer-build reservation, and its permitted deadline.
#[derive(Clone, Debug)]
pub struct Claimant {
    pub owner: Owner,
    pub reserving: bool,
    pub deadline_epoch_ms: Option<u64>,
}

/// Must be called under the store lock: the next generation of `key` for
/// `claimant`, fencing `previous`. A reserving claimant has not started its
/// build yet ([`started`]).
fn claim(
    store: &Path,
    key: &str,
    claimant: &Claimant,
    previous: Option<&Marker>,
) -> Result<Claim, OriginError> {
    let generation = previous.map_or(Some(1), |m| m.claim.generation.checked_add(1));
    let marker = Marker {
        claim: Claim {
            key: key.into(),
            generation: generation.ok_or(OriginError::Store("in_flight_generation_exhausted"))?,
            nonce: hostproc::random_hex(32).ok_or(OriginError::Store("nonce_unavailable"))?,
        },
        state: BUILDING.into(),
        owner: claimant.owner.clone(),
        claimed_at_epoch_ms: hostproc::epoch_ms(),
        build_started_epoch_ms: (!claimant.reserving).then(hostproc::epoch_ms),
        deadline_epoch_ms: claimant.deadline_epoch_ms,
        terminal: Value::Null,
    };
    write_marker(store, &marker)?;
    Ok(marker.claim)
}

/// The claimant `claim` starts its build (its reservation was granted).
/// `Ok(false)`: the claim is no longer the key's building claim (a takeover
/// fenced it), or it already started: the flight must not build.
pub fn started(store: &Path, claim: &Claim) -> Result<bool, OriginError> {
    origin::locked(store, |root| match read_marker(root, &claim.key)? {
        Some(mut marker)
            if marker.claim == *claim
                && marker.state == BUILDING
                && marker.build_started_epoch_ms.is_none() =>
        {
            marker.build_started_epoch_ms = Some(hostproc::epoch_ms());
            write_marker(root, &marker)?;
            Ok(true)
        }
        _ => Ok(false),
    })
}

fn claim_record(
    store: &Path,
    claim: &Claim,
    checkout: &Path,
    active: &crate::scheduler::Active,
) -> Value {
    json!({"schema": CLAIM_SCHEMA, "contract": CONTRACT, "store_root": store,
           "checkout_root": checkout, "claim": {"key": claim.key, "generation": claim.generation, "nonce": claim.nonce},
           "action_id": active.action, "lease_epoch": active.epoch, "owner_nonce": active.nonce,
           "owner_pid": active.pid, "owner_identity": active.identity, "active_digest": active.digest,
           "role": "diagnostic_fallback", "acceptance_eligible": false, "release_proof": false, "direct_merge": false})
}

/// Persist the association before a reservation or workload. Recovery uses
/// the original owner record, never the current checkout's mutable opt-in.
pub fn record_claim(
    store: &Path,
    claim: &Claim,
    checkout: &Path,
    active: &crate::scheduler::Active,
    fence: &mut dyn FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let fixed =
        crate::native_recovery::publication::Fixed::new(&active.owner_evidence_root, CLAIM_RECORD)?;
    fixed.publish(
        &data::encode(&claim_record(store, claim, checkout, active)),
        &mut || fence(),
    )?;
    Ok(())
}

/// Called only after Flight's existing owner-terminal validator has checked
/// supervision/recovery closure, before ActiveV2 retirement. A broker death
/// alone cannot enter this transition. The record also binds recovery to the
/// original claim's generation, nonce, checkout and ActiveV2 identity.
pub(crate) fn close_recorded_claim(
    checkout: &Path,
    active: &crate::scheduler::Active,
    terminal_digest: &str,
) -> std::io::Result<()> {
    let path = active.owner_evidence_root.join(CLAIM_RECORD);
    if !fsio::lexists(&path) {
        return Ok(());
    }
    if !crate::native_recovery::prebuilt::eligible(active) {
        return Err(data::invalid("prejoin_claim_owner_not_a_producer"));
    }
    let blob = data::Blob::read(&path, MAX_MARKER, Some(0o600))?;
    let value = blob.json()?;
    let store = PathBuf::from(
        value["store_root"]
            .as_str()
            .ok_or_else(|| data::invalid("prejoin_claim_store_missing"))?,
    );
    let claim = Claim {
        key: value["claim"]["key"]
            .as_str()
            .filter(|v| hex64(v))
            .ok_or_else(|| data::invalid("prejoin_claim_key_invalid"))?
            .into(),
        generation: value["claim"]["generation"]
            .as_u64()
            .filter(|v| *v > 0)
            .ok_or_else(|| data::invalid("prejoin_claim_generation_invalid"))?,
        nonce: value["claim"]["nonce"]
            .as_str()
            .filter(|v| hex64(v))
            .ok_or_else(|| data::invalid("prejoin_claim_nonce_invalid"))?
            .into(),
    };
    if blob.bytes != data::encode(&claim_record(&store, &claim, checkout, active)) {
        return Err(data::invalid("prejoin_claim_owner_binding_invalid"));
    }
    origin::locked(&store, |root| {
        if !blob.unchanged() { return Err(OriginError::Store("claim_record_changed")); }
        let Some(mut marker) = read_marker(root, &claim.key)? else {
            return Err(OriginError::Store("claim_marker_missing"));
        };
        if marker.claim != claim || marker.state != BUILDING { return Ok(()); }
        if marker.owner.pid != active.pid || marker.owner.start_token != active.identity
            || marker.owner.lease_epoch != active.epoch || marker.owner.owner_nonce != active.nonce
            || marker.owner.checkout_root != checkout {
            return Err(OriginError::Store("claim_marker_owner_changed"));
        }
        marker.state = FAILED.into();
        marker.terminal = json!({"at_epoch_ms": hostproc::epoch_ms(), "detail": {
            "reason": "producer_closed_without_publication", "completion_source": "validated_owner_terminal",
            "owner_terminal": {"path": active.terminal_path, "sha256": terminal_digest}}});
        write_marker(root, &marker)
    }).map_err(|error| data::invalid(&error.reason()))
}

/// The producer `claim` records its terminal `state` with `detail`, only
/// while the marker is still exactly its building claim. `Ok(false)`: a newer
/// claim fenced it and nothing was written.
pub fn finish(
    store: &Path,
    claim: &Claim,
    state: &'static str,
    detail: Value,
) -> Result<bool, OriginError> {
    origin::locked(store, |root| match read_marker(root, &claim.key)? {
        Some(mut marker) if marker.claim == *claim && marker.state == BUILDING => {
            marker.state = state.into();
            marker.terminal = json!({"detail": detail, "at_epoch_ms": hostproc::epoch_ms()});
            write_marker(root, &marker)?;
            Ok(true)
        }
        _ => Ok(false),
    })
}

/// The join phase's result. `D` is what the exact check decided: the
/// route check of a producer flight ([`Decided`]), or another consumer's
/// own exact check ([`join_with`]).
#[derive(Debug)]
pub enum Joined<D = Decided> {
    /// This flight builds and holds the key's in-flight claim
    /// (`in_flight_producer` or `takeover`).
    Build { claim: Claim, record: Value },
    /// The route check after joining decided: a placement (`exact_hit`) or a
    /// refusal. No claim is held.
    Decided { decided: D, record: Value },
    /// This flight builds alone without a claim, with its own reservation:
    /// the producer's build was unshareable, so nothing could be placed.
    Solo { record: Value },
    /// This flight must not build: its wait reached its deadline while the
    /// producer still ran (or its end could not be confirmed), or the store,
    /// an interrupt or its ownership stopped it. `reason` is typed.
    Stop { reason: String, record: Value },
}
impl<D> Joined<D> {
    pub fn record(&self) -> &Value {
        match self {
            Self::Build { record, .. }
            | Self::Decided { record, .. }
            | Self::Solo { record }
            | Self::Stop { record, .. } => record,
        }
    }
}

/// The record of a flight that does not join and may build alone (`reason`
/// typed).
pub fn unjoined(reason: &str, prekey: Option<&Prekey>) -> Value {
    json!({"contract": CONTRACT, "outcome": UNJOINED, "reason": reason,
           "prekey": prekey.map(|p| p.summary.clone()), "waited_ms": 0})
}

/// The record of a flight the join phase stopped before its build.
pub fn stopped_record(reason: &str) -> Value {
    json!({"contract": CONTRACT, "outcome": STOPPED, "reason": reason, "waited_ms": 0})
}

fn published(store: &Path) -> BTreeSet<String> {
    fs::read_dir(store)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| hex64(name) && fsio::lexists(&store.join(name).join(origin::ORIGIN_RECORD)))
        .collect()
}

enum Next {
    Wait,
    Takeover(String),
    Release(String),
}

/// The join phase of a producer flight whose route check missed, for the
/// pre-build key `prekey` in `store`, as `claimant` (this process, its boot
/// session, its reservation and deadline). `check` re-runs the exact route
/// check (and places on a hit); `stop` ends a wait early (interrupt, lost
/// ownership). Only [`Joined::Build`] and [`Joined::Solo`] may build.
pub fn join(
    store: &Path,
    prekey: &Prekey,
    claimant: &Claimant,
    wait: &Wait,
    check: &mut dyn FnMut() -> Decided,
    stop: &dyn Fn() -> bool,
) -> Joined {
    join_with(
        store,
        prekey,
        claimant,
        wait,
        &mut || {
            let decided = check();
            match decided.decision {
                Decision::Miss { .. } => None,
                Decision::Placed(_) => Some((true, decided)),
                Decision::Refused(_) => Some((false, decided)),
            }
        },
        stop,
    )
}

/// [`join`] with another exact check: `check` returns `None` for a miss
/// (keep waiting or build), or `Some((exact_hit, decided))` for a placement
/// (`true`) or a refusal (`false`). The marker, claim, takeover, wait and
/// stop rules are the same in-flight markers under the same store lock
/// (#195 R1: the standard broker entry's install, [`super::broker_entry`]).
pub fn join_with<D>(
    store: &Path,
    prekey: &Prekey,
    claimant: &Claimant,
    wait: &Wait,
    check: &mut dyn FnMut() -> Option<(bool, D)>,
    stop: &dyn Fn() -> bool,
) -> Joined<D> {
    let started = hostproc::monotonic_ms();
    let key = prekey.key.as_str();
    let mut joined: Option<Value> = None;
    let mut seen = published(store);
    let mut checked_state: Option<(u64, String)> = None;
    let record = |outcome: &str, joined: &Option<Value>, extra: Value| {
        let mut value = json!({
            "contract": CONTRACT,
            "outcome": outcome,
            "prekey": prekey.summary,
            "waited_ms": hostproc::monotonic_ms().saturating_sub(started),
            "producer": joined,
            "until_epoch_ms": wait.until_epoch_ms,
            "producer_grace_ms": wait.producer_grace_ms,
            "reserving": claimant.reserving,
            "deadline_epoch_ms": claimant.deadline_epoch_ms,
            "poll_ms": wait.poll_ms,
        });
        if let (Some(target), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
            target.extend(extra.clone());
        }
        value
    };
    let stopped_by = |reason: String, joined: &Option<Value>, outcome: &str| Joined::Stop {
        record: record(
            outcome,
            joined,
            json!({"reason": reason, "exact_hit": false}),
        ),
        reason,
    };
    loop {
        // The marker, or this flight's claim of an absent one.
        let observed = origin::locked(store, |root| match read_marker(root, key)? {
            None => claim(root, key, claimant, None).map(Err),
            Some(marker) => Ok(Ok(marker)),
        });
        let marker = match observed {
            // Nothing is known about a producer: never a second build.
            Err(error) => {
                return stopped_by(
                    format!("prebuilt_origin_join_store_failed:{}", error.reason()),
                    &joined,
                    STOPPED,
                );
            }
            Ok(Err(claim)) => {
                let outcome = if joined.is_some() {
                    TAKEOVER
                } else {
                    IN_FLIGHT_PRODUCER
                };
                let extra = json!({"claim": {"generation": claim.generation, "nonce": claim.nonce},
                                   "takeover_from": joined.as_ref().map(|_| json!({"reason": "marker_absent"}))});
                return Joined::Build {
                    record: record(outcome, &joined, extra),
                    claim,
                };
            }
            Ok(Ok(marker)) => marker,
        };
        let next = match marker.state.as_str() {
            // Running, or its end not confirmed: waited for, never duplicated.
            BUILDING => {
                if joined.is_none() {
                    joined = Some(marker.producer());
                }
                Next::Wait
            }
            PUBLISHED => Next::Takeover("exact_miss_after_publication".into()),
            UNSHAREABLE => Next::Release("prebuilt_origin_join_producer_unshareable".into()),
            _ => Next::Takeover(format!(
                "producer_failed:{}",
                marker.terminal["detail"]["reason"]
                    .as_str()
                    .unwrap_or("unknown")
            )),
        };
        // The exact route check again when the producer stopped or the
        // store published another origin: only it places.
        let now = published(store);
        let state = (marker.claim.generation, marker.state.clone());
        if (!matches!(next, Next::Wait) && checked_state.as_ref() != Some(&state)) || now != seen {
            seen = now;
            checked_state = Some(state);
            if let Some((exact_hit, decided)) = check() {
                let extra = json!({"exact_hit": exact_hit,
                                   "decision": if exact_hit { "placed" } else { "refused" },
                                   "joined_marker": {"generation": marker.claim.generation, "state": marker.state}});
                return Joined::Decided {
                    record: record(JOINED, &joined, extra),
                    decided,
                };
            }
        }
        match next {
            Next::Release(reason) => {
                let outcome = if joined.is_some() { JOINED } else { UNJOINED };
                return Joined::Solo {
                    record: record(
                        outcome,
                        &joined,
                        json!({"exact_hit": false, "reason": reason}),
                    ),
                };
            }
            Next::Takeover(reason) => {
                // Exactly one waiter replaces the marker it read.
                let taken = origin::locked(store, |root| match read_marker(root, key)? {
                    Some(current)
                        if current.claim == marker.claim && current.state == marker.state =>
                    {
                        claim(root, key, claimant, Some(&current)).map(Some)
                    }
                    _ => Ok(None),
                });
                match taken {
                    Ok(Some(claim)) => {
                        let extra = json!({
                            "claim": {"generation": claim.generation, "nonce": claim.nonce},
                            "takeover_from": {"generation": marker.claim.generation, "state": marker.state, "reason": reason},
                            "exact_hit": (marker.state == PUBLISHED).then_some(false),
                        });
                        return Joined::Build {
                            record: record(TAKEOVER, &joined, extra),
                            claim,
                        };
                    }
                    Ok(None) => continue,
                    Err(error) => {
                        return stopped_by(
                            format!("prebuilt_origin_join_store_failed:{}", error.reason()),
                            &joined,
                            STOPPED,
                        );
                    }
                }
            }
            Next::Wait => {}
        }
        // The waiter's own limit, and the producer's permitted deadline with
        // its grace: whichever comes first ends the wait, with no build.
        let producer_limit = marker
            .deadline_epoch_ms
            .map(|deadline| deadline.saturating_add(wait.producer_grace_ms));
        let limit = match (wait.until_epoch_ms, producer_limit) {
            (Some(own), Some(producer)) => Some(own.min(producer)),
            (own, producer) => own.or(producer),
        };
        let now_epoch = hostproc::epoch_ms();
        let Some(limit) = limit else {
            return stopped_by(
                "prebuilt_origin_join_unbounded".into(),
                &joined,
                JOIN_DEADLINE,
            );
        };
        if now_epoch >= limit {
            let by = if Some(limit) == wait.until_epoch_ms {
                "own"
            } else {
                "producer"
            };
            return stopped_by(
                format!(
                    "prebuilt_origin_join_deadline:{by}:generation={}:waited_ms={}",
                    marker.claim.generation,
                    hostproc::monotonic_ms().saturating_sub(started)
                ),
                &joined,
                JOIN_DEADLINE,
            );
        }
        if stop() {
            return stopped_by("prebuilt_origin_join_stopped".into(), &joined, STOPPED);
        }
        std::thread::sleep(Duration::from_millis(
            wait.poll_ms.min(limit.saturating_sub(now_epoch)).max(1),
        ));
    }
}

#[cfg(test)]
#[path = "prejoin_tests.rs"]
mod tests;
