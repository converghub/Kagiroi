//! The authority-free-local-diagnostic flight (Phase 2b-1), in bash order:
//! identity and projection, preflight rejection, the scheduler queue / join
//! loop, the owner lease, the in-process singleflight guard, the supervised
//! child, and the evidence chain result -> publication -> TerminalV2 ->
//! ActiveV2 retirement.  Every record lands at the bash path with the bash
//! fields; every output is `role=diagnostic_fallback`,
//! `acceptance_eligible=false`, `release_proof=false`.

mod child_receipt;
mod contained;
mod guest;
mod storage_helper;

pub(crate) use child_receipt::validate_child_receipt;
use child_receipt::{OwnerChildReceipt, child_receipts, read_child_receipt};

use crate::envscan::{self, Env};
use crate::evidence::{
    self, CaptureJson, FlightIdentity, OwnerScope, ReceiptArgs, RequestTerminal, SchedulerWait,
    Timing,
};
use crate::explain;
use crate::fsio;
use crate::gitio::Git;
use crate::guard::{self, Guard, Targets};
use crate::hostproc;
use crate::identity::{self, Projection};
use crate::lanes;
use crate::output::{self, Outcome};
use crate::policy::{LoadedPolicy, Policy};
use crate::publication_failure::{PublicationFailure, Stage, Staged, Step, Trace};
use crate::scheduler::{
    self, Active, ActiveContext, ActiveKind, ActiveRead, Custody, LockOutcome, StateRoots,
};
use crate::sourcegen;
use crate::supervise;
use crate::waiting::{self, Waiting};
use crate::{capture, cargo_tool::CargoTool, devcycle, docgen, native_recovery, prebuilt};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

/// Everything the pre-exec stage hands to the flight.
pub struct Request<'a> {
    pub loaded: &'a LoadedPolicy,
    pub git: Git,
    pub python: PathBuf,
    pub repo_root: PathBuf,
    pub scope: Vec<u8>,
    pub class: String,
    pub command: Vec<Vec<u8>>,
    pub passthrough: Vec<Vec<u8>>,
    pub targets: Targets,
    pub timeout_secs: Option<u64>,
    pub broker_wait_secs: u64,
    pub capture_stdout: bool,
    /// The scrubbed broker environment (caller PATH still in place).
    pub env: Env,
    pub native_platform: String,
    pub source_before: String,
    pub request_started_mono_ms: u64,
    pub interrupt: &'a AtomicI32,
}

/// How a request ended.
struct End(i32);

/// The bound exact target of a queued or joined request.
#[derive(Debug, Clone)]
struct Target {
    joined: bool,
    active: Active,
    transition_deadline_ms: u64,
}
impl Target {
    /// A joined target is the same flight: its result is adopted now and is
    /// checked under the current policy. A target this request only queued
    /// behind is another flight whose closure is checked before the request
    /// proceeds; nothing of it is reused, so it is checked under the policy
    /// its own frozen prebound recorded.
    fn rule(&self) -> OwnerPolicy {
        if self.joined {
            OwnerPolicy::Current
        } else {
            OwnerPolicy::Recorded
        }
    }
}

/// Which broker policy an owner's records are checked against. Every caller
/// names its rule; no caller retries one rule after the other failed, and
/// the recorded rule never replaces the current one for new execution or for
/// reusing a result now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum OwnerPolicy {
    /// A live owner closing itself, and adoption or reuse of a completed
    /// result now: the checkout's current `broker-policy.v1.json`.
    Current,
    /// Recovery and retirement of a stopped owner: the policy recorded by the
    /// prebound that the owner's ActiveV2 (or retirement anchor) froze at
    /// admission, bound to the original owner, terminal and digests.
    Recorded,
}

/// A validated, adoptable owner terminal.
pub(crate) struct OwnerVerdict {
    status: String,
    blocked: bool,
    reason: String,
    exit_code: i32,
    terminal_path: PathBuf,
    terminal_digest: String,
    snapshot_digest: String,
    generation: String,
    capture: CaptureJson,
    docgen: Option<docgen::Evidence>,
    devcycle: Option<devcycle::Evidence>,
    source_stable: bool,
    guest_runtime: Option<Value>,
}

impl OwnerVerdict {
    /// Only the flight's existing native terminal/recovery validator builds
    /// this value. Resource retirement consumes the same validated binding.
    pub(crate) fn terminal_binding(&self) -> (&Path, &str) {
        (&self.terminal_path, &self.terminal_digest)
    }
    pub(crate) fn snapshot_digest(&self) -> &str {
        &self.snapshot_digest
    }
}

/// A recovery-published owner failure: the launched-session cleanup chain or
/// the prelaunch chain. Either is adoptable only as that exact failure.
enum RecoveryChain {
    Launched(Box<native_recovery::owner::Chain>),
    Prelaunch(Box<native_recovery::prelaunch::Chain>),
}
impl RecoveryChain {
    fn unchanged(&self) -> bool {
        match self {
            Self::Launched(chain) => chain.unchanged(),
            Self::Prelaunch(chain) => chain.unchanged(),
        }
    }
    fn adoption_components(&self) -> Vec<Vec<u8>> {
        match self {
            Self::Launched(chain) => chain.adoption_components(),
            Self::Prelaunch(chain) => chain.adoption_components(),
        }
    }
    fn failure_diagnostics_match(&self, diagnostics: &[Value]) -> bool {
        match self {
            Self::Launched(chain) => chain.failure_diagnostics_match(diagnostics),
            Self::Prelaunch(_) => diagnostics.is_empty(),
        }
    }
}

/// Monotonic marks behind the diagnostic `execution.phase_timing_v1`.
/// Nothing decides on them.
#[derive(Debug, Clone, Copy, Default)]
struct PhaseMarks {
    guard_scan: Option<(u64, u64)>,
    launched: Option<u64>,
    exited: Option<u64>,
    finished: Option<u64>,
}

struct ChildOutcome {
    wrapper_exit: i32,
    wait_observed: bool,
    spawn_failed: bool,
    supervised: Option<supervise::Supervised>,
}

/// Flight state.
struct Flight<'a> {
    req: Request<'a>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// The last nonzero verdict this flight recorded, for `explain`.
    stop: Option<(String, i32)>,
    /// The processes the singleflight guard found in the way.
    guard_pids: Vec<i64>,
    roots: Option<StateRoots>,
    identity: Option<FlightIdentity>,
    projection: Option<Projection>,
    external: Value,
    guest: Option<guest::Guest>,
    /// A failed fixed no-auth projection, rejected after identity as bash does.
    guest_rejected: Option<String>,
    prebuilt_consumer: Option<Value>,
    contract_raw: Vec<u8>,
    child_env: Env,
    projection_env: Env,
    x86: Option<identity::X86Rustflags>,
    owner_nonce: String,
    owner_identity: String,
    capture: CaptureJson,
    capture_path: Option<String>,
    capture_tool: Option<CargoTool>,
    capture_session: Option<capture::Session>,
    docgen_tool: Option<CargoTool>,
    docgen_session: Option<docgen::Session>,
    devcycle_session: Option<devcycle::session::Session>,
    singleflight_digest: String,
    prebuilt: Option<prebuilt::Producer>,
    /// The toolchain a prebuilt producer's child will run with, observed
    /// before the lease (PrebuiltXtaskProducerInputsV1); `Err` keeps a v1
    /// producer that seals no inputs and is never an origin.
    prebuilt_inputs: Option<Result<prebuilt::inputs::Observation, String>>,
    /// PrebuiltXtaskOriginRouteV1: the origin key of a producer whose checkout
    /// opted into an origin store, or why an opted-in producer has none.
    origin_plan: Option<prebuilt::route::Planned>,
    origin_unrouted: Option<String>,
    /// What the owner did with that key before its child.
    origin_decision: Option<prebuilt::route::Decision>,
    /// PrebuiltXtaskOriginPrejoinV1: the join phase of a missed route (its
    /// record), and the in-flight claim this owner builds under.
    origin_join: Option<Value>,
    origin_claim: Option<(PathBuf, prebuilt::prejoin::Claim)>,
    host_admission: Option<crate::host_admission::OwnerAdmission>,
    admission_requirement: Option<crate::host_admission::FrozenRequirement>,
    admission_jobs: Option<crate::host_jobs::Plan>,
    /// Why the join phase stopped this producer before its child (it must
    /// not build), with the `cargo metadata` run when that decided it.
    origin_stop: Option<OriginStop>,
    containerization: Option<crate::containerization_producer::Binding>,
    containerization_signer: Option<crate::containerization_producer::plan_auth::Signer>,
    wait: SchedulerWait,
    timing: Timing,
    phase: PhaseMarks,
    owner: OwnerScope,
    lease_epoch: u64,
    role: &'static str,
    owner_active: bool,
    owner_root: PathBuf,
    owner_active_record: Option<Active>,
    supervision_written: bool,
    supervision_terminal_digest: String,
    launch_signer: Option<crate::native_launch::LaunchSigner>,
    publications: Option<crate::reserved_publication::Owner>,
    /// The first owner-chain failure this owner observed (diagnostic only;
    /// rendered into its failure receipt as `execution.publication_failure_v1`).
    publication_failure: Option<PublicationFailure>,
}

/// bash `validate_retirement_terminal_identity`: the anchor's owner closed a
/// complete, non-accepting TerminalV2 of exactly its lease.
fn retired_terminal_identity(anchor: &Active) -> bool {
    fsio::stable_read(&anchor.terminal_path, 16 * 1024 * 1024, &[1], Some(0o600))
        .ok()
        .and_then(|payload| crate::protected_data::unique_json(&payload).ok())
        .is_some_and(|terminal| {
            terminal["schema"] == "kagiroi.build_flight_broker.terminal.v2"
                && terminal["contract"] == "BuildFlightBrokerTerminalV2"
                && terminal["role"] == "owner"
                && terminal["action_id"] == anchor.action.as_str()
                && terminal["lease_epoch"] == anchor.epoch
                && terminal["owner_nonce"] == anchor.nonce.as_str()
                && terminal["complete"] == true
                && terminal["acceptance_eligible"] == false
                && terminal["release_proof"] == false
        })
}

fn hex_label(value: &str) -> String {
    format!("sha256:{value}")
}

/// Runs one authority-free flight.
/// Why a prebuilt producer's join phase stopped it before its child.
enum OriginStop {
    /// Its wait reached its deadline while the producer ran, or the store or
    /// its ownership stopped it (typed reason).
    Reason(String),
    /// Its `cargo metadata` child's end is not confirmed.
    MetadataEndUnknown {
        reason: String,
        run: supervise::Supervised,
    },
    /// Its `cargo metadata` child was interrupted.
    MetadataInterrupted {
        run: supervise::Supervised,
    },
    DiscoveryStopped {
        reason: String,
        end_unknown: bool,
    },
}

pub fn run(req: Request<'_>) -> Outcome {
    let mut flight = Flight::new(req);
    let End(mut exit_code) = flight.execute();
    // An unfinished origin claim stays held. Only a known never-started
    // producer, publication after clean supervision, or validated owner
    // closure (including native recovery) releases its waiters.
    if !flight.owner_active
        && let Some(session) = &mut flight.devcycle_session
        && !session.recovery_required
    {
        // An unfinished snapshot still owns its artifact root. Releasing its
        // writer here would destroy the signed recovery claim on normal exit.
        if let Err(error) = session.release_writer() {
            let path = session.report_failure("writer-release", &error).ok();
            if let Some(path) = path {
                flight.evidence_line(&path);
            }
            exit_code = 73;
        }
    }
    let explanation = explain::flight(
        exit_code,
        flight.stop.as_ref(),
        flight.role == "joiner",
        flight.stop_detail().as_deref(),
    );
    flight.stderr.extend(explanation);
    Outcome::Finished {
        stdout: flight.stdout,
        stderr: flight.stderr,
        exit_code,
    }
}

impl<'a> Flight<'a> {
    fn new(req: Request<'a>) -> Self {
        Self {
            req,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stop: None,
            guard_pids: Vec::new(),
            roots: None,
            identity: None,
            projection: None,
            external: Value::Null,
            guest: None,
            guest_rejected: None,
            prebuilt_consumer: None,
            contract_raw: Vec::new(),
            child_env: Vec::new(),
            projection_env: Vec::new(),
            x86: None,
            owner_nonce: String::new(),
            owner_identity: String::new(),
            capture: CaptureJson::default(),
            capture_path: None,
            capture_tool: None,
            capture_session: None,
            docgen_tool: None,
            docgen_session: None,
            devcycle_session: None,
            singleflight_digest: String::new(),
            prebuilt: None,
            prebuilt_inputs: None,
            origin_plan: None,
            origin_unrouted: None,
            origin_decision: None,
            origin_join: None,
            origin_claim: None,
            host_admission: None,
            admission_requirement: None,
            admission_jobs: None,
            origin_stop: None,
            containerization: None,
            containerization_signer: None,
            wait: SchedulerWait::default(),
            timing: Timing::default(),
            phase: PhaseMarks::default(),
            owner: OwnerScope::default(),
            lease_epoch: 0,
            role: "queued",
            owner_active: false,
            owner_root: PathBuf::new(),
            owner_active_record: None,
            supervision_written: false,
            supervision_terminal_digest: String::new(),
            launch_signer: None,
            publications: None,
            publication_failure: None,
        }
    }

    fn policy(&self) -> &'a Policy {
        &self.req.loaded.policy
    }

    fn reason(&self, key: &str) -> (String, i32) {
        self.policy().flight.reason(key)
    }

    fn roots(&self) -> &StateRoots {
        self.roots.as_ref().expect("state roots")
    }

    fn ident(&self) -> &FlightIdentity {
        self.identity.as_ref().expect("flight identity")
    }

    fn action(&self) -> String {
        self.ident().action_id.clone()
    }

    fn line(&mut self, text: &str) {
        self.stdout.extend_from_slice(text.as_bytes());
        self.stdout.push(b'\n');
    }

    fn evidence_line(&mut self, path: &Path) {
        let mut line = b"evidence=".to_vec();
        line.extend_from_slice(path.as_os_str().as_bytes());
        line.push(b'\n');
        self.stdout.extend_from_slice(&line);
    }

    fn elapsed_ms(&self) -> u64 {
        hostproc::monotonic_ms().saturating_sub(self.req.request_started_mono_ms)
    }

    fn interrupted(&self) -> Option<i32> {
        let signal = self.req.interrupt.load(Ordering::SeqCst);
        (signal != 0).then_some(signal)
    }

    fn note_stop(&mut self, reason: &str, exit: i32) {
        if exit != 0 {
            self.stop = Some((reason.to_string(), exit));
        }
    }

    /// The numbers that help with the recorded stop.
    fn stop_detail(&self) -> Option<String> {
        let (reason, _) = self.stop.as_ref()?;
        let pids = match reason.as_str() {
            explain::QUEUE_TIMEOUT => vec![self.wait.owner_pid],
            "active_repository_guard_lock" | "active_unguarded_process" => self.guard_pids.clone(),
            _ if reason.ends_with(explain::DISK) => {
                let path = self.owner_root.join("host-admission-failure.v1.json");
                let record = fsio::stable_read(&path, 16 * 1024 * 1024, &[1], Some(0o600)).ok()?;
                return explain::disk_detail(&serde_json::from_slice(&record).ok()?);
            }
            _ => return None,
        };
        let pids: Vec<String> = pids
            .iter()
            .filter(|pid| **pid > 0)
            .map(ToString::to_string)
            .collect();
        (!pids.is_empty()).then(|| format!("process {}", pids.join(", ")))
    }

    fn preexec_rejection(&mut self, reason: &str) -> End {
        let line = output::rejection_line(self.policy(), reason, &self.req.class);
        self.stdout.extend_from_slice(&line);
        let exit = self.policy().preexec.rejection_record.exit_code;
        self.note_stop(reason, exit);
        End(exit)
    }

    /// The current pointer of a DevelopmentCycle request is not one this
    /// broker can read. The request stops with a diagnostic receipt bound by
    /// its TerminalV2, before any lease, owner directory, ActiveV2 or child,
    /// and the pointer is not changed.
    fn pointer_rejection(&mut self, detail: Value) -> End {
        let (reason, exit) = self.reason("development_pointer_invalid");
        let roots = self.roots().clone();
        let record = evidence::pointer_rejection(&reason, exit, &detail);
        let result = (|| -> Result<(), End> {
            let path = fsio::reserve_receipt_path(
                &roots.receipts,
                &self.action(),
                std::process::id(),
                self.lease_epoch,
                &self.owner_nonce,
            )
            .map_err(|_| End(73))?;
            fsio::publish_receipt(&path, &record).map_err(|_| End(73))?;
            let nonce = self.owner_nonce.clone();
            let source = self.req.source_before.clone();
            let epoch = self.lease_epoch;
            self.request_terminal(
                "queued",
                "awaiting_review",
                true,
                &reason,
                exit,
                Some(&path),
                None,
                epoch,
                &nonce,
                &source,
            )?;
            Ok(())
        })();
        match result {
            Ok(()) => End(exit),
            Err(end) => end,
        }
    }

    /// Under the scheduler lock, with no ActiveV2, before adoption or
    /// ownership: an executed DevelopmentCycle reads the previous pointer at
    /// finalize, so a pointer finalize cannot read stops it here, before its
    /// workload. A plan-only cycle never reads it.
    fn development_pointer_gate(&mut self) -> Option<End> {
        if devcycle::command_plan_only(&self.req.command).ok() != Some(false) {
            return None;
        }
        let artifact = devcycle::artifact_root(&self.req.repo_root, &self.req.command).ok()??;
        let devcycle::pointer::Pointer::Invalid(reason) =
            devcycle::pointer::read(&self.req.repo_root, &artifact)
        else {
            return None;
        };
        Some(self.pointer_rejection(json!({
            "path": devcycle::pointer::path(&artifact),
            "reason": reason,
            "acceptance_eligible": false,
            "release_proof": false,
        })))
    }

    fn stderr_line(&mut self, text: &str) {
        self.stderr.extend_from_slice(text.as_bytes());
        self.stderr.push(b'\n');
    }

    fn execute(&mut self) -> End {
        match self.prepare() {
            Ok(()) => {}
            Err(end) => return end,
        }
        self.schedule()
    }

    // -----------------------------------------------------------------------
    // Preflight.

    fn prepare(&mut self) -> Result<(), End> {
        if let Err(refusal) = crate::compiler_wrapper::admit_request_env(&self.req.env) {
            return Err(self.preexec_rejection(&refusal.reason()));
        }
        let policy = self.policy();
        let repo_root = self.req.repo_root.clone();
        let command = self.req.command.clone();
        let cargo = crate::command::cargo_facts(policy, &command, &self.req.env);
        let clean_live_owner = devcycle::clean_live_owner(&command);
        if (clean_live_owner
            || cargo
                .normalized
                .first()
                .is_some_and(|part| crate::command::basename(part) == b"cargo"))
            && let Err(refusal) =
                crate::compiler_wrapper::refuse_compiler_override(&repo_root, &self.req.env)
        {
            return Err(self.preexec_rejection(&refusal.reason()));
        }
        if let Some(profile) = prebuilt::Profile::detect(&command) {
            self.prebuilt = Some(prebuilt::Producer::new(profile));
        }
        let external = lanes::detect_external(&repo_root, &command, &cargo);
        let mut capture_error = None;
        if self.req.capture_stdout {
            let path = self
                .req
                .passthrough
                .windows(2)
                .find(|pair| pair[0] == b"--capture-stdout")
                .and_then(|pair| std::str::from_utf8(&pair[1]).ok())
                .unwrap_or("")
                .to_string();
            self.capture = capture::not_started(&path);
            self.capture_path = Some(path.clone());
            if !capture::authorized_command(&command) {
                capture_error = Some("captured_stdout_action_not_authorized");
            } else if capture::validate_path(&repo_root, &path, false).is_err() {
                capture_error = Some("captured_stdout_path_invalid");
            } else {
                match CargoTool::discover(&repo_root, &self.req.env, self.req.interrupt) {
                    Ok(tool) => self.capture_tool = Some(tool),
                    Err(_) => capture_error = Some("captured_stdout_cargo_tool_identity_untrusted"),
                }
            }
        }
        let docgen_exact = docgen::exact(&command);
        let mut docgen_error = None;
        if docgen_exact && capture_error.is_none() {
            match CargoTool::discover(&repo_root, &self.req.env, self.req.interrupt) {
                Ok(tool) => {
                    self.owner.docgen.tool = tool.value.clone();
                    self.docgen_tool = Some(tool);
                }
                Err(_) => docgen_error = Some("docgen_cargo_tool_identity_untrusted"),
            }
        }
        let executable = std::env::current_exe()
            .ok()
            .and_then(|path| fs::canonicalize(path).ok())
            .filter(|path| path.is_file())
            .ok_or(End(74))?;
        let singleflight_digest = fsio::hash_file(&executable).map_err(|_| End(74))?;
        self.singleflight_digest = singleflight_digest.clone();
        let roots = match StateRoots::discover(&self.req.git, &repo_root, &self.req.env) {
            Ok(roots) => roots,
            Err(scheduler::RootError::Rejection(reason)) => {
                return Err(self.preexec_rejection(reason));
            }
            Err(scheduler::RootError::Exit(code)) => return Err(End(code)),
        };
        roots.create().map_err(End)?;
        self.roots = Some(roots);
        self.guest_prepare()?;
        // Projection environment: the bash process environment the Python
        // helpers see (`PATH=/usr/bin:/bin`, broker_python scrub list unset).
        let caller_path = envscan::lookup(&self.req.env, "PATH")
            .filter(|value| !value.is_empty())
            .map(<[u8]>::to_vec)
            .unwrap_or_else(|| b"/usr/bin:/bin".to_vec());
        let scrub = &policy.environment.helper_python_scrub_unset;
        let mut projection_env: Env = self
            .req
            .env
            .iter()
            .filter(|(name, _)| !scrub.iter().any(|item| item.as_bytes() == name.as_slice()))
            .filter(|(name, _)| name.as_slice() != b"PATH")
            .cloned()
            .collect();
        projection_env.push((
            b"PATH".to_vec(),
            policy.environment.broker_process_path.as_bytes().to_vec(),
        ));
        if clean_live_owner {
            crate::host_jobs::project_cargo_home(&mut projection_env)
                .map_err(|error| self.preexec_rejection(&error.to_string()))?;
        }
        let requirement =
            crate::host_admission::freeze_requirement(&repo_root).map_err(|error| {
                self.preexec_rejection(&format!("host_admission_config_invalid:{error}"))
            })?;
        let jobs = match requirement.ram_config() {
            Some(config) => {
                let bytes = if self.prebuilt.is_some() {
                    config.xtask_producer_build_bytes
                } else {
                    config.development_cycle_bytes
                };
                crate::host_jobs::prepare(&repo_root, &command, &mut projection_env, bytes)
                    .map_err(|error| {
                        self.preexec_rejection(&format!("host_admission_jobs_refused:{error}"))
                    })?
            }
            None => None,
        };
        self.admission_requirement = Some(requirement);
        self.admission_jobs = jobs;
        let x86 = identity::normalize_x86_rustflags(
            &mut projection_env,
            cargo.direct_target.as_deref(),
            cargo.x86_policy_override,
        );
        let messages = &policy.flight.messages;
        let contract_location = &policy.flight.execution_input_contract;
        let contract_path = envscan::lookup(&self.req.env, &contract_location.override_env)
            .filter(|value| !value.is_empty())
            .map(|value| PathBuf::from(std::ffi::OsStr::from_bytes(value)))
            .unwrap_or_else(|| repo_root.join(&contract_location.path));
        let contract_raw = read_execution_input_contract(&contract_path).ok();
        let contract_value = contract_raw
            .as_deref()
            .and_then(|raw| serde_json::from_slice::<Value>(raw).ok());
        let Some(contract_value) = contract_value else {
            self.stderr_line(&messages.external_identity_failed);
            return Err(End(74));
        };
        let contract_raw = contract_raw.unwrap_or_default();
        // Recheck after binding governance. Only pure argv classification
        // follows, so this also fences projection.
        self.verify_input_source()?;
        let audit = crate::command::command_audit(policy, &command);
        let external_value =
            match identity::external_projection(&contract_value, &repo_root, external.consumer) {
                Ok(value) => value,
                Err(_) => {
                    self.stderr_line(&messages.external_identity_failed);
                    return Err(End(74));
                }
            };
        self.prebuilt_consumer = self.observe_prebuilt_consumer();
        let mut projection = match identity::semantic_projection(
            &contract_raw,
            &projection_env,
            &identity::ProjectionInputs {
                execution_class: &self.req.class,
                x86: &x86,
                command_audit_reason: &audit.blocking_reason,
                external: &external_value,
                prebuilt_consumer: self.prebuilt_consumer.as_ref(),
                internal_authority_present: false,
            },
        ) {
            Ok(projection) => projection,
            Err(_) => {
                self.stderr_line(&messages.semantic_identity_failed);
                return Err(End(74));
            }
        };
        self.bind_admission_semantic(&mut projection);
        let roots = self.roots().clone();
        // Child environment: the custodian lane environment. A caller's
        // source context handoff is addressed to the caller; the child gets
        // the flight's own or none (#239 K3-2b).
        let mut child_env: Env = projection_env
            .iter()
            .filter(|(name, _)| {
                !matches!(
                    name.as_slice(),
                    b"PATH"
                        | b"KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH"
                        | b"KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256"
                ) && !crate::source_context_issue::HANDOFF_ENV
                    .iter()
                    .any(|handoff| name.as_slice() == handoff.as_bytes())
            })
            .cloned()
            .collect();
        child_env.push((b"PATH".to_vec(), caller_path));
        if let Some(entry) = child_env
            .iter_mut()
            .find(|(name, _)| name.as_slice() == b"PWD")
        {
            entry.1 = repo_root.as_os_str().as_bytes().to_vec();
        }
        let observation = self
            .prebuilt
            .as_ref()
            .map(|_| prebuilt::inputs::observe(&repo_root, &child_env, self.req.interrupt));
        let invocation_input = identity::Invocation {
            worktree_identity: &roots.worktree_identity,
            contract_digest: &projection.contract_digest,
            semantic_env_digest: &projection.digest,
            execution_class: &self.req.class,
            singleflight_identity_mode: &policy.flight.singleflight_identity_mode,
            singleflight_identity_digest: &singleflight_digest,
            capture_path: self.capture_path.as_deref(),
            capture_tool_digest: self.capture_tool.as_ref().map(|tool| tool.digest.as_str()),
            docgen_exact,
            docgen_tool_digest: self.docgen_tool.as_ref().map(|tool| tool.digest.as_str()),
            passthrough: &self.req.passthrough,
            argv: &command,
        };
        let invocation = match self
            .guest
            .as_ref()
            .filter(|_| self.guest_rejected.is_none())
        {
            Some(guest) => match guest.projection.invocation_digest(&invocation_input) {
                Ok(digest) => digest,
                Err(_) => {
                    return Err(self.preexec_rejection("native_guest_invocation_identity_invalid"));
                }
            },
            None => identity::invocation_digest(&invocation_input),
        };
        let action = identity::action_id(
            &self.req.source_before,
            &invocation,
            &projection.digest,
            &self.req.class,
        );
        self.owner_nonce = identity::owner_nonce(std::process::id(), &action).ok_or(End(70))?;
        self.owner_identity = hostproc::pid_identity(std::process::id() as i32).ok_or(End(70))?;
        self.identity = Some(FlightIdentity {
            action_id: action,
            invocation_digest: invocation,
            semantic_env_digest: projection.digest.clone(),
            execution_class: self.req.class.clone(),
            worktree_identity: roots.worktree_identity.clone(),
            scope_digest: identity::scope_digest(&self.req.scope),
            git_common_identity: roots.git_common_identity.clone(),
            semantic_env_json: fsio::canonical_json(&projection.value),
            source_before: self.req.source_before.clone(),
            command: command.clone(),
        });
        self.external = external_value;
        self.contract_raw = contract_raw;
        self.projection_env = projection_env;
        self.child_env = child_env;
        if let Some(observed) = observation {
            self.prebuilt_inputs = Some(match observed {
                Ok(observed) => Ok(observed),
                Err(prebuilt::inputs::ObserveFailure::Unobservable(reason)) => Err(reason),
                Err(prebuilt::inputs::ObserveFailure::Stopped {
                    reason,
                    observation,
                }) => {
                    self.save_preflight_observation(&observation)?;
                    return Err(self.preflight_rejection(&reason, 75));
                }
            });
        }
        if let Some(profile) = self.prebuilt.as_ref().map(|producer| producer.profile) {
            // PrebuiltXtaskOriginRouteV1: only a checkout whose creator opted
            // it into an origin store forms a key; without the opt-in this is
            // a no-op and the producer is exactly v1.
            let toolchain = match &self.prebuilt_inputs {
                Some(Ok(observed)) => Ok(observed.toolchain()),
                Some(Err(reason)) => Err(reason.as_str()),
                None => Err("prebuilt_inputs_not_observed"),
            };
            let planned = prebuilt::route::plan(
                &repo_root,
                &self.req.class,
                &self.req.source_before,
                &self.ident().semantic_env_digest,
                toolchain,
                profile,
                || {
                    sourcegen::clean_head_generation(&self.req.git, &repo_root)
                        .map_err(|error| error.0.to_string())
                },
            );
            match planned {
                Ok(planned) => self.origin_plan = planned,
                Err(reason) => {
                    self.stderr_line(&format!(
                        "prebuilt_origin_route={}:{reason}",
                        prebuilt::route::UNROUTED
                    ));
                    self.origin_unrouted = Some(reason);
                }
            }
        }
        self.x86 = Some(x86);
        let valid = projection.valid;
        let blocking_reason = projection.blocking_reason.clone();
        self.projection = Some(projection);
        if let Some(reason) = self.guest_rejected.clone() {
            // bash: an invalid qemu contract precedes the capture, docgen and
            // semantic rejections and closes with exit 78 before any lease.
            return Err(self.preflight_rejection(&reason, 78));
        }
        if let Some(reason) = capture_error {
            return Err(self.preflight_rejection(reason, 64));
        }
        if let Some(reason) = docgen_error {
            return Err(self.preflight_rejection(reason, 64));
        }
        if !valid {
            return Err(self.preflight_rejection(&blocking_reason, 64));
        }
        if devcycle::prebuilt_tool(&command).is_some()
            && let Err(reason) = devcycle::prebuilt_owner(&command)
        {
            return Err(self.preflight_rejection(&reason.to_string(), 64));
        }
        let flight_dir = self.roots().flights.join(self.action());
        fsio::create_private_dirs(&flight_dir).map_err(|_| End(73))?;
        Ok(())
    }

    fn verify_input_source(&self) -> Result<(), End> {
        match sourcegen::source_generation(&self.req.git, &self.req.repo_root) {
            Ok(generation) if generation == self.req.source_before => Ok(()),
            Ok(_) => Err(End(79)),
            Err(_) => Err(End(74)),
        }
    }

    fn external_still_matches(&self) -> bool {
        identity::external_still_matches(&self.external, &self.req.repo_root)
    }

    /// The same current materialization binds admission, join, launch and completion.
    fn observe_prebuilt_consumer(&self) -> Option<Value> {
        if !devcycle::clean_live_owner(&self.req.command) {
            return None;
        }
        let request = &self.req;
        let base = (request.command[3] == b"--base").then(|| request.command[4].as_slice());
        let checked = prebuilt::clean_live_materialization(
            &request.git,
            &request.repo_root,
            &request.source_before,
            &request.class,
            base,
        );
        let mut observed = json!({
            "contract": "BuildFlightBrokerV1.CleanPrebuiltDevelopmentOwnerV1",
            "execution_class": request.class,
            "source_generation": format!("sha256:{}", request.source_before),
            "applicable": true, "acceptance_eligible": false, "release_proof": false,
        });
        match checked {
            Ok(current) => {
                observed["current"] = current;
                observed["valid"] = json!(true);
            }
            Err(reason) => {
                observed["blocking_reason"] = json!(reason);
                observed["valid"] = json!(false);
            }
        }
        Some(observed)
    }

    fn semantic_still_matches(&self) -> bool {
        let (Some(projection), Some(x86)) = (&self.projection, &self.x86) else {
            return false;
        };
        let audit = crate::command::command_audit(self.policy(), &self.req.command);
        let Ok(contract) = read_execution_input_contract(&self.contract_path()) else {
            return false;
        };
        let consumer = self.observe_prebuilt_consumer();
        if self
            .admission_requirement
            .as_ref()
            .is_some_and(|r| r.unchanged().is_err())
            || self
                .admission_jobs
                .as_ref()
                .is_some_and(|jobs| !jobs.unchanged())
        {
            return false;
        }
        identity::semantic_projection(
            &contract,
            &self.projection_env,
            &identity::ProjectionInputs {
                execution_class: &self.req.class,
                x86,
                command_audit_reason: &audit.blocking_reason,
                external: &self.external,
                prebuilt_consumer: consumer.as_ref(),
                internal_authority_present: false,
            },
        )
        .is_ok_and(|mut current| {
            self.bind_admission_semantic(&mut current);
            current.valid && current.digest == projection.digest
        })
    }

    fn bind_admission_semantic(&self, projection: &mut identity::Projection) {
        let Some(requirement) = self.admission_requirement.as_ref().filter(|r| r.required()) else {
            return;
        };
        let value = json!({"policy":requirement.semantic_record(),
            "cargo_jobs":self.admission_jobs.as_ref().map(|jobs|jobs.semantic())});
        let bytes = crate::protected_data::encode(&value);
        projection.digest = format!(
            "sha256:{}",
            identity::digest_stream(&[
                b"Kagiroi.HostAdmission.SemanticV1\0",
                projection.digest.as_bytes(),
                b"\0",
                &bytes,
            ])
        );
        projection.value["host_admission"] = value;
        projection.value["semantic_env_digest"] = json!(projection.digest);
    }

    fn contract_path(&self) -> PathBuf {
        let location = &self.policy().flight.execution_input_contract;
        envscan::lookup(&self.req.env, &location.override_env)
            .filter(|value| !value.is_empty())
            .map(|value| PathBuf::from(std::ffi::OsStr::from_bytes(value)))
            .unwrap_or_else(|| self.req.repo_root.join(&location.path))
    }

    // -----------------------------------------------------------------------
    // Receipts.

    fn receipt_args(
        &self,
        role: &str,
        status: &str,
        blocked: bool,
        reason: &str,
        exit: i32,
    ) -> ReceiptArgs {
        ReceiptArgs {
            role: role.to_string(),
            status: status.to_string(),
            blocked,
            reason: reason.to_string(),
            exit_code: exit,
            epoch: self.lease_epoch,
            owner_pid: std::process::id() as i64,
            owner_nonce: self.owner_nonce.clone(),
            source_after: self.req.source_before.clone(),
            source_stable: false,
            child_path: String::new(),
            child_digest: String::new(),
            child_verified: false,
            wrapper_exit: None,
            owner_terminal_path: String::new(),
            owner_terminal_digest: String::new(),
            owner_adoption_snapshot_digest: String::new(),
            stale_recovered: self.wait.recovery_complete,
            wait_ms: self.elapsed_ms(),
        }
    }

    fn render(&self, args: &ReceiptArgs) -> Vec<u8> {
        let phase = (self.role == "owner").then(|| self.phase_timing());
        let bytes = self.guest_receipt(evidence::broker_receipt(
            self.ident(),
            &self.capture,
            &self.wait,
            &self.timing,
            &self.owner,
            args,
            phase.as_ref(),
            &hostproc::now_utc(),
        ));
        // The owner's final result carries the frozen requirement that its
        // Active result seed recorded; readers compare the seed and result key
        // sets and this value (native_recovery::observed_result, the
        // Containerization producer publication).
        match (&self.admission_requirement, self.role == "owner") {
            (Some(requirement), true) => {
                Self::with_requirement_record(&bytes, requirement.record())
            }
            _ => bytes,
        }
    }

    /// Adds the frozen host-admission requirement record to rendered receipt
    /// bytes, canonically re-encoded like the seed.
    fn with_requirement_record(bytes: &[u8], record: Value) -> Vec<u8> {
        let mut value: Value =
            serde_json::from_slice(bytes).expect("broker receipt renderer emits JSON");
        value[crate::host_admission::REQUIREMENT_KEY] = record;
        fsio::canonical_json(&value).into_bytes()
    }

    /// The owner's diagnostic phase timing at this instant (plan §12.29).
    fn phase_timing(&self) -> evidence::PhaseTiming {
        let now = hostproc::monotonic_ms();
        let span = |from: Option<u64>, to: Option<u64>| match (from, to) {
            (Some(from), Some(to)) => Some(to.saturating_sub(from)),
            _ => None,
        };
        let owner =
            (self.timing.owner_acquired_mono_ms > 0).then_some(self.timing.owner_acquired_mono_ms);
        let marks = &self.phase;
        let (durable_sync_count, durable_sync_ms) = fsio::durable_syncs();
        evidence::PhaseTiming {
            render_elapsed_ms: now.saturating_sub(self.req.request_started_mono_ms),
            guard_scan_ms: marks.guard_scan.map(|(from, to)| to.saturating_sub(from)),
            launch_ms: span(owner, marks.launched),
            child_ms: span(marks.launched, marks.exited),
            drain_ms: span(marks.exited, marks.finished),
            post_child_ms: span(marks.finished, Some(now)),
            durable_sync_count,
            durable_sync_ms,
            plain_fsync_test_only: fsio::sync_strength() == fsio::SyncStrength::PlainFsyncTestOnly,
        }
    }

    /// `unique_receipt_path` + `write_broker_receipt`.
    fn write_unique_receipt(&mut self, args: &ReceiptArgs) -> Result<PathBuf, End> {
        let path = fsio::reserve_receipt_path(
            &self.roots().receipts,
            &self.action(),
            std::process::id(),
            self.lease_epoch,
            &self.owner_nonce,
        )
        .map_err(|_| End(73))?;
        let payload = self.render(args);
        fsio::publish_receipt(&path, &payload).map_err(|_| End(73))?;
        Ok(path)
    }

    /// `emit_request_terminal`.
    #[allow(clippy::too_many_arguments)]
    fn request_terminal(
        &mut self,
        role: &str,
        status: &str,
        blocked: bool,
        reason: &str,
        exit: i32,
        diagnostic: Option<&Path>,
        adopted: Option<(&Path, &str)>,
        epoch: u64,
        nonce: &str,
        generation: &str,
    ) -> Result<PathBuf, End> {
        self.note_stop(reason, exit);
        let diagnostic = match diagnostic {
            Some(path) => {
                let digest = fsio::hash_file(path).map_err(|_| End(73))?;
                Some((path.to_string_lossy().into_owned(), hex_label(&digest)))
            }
            None => None,
        };
        let payload = evidence::request_terminal(&RequestTerminal {
            role: role.to_string(),
            action_id: self.action(),
            source_generation: generation.to_string(),
            epoch,
            nonce: nonce.to_string(),
            diagnostic,
            adopted: adopted
                .map(|(path, digest)| (path.to_string_lossy().into_owned(), digest.to_string())),
            status: status.to_string(),
            blocked,
            reason: reason.to_string(),
            exit_code: exit,
        });
        let destination = fsio::reserve_receipt_path(
            &self.roots().receipts,
            &self.action(),
            std::process::id(),
            epoch,
            nonce,
        )
        .map_err(|_| End(73))?;
        fsio::publish_receipt(&destination, &payload).map_err(|_| End(73))?;
        self.evidence_line(&destination);
        Ok(destination)
    }

    fn save_preflight_observation(&mut self, observation: &Value) -> Result<(), End> {
        let directory = self
            .roots()
            .evidence_dir
            .join("prebuilt-input-observations")
            .join(&self.owner_nonce);
        fsio::create_private_dirs(&directory).map_err(|_| End(73))?;
        let value = json!({"schema":"kagiroi.build_flight_broker.prebuilt_input_observation.v1",
            "action_id":self.action(), "source_generation":self.req.source_before,
            "observation":observation, "owner_lease_started":false, "build_started":false,
            "role":"diagnostic_fallback", "acceptance_eligible":false, "release_proof":false});
        let record =
            crate::native_recovery::publication::Fixed::new(&directory, "observation.json")
                .and_then(|fixed| {
                    fixed.publish(&crate::protected_data::encode(&value), &mut || Ok(()))
                })
                .map_err(|_| End(73))?;
        self.evidence_line(&record.path);
        Ok(())
    }

    /// The preflight rejection receipt pair.
    fn preflight_rejection(&mut self, reason: &str, exit: i32) -> End {
        let preflight_ms = self.elapsed_ms();
        let receipt = evidence::rejection_receipt(
            self.ident(),
            &self.capture,
            reason,
            exit,
            preflight_ms,
            &hostproc::now_utc(),
        );
        let result = (|| -> Result<(), End> {
            let path = fsio::reserve_receipt_path(
                &self.roots().receipts,
                &self.action(),
                std::process::id(),
                0,
                &self.owner_nonce,
            )
            .map_err(|_| End(73))?;
            fsio::publish_receipt(&path, &receipt).map_err(|_| End(73))?;
            let nonce = self.owner_nonce.clone();
            let source = self.req.source_before.clone();
            self.request_terminal(
                "rejected",
                "awaiting_review",
                true,
                reason,
                exit,
                Some(&path),
                None,
                0,
                &nonce,
                &source,
            )?;
            Ok(())
        })();
        match result {
            Ok(()) => End(exit),
            Err(end) => end,
        }
    }

    /// `publish_scheduler_blocking_terminal`.
    #[allow(clippy::too_many_arguments)]
    fn blocking_terminal(
        &mut self,
        receipt_role: &str,
        terminal_role: &str,
        key: &str,
        epoch: u64,
        owner_pid: i64,
        owner_nonce: &str,
        source_stable: bool,
    ) -> End {
        let (reason, exit) = self.reason(key);
        let mut args = self.receipt_args(receipt_role, "awaiting_review", true, &reason, exit);
        args.epoch = epoch;
        args.owner_pid = owner_pid;
        args.owner_nonce = owner_nonce.to_string();
        args.source_stable = source_stable;
        let result = (|| -> Result<(), End> {
            let path = self.write_unique_receipt(&args)?;
            let source = self.req.source_before.clone();
            self.request_terminal(
                terminal_role,
                "awaiting_review",
                true,
                &reason,
                exit,
                Some(&path),
                None,
                epoch,
                owner_nonce,
                &source,
            )?;
            Ok(())
        })();
        match result {
            Ok(()) => End(exit),
            Err(_) => End(73),
        }
    }

    /// `publish_invalid_active_diagnostic`.
    fn invalid_active(&mut self, key: &str) -> End {
        let (reason, _) = self.reason(key);
        let roots = self.roots().clone();
        let fingerprint = fsio::stable_read(&roots.active, 1024 * 1024, &[1], Some(0o600))
            .ok()
            .filter(|payload| !payload.is_empty())
            .map(|payload| fsio::sha256_label(&payload))
            .unwrap_or_default();
        let preserved = !fingerprint.is_empty();
        let record = evidence::active_invalid(
            &reason,
            &roots.active.to_string_lossy(),
            &fingerprint,
            preserved,
        );
        let result = (|| -> Result<(), End> {
            let path = fsio::reserve_receipt_path(
                &roots.receipts,
                &self.action(),
                std::process::id(),
                self.lease_epoch,
                &self.owner_nonce,
            )
            .map_err(|_| End(73))?;
            fsio::publish_receipt(&path, &record).map_err(|_| End(73))?;
            let nonce = self.owner_nonce.clone();
            let source = self.req.source_before.clone();
            let epoch = self.lease_epoch;
            self.request_terminal(
                "queued",
                "awaiting_review",
                true,
                &reason,
                73,
                Some(&path),
                None,
                epoch,
                &nonce,
                &source,
            )?;
            Ok(())
        })();
        let _ = result;
        End(73)
    }

    // -----------------------------------------------------------------------
    // Scheduler.

    fn active_context(&self) -> (String, Vec<String>) {
        let replacement = self
            .policy()
            .flight
            .native_replacement_contracts
            .get(&self.req.native_platform)
            .cloned()
            .unwrap_or_default();
        (replacement, self.policy().execution_classes.ids.clone())
    }

    fn read_active_at(&self, path: &Path, kind: ActiveKind) -> ActiveRead {
        let (replacement, ids) = self.active_context();
        let context = ActiveContext {
            roots: self.roots(),
            native_platform: &self.req.native_platform,
            replacement_contract: &replacement,
            class_ids: &ids,
        };
        scheduler::read_active(&context, path, kind)
    }

    fn bind_observed(&mut self, active: &Active) {
        self.wait.owner_pid = active.pid;
        self.wait.owner_epoch = active.epoch;
        self.wait.owner_nonce = active.nonce.clone();
        self.wait.flight_id = identity::flight_id(&active.action, active.epoch, &active.nonce);
    }

    fn same_flight(&self, active: &Active) -> bool {
        active.action == self.action() && active.generation == self.req.source_before
    }

    fn schedule(&mut self) -> End {
        let tunables = &self.policy().flight.scheduler;
        let transition_wait = tunables.transition_wait_ms;
        let poll = Duration::from_millis(tunables.wait_poll_ms);
        let probe_interval = tunables.liveness_probe_interval.max(1);
        let queue_started = hostproc::monotonic_ms();
        self.timing.queue_started_mono_ms = queue_started;
        self.timing.preflight_ms = queue_started.saturating_sub(self.req.request_started_mono_ms);
        let deadline = queue_started + self.req.broker_wait_secs.saturating_mul(1000);
        let mut target: Option<Target> = None;
        loop {
            if let Some(signal) = self.interrupted() {
                return self.interrupted_request(signal);
            }
            let now = hostproc::monotonic_ms();
            let deadline_pending = now >= deadline;
            let mut lock_deadline = deadline;
            if deadline_pending {
                self.wait.wait_phase = "queue_deadline_decision_lock".into();
                self.wait.deadline_kind = "bounded_timeout_decision_transition".into();
                lock_deadline = now + transition_wait;
            }
            let mut wake = Vec::new();
            if let Some(target) = &target
                && !self.wait.terminal_frontier_observed
            {
                wake = vec![
                    target.active.terminal_path.clone(),
                    target.active.terminal_stage_path.clone(),
                    target.active.terminal_write_stage_path.clone(),
                ];
            }
            let roots = self.roots().clone();
            let interrupt = self.req.interrupt;
            let interrupted = || interrupt.load(Ordering::SeqCst) != 0;
            let lock =
                match scheduler::acquire_scheduler(&roots, lock_deadline, &wake, &interrupted) {
                    LockOutcome::Acquired(lock) => lock,
                    LockOutcome::FrontierObserved => {
                        self.wait.terminal_frontier_observed = true;
                        self.wait.wait_phase = "terminal_frontier_wake".into();
                        continue;
                    }
                    LockOutcome::Interrupted => continue,
                    LockOutcome::DeadlineElapsed | LockOutcome::Invalid => {
                        if deadline_pending {
                            let (epoch, pid, nonce) = (
                                self.wait.owner_epoch,
                                self.wait.owner_pid,
                                self.wait.owner_nonce.clone(),
                            );
                            return self.blocking_terminal(
                                "queued",
                                "rejected",
                                "timeout_decision_lock_unavailable",
                                epoch,
                                pid,
                                &nonce,
                                false,
                            );
                        }
                        continue;
                    }
                };
            if !scheduler::cleanup_unpublished_active_stage(&roots) {
                drop(lock);
                return self.invalid_active("active_stage_invalid");
            }
            let active = match self.read_active_at(&roots.active, ActiveKind::Active) {
                ActiveRead::Invalid => {
                    drop(lock);
                    return self.invalid_active("active_invalid");
                }
                ActiveRead::Absent => None,
                ActiveRead::Valid(active) => Some(*active),
            };
            let Some(active) = active else {
                match scheduler::read_pending_retirement(&roots) {
                    Err(scheduler::StateInvalid) => {
                        drop(lock);
                        return self.invalid_active("pending_retirement_invalid");
                    }
                    Ok(Some(pending)) => match self.finish_pending_retirement(&pending) {
                        Err(key) => {
                            drop(lock);
                            return self.invalid_active(key);
                        }
                        Ok(anchor) => {
                            if self.same_flight(&anchor) && self.completed_adoptable() {
                                // Retirement checked the stopped owner under
                                // its recorded policy; adoption reuses its
                                // result now and needs the current one.
                                let Ok(verdict) =
                                    self.validate_owner_terminal(&anchor, OwnerPolicy::Current)
                                else {
                                    drop(lock);
                                    return self
                                        .invalid_active("pending_retirement_adoption_invalid");
                                };
                                // bash adopts the exact finalized owner here.
                                self.role = "joiner";
                                self.lease_epoch = anchor.epoch;
                                self.timing.join_detected_mono_ms = hostproc::monotonic_ms();
                                drop(lock);
                                return self.adopt(&verdict, &anchor);
                            }
                        }
                    },
                    Ok(None) => {}
                }
                if let Some(bound) = target.take() {
                    match self.validate_owner_terminal(&bound.active, bound.rule()) {
                        Ok(verdict) => {
                            self.wait.terminal_frontier_observed = true;
                            self.wait.last_observed_owner_state = "terminal_complete".into();
                            if bound.joined {
                                drop(lock);
                                return self.adopt(&verdict, &bound.active);
                            }
                            self.wait.terminal_frontier_observed = false;
                            self.wait.wait_phase = "scheduler_queue".into();
                            self.wait.deadline_kind = "monotonic_queue_budget".into();
                        }
                        Err(missing) => {
                            let key = if missing {
                                if bound.joined {
                                    "joined_owner_missing"
                                } else {
                                    "target_missing_without_terminal"
                                }
                            } else {
                                "terminal_invalid"
                            };
                            self.wait.last_observed_owner_state = if bound.joined {
                                "joined_owner_active_missing".into()
                            } else {
                                "exact_target_missing".into()
                            };
                            if self.wait.owner_liveness != "matched"
                                && self.wait.owner_liveness != "stale"
                            {
                                self.wait.owner_liveness = "indeterminate".into();
                            }
                            drop(lock);
                            let role = if bound.joined { "joiner" } else { "queued" };
                            return self.blocking_terminal(
                                role,
                                "rejected",
                                key,
                                bound.active.epoch,
                                bound.active.pid,
                                &bound.active.nonce.clone(),
                                false,
                            );
                        }
                    }
                }
                if let Some(end) = self.development_pointer_gate() {
                    drop(lock);
                    return end;
                }
                match self
                    .completed_adoptable()
                    .then(|| self.retired_adoption())
                    .unwrap_or(Ok(None))
                {
                    Ok(Some((verdict, anchor))) => {
                        self.bind_observed(&anchor);
                        self.wait.terminal_frontier_observed = true;
                        self.wait.last_observed_owner_state = "terminal_complete".into();
                        self.wait.owner_liveness = "not_applicable".into();
                        self.wait.wait_phase = "retired_semantic_flight_adoption".into();
                        self.wait.deadline_kind = "monotonic_queue_budget".into();
                        self.role = "joiner";
                        self.timing.join_detected_mono_ms = hostproc::monotonic_ms();
                        drop(lock);
                        return self.adopt(&verdict, &anchor);
                    }
                    Ok(None) => {}
                    Err(()) => {
                        drop(lock);
                        return self.invalid_active("retired_resolution_invalid");
                    }
                }
                // The budget decides only whether this request may become a
                // new owner. A request whose budget ran out while an owner
                // held the decision lock across its terminal publication has
                // already adopted that exact completed same flight above.
                if deadline_pending {
                    self.wait.wait_phase = "queue_deadline_no_active".into();
                    let (epoch, pid, nonce) = (
                        self.wait.owner_epoch,
                        self.wait.owner_pid,
                        self.wait.owner_nonce.clone(),
                    );
                    drop(lock);
                    return self.blocking_terminal(
                        "queued",
                        "queued",
                        "queue_timeout",
                        epoch,
                        pid,
                        &nonce,
                        true,
                    );
                }
                return match self.acquire_ownership(&roots) {
                    Ok(()) => {
                        drop(lock);
                        self.owner_flight()
                    }
                    Err(end) => {
                        drop(lock);
                        end
                    }
                };
            };
            // ActiveV2 present.
            if active.custody == Custody::NativeGuest && !Self::supported_guest(&active) {
                // Unsupported guest families never enter generic recovery.
                drop(lock);
                return self.blocking_terminal(
                    "queued",
                    "awaiting_review",
                    "native_guest_dispatch_unavailable",
                    active.epoch,
                    active.pid,
                    &active.nonce,
                    true,
                );
            }
            if let Some(bound) = &target
                && (bound.active.digest != active.digest || bound.active.epoch != active.epoch)
            {
                let bound = bound.clone();
                match self.validate_owner_terminal(&bound.active, bound.rule()) {
                    Ok(_) if active.epoch > bound.active.epoch => {
                        self.wait.terminal_complete_successor_requeue_completed = true;
                        self.wait.terminal_frontier_observed = false;
                        target = None;
                    }
                    Ok(_) => {
                        drop(lock);
                        return self.invalid_active("active_successor_nonmonotonic");
                    }
                    Err(_) => {
                        drop(lock);
                        let key = if bound.joined {
                            "joined_owner_changed"
                        } else {
                            "target_changed_without_terminal"
                        };
                        let role = if bound.joined { "joiner" } else { "queued" };
                        return self.blocking_terminal(
                            role,
                            "rejected",
                            key,
                            bound.active.epoch,
                            bound.active.pid,
                            &bound.active.nonce.clone(),
                            false,
                        );
                    }
                }
            }
            if target.is_none() {
                target = Some(Target {
                    joined: self.same_flight(&active),
                    active: active.clone(),
                    transition_deadline_ms: 0,
                });
            }
            self.bind_observed(&active);
            let status = hostproc::identity_status(active.pid as i32, &active.identity);
            if status == hostproc::IDENTITY_STALE {
                self.wait.last_observed_owner_state = "stale".into();
                self.wait.owner_liveness = "stale".into();
                if active.custody == Custody::NativeGuest {
                    self.wait.wait_phase = "owner_recovery".into();
                    self.wait.recovery_attempted = true;
                    let recovered = self.retire_stale_guest(&active);
                    drop(lock);
                    if let Err((key, error)) = recovered {
                        return self.recovery_rejected(&active, key, &error);
                    }
                    self.wait.recovery_complete = true;
                    self.wait.last_observed_owner_state = "terminal_complete".into();
                    self.wait.terminal_frontier_observed = true;
                    continue;
                }
                if active.nlink != 1 {
                    // A retirement interrupted after its anchor link: the
                    // exact owner TerminalV2 is complete, only the bash
                    // strict-remove edges remain.
                    self.wait.wait_phase = "owner_recovery".into();
                    self.wait.recovery_attempted = true;
                    let recovered = self.recover_stale_retirement(&active);
                    drop(lock);
                    if let Err((key, error)) = recovered {
                        return self.recovery_rejected(&active, key, &error);
                    }
                    self.wait.recovery_complete = true;
                    self.wait.last_observed_owner_state = "terminal_complete".into();
                    self.wait.terminal_frontier_observed = true;
                    continue;
                }
                let docgen_route = if native_recovery::docgen::eligible(&active) {
                    match native_recovery::docgen::route(&active) {
                        Ok(route) => Some(route),
                        Err(error) => {
                            drop(lock);
                            return self.recovery_rejected(
                                &active,
                                "stale_owner_terminal_failed",
                                &error,
                            );
                        }
                    }
                } else {
                    None
                };
                let prelaunch = match native_recovery::prelaunch::route(&active) {
                    Ok(value) => value,
                    Err(error) => {
                        drop(lock);
                        return self.recovery_rejected(&active, "stale_custody_failed", &error);
                    }
                };
                let capture_recovery =
                    if !prelaunch && native_recovery::capture_resources::eligible(&active) {
                        match native_recovery::capture_resources::unpublished_route(&active)
                            .and_then(|unpublished| {
                                if unpublished {
                                    Ok(true)
                                } else {
                                    native_recovery::capture_journal::precommit_route(&active)
                                        .and_then(|precommit| {
                                            if precommit {
                                                Ok(true)
                                            } else {
                                                native_recovery::capture_commit::route(&active)
                                            }
                                        })
                                }
                            }) {
                            Ok(value) => value,
                            Err(error) => {
                                drop(lock);
                                return self.recovery_rejected(
                                    &active,
                                    "stale_owner_terminal_failed",
                                    &error,
                                );
                            }
                        }
                    } else {
                        false
                    };
                let snapshot_recovery =
                    if !prelaunch && native_recovery::snapshot::eligible(&active) {
                        match native_recovery::snapshot::route(&active) {
                            Ok(value) => value,
                            Err(error) => {
                                drop(lock);
                                return self.recovery_rejected(
                                    &active,
                                    "stale_owner_terminal_failed",
                                    &error,
                                );
                            }
                        }
                    } else {
                        false
                    };
                if !prelaunch
                    && !native_recovery::owner::ordinary(&active)
                    && !capture_recovery
                    && docgen_route.is_none()
                    && !native_recovery::prebuilt::eligible(&active)
                    && !native_recovery::containerization::eligible(&active)
                    && !snapshot_recovery
                {
                    // Every remaining native owner shape is preserved with
                    // its ActiveV2; nothing is reinterpreted as another lane.
                    drop(lock);
                    return self.recovery_rejected(
                        &active,
                        "stale_owner_terminal_failed",
                        &crate::protected_data::invalid("native_recovery_owner_shape_unsupported"),
                    );
                }
                self.wait.wait_phase = "owner_recovery".into();
                self.wait.recovery_attempted = true;
                let recovered = if prelaunch {
                    self.recover_stale_prelaunch(&active)
                } else if docgen_route == Some(native_recovery::docgen::Route::OwnTerminal) {
                    self.recover_stale_docgen_terminal(&active)
                } else {
                    self.recover_stale_native(&active)
                };
                drop(lock);
                if let Err((key, error)) = recovered {
                    return self.recovery_rejected(&active, key, &error);
                }
                self.wait.recovery_complete = true;
                self.wait.last_observed_owner_state = "terminal_complete".into();
                self.wait.terminal_frontier_observed = true;
                // The exact target is still bound. Re-enter the locked queue:
                // same-flight callers adopt its failure, others may proceed.
                continue;
            }
            if status != hostproc::IDENTITY_MATCHED {
                self.wait.last_observed_owner_state = "identity_indeterminate".into();
                self.wait.owner_liveness = "indeterminate".into();
                drop(lock);
                let role = if self.same_flight(&active) {
                    "joiner"
                } else {
                    "queued"
                };
                return self.blocking_terminal(
                    role,
                    "rejected",
                    "owner_identity_indeterminate",
                    active.epoch,
                    active.pid,
                    &active.nonce,
                    false,
                );
            }
            self.wait.last_observed_owner_state = "active".into();
            self.wait.owner_liveness = "matched".into();
            let frontier = [
                &active.terminal_path,
                &active.terminal_stage_path,
                &active.terminal_write_stage_path,
            ]
            .iter()
            .any(|path| fsio::lexists(path));
            if frontier {
                self.wait.terminal_frontier_observed = true;
                let bound = target.as_mut().expect("bound target");
                if bound.transition_deadline_ms == 0 {
                    bound.transition_deadline_ms = hostproc::monotonic_ms() + transition_wait;
                }
                if hostproc::monotonic_ms() < bound.transition_deadline_ms {
                    self.wait.wait_phase = "terminal_frontier_transition".into();
                    drop(lock);
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                let key = if fsio::lexists(&active.terminal_path) {
                    self.wait.last_observed_owner_state =
                        "terminal_complete_active_not_retired".into();
                    "terminal_active_not_retired"
                } else {
                    "terminal_frontier_incomplete"
                };
                self.wait.owner_liveness = "indeterminate".into();
                drop(lock);
                let role = if self.same_flight(&active) {
                    "joiner"
                } else {
                    "queued"
                };
                return self.blocking_terminal(
                    role,
                    "rejected",
                    key,
                    active.epoch,
                    active.pid,
                    &active.nonce,
                    false,
                );
            }
            if deadline_pending {
                self.wait.wait_phase = "queue_deadline".into();
                self.wait.deadline_kind = "bounded_timeout_decision_transition".into();
                let receipt_role = if self.same_flight(&active) {
                    "joiner"
                } else {
                    "queued"
                };
                drop(lock);
                return self.blocking_terminal(
                    receipt_role,
                    "queued",
                    "queue_timeout",
                    active.epoch,
                    active.pid,
                    &active.nonce,
                    true,
                );
            }
            if self.same_flight(&active) {
                self.role = "joiner";
                self.lease_epoch = active.epoch;
                self.timing.join_detected_mono_ms = hostproc::monotonic_ms();
                drop(lock);
                self.wait.wait_phase = "join_terminal_wait".into();
                let _notices = Waiting::start(waiting::same(&active), deadline);
                let mut probes = 0;
                loop {
                    if self.interrupted().is_some() {
                        break;
                    }
                    if fsio::lexists(&active.terminal_path)
                        || fsio::lexists(&active.terminal_stage_path)
                        || fsio::lexists(&active.terminal_write_stage_path)
                    {
                        self.wait.wait_phase = "terminal_frontier_wake".into();
                        break;
                    }
                    probes += 1;
                    if probes >= probe_interval {
                        probes = 0;
                        let status = hostproc::identity_status(active.pid as i32, &active.identity);
                        if status == hostproc::IDENTITY_STALE {
                            self.wait.last_observed_owner_state = "stale".into();
                            self.wait.owner_liveness = "stale".into();
                            break;
                        }
                        if status != hostproc::IDENTITY_MATCHED {
                            self.wait.last_observed_owner_state = "identity_indeterminate".into();
                            self.wait.owner_liveness = "indeterminate".into();
                            return self.blocking_terminal(
                                "joiner",
                                "rejected",
                                "owner_identity_indeterminate",
                                active.epoch,
                                active.pid,
                                &active.nonce,
                                false,
                            );
                        }
                    }
                    if hostproc::monotonic_ms() >= deadline {
                        break;
                    }
                    std::thread::sleep(poll);
                }
                continue;
            }
            drop(lock);
            self.wait.wait_phase = "different_action_owner_wait".into();
            let _notices = Waiting::start(waiting::another(&active), deadline);
            let mut probes = 0;
            while (fsio::lexists(&roots.active)) && !fsio::lexists(&active.terminal_path) {
                if self.interrupted().is_some() {
                    break;
                }
                if hostproc::monotonic_ms() >= deadline {
                    break;
                }
                probes += 1;
                if probes >= probe_interval {
                    probes = 0;
                    let status = hostproc::identity_status(active.pid as i32, &active.identity);
                    if status == hostproc::IDENTITY_STALE {
                        self.wait.last_observed_owner_state = "stale".into();
                        self.wait.owner_liveness = "stale".into();
                        break;
                    }
                    if status != hostproc::IDENTITY_MATCHED {
                        self.wait.last_observed_owner_state = "identity_indeterminate".into();
                        self.wait.owner_liveness = "indeterminate".into();
                        return self.blocking_terminal(
                            "queued",
                            "rejected",
                            "owner_identity_indeterminate",
                            active.epoch,
                            active.pid,
                            &active.nonce,
                            false,
                        );
                    }
                }
                std::thread::sleep(poll);
            }
        }
    }

    /// A guard-only or prelaunch owner never launched a workload. An owner
    /// that closed its own terminal is only retired; otherwise the original
    /// failure seed is closed through the frozen prelaunch record and plan.
    fn recover_stale_prelaunch(
        &self,
        active: &Active,
    ) -> Result<(), (&'static str, std::io::Error)> {
        let roots = self.roots();
        let interrupt = self.req.interrupt;
        let original = [
            &active.terminal_path,
            &active.terminal_stage_path,
            &active.terminal_write_stage_path,
        ]
        .iter()
        .any(|path| fsio::lexists(path))
            && !native_recovery::prelaunch::planned(active);
        if original {
            native_recovery::prelaunch::recheck_original(&roots.active, active, interrupt)
                .map_err(|e| ("stale_custody_failed", e))?;
            // #239 #257: the owner's own terminal may be in place without its
            // directory sync; make it durable before retiring on it.
            fsio::fsync_dir(&active.owner_evidence_root)
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
            let verdict = self
                .validate_owner_terminal(active, OwnerPolicy::Recorded)
                .map_err(|_| {
                    (
                        "stale_owner_terminal_failed",
                        std::io::Error::other("native_prelaunch_original_terminal_invalid"),
                    )
                })?;
            native_recovery::prelaunch::recheck_original(&roots.active, active, interrupt)
                .map_err(|e| ("stale_custody_failed", e))?;
            let current = self
                .validate_owner_terminal(active, OwnerPolicy::Recorded)
                .map_err(|_| {
                    (
                        "stale_owner_terminal_failed",
                        std::io::Error::other("native_prelaunch_original_terminal_changed"),
                    )
                })?;
            if current.snapshot_digest != verdict.snapshot_digest {
                return Err((
                    "stale_owner_terminal_failed",
                    std::io::Error::other("native_prelaunch_original_terminal_changed"),
                ));
            }
        } else {
            let source = sourcegen::source_generation(
                &self.req.git,
                Path::new(active.value["owner_repo_root"].as_str().unwrap_or("")),
            )
            .map_err(|e| ("stale_owner_terminal_failed", std::io::Error::other(e.0)))?;
            let chain =
                native_recovery::prelaunch::recover(&roots.active, active, &source, interrupt)
                    .map_err(|e| ("stale_owner_terminal_failed", e))?;
            let verdict = self
                .validate_owner_terminal(active, OwnerPolicy::Recorded)
                .map_err(|_| {
                    (
                        "stale_owner_terminal_failed",
                        std::io::Error::other("native_prelaunch_owner_terminal_invalid"),
                    )
                })?;
            native_recovery::prelaunch::recheck_current(&roots.active, active, &chain, interrupt)
                .map_err(|e| ("stale_custody_failed", e))?;
            let current = self
                .validate_owner_terminal(active, OwnerPolicy::Recorded)
                .map_err(|_| {
                    (
                        "stale_owner_terminal_failed",
                        std::io::Error::other("native_prelaunch_owner_terminal_changed"),
                    )
                })?;
            if current.snapshot_digest != verdict.snapshot_digest || !chain.unchanged() {
                return Err((
                    "stale_owner_terminal_failed",
                    std::io::Error::other("native_prelaunch_owner_terminal_changed"),
                ));
            }
        }
        self.retire_closed_owner(roots, active, OwnerPolicy::Recorded)
            .map_err(|_| {
                (
                    "stale_retirement_failed",
                    std::io::Error::other("native_prelaunch_active_retirement_incomplete"),
                )
            })
    }

    /// bash pending-retirement finalization: the exact anchor the journal
    /// names, its complete owner TerminalV2 under the policy its frozen
    /// prebound recorded, and the remaining strict-remove edges. The anchor's
    /// owner is never rerun. Adoption by the caller is a separate current
    /// check.
    fn finish_pending_retirement(
        &mut self,
        pending: &scheduler::PendingRetirement,
    ) -> Result<Active, &'static str> {
        let anchor = match self.read_active_at(&pending.retirement_path, ActiveKind::Retirement) {
            ActiveRead::Valid(anchor) if pending.describes(&anchor) => *anchor,
            _ => {
                return Err("pending_retirement_descriptor_invalid");
            }
        };
        if anchor.custody != Custody::Native && !Self::supported_guest(&anchor) {
            return Err("pending_retirement_descriptor_invalid");
        }
        if !retired_terminal_identity(&anchor) {
            return Err("pending_retirement_terminal_invalid");
        }
        self.validate_owner_terminal(&anchor, OwnerPolicy::Recorded)
            .map_err(|_| {
                if self.same_flight(&anchor) {
                    "pending_retirement_adoption_invalid"
                } else {
                    "pending_retirement_terminal_invalid"
                }
            })?;
        self.bind_observed(&anchor);
        self.retire_closed_owner(self.roots(), &anchor, OwnerPolicy::Recorded)
            .map_err(|_| "pending_retirement_finalize_failed")?;
        self.wait.recovery_attempted = true;
        self.wait.recovery_complete = true;
        self.wait.owner_liveness = "stale".into();
        self.wait.last_observed_owner_state = "terminal_complete".into();
        self.wait.terminal_frontier_observed = true;
        Ok(anchor)
    }

    /// A stale ActiveV2 at nlink 2 is a retirement that stopped after its
    /// anchor link. Its owner TerminalV2 must already be complete and valid.
    fn recover_stale_retirement(
        &self,
        active: &Active,
    ) -> Result<(), (&'static str, std::io::Error)> {
        self.validate_owner_terminal(active, OwnerPolicy::Recorded)
            .map_err(|_| {
                (
                    "stale_owner_terminal_failed",
                    std::io::Error::other("native_retirement_frontier_terminal_invalid"),
                )
            })?;
        self.retire_closed_owner(self.roots(), active, OwnerPolicy::Recorded)
            .map_err(|_| {
                (
                    "stale_retirement_failed",
                    std::io::Error::other("native_retirement_frontier_incomplete"),
                )
            })
    }

    /// A docgen owner that sealed its own TerminalV2 and stopped before it
    /// committed its journal or retired its ActiveV2. The journal takes the
    /// finalize edge of the owner-side recovery; nothing is rerun.
    fn recover_stale_docgen_terminal(
        &self,
        active: &Active,
    ) -> Result<(), (&'static str, std::io::Error)> {
        let roots = self.roots();
        let first = self
            .validate_owner_terminal_at(active, true, OwnerPolicy::Recorded)
            .map_err(|_| {
                (
                    "stale_owner_terminal_failed",
                    std::io::Error::other("native_docgen_owner_terminal_invalid"),
                )
            })?;
        // #239 #257: barrier of the owner root before finalizing or retiring
        // on a terminal that may lack its directory sync.
        fsio::fsync_dir(&active.owner_evidence_root)
            .map_err(|e| ("stale_owner_terminal_failed", e))?;
        if first.status == "done" && !first.blocked && first.exit_code == 0 {
            let journal = roots
                .flights
                .join(&active.action)
                .join("docgen-transaction/journal.json");
            if fsio::lexists(&journal) {
                crate::docgen_recovery::finalize_pending(
                    &journal,
                    &roots.flights,
                    &roots.repo_root,
                )
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
            }
        }
        let verdict = self
            .validate_owner_terminal(active, OwnerPolicy::Recorded)
            .map_err(|_| {
                (
                    "stale_owner_terminal_failed",
                    std::io::Error::other("native_docgen_owner_terminal_not_committed"),
                )
            })?;
        if verdict.terminal_digest != first.terminal_digest {
            return Err((
                "stale_owner_terminal_failed",
                std::io::Error::other("native_docgen_owner_terminal_changed"),
            ));
        }
        self.retire_closed_owner(roots, active, OwnerPolicy::Recorded)
            .map_err(|_| {
                (
                    "stale_retirement_failed",
                    std::io::Error::other("native_docgen_active_retirement_incomplete"),
                )
            })
    }

    /// The scheduler lock remains held across cleanup, owner publication and
    /// exact retirement. Recovery never starts the predecessor's command again.
    fn recover_stale_native(&self, active: &Active) -> Result<(), (&'static str, std::io::Error)> {
        let roots = self.roots();
        let cleanup = native_recovery::recover(&roots.active, active, self.req.interrupt)
            .map_err(|e| ("stale_custody_failed", e))?;
        if native_recovery::containerization::eligible(active)
            && native_recovery::containerization::planned(active)
        {
            let publication = native_recovery::containerization::resume(
                &roots.active,
                active,
                &cleanup,
                self.req.interrupt,
            )
            .map_err(|e| ("stale_owner_terminal_failed", e))?;
            self.validate_owner_terminal(active, OwnerPolicy::Recorded)
                .map_err(|_| {
                    (
                        "stale_owner_terminal_failed",
                        std::io::Error::other("native_containerization_recovered_terminal_invalid"),
                    )
                })?;
            native_recovery::recheck_current(&roots.active, active, &cleanup, self.req.interrupt)
                .map_err(|e| ("stale_custody_failed", e))?;
            publication
                .require_closed()
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
            return self
                .retire_closed_owner(roots, active, OwnerPolicy::Recorded)
                .map_err(|_| {
                    (
                        "stale_retirement_failed",
                        std::io::Error::other(
                            "native_containerization_active_retirement_incomplete",
                        ),
                    )
                });
        }
        if native_recovery::snapshot::eligible(active) {
            let started = native_recovery::snapshot::publication_started(active)
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
            let finalized = if started {
                native_recovery::snapshot::recover_owner(
                    &roots.active,
                    active,
                    &cleanup,
                    self.req.interrupt,
                )
                .map_err(|e| ("stale_owner_terminal_failed", e))?
            } else if native_recovery::snapshot::unpublished::original_terminal_present(active)
                .map_err(|e| ("stale_owner_terminal_failed", e))?
            {
                let verdict = self
                    .validate_owner_terminal(active, OwnerPolicy::Recorded)
                    .map_err(|_| {
                        (
                            "stale_owner_terminal_failed",
                            std::io::Error::other("native_development_original_terminal_invalid"),
                        )
                    })?;
                native_recovery::snapshot::Finalized::Unpublished(
                    native_recovery::snapshot::unpublished::retire_original_interruption(
                        &roots.active,
                        active,
                        &cleanup,
                        &verdict,
                        self.req.interrupt,
                    )
                    .map_err(|e| ("stale_owner_terminal_failed", e))?,
                )
            } else {
                let source = sourcegen::source_generation(
                    &self.req.git,
                    Path::new(active.value["owner_repo_root"].as_str().unwrap_or("")),
                )
                .map_err(|e| ("stale_owner_terminal_failed", std::io::Error::other(e.0)))?;
                native_recovery::snapshot::Finalized::Unpublished(
                    native_recovery::snapshot::unpublished::recover_owner(
                        &roots.active,
                        active,
                        &cleanup,
                        &source,
                        self.req.interrupt,
                    )
                    .map_err(|e| ("stale_owner_terminal_failed", e))?,
                )
            };
            self.validate_owner_terminal(active, OwnerPolicy::Recorded)
                .map_err(|_| {
                    (
                        "stale_owner_terminal_failed",
                        std::io::Error::other("native_snapshot_recovered_terminal_invalid"),
                    )
                })?;
            native_recovery::recheck_current(&roots.active, active, &cleanup, self.req.interrupt)
                .map_err(|e| ("stale_custody_failed", e))?;
            finalized
                .require_current_closed()
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
            return self
                .retire_closed_owner(roots, active, OwnerPolicy::Recorded)
                .map_err(|_| {
                    (
                        "stale_retirement_failed",
                        std::io::Error::other("native_snapshot_active_retirement_incomplete"),
                    )
                });
        }
        let containerization_failure = native_recovery::containerization::eligible(active)
            && !native_recovery::forward::has_frontier(active);
        let docgen_resources = if containerization_failure {
            Some(
                native_recovery::owner::ResourceClosure::ContainerizationUnplanned(
                    native_recovery::containerization::recover_unplanned(
                        &roots.active,
                        active,
                        &cleanup,
                        self.req.interrupt,
                    )
                    .map_err(|e| ("stale_owner_terminal_failed", e))?,
                ),
            )
        } else if native_recovery::docgen::eligible(active) {
            Some(native_recovery::owner::ResourceClosure::DocgenUnpublished(
                native_recovery::docgen::recover_unpublished(
                    &roots.active,
                    active,
                    &cleanup,
                    self.req.interrupt,
                )
                .map_err(|e| ("stale_owner_terminal_failed", e))?,
            ))
        } else {
            None
        };
        let capture_eligible = native_recovery::capture_resources::eligible(active);
        let committed_capture = capture_eligible
            && !native_recovery::capture_resources::unpublished_route(active)
                .map_err(|e| ("stale_owner_terminal_failed", e))?
            && native_recovery::capture_commit::route(active)
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
        let resources = if docgen_resources.is_some() {
            docgen_resources
        } else if capture_eligible && !committed_capture {
            let unpublished = native_recovery::capture_resources::unpublished_route(active)
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
            Some(if unpublished {
                native_recovery::owner::ResourceClosure::Unpublished(
                    native_recovery::capture_resources::recover_unpublished(
                        &roots.active,
                        active,
                        &cleanup,
                        self.req.interrupt,
                    )
                    .map_err(|e| ("stale_owner_terminal_failed", e))?,
                )
            } else {
                native_recovery::owner::ResourceClosure::RolledBack(
                    native_recovery::capture_journal::recover(
                        &roots.active,
                        active,
                        &cleanup,
                        self.req.interrupt,
                    )
                    .map_err(|e| ("stale_owner_terminal_failed", e))?,
                )
            })
        } else {
            None
        };
        let has_plan = [
            "recovery-owner-plan.json",
            ".recovery-owner-plan.json.stage",
            ".recovery-owner-plan.json.write",
        ]
        .iter()
        .any(|name| fsio::lexists(&active.owner_evidence_root.join(name)));
        let forward = if resources.is_none()
            && !has_plan
            && (native_recovery::forward::has_frontier(active) || committed_capture)
        {
            let forward = native_recovery::forward::Forward::load(
                &roots.active,
                active,
                &cleanup,
                self.req.interrupt,
            )
            .map_err(|e| ("stale_owner_terminal_failed", e))?;
            forward
                .publish(&roots.active, active, &cleanup, self.req.interrupt)
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
            Some(forward)
        } else {
            let source = sourcegen::source_generation(
                &self.req.git,
                Path::new(active.value["owner_repo_root"].as_str().unwrap_or("")),
            )
            .map_err(|e| ("stale_owner_terminal_failed", std::io::Error::other(e.0)))?;
            native_recovery::owner::materialize_failure(
                &roots.active,
                active,
                &cleanup,
                &source,
                self.req.interrupt,
            )
            .map_err(|e| ("stale_owner_terminal_failed", e))?;
            None
        };
        if let Some(forward) = &forward {
            forward
                .require_current_closed(self.req.interrupt)
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
        }
        let verdict = self
            .validate_owner_terminal(active, OwnerPolicy::Recorded)
            .map_err(|_| {
                (
                    "stale_owner_terminal_failed",
                    std::io::Error::other("native_recovery_owner_terminal_invalid"),
                )
            })?;
        native_recovery::recheck_current(&roots.active, active, &cleanup, self.req.interrupt)
            .map_err(|e| ("stale_custody_failed", e))?;
        if let Some(resources) = &resources {
            resources
                .require_current_closed()
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
        }
        let final_verdict = self
            .validate_owner_terminal(active, OwnerPolicy::Recorded)
            .map_err(|_| {
                (
                    "stale_owner_terminal_failed",
                    std::io::Error::other("native_recovery_owner_terminal_changed"),
                )
            })?;
        if final_verdict.snapshot_digest != verdict.snapshot_digest || !cleanup.unchanged() {
            return Err((
                "stale_owner_terminal_failed",
                std::io::Error::other("native_recovery_owner_terminal_changed"),
            ));
        }
        if let Some(resources) = &resources {
            resources
                .require_current_closed()
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
        }
        if let Some(forward) = &forward {
            forward
                .require_current_closed(self.req.interrupt)
                .map_err(|e| ("stale_owner_terminal_failed", e))?;
        }
        self.retire_closed_owner(roots, active, OwnerPolicy::Recorded)
            .map_err(|_| {
                (
                    "stale_retirement_failed",
                    std::io::Error::other("native_recovery_active_retirement_incomplete"),
                )
            })
    }

    fn recovery_rejected(&mut self, active: &Active, key: &str, error: &std::io::Error) -> End {
        let (reason, _) = self.reason(key);
        // `recovery_observation` holds raw facts of the failed cleanup round
        // (diagnostic only; null when the failure had no session round).
        // `binding_rejection` names the history bundle and its differing
        // signed fields (diagnostic only; null outside a history binding).
        let value = json!({"schema":"kagiroi.build_broker.native_recovery_rejection.v3","contract":"NativeRecoveryV1",
            "active_digest":active.digest,"action_id":active.action,"lease_epoch":active.epoch,"owner_nonce":active.nonce,
            "blocked":true,"blocking_reason":reason,"exit_code":73,"detail":error.to_string(),"error_kind":format!("{:?}",error.kind()),
            "recovery_observation":native_recovery::recovery_observation(error),
            "binding_rejection":devcycle::history::rejection_detail(error),
            "active_present":fsio::lexists(&self.roots().active),"workload_replayed":false,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let diagnostic = fsio::reserve_receipt_path(
            &self.roots().receipts,
            &self.action(),
            std::process::id(),
            active.epoch,
            &active.nonce,
        )
        .and_then(|path| {
            fsio::publish_receipt(&path, &crate::protected_data::encode(&value))?;
            Ok(path)
        });
        if let Ok(path) = diagnostic {
            self.evidence_line(&path);
        }
        self.blocking_terminal(
            "queued",
            "rejected",
            key,
            active.epoch,
            active.pid,
            &active.nonce,
            false,
        )
    }

    /// The exact retirement anchor of one retired owner lease. Missing or
    /// ambiguous history is not an absent owner: callers fail closed.
    fn retirement_anchor(&self, action: &str, epoch: u64, nonce: &str) -> std::io::Result<Active> {
        let directory = self.roots().active_retirements.join(action);
        let prefix = format!("{epoch}.{nonce}.");
        let mut found = Vec::new();
        for entry in fs::read_dir(&directory)? {
            let name = entry?.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) && name.ends_with(".json") {
                found.push(directory.join(name.as_ref()));
            }
        }
        let [path] = found.as_slice() else {
            return Err(crate::protected_data::invalid(
                "docgen_publication_owner_retirement_anchor_not_unique",
            ));
        };
        match self.read_active_at(path, ActiveKind::Retirement) {
            ActiveRead::Valid(active) => Ok(*active),
            _ => Err(crate::protected_data::invalid(
                "docgen_publication_owner_retirement_anchor_invalid",
            )),
        }
    }

    /// bash `valid_broker_publication` for a native owner: the exact owner
    /// paths, a clean historical native supervision bound to the retired
    /// ActiveV2's frozen prebound, the native diagnostic, the Cargo capsule
    /// terminal and every publication / result / stage / transition binding.
    /// `Ok(false)` sends the journal to rollback. An owner whose custody
    /// record this broker does not write, or one without its exact retirement
    /// anchor, is not decided here (`Err`, no effect).
    fn docgen_publication_valid(
        &self,
        transaction: &Path,
        journal: &Value,
    ) -> std::io::Result<bool> {
        use crate::docgen_recovery as recovery;
        let Some(paths) =
            recovery::owner_paths(transaction, journal, &self.roots().owner_artifacts)
        else {
            return Ok(false);
        };
        let Some((_, terminal)) = recovery::owner_record(&paths.terminal, &paths.owner) else {
            return Ok(false);
        };
        let custody = &terminal["process_custody"];
        let supervision = scheduler::supervision_paths(&paths.owner);
        if custody["terminal_path"]
            .as_str()
            .is_some_and(|path| Path::new(path).parent() != Some(&supervision.directory))
        {
            return Err(crate::protected_data::invalid(
                "docgen_publication_owner_custody_unknown",
            ));
        }
        let Some((custody_bytes, _)) = recovery::owner_record(&supervision.terminal, &paths.owner)
        else {
            return Ok(false);
        };
        let custody_digest = fsio::sha256_label(&custody_bytes);
        if *custody
            != json!({"required":true,"terminal_path":supervision.terminal,"terminal_digest":custody_digest})
        {
            return Ok(false);
        }
        let anchor = self.retirement_anchor(&paths.action, paths.epoch, &paths.nonce)?;
        if anchor.owner_evidence_root != paths.owner || anchor.custody != Custody::Native {
            return Err(crate::protected_data::invalid(
                "docgen_publication_owner_retirement_anchor_mismatch",
            ));
        }
        let Some(prebound) = anchor.value["process_custody"]["prebound_digest"].as_str() else {
            return Ok(false);
        };
        if crate::native_supervision::validate_historical(
            Path::new(anchor.value["owner_repo_root"].as_str().unwrap_or("")),
            &paths.owner,
            &custody_digest,
            &paths.action,
            paths.epoch,
            &paths.nonce,
            prebound,
        )
        .is_err()
        {
            return Ok(false);
        }
        let Some(native_reference) =
            recovery::native_diagnostic_reference(&paths, &supervision.terminal, &custody_digest)
        else {
            return Ok(false);
        };
        let capsule = crate::cargo_capsule::Paths::new(
            &paths.owner,
            &paths.flight,
            paths.epoch,
            &paths.nonce,
        )
        .terminal;
        let Some((capsule_bytes, _)) = recovery::owner_record(&capsule, &paths.flight) else {
            return Ok(false);
        };
        let capsule_reference = json!({"required":true,"terminal_path":capsule,
            "terminal_digest":fsio::sha256_label(&capsule_bytes)});
        Ok(recovery::publication_bindings_valid(
            &paths,
            journal,
            &terminal,
            &native_reference,
            &capsule_reference,
        ))
    }

    /// Keep origin claims held until the existing supervision/recovery
    /// validator proves this exact owner can retire. The scheduler lock is
    /// already held by every caller; the claim update is fenced separately.
    fn retire_closed_owner(
        &self,
        roots: &StateRoots,
        active: &Active,
        rule: OwnerPolicy,
    ) -> Result<(), scheduler::StateInvalid> {
        prebuilt::prejoin::require_observation_closed(active)
            .map_err(|_| scheduler::StateInvalid)?;
        // A clean outer session does not close an unknown managed child.
        // Check/retire the resource tree before making the origin claim
        // available to a successor. A failure leaves both Active and claim.
        let managed = crate::host_admission::frozen_requirement_required(active)
            .map_err(|_| scheduler::StateInvalid)?
            || fsio::lexists(
                &active
                    .owner_evidence_root
                    .join("host-admission-root.v1.json"),
            )
            || active.value["owner_repo_root"]
                .as_str()
                .is_some_and(|repo| {
                    fsio::lexists(&Path::new(repo).join(crate::host_admission::CONFIG_PATH))
                });
        if managed {
            let verdict = self
                .validate_owner_terminal(active, rule)
                .map_err(|_| scheduler::StateInvalid)?;
            crate::host_admission::retire_verified(active, &verdict)
                .map_err(|_| scheduler::StateInvalid)?;
        }
        if fsio::lexists(
            &active
                .owner_evidence_root
                .join(prebuilt::prejoin::CLAIM_RECORD),
        ) {
            let verdict = self
                .validate_owner_terminal(active, rule)
                .map_err(|_| scheduler::StateInvalid)?;
            prebuilt::prejoin::close_recorded_claim(
                &self.req.repo_root,
                active,
                verdict.terminal_binding().1,
            )
            .map_err(|_| scheduler::StateInvalid)?;
        }
        scheduler::retire_active(roots, active)
    }

    /// Owner terminal validation and the adoption snapshot.  `Err(true)` is
    /// a missing terminal, `Err(false)` an invalid one. `rule` is the policy
    /// the caller names (see [`OwnerPolicy`]); only the policy-identity checks
    /// differ between rules, every other binding is checked under both.
    fn validate_owner_terminal(
        &self,
        active: &Active,
        rule: OwnerPolicy,
    ) -> Result<OwnerVerdict, bool> {
        self.validate_owner_terminal_at(active, false, rule)
    }

    /// `docgen_pending`: a stopped docgen owner may have sealed its own
    /// TerminalV2 before it committed its publish journal. Only its stale
    /// recovery reads that pending frontier; adoption always needs the
    /// committed journal.
    fn validate_owner_terminal_at(
        &self,
        active: &Active,
        docgen_pending: bool,
        rule: OwnerPolicy,
    ) -> Result<OwnerVerdict, bool> {
        if active.custody == Custody::NativeGuest {
            // Guest records bind their own prebound policy; no guest check
            // reads the checkout's current broker policy.
            return self.guest_validate_owner(active);
        }
        let policy = match rule {
            OwnerPolicy::Current => crate::native_supervision::PolicyRule::Current,
            OwnerPolicy::Recorded => {
                crate::native_supervision::PolicyRule::recorded_for(active).map_err(|_| false)?
            }
        };
        if !fsio::lexists(&active.terminal_path) {
            return Err(true);
        }
        let read = |path: &Path| fsio::stable_read(path, 16 * 1024 * 1024, &[1], Some(0o600));
        let terminal_payload = read(&active.terminal_path).map_err(|_| false)?;
        let terminal = crate::protected_data::unique_json(&terminal_payload).map_err(|_| false)?;
        let owner = &terminal["owner_artifacts"];
        let verdict = &terminal["verdict"];
        if terminal["schema"] != "kagiroi.build_flight_broker.terminal.v2"
            || terminal["contract"] != "BuildFlightBrokerTerminalV2"
            || terminal["role"] != "owner"
            || terminal["action_id"].as_str() != Some(active.action.as_str())
            || terminal["lease_epoch"].as_u64() != Some(active.epoch)
            || terminal["owner_nonce"].as_str() != Some(active.nonce.as_str())
            || terminal["complete"] != json!(true)
            || terminal["acceptance_eligible"] != json!(false)
            || terminal["release_proof"] != json!(false)
            || owner["required"] != json!(true)
            || owner["result_path"].as_str() != Some(&active.result_path.to_string_lossy())
            || owner["publication_path"].as_str()
                != Some(&active.publication_path.to_string_lossy())
        {
            return Err(false);
        }
        let process_custody = &terminal["process_custody"];
        let native = scheduler::supervision_paths(&active.owner_evidence_root);
        if process_custody["required"] != json!(true) {
            return Err(false);
        }
        let custody_path = PathBuf::from(process_custody["terminal_path"].as_str().ok_or(false)?);
        let recovery_chain =
            if custody_path == native_recovery::terminal_path(&active.owner_evidence_root) {
                Some(RecoveryChain::Launched(Box::new(
                    native_recovery::owner::validate(
                        active,
                        Some(&fsio::sha256_label(&terminal_payload)),
                    )
                    .map_err(|_| false)?,
                )))
            } else if custody_path
                == native_recovery::prelaunch::terminal_path(&active.owner_evidence_root)
            {
                Some(RecoveryChain::Prelaunch(Box::new(
                    native_recovery::prelaunch::validate(
                        active,
                        Some(&fsio::sha256_label(&terminal_payload)),
                    )
                    .map_err(|_| false)?,
                )))
            } else if custody_path == native.terminal {
                None
            } else {
                // No custody record this broker writes: never adopted.
                return Err(false);
            };
        let custody_payload = read(&custody_path).map_err(|_| false)?;
        if process_custody["terminal_digest"].as_str()
            != Some(&fsio::sha256_label(&custody_payload))
        {
            return Err(false);
        }
        let prebound_payload = read(&native.prebound).map_err(|_| false)?;
        if active.value["process_custody"]["prebound_digest"]
            != fsio::sha256_label(&prebound_payload)
        {
            return Err(false);
        }
        // Even a failed command cannot transfer retirement authority while
        // process cleanup is unknown or incomplete. A digest alone is not a
        // clean-custody verdict; apply this fence to every owner status.
        let custody_state =
            crate::protected_data::unique_json(&custody_payload).map_err(|_| false)?;
        if recovery_chain.is_none()
            && (custody_state["status"] != "terminal_clean"
                || custody_state["prebound_digest"]
                    != active.value["process_custody"]["prebound_digest"]
                || custody_state["cleanup_complete"] != true
                || custody_state["member_count"] != 0
                || custody_state["escape_detected"] != false
                || !custody_state["observation_error"].is_null())
        {
            return Err(false);
        }
        let result_payload = read(&active.result_path).map_err(|_| false)?;
        let publication_payload = read(&active.publication_path).map_err(|_| false)?;
        if owner["result_digest"].as_str() != Some(&fsio::sha256_label(&result_payload))
            || owner["publication_digest"].as_str()
                != Some(&fsio::sha256_label(&publication_payload))
        {
            return Err(false);
        }
        let status = verdict["status"].as_str().unwrap_or_default().to_string();
        let blocked = verdict["blocked"].as_bool().ok_or(false)?;
        let reason = verdict["blocking_reason"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let exit_code = verdict["exit_code"].as_i64().ok_or(false)? as i32;
        let success = status == "done" && !blocked && exit_code == 0;
        if recovery_chain.is_none() && custody_state["launch_record"]["required"] == true {
            crate::native_launch::validate_owner_publications(
                &active.owner_evidence_root,
                &terminal,
            )
            .map_err(|_| false)?;
        }
        // A prebuilt producer that placed an origin (PrebuiltXtaskOriginRouteV1)
        // ran no workload either: its route and V2 records bind its success.
        let placed = if native_recovery::prebuilt::eligible(active) {
            let owner_dir = active.terminal_path.parent().ok_or(false)?;
            prebuilt::route::placed_components(owner_dir).map_err(|_| false)?
        } else {
            None
        };
        // The existing empty-command route runs only the guard scan. It has
        // no wrapped process and cannot supply an executed-session record.
        // Dispatch from the admitted command, never from a failed parse.
        if success
            && placed.is_none()
            && active.value["result_seed"]["command"]
                .as_array()
                .is_none_or(|v| !v.is_empty())
        {
            crate::native_supervision::validate_under(
                &self.req.repo_root,
                &active.owner_evidence_root,
                &fsio::sha256_label(&custody_payload),
                &active.action,
                active.epoch,
                &active.nonce,
                policy,
            )
            .map_err(|_| false)?;
        }
        let diagnostics = terminal["diagnostics"].as_array().ok_or(false)?;
        let mut components = vec![
            terminal_payload.clone(),
            result_payload.clone(),
            publication_payload.clone(),
            custody_payload,
            prebound_payload,
        ];
        if let Some(chain) = &recovery_chain {
            if !chain.unchanged() {
                return Err(false);
            }
            components.extend(chain.adoption_components());
        }
        if success {
            let diagnostic_path = active
                .owner_evidence_root
                .join("native-same-posix-session-diagnostic.json");
            let diagnostic = read(&diagnostic_path).map_err(|_| false)?;
            if diagnostics.len() != 1
                || diagnostics[0]
                    != json!({
                        "path": diagnostic_path,
                        "digest": fsio::sha256_label(&diagnostic),
                        "acceptance_eligible": false,
                        "release_proof": false,
                    })
            {
                return Err(false);
            }
            components.push(diagnostic);
        } else if !diagnostics.is_empty()
            && !recovery_chain
                .as_ref()
                .is_some_and(|chain| chain.failure_diagnostics_match(diagnostics))
        {
            return Err(false);
        }
        let result = crate::protected_data::unique_json(&result_payload).map_err(|_| false)?;
        // Do not join or retry retired diagnostics as ordinary flights.
        if result["feedback_only_broker_observation"]
            != json!({"required":false, "accepted":false, "path":"", "digest":""})
            || active.value["result_seed"]["feedback_only_broker_observation"]["required"] != false
        {
            return Err(false);
        }
        if result["source_generation"]["before"].as_str() != Some(active.generation.as_str())
            || result["action_identity"]["execution_class"].as_str()
                != Some(active.execution_class.as_str())
            || result["schema"] != "kagiroi.build_flight_broker.v1"
            || result["contract"] != "BuildFlightBrokerV1"
            || result["status"] != verdict["status"]
            || result["blocked"] != verdict["blocked"]
            || result["blocking_reason"] != verdict["blocking_reason"]
            || result["execution"]["exit_code"] != verdict["exit_code"]
            || result["action_identity"]["digest"] != active.action
            || result["lease"]["epoch"] != active.epoch
            || result["lease"]["owner_nonce"] != active.nonce
            || result["lease"]["owner_pid"] != active.pid
            || result["source_generation"]["after"] != terminal["source_generation"]
            || result["acceptance_eligible"] != false
            || result["release_proof"] != false
            || result["publication_complete"] != false
            || verdict["acceptance_eligible"] != false
        {
            return Err(false);
        }
        let expected_publication = evidence::publication(&evidence::Publication {
            snapshot: (terminal["snapshot_manifest"]["required"] == true)
                .then_some(&terminal["snapshot_manifest"]),
            action_id: &active.action,
            source_generation: terminal["source_generation"].as_str().ok_or(false)?,
            epoch: active.epoch,
            nonce: &active.nonce,
            result_path: &active.result_path.to_string_lossy(),
            result_digest_hex: fsio::sha256_label(&result_payload).trim_start_matches("sha256:"),
            terminal_path: &active.terminal_path.to_string_lossy(),
            transition: &result["authorized_source_transition"],
        });
        if crate::protected_data::unique_json(&publication_payload).map_err(|_| false)?
            != crate::protected_data::unique_json(&expected_publication).map_err(|_| false)?
        {
            return Err(false);
        }
        let devcycle_evidence =
            if result["development_cycle_parent_observation"]["required"] == true {
                if success {
                    let terminal_digest = fsio::sha256_label(&terminal_payload);
                    let binding = match policy {
                        crate::native_supervision::PolicyRule::Current => {
                            devcycle::history::PolicyBinding::Current
                        }
                        crate::native_supervision::PolicyRule::Recorded { prebound_digest } => {
                            devcycle::history::PolicyBinding::StoppedOwner {
                                terminal_digest: &terminal_digest,
                                prebound_digest,
                            }
                        }
                    };
                    let bundle = devcycle::history::validate_bundle_under(
                        &self.req.repo_root,
                        &self.roots().flights,
                        &active.terminal_path,
                        binding,
                    )
                    .map_err(|_| false)?;
                    components.extend(bundle.components);
                }
                Some(
                    devcycle::session::evidence_from_result(&self.req.repo_root, &result)
                        .map_err(|_| false)?,
                )
            } else {
                None
            };
        let docgen_evidence = if result["command"] == json!(docgen::COMMAND) {
            if success {
                let bundle = docgen::validate_bundle_at(
                    &self.req.git,
                    &self.req.repo_root,
                    &active.owner_evidence_root,
                    &self.roots().flights.join(&active.action),
                    &terminal,
                    &result,
                    &self.singleflight_digest,
                    docgen_pending,
                    policy,
                )
                .map_err(|_| false)?;
                components.extend(bundle.components);
                Some(bundle.evidence)
            } else {
                if result["authorized_source_transition"] != docgen::Evidence::default().transition
                {
                    return Err(false);
                }
                Some(docgen::Evidence {
                    tool: result["docgen_cargo_tool_identity"].clone(),
                    transition: result["authorized_source_transition"].clone(),
                    stage: result["docgen_stage_publish"].clone(),
                })
            }
        } else {
            if devcycle_evidence.is_none()
                && result["authorized_source_transition"] != docgen::Evidence::default().transition
            {
                return Err(false);
            }
            None
        };
        if success && result["captured_stdout_v1"]["required"] == true {
            let bundle = capture::validate_bundle_under(
                &self.req.repo_root,
                &active.owner_evidence_root,
                &self.roots().flights.join(&active.action),
                &terminal,
                &result,
                policy,
            )
            .map_err(|_| false)?;
            components.extend(bundle.components);
        }
        if success && native_recovery::prebuilt::eligible(active) {
            // Historical owners need their immutable materialization DAG,
            // while current-output checks belong to producer adoption/recovery.
            // An owner that placed an origin has its route and V2 records.
            match placed {
                Some(placed) => components.extend(placed),
                None => {
                    let node = prebuilt::load(&self.req.repo_root, &active.terminal_path)
                        .map_err(|_| false)?;
                    components.push(crate::protected_data::encode(
                        &json!({"binding":node.binding,"value":node.value}),
                    ));
                }
            }
        }
        if native_recovery::containerization::eligible(active) {
            if success {
                let (replacement, ids) = self.active_context();
                let context = ActiveContext {
                    roots: self.roots(),
                    native_platform: &self.req.native_platform,
                    replacement_contract: &replacement,
                    class_ids: &ids,
                };
                let publication = native_recovery::containerization::completed(&context, active)
                    .map_err(|_| false)?;
                components.extend(publication.components());
            } else if fsio::lexists(&crate::native_launch::path(&active.owner_evidence_root)) {
                let preserved =
                    native_recovery::containerization::unplanned(active).map_err(|_| false)?;
                preserved.verify().map_err(|_| false)?;
                components.push(crate::protected_data::encode(&preserved.reference()));
            }
        }
        let mut snapshot = sha2::Sha256::new();
        use sha2::Digest;
        snapshot.update(b"BuildFlightBrokerTerminalV2.owner-adoption-snapshot.v2\0");
        for component in &components {
            snapshot.update((component.len() as u64).to_be_bytes());
            snapshot.update(component);
        }
        let canonical = |value: &Value| fsio::canonical_json(value);
        Ok(OwnerVerdict {
            status,
            blocked,
            reason,
            exit_code,
            terminal_digest: fsio::sha256_label(&terminal_payload),
            terminal_path: active.terminal_path.clone(),
            snapshot_digest: format!("sha256:{}", hex::encode(snapshot.finalize())),
            generation: terminal["source_generation"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            capture: CaptureJson {
                stdout: canonical(&result["captured_stdout_v1"]),
                producer: canonical(&result["captured_stdout_producer_v1"]),
                transaction: canonical(&result["captured_stdout_transaction_v2"]),
            },
            docgen: docgen_evidence,
            devcycle: devcycle_evidence,
            source_stable: result["source_generation"]["stable"]
                .as_bool()
                .ok_or(false)?,
            guest_runtime: None,
        })
    }

    /// `resolve_retired_semantic_flight_locked`: an error is invalid history.
    /// A state-reclaim command never adopts a completed owner (see
    /// `command::completed_flight_adoptable`); a live owner is still joined.
    fn completed_adoptable(&self) -> bool {
        crate::command::completed_flight_adoptable(self.policy(), &self.req.command)
    }

    fn retired_adoption(&mut self) -> Result<Option<(OwnerVerdict, Active)>, ()> {
        let roots = self.roots().clone();
        let candidates = scheduler::retired_candidates(&roots, &self.action()).map_err(|_| ())?;
        let mut successful: Vec<(OwnerVerdict, Active)> = Vec::new();
        for path in candidates {
            let anchor = match self.read_active_at(&path, ActiveKind::Retirement) {
                ActiveRead::Valid(anchor) => *anchor,
                _ => return Err(()),
            };
            if anchor.action != self.action()
                || anchor.generation != self.req.source_before
                || anchor.execution_class != self.req.class
                || anchor.value["worktree_identity_digest"].as_str()
                    != Some(roots.worktree_identity.as_str())
            {
                return Err(());
            }
            if anchor.custody != Custody::Native && !Self::supported_guest(&anchor) {
                return Err(());
            }
            for stage in [
                &anchor.terminal_stage_path,
                &anchor.terminal_write_stage_path,
            ] {
                if fsio::lexists(stage) {
                    return Err(());
                }
            }
            let verdict = self
                .validate_owner_terminal(&anchor, OwnerPolicy::Current)
                .map_err(|_| ())?;
            let again = self
                .validate_owner_terminal(&anchor, OwnerPolicy::Current)
                .map_err(|_| ())?;
            if again.snapshot_digest != verdict.snapshot_digest {
                return Err(());
            }
            if !(verdict.status == "done"
                && !verdict.blocked
                && verdict.reason == "not_applicable"
                && verdict.exit_code == 0)
            {
                continue;
            }
            if self.prebuilt.is_none() && !successful.is_empty() {
                return Err(());
            }
            successful.push((verdict, anchor));
        }
        if let Some(producer) = &self.prebuilt {
            // An owner that placed an origin has no v1 materialization and is
            // never adopted: a later producer decides again (PR2c).
            let mut terminals = Vec::new();
            for (_, anchor) in &successful {
                let owner_dir = anchor.terminal_path.parent().ok_or(())?;
                if prebuilt::route::placed_components(owner_dir)
                    .map_err(|_| ())?
                    .is_none()
                {
                    terminals.push(anchor.terminal_path.clone());
                }
            }
            match prebuilt::resolve(
                &self.req.repo_root,
                &self.req.source_before,
                &self.action(),
                producer.profile,
                &terminals,
            )
            .map_err(|_| ())?
            {
                prebuilt::Resolution::Reuse(path) => {
                    let at = successful
                        .iter()
                        .position(|(_, a)| a.terminal_path == path)
                        .ok_or(())?;
                    return Ok(Some(successful.swap_remove(at)));
                }
                prebuilt::Resolution::Build(intent) => {
                    self.prebuilt.as_mut().unwrap().intent = intent;
                    return Ok(None);
                }
            }
        }
        Ok(successful.pop())
    }

    /// `adopt_owner_result`.
    fn adopt(&mut self, verdict: &OwnerVerdict, owner: &Active) -> End {
        self.role = "joiner";
        // #239 #257: the owner's records are published by an exclusive rename
        // and one directory sync. A joiner that adopts them must not report
        // success for a name whose directory entry was never made durable:
        // one barrier of the owner root first, or the adoption is not stable.
        let barrier = fsio::fsync_dir(&owner.owner_evidence_root).is_ok();
        let latest = self.validate_owner_terminal(owner, OwnerPolicy::Current);
        let stable = barrier
            && latest
                .as_ref()
                .is_ok_and(|latest| latest.snapshot_digest == verdict.snapshot_digest);
        self.capture = verdict.capture.clone();
        if let Some(guest) = &mut self.guest {
            guest.adopted_runtime = verdict.guest_runtime.clone();
        }
        if !stable {
            let (reason, exit) = self.reason("join_adoption_changed");
            let mut args = self.receipt_args("joiner", "awaiting_review", true, &reason, exit);
            args.epoch = owner.epoch;
            args.owner_pid = owner.pid;
            args.owner_nonce = owner.nonce.clone();
            let result = (|| -> Result<(), End> {
                let path = self.write_unique_receipt(&args)?;
                let source = self.req.source_before.clone();
                self.request_terminal(
                    "rejected",
                    "awaiting_review",
                    true,
                    &reason,
                    exit,
                    Some(&path),
                    None,
                    owner.epoch,
                    &owner.nonce,
                    &source,
                )?;
                Ok(())
            })();
            return match result {
                Ok(()) => End(exit),
                Err(_) => End(73),
            };
        }

        if self.prebuilt_consumer.is_some() && !self.semantic_still_matches() {
            return self.blocking_terminal(
                "joiner",
                "rejected",
                "prebuilt_consumer_join_changed",
                owner.epoch,
                owner.pid,
                &owner.nonce,
                false,
            );
        }
        if let Some(producer) = &self.prebuilt
            && verdict.status == "done"
            && !verdict.blocked
            && verdict.exit_code == 0
        {
            let before = prebuilt::snapshot(
                &self.req.repo_root,
                &verdict.terminal_path,
                producer.profile,
            );
            let after = prebuilt::snapshot(
                &self.req.repo_root,
                &verdict.terminal_path,
                producer.profile,
            );
            if before.is_err() || after.is_err() || before.ok() != after.ok() {
                return self.blocking_terminal(
                    "joiner",
                    "rejected",
                    "prebuilt_join_incomplete",
                    owner.epoch,
                    owner.pid,
                    &owner.nonce,
                    true,
                );
            }
        }
        if sourcegen::source_generation(&self.req.git, &self.req.repo_root)
            .ok()
            .as_deref()
            != Some(verdict.generation.as_str())
        {
            return self.blocking_terminal(
                "joiner",
                "rejected",
                "join_adoption_changed",
                owner.epoch,
                owner.pid,
                &owner.nonce,
                false,
            );
        }
        let mut args = self.receipt_args(
            "joiner",
            &verdict.status,
            verdict.blocked,
            &verdict.reason,
            verdict.exit_code,
        );
        args.epoch = owner.epoch;
        args.owner_pid = owner.pid;
        args.owner_nonce = owner.nonce.clone();
        args.source_after = verdict.generation.clone();
        args.source_stable = verdict.source_stable;
        if let Some(evidence) = &verdict.docgen {
            self.owner.docgen = evidence.clone();
        }
        if let Some(evidence) = &verdict.devcycle {
            self.owner.devcycle = evidence.clone();
        }
        args.owner_terminal_path = verdict.terminal_path.to_string_lossy().into_owned();
        args.owner_terminal_digest = verdict.terminal_digest.clone();
        args.owner_adoption_snapshot_digest = verdict.snapshot_digest().to_owned();
        if self.prebuilt_consumer.is_some() && !self.semantic_still_matches() {
            return self.blocking_terminal(
                "joiner",
                "rejected",
                "prebuilt_consumer_join_changed",
                owner.epoch,
                owner.pid,
                &owner.nonce,
                false,
            );
        }
        let result = (|| -> Result<(), End> {
            let path = self.write_unique_receipt(&args)?;
            self.request_terminal(
                "joiner",
                &verdict.status,
                verdict.blocked,
                &verdict.reason,
                verdict.exit_code,
                Some(&path),
                Some((&verdict.terminal_path, &verdict.terminal_digest)),
                owner.epoch,
                &owner.nonce,
                &verdict.generation,
            )?;
            Ok(())
        })();
        match result {
            Ok(()) => End(verdict.exit_code),
            Err(_) => End(73),
        }
    }

    /// Signal while queued, joined or before ownership.
    fn interrupted_request(&mut self, signal: i32) -> End {
        let (reason, _) = self.reason("interrupted");
        let exit = crate::signals::exit_code(signal);
        let mut args = self.receipt_args(self.role, "awaiting_review", true, &reason, exit);
        args.owner_pid = self.wait.owner_pid;
        args.owner_nonce = if self.role == "joiner" {
            self.wait.owner_nonce.clone()
        } else {
            "none".into()
        };
        args.source_stable = true;
        let (terminal_role, epoch, nonce) = if self.role == "joiner" {
            ("queued", 0, "none".to_string())
        } else {
            (self.role, self.lease_epoch, self.owner_nonce.clone())
        };
        if let Ok(path) = self.write_unique_receipt(&args) {
            let source = self.req.source_before.clone();
            let _ = self.request_terminal(
                terminal_role,
                "awaiting_review",
                true,
                &reason,
                exit,
                Some(&path),
                None,
                epoch,
                &nonce,
                &source,
            );
        }
        End(exit)
    }

    // -----------------------------------------------------------------------
    // Ownership.

    /// The source context this flight hands its child (#239 K3-2b,
    /// `source_context_issue`): `None` for a child that gets none (another
    /// shape, a guest, a containerized producer, a capture or docgen
    /// capsule, a root that is not a controller checkout). The issued
    /// handoff is recorded in the owner root before the child exists.
    fn issue_source_context(
        &self,
        argv: &[Vec<u8>],
        env: &Env,
    ) -> Result<Option<crate::source_context_issue::Issued>, crate::source_context_issue::Refusal>
    {
        use crate::source_context_issue::{self as issue, Refusal};
        if self.guest.is_some()
            || self.containerization.is_some()
            || self.capture_session.is_some()
            || self.docgen_session.is_some()
        {
            return Ok(None);
        }
        let Some(shape) = issue::shape(&self.req.repo_root, argv)? else {
            return Ok(None);
        };
        let failed = |why: String| Refusal {
            code: "source_context_handoff_record_failed".into(),
            detail: why,
        };
        let runner = std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|error| Refusal {
                code: "source_context_runner_path_invalid".into(),
                detail: error.to_string(),
            })?;
        let action = self.action();
        let issued = issue::issue(
            &shape,
            &issue::Facts {
                repo_root: &self.req.repo_root,
                source_generation: &self.req.source_before,
                action: &action,
                owner_nonce: &self.owner_nonce,
                private_dir: &self.owner_root,
                runner: &runner,
            },
            env,
        )?;
        let path = self.owner_root.join(issue::RECORD);
        let bytes =
            serde_json::to_vec_pretty(&issued.record).map_err(|error| failed(error.to_string()))?;
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)
                .map_err(|error| failed(format!("{}:{error}", path.display())))?;
            file.write_all(&bytes)
                .and_then(|()| fsio::sync_file(&file))
                .map_err(|error| failed(format!("{}:{error}", path.display())))?;
        }
        fsio::fsync_dir(&self.owner_root).map_err(|error| failed(error.to_string()))?;
        Ok(Some(issued))
    }

    fn owner_paths(&self) -> PathBuf {
        self.roots()
            .owner_artifacts
            .join(self.action())
            .join(format!("{}.{}", self.lease_epoch, self.owner_nonce))
    }

    /// Lease epoch, owner evidence root, supervision prebound, flight meta
    /// and the visibility-last ActiveV2, all under the scheduler lock.
    fn acquire_ownership(&mut self, roots: &StateRoots) -> Result<(), End> {
        if self.prebuilt.as_ref().is_some_and(|producer| {
            producer
                .validate(
                    &self.req.repo_root,
                    &self.req.source_before,
                    &self.action(),
                    true,
                )
                .is_err()
        }) {
            return Err(self.invalid_active("prebuilt_intent_changed"));
        }
        self.lease_epoch = scheduler::next_lease_epoch(roots).map_err(|_| End(73))?;
        let owner_root = self.owner_paths();
        if fsio::lexists(&owner_root) {
            return Err(End(73));
        }
        use std::os::unix::fs::DirBuilderExt;
        let action_dir = roots.owner_artifacts.join(self.action());
        if fsio::lexists(&action_dir) {
            if !fsio::private_dir(&action_dir) {
                return Err(End(73));
            }
        } else {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&action_dir)
                .map_err(|_| End(73))?;
        }
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&owner_root)
            .map_err(|_| End(73))?;
        for directory in [&owner_root, &action_dir, &roots.owner_artifacts] {
            fsio::fsync_dir(directory).map_err(|_| End(73))?;
        }
        self.owner_root = owner_root.clone();
        if self.guest.is_none() {
            self.publications = Some(
                crate::reserved_publication::Owner::prepare(&owner_root).map_err(|_| End(73))?,
            );
        }
        if let (Some(path), Some(tool)) = (&self.capture_path, &self.capture_tool) {
            let paths = capture::Paths::new(
                &self.req.repo_root,
                &owner_root,
                &roots.flights.join(self.action()),
                &self.action(),
                self.lease_epoch,
                &self.owner_nonce,
                path,
            )
            .map_err(|_| End(73))?;
            self.capture_session = Some(capture::Session::new(
                paths,
                tool.clone(),
                &self.action(),
                self.lease_epoch,
                &self.owner_nonce,
                &self.req.source_before,
                &self.req.loaded.sha256,
                &self.owner_identity,
                &roots.git_common_dir,
                &roots.worktree_identity,
                &roots.git_common_identity,
            ));
            self.capture = self.capture_session.as_ref().unwrap().capture.clone();
        }
        if let Some(tool) = &self.docgen_tool {
            let session = docgen::Session::new(
                &self.req.repo_root,
                &roots.flights.join(self.action()),
                &owner_root,
                tool.clone(),
                &self.action(),
                self.lease_epoch,
                &self.owner_nonce,
                &self.req.source_before,
                &self.req.loaded.sha256,
            );
            self.owner.docgen = session.evidence.clone();
            self.docgen_session = Some(session);
        }
        let development =
            devcycle::artifact_root(&self.req.repo_root, &self.req.command).map_err(|_| End(74))?;
        // The prebuilt isolated route owns a cycle only when its sealed build
        // is the checkout's committed base (PrebuiltIsolatedCycleOwnerV1).
        // Otherwise the flight stops here, before any child: every owned
        // child receives the broker context, so withholding cycle custody
        // alone would still run the unadmitted xtask. The reason is printed.
        let mut owner_refused = false;
        let development = match development {
            Some(artifact)
                if !devcycle::clean_live_owner(&self.req.command)
                    && devcycle::prebuilt_owner(&self.req.command).map_err(|_| End(74))? =>
            {
                let admitted = sourcegen::clean_head_generation(&self.req.git, &self.req.repo_root)
                    .map_err(|error| error.0.to_string())
                    .and_then(|base| {
                        prebuilt::isolated_owner(&self.req.repo_root, &self.req.command[0], &base)
                    });
                match admitted {
                    Ok(_) => Some(artifact),
                    Err(reason) => {
                        self.stderr_line(&format!(
                            "development_prebuilt_owner_not_admitted={reason}"
                        ));
                        owner_refused = true;
                        None
                    }
                }
            }
            other => other,
        };
        if let Some(artifact) = development {
            let context = devcycle::Context {
                workspace: self.req.repo_root.clone(),
                artifact,
                owner_root: owner_root.clone(),
                action: self.action(),
                epoch: self.lease_epoch,
                nonce: self.owner_nonce.clone(),
                admission_generation: self.req.source_before.clone(),
                owner_episode_digest: identity::owner_episode_digest(
                    &self.action(),
                    self.lease_epoch,
                    &self.owner_nonce,
                ),
                semantic_env_digest: self.ident().semantic_env_digest.clone(),
            };
            let session = devcycle::session::Session::new(context);
            self.owner.devcycle = session.evidence.clone();
            self.devcycle_session = Some(session);
        }
        if owner_refused || self.write_supervision_prebound().is_err() {
            let (reason, exit) = self.reason("custody_initialization_failed");
            let args = self.receipt_args("owner", "awaiting_review", true, &reason, exit);
            let path = self.write_unique_receipt(&args)?;
            let (nonce, source, epoch) = (
                self.owner_nonce.clone(),
                self.req.source_before.clone(),
                self.lease_epoch,
            );
            self.request_terminal(
                "owner",
                "awaiting_review",
                true,
                &reason,
                exit,
                Some(&path),
                None,
                epoch,
                &nonce,
                &source,
            )?;
            return Err(End(exit));
        }
        let flight_meta = roots.flights.join(self.action()).join("meta.json");
        fsio::atomic_write(
            &flight_meta,
            &evidence::flight_meta(
                std::process::id(),
                &self.owner_identity,
                self.lease_epoch,
                &self.owner_nonce,
                &self.action(),
                &self.req.source_before,
            ),
            ".build-flight-",
        )
        .map_err(|_| End(73))?;
        for name in [
            "result.json",
            "publication.json",
            "terminal.json",
            ".result.stage.json",
            ".publication.stage.json",
            ".terminal.stage.json",
            ".result.write.json",
            ".publication.write.json",
            ".terminal.write.json",
            "native-same-posix-session-diagnostic.json",
            ".native-same-posix-session-diagnostic.stage.json",
            ".native-same-posix-session-diagnostic.write.json",
            "feedback-only-broker-observation.json",
        ] {
            if fsio::lexists(&owner_root.join(name)) {
                return Err(End(73));
            }
        }
        self.wait.wait_phase = "scheduler_queue".into();
        let payload = self.active_payload()?;
        let published = match scheduler::publish_active(roots, &payload) {
            Ok(()) => true,
            // Nothing became visible: a plain I/O failure of this request.
            Err(scheduler::PublishActiveError::NotLinked) => return Err(End(73)),
            // ActiveV2 was linked, then its post-link check failed. Another
            // request may already have replaced or removed it; the read-back
            // below decides between the typed fence loss and an I/O failure.
            Err(scheduler::PublishActiveError::LinkedUnverified) => false,
        };
        let active = match self.read_active_at(&roots.active, ActiveKind::Active) {
            ActiveRead::Valid(active) if self.is_own_active(&active) => {
                if !published {
                    // The lease is still this owner's, but its publication
                    // did not complete (fsync, stage unlink or link count).
                    return Err(End(73));
                }
                *active
            }
            // The just-published lease was replaced or removed before this
            // owner bound it (also while publish_active still verified it):
            // no child was launched. Close only this owner's receipt as the
            // typed lease fence loss (as after a run), never rewriting
            // ActiveV2 or publishing owner artifacts.
            _ => return Err(self.lease_fence_lost_before_launch()),
        };
        self.guest_bind_active(&active).map_err(|_| End(73))?;
        self.owner_active_record = Some(active);
        self.role = "owner";
        self.owner_active = true;
        self.timing.owner_acquired_mono_ms = hostproc::monotonic_ms();
        Ok(())
    }

    fn write_supervision_prebound(&mut self) -> std::io::Result<()> {
        if self.guest.is_some() {
            return self.guest_owner_prepare();
        }
        use std::os::unix::fs::DirBuilderExt;
        let paths = scheduler::supervision_paths(&self.owner_root);
        fs::DirBuilder::new().mode(0o700).create(&paths.directory)?;
        let signer = crate::native_launch::LaunchSigner::new()?;
        let prebound = json!({
            "schema": "kagiroi.build_broker.native_process_supervision_prebound.v1",
            "contract": "KagiroiBrokerNativeProcessSupervisionV1",
            "execution_class": self.req.class,
            "implementation": "kagiroi-broker",
            "role": "diagnostic_fallback",
            "action_id": self.action(),
            "lease_epoch": self.lease_epoch,
            "owner_nonce": self.owner_nonce,
            "owner_pid": std::process::id(),
            "owner_start_token": hex_label(&self.owner_identity),
            "containment_scope": "same_posix_session",
            "session_leader": "wrapped_command",
            "launch_contract": crate::native_launch::CONTRACT,
            "launch_record_path": crate::native_launch::path(&self.owner_root),
            "launch_timeout_ms": supervise::LAUNCH_TIMEOUT_MS,
            "launch_verification_key": signer.verification_key(),
            "policy_sha256": self.req.loaded.sha256,
            "terminal_path": paths.terminal,
            "created_at": hostproc::now_utc(),
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let mut payload = fsio::canonical_json(&prebound).into_bytes();
        payload.push(b'\n');
        let stage = paths.directory.join(".supervision-prebound.stage.json");
        let write = paths.directory.join(".supervision-prebound.write.json");
        fsio::publish_fixed(&paths.prebound, &stage, &write, &payload)?;
        self.launch_signer = Some(signer);
        Ok(())
    }

    /// The supervision terminal (`process_custody` of TerminalV2).
    fn write_supervision_terminal(
        &mut self,
        supervised: Option<&supervise::Supervised>,
        reason: &str,
    ) -> Result<(PathBuf, String), End> {
        if self.guest.is_some() {
            if let Some(run) = supervised {
                // The original controller wait selects the closing family;
                // a failed success check is never retried as a failure.
                let clean = run.exit_code == 0 && !run.timed_out && run.interrupted_by.is_none();
                if self.contained_is() {
                    // Native Containerization: an observed controller failure
                    // with complete session cleanup closes as a failure only.
                    // A clean exit whose same-run evidence is invalid stays
                    // with its Active (with a request diagnostic).
                    let (stage, attempt) = if clean {
                        ("success", self.guest_success(run))
                    } else if run.spawned && run.exited.is_some() && run.cleanup_complete() {
                        ("failure", self.contained_failure(run))
                    } else {
                        (
                            "failure",
                            Err(std::io::Error::other(
                                "native_containerization_controller_wait_or_cleanup_unobserved",
                            )),
                        )
                    };
                    match attempt {
                        Ok(closed) => return Ok(closed),
                        Err(error) => self.contained_rejection(stage, &error, run),
                    }
                } else {
                    let closed = if clean {
                        self.guest_success(run)
                    } else {
                        self.guest_failure(run)
                    };
                    if let Ok(closed) = closed {
                        return Ok(closed);
                    }
                }
            }
            // A clean host session alone cannot close a guest outcome. Keep
            // Active and emit a request diagnostic; no generic terminal.
            let args = self.receipt_args(
                "owner",
                "awaiting_review",
                true,
                "native_guest_runtime_or_cleanup_unproven",
                78,
            );
            return Err(self.owner_receipt_and_terminal(args));
        }
        let paths = scheduler::supervision_paths(&self.owner_root);
        if self.supervision_written {
            return Ok((paths.terminal, self.supervision_terminal_digest.clone()));
        }
        let prebound =
            fsio::stable_read(&paths.prebound, 1 << 20, &[1], Some(0o600)).map_err(|_| End(73))?;
        let (lanes, members, terminated, timed_out, interrupted, leader, token) = match supervised {
            Some(run) if run.spawned => (
                json!([{
                    "lane": "wrapped_command",
                    "pid": run.pid,
                    "start_token": run.start_token,
                    "process_group_id": run.pid,
                    "session_id": run.pid,
                    "exit_code": run.exit_code,
                }]),
                run.surviving_members.len(),
                run.session_members_terminated,
                run.timed_out,
                run.interrupted_by.is_some(),
                run.pid,
                run.start_token.clone(),
            ),
            _ => (json!([]), 0, 0, false, false, 0, String::new()),
        };
        let clean = members == 0 && supervised.is_none_or(supervise::Supervised::cleanup_complete);
        let launch_record = crate::native_launch::reference(
            &self.owner_root,
            supervised.is_some_and(|run| run.spawned),
        )
        .map_err(|_| End(73))?;
        let terminal = json!({
            "schema": "kagiroi.build_broker.native_process_supervision_terminal.v1",
            "contract": "KagiroiBrokerNativeProcessSupervisionV1",
            "execution_class": self.req.class,
            "implementation": "kagiroi-broker",
            "role": "diagnostic_fallback",
            "action_id": self.action(),
            "lease_epoch": self.lease_epoch,
            "owner_nonce": self.owner_nonce,
            "prebound_digest": fsio::sha256_label(&prebound),
            "launch_record": launch_record,
            "launch_error": supervised.and_then(|run| run.spawn_error.as_ref()),
            "observation_error": supervised.and_then(|run| run.cleanup_error.as_ref()),
            "leader_pid": leader,
            "leader_start_token": token,
            "session_id": leader,
            "process_group_id": leader,
            "containment_scope": "same_posix_session",
            "escape_detected": false,
            "status": if clean { "terminal_clean" } else { "terminal_blocked" },
            "cleanup_complete": clean,
            "member_count": members,
            "members_terminated": terminated,
            "timed_out": timed_out,
            "interrupted": interrupted,
            "reason": reason,
            "policy_sha256": self.req.loaded.sha256,
            "lanes": lanes,
            "terminal_at": hostproc::now_utc(),
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let mut payload = fsio::canonical_json(&terminal).into_bytes();
        payload.push(b'\n');
        let stage = paths.directory.join(".supervision-terminal.stage.json");
        let write = paths.directory.join(".supervision-terminal.write.json");
        let digest =
            fsio::publish_fixed(&paths.terminal, &stage, &write, &payload).map_err(|_| End(73))?;
        self.supervision_written = true;
        self.supervision_terminal_digest = digest.clone();
        Ok((paths.terminal, digest))
    }

    /// `write_active`.
    fn active_payload(&self) -> Result<Vec<u8>, End> {
        let roots = self.roots();
        let repo_root = &self.req.repo_root;
        let (device, inode) = fsio::device_inode(repo_root).map_err(|_| End(73))?;
        let owner_root = &self.owner_root;
        let text = |path: &Path| fsio::json_escape(&path.to_string_lossy());
        let replacement = self
            .policy()
            .flight
            .native_replacement_contracts
            .get(&self.req.native_platform)
            .cloned()
            .unwrap_or_default();
        let mut seed_args = self.receipt_args(
            "owner",
            "awaiting_review",
            true,
            "stale_owner_process_exit",
            78,
        );
        // An absent owner cannot report the workload's wait status. Exit 78
        // is the broker verdict, not an observed wrapper exit.
        seed_args.wrapper_exit = None;
        seed_args.stale_recovered = true;
        seed_args.wait_ms = self.timing.preflight_ms;
        let seed = self.guest_receipt(evidence::broker_receipt(
            self.ident(),
            &self.capture,
            &self.wait,
            &self.timing,
            &self.owner,
            &seed_args,
            None,
            &hostproc::now_utc(),
        ));
        let mut seed: Value = serde_json::from_slice(&seed).map_err(|_| End(73))?;
        if let Some(requirement) = &self.admission_requirement {
            requirement.unchanged().map_err(|_| End(78))?;
            seed[crate::host_admission::REQUIREMENT_KEY] = requirement.record();
        }
        let seed = fsio::canonical_json(&seed);
        let supervision = self.owner_supervision_paths();
        let prebound_digest = fsio::sha256_label(
            &fsio::stable_read(&supervision.prebound, 1 << 20, &[1], Some(0o600))
                .map_err(|_| End(73))?,
        );
        let mut out = String::new();
        let mut line = |value: String| {
            out.push_str(&value);
            out.push('\n');
        };
        line("{".into());
        line("  \"schema\":\"kagiroi.build_flight_broker.active.v2\",".into());
        line(format!("  \"pid\":{},", std::process::id()));
        line(format!("  \"pid_identity\":\"{}\",", self.owner_identity));
        line(format!("  \"lease_epoch\":{},", self.lease_epoch));
        line(format!("  \"owner_nonce\":\"{}\",", self.owner_nonce));
        line(format!("  \"action_id\":\"{}\",", self.action()));
        line(format!("  \"execution_class\":\"{}\",", self.req.class));
        line(format!(
            "  \"source_generation\":\"{}\",",
            self.req.source_before
        ));
        line(format!("  \"owner_repo_root\":\"{}\",", text(repo_root)));
        line(format!("  \"owner_repo_root_device\":{device},"));
        line(format!("  \"owner_repo_root_inode\":{inode},"));
        line(format!(
            "  \"worktree_identity_digest\":\"{}\",",
            roots.worktree_identity
        ));
        line(format!(
            "  \"git_common_identity_digest\":\"{}\",",
            roots.git_common_identity
        ));
        line(format!(
            "  \"owner_artifacts_root\":\"{}\",",
            text(&roots.owner_artifacts)
        ));
        line(format!(
            "  \"owner_evidence_root\":\"{}\",",
            text(owner_root)
        ));
        for (key, name) in [
            ("result_path", "result.json"),
            ("publication_path", "publication.json"),
            ("terminal_path", "terminal.json"),
            ("result_stage_path", ".result.stage.json"),
            ("publication_stage_path", ".publication.stage.json"),
            ("terminal_stage_path", ".terminal.stage.json"),
            ("result_write_stage_path", ".result.write.json"),
            ("publication_write_stage_path", ".publication.write.json"),
            ("terminal_write_stage_path", ".terminal.write.json"),
        ] {
            line(format!("  \"{key}\":\"{}\",", text(&owner_root.join(name))));
        }
        line(format!(
            "  \"native_execution_diagnostic\":{{\"required\":true,\"platform\":\"{}\",\"execution_backend\":\"native_same_posix_session\",\"containment_scope\":\"same_posix_session\",\"replacement_contract\":\"{replacement}\",\"path\":\"{}\",\"stage_path\":\"{}\",\"write_stage_path\":\"{}\"}},",
            self.req.native_platform,
            text(&owner_root.join("native-same-posix-session-diagnostic.json")),
            text(&owner_root.join(".native-same-posix-session-diagnostic.stage.json")),
            text(&owner_root.join(".native-same-posix-session-diagnostic.write.json"))
        ));
        line(format!(
            "  \"process_custody\":{{\"required\":true,\"prebound_path\":\"{}\",\"terminal_path\":\"{}\",\"prebound_digest\":\"{}\"}},",
            text(&supervision.prebound),
            text(&supervision.terminal),
            prebound_digest
        ));
        line("  \"wrapper_capsule\":{\"contract\":\"BuildFlightBrokerV1.WrapperCapsuleCustodyV1\",\"required\":false,\"state\":\"not_applicable\",\"canonical_path\":\"\",\"expected_digest\":\"\",\"expected_byte_len\":0,\"custody_helper_path\":\"\",\"custody_helper_digest\":\"\",\"custody_helper_byte_len\":0,\"stage_directory_path\":\"\",\"stage_capsule_path\":\"\",\"final_directory_path\":\"\",\"final_capsule_path\":\"\",\"retained_directory_path\":\"\",\"retained_capsule_path\":\"\",\"materialization_stage_path\":\"\",\"materialization_path\":\"\",\"journal_stage_path\":\"\",\"journal_path\":\"\",\"terminal_stage_path\":\"\",\"terminal_path\":\"\"},".into());
        line("  \"capture\":{\"required\":false,\"canonical_path\":\"\",\"stage_path\":\"\",\"quarantine_path\":\"\",\"journal_path\":\"\",\"terminal_commit_path\":\"\",\"immutable_payload_path\":\"\"},".into());
        line(format!("  \"result_seed\":{seed},"));
        line(format!("  \"started_at\":\"{}\"", hostproc::now_utc()));
        line("}".into());
        let mut value: Value = serde_json::from_str(&out).map_err(|_| End(73))?;
        if let Some(session) = &self.capture_session {
            value["capture"] = session.paths.active_capture();
            value["wrapper_capsule"] = session.paths.active_capsule(&session.tool.digest);
        } else if let Some(session) = &self.docgen_session {
            value["wrapper_capsule"] = session.capsule.paths.active(&session.tool.digest);
        }
        Ok(format!("{}\n", fsio::canonical_json(&value)).into_bytes())
    }

    fn active_matches_owner(&self) -> bool {
        self.active_owner_mismatch().is_none()
    }

    /// Why the current ActiveV2 is not this owner's, or `None` when it is.
    fn active_owner_mismatch(&self) -> Option<&'static str> {
        let roots = self.roots();
        match self.read_active_at(&roots.active, ActiveKind::Active) {
            ActiveRead::Valid(active) if self.is_own_active(&active) => None,
            ActiveRead::Valid(_) => Some("foreign"),
            ActiveRead::Absent => Some("absent"),
            ActiveRead::Invalid => Some("invalid"),
        }
    }

    /// The ActiveV2 this owner published for its lease.
    fn is_own_active(&self, active: &Active) -> bool {
        active.pid == std::process::id() as i64
            && active.epoch == self.lease_epoch
            && active.action == self.action()
            && active.generation == self.req.source_before
            && active.nonce == self.owner_nonce
            && active.identity == self.owner_identity
    }

    /// The owner's lease fence was lost between its ActiveV2 publication and
    /// its signed launch: the same owner receipt and request terminal as a
    /// fence lost after the run (`lease_fence_lost`, 78), with no child.
    fn lease_fence_lost_before_launch(&mut self) -> End {
        self.role = "owner";
        let (reason, exit) = self.reason("lease_fence_lost");
        let args = self.receipt_args("owner", "awaiting_review", true, &reason, exit);
        self.owner_receipt_and_terminal(args)
    }

    fn current_active(&self) -> Option<Active> {
        match self.read_active_at(&self.roots().active, ActiveKind::Active) {
            ActiveRead::Valid(active) => Some(*active),
            _ => None,
        }
    }

    // -----------------------------------------------------------------------
    // Owner flight.

    fn owner_flight(&mut self) -> End {
        let roots = self.roots().clone();
        // bash `recover_docgen_transactions`: this owner closes every
        // pending publish journal before its own child, and never as a
        // joiner. A rolled-back or failed recovery closes this owner.
        let report = roots
            .base_dir
            .join(format!("docgen-recovery-{}.json", self.owner_nonce));
        let outcome = crate::docgen_recovery::recover(
            &roots.flights,
            &roots.repo_root,
            &report,
            &mut |transaction, journal| self.docgen_publication_valid(transaction, journal),
        );
        if outcome != crate::docgen_recovery::NOT_APPLICABLE {
            let key = if outcome == crate::docgen_recovery::RETRY_REQUIRED {
                "docgen_recovered_retry"
            } else {
                "docgen_recovery_failed"
            };
            let (reason, exit) = self.reason(key);
            let source = self.req.source_before.clone();
            return self.terminalize_failure(&reason, exit, &source, true);
        }
        let action = self.action();
        let scope = format!("broker-{}", &action[..16]);
        let child_dir = self.req.repo_root.join("out/run/build-singleflight");
        let manifest_path = roots
            .flights
            .join(&action)
            .join("child-receipts-before.json");
        // An unconfirmed baseline is not an empty one: a stale receipt left
        // out of it would read as fresh after the child.
        let before: Vec<String> = match child_receipts(&child_dir, &scope, None) {
            Ok(before) => before,
            Err(_) => {
                let (reason, exit) = self.reason("child_baseline_failed");
                let source = self.req.source_before.clone();
                return self.terminalize_failure(&reason, exit, &source, false);
            }
        };
        let manifest = evidence::child_receipt_set(&scope, &before);
        let temporary = manifest_path.with_extension(format!("json.tmp.{}", std::process::id()));
        let written = (|| -> std::io::Result<()> {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.write_all(&manifest)?;
            crate::fsio::sync_file(&file)?;
            fs::rename(&temporary, &manifest_path)?;
            fsio::fsync_dir(manifest_path.parent().unwrap_or(Path::new("/")))
        })();
        if written.is_err() {
            let (reason, exit) = self.reason("child_baseline_failed");
            let source = self.req.source_before.clone();
            return self.terminalize_failure(&reason, exit, &source, false);
        }
        // bash binds `docgen_stage_publish_receipt` once the owner lane is set
        // up; every later owner receipt names it.
        self.owner.docgen_stage_publish_path = roots
            .flights
            .join(&action)
            .join("docgen-stage-publish.json")
            .to_string_lossy()
            .into_owned();
        // Every owned child gets the same explicit broker context as bash.
        // Never reuse caller-projected values, even for the generic lane.
        let episode = identity::owner_episode_digest(&action, self.lease_epoch, &self.owner_nonce);
        for (name, value) in crate::cycle_orphan::child_environment(
            &self.req.class,
            &action,
            &episode,
            self.req.request_started_mono_ms,
            &self.ident().semantic_env_digest,
            &self.req.source_before,
        )
        .into_iter()
        .chain([
            (
                "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256",
                self.external["sha256"].as_str().unwrap_or("").to_string(),
            ),
            // Only the boot archive in the checkout is a compile input.
            (
                "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_PATH",
                String::new(),
            ),
        ]) {
            self.child_env.retain(|(key, _)| key != name.as_bytes());
            self.child_env
                .push((name.as_bytes().to_vec(), value.into_bytes()));
        }
        if let Some(kind) = crate::containerization_producer::Kind::detect(&self.req.command) {
            let prepared = (|| -> std::io::Result<_> {
                let signer = crate::containerization_producer::plan_auth::Signer::new()?;
                let (replacement, ids) = self.active_context();
                let context = ActiveContext {
                    roots: self.roots(),
                    native_platform: &self.req.native_platform,
                    replacement_contract: &replacement,
                    class_ids: &ids,
                };
                let binding = crate::containerization_producer::Binding::prepare(
                    kind,
                    &self.req.repo_root,
                    &self.req.source_before,
                    &self.action(),
                    self.lease_epoch,
                    &self.owner_nonce,
                    &self.owner_root,
                    signer.verification_key(),
                    &mut |receipt| {
                        let source = receipt["source_generation"]
                            .as_str()
                            .and_then(|v| v.strip_prefix("sha256:"))
                            .ok_or_else(|| {
                                std::io::Error::other("containerization_previous_source_invalid")
                            })?;
                        let path = receipt["broker_terminal_path"].as_str().ok_or_else(|| {
                            std::io::Error::other("containerization_previous_terminal_invalid")
                        })?;
                        let terminal = self.req.repo_root.join(path);
                        let previous = crate::containerization_producer::verify_completed(
                            &context,
                            crate::containerization_producer::Kind::SwiftRunner,
                            source,
                            &terminal,
                        )?;
                        if previous.receipt() != receipt {
                            return Err(std::io::Error::other(
                                "containerization_previous_receipt_mismatch",
                            ));
                        }
                        previous.require_current()
                    },
                )?;
                Ok((binding, signer))
            })();
            match prepared {
                Ok((binding, signer)) => {
                    self.containerization = Some(binding);
                    self.containerization_signer = Some(signer);
                }
                Err(error) => {
                    self.stderr_line(&format!("containerization producer preparation: {error}"));
                    let source = self.req.source_before.clone();
                    return self.terminalize_failure(
                        "containerization_producer_preparation_failed",
                        73,
                        &source,
                        false,
                    );
                }
            }
        }
        if let Some(session) = &mut self.docgen_session {
            if let Err(error) = session.prepare(&self.req.git) {
                let (reason, exit) = error.verdict();
                let record = json!({"schema":"kagiroi.build_broker.docgen_source_decision.v1","contract":docgen::CONTRACT,
                    "blocked":true,"blocking_reason":reason,"phase":"preparation","detail":format!("{error:?}"),
                    "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
                let path = self.owner_root.join("docgen-preparation-rejection.json");
                let _ = fsio::publish_fixed(
                    &path,
                    &path.with_extension("stage.json"),
                    &path.with_extension("write.json"),
                    format!("{}\n", fsio::canonical_json(&record)).as_bytes(),
                );
                let source = self.req.source_before.clone();
                return self.terminalize_failure(reason, exit, &source, false);
            }
        }
        if let Some(session) = &mut self.devcycle_session {
            if let Err((reason, exit, error)) = session.prepare(
                &self.req.git,
                &roots.artifact_writers,
                &roots.worktree_identity,
                &self.owner_identity,
            ) {
                let path = session.report_failure("preparation", &error).ok();
                self.owner.devcycle = session.evidence.clone();
                if let Some(path) = path {
                    self.evidence_line(&path);
                }
                let source = self.req.source_before.clone();
                return self.terminalize_failure(reason, exit, &source, true);
            }
            self.owner.devcycle = session.evidence.clone();
            let context = &session.context;
            for (name, value) in [
                (
                    "KAGIROI_BUILD_BROKER_ACTION_ID",
                    format!("sha256:{}", context.action),
                ),
                (
                    "KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST",
                    context.owner_episode_digest.clone(),
                ),
                (
                    "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS",
                    self.req.request_started_mono_ms.to_string(),
                ),
                (
                    "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
                    context.semantic_env_digest.clone(),
                ),
                (
                    "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
                    format!("sha256:{}", context.admission_generation),
                ),
            ] {
                self.child_env.retain(|(key, _)| key != name.as_bytes());
                self.child_env
                    .push((name.as_bytes().to_vec(), value.into_bytes()));
            }
        }
        let runner_source = sourcegen::source_generation(&self.req.git, &self.req.repo_root)
            .unwrap_or_else(|_| "invalid".to_string());
        let fence = if runner_source != self.req.source_before {
            Some("source_changed_before_runner")
        } else if !self.external_still_matches() {
            Some("external_changed_before_runner")
        } else if !self.semantic_still_matches() {
            Some("semantic_changed_before_runner")
        } else if !self.guest_inputs_unchanged() {
            // bash recomputes the whole qemu projection before the runner.
            Some("qemu_projection_changed_before_runner")
        } else {
            None
        };
        if let Some(key) = fence {
            let (reason, exit) = self.reason(key);
            let observed = if runner_source.len() == 64 {
                runner_source
            } else {
                self.req.source_before.clone()
            };
            return self.terminalize_failure(&reason, exit, &observed, false);
        }
        self.decide_origin_route();
        if let Some(stop) = self.origin_stop.take() {
            // The join phase decided this flight must not build.
            return self.stop_before_child(stop);
        }
        // Resource admission starts after queue/join and exact origin lookup.
        // No scheduler/store/singleflight lock is held across this wait.
        if let Some(reason) = self.acquire_host_admission(&scope) {
            let source = self.req.source_before.clone();
            return self.terminalize_failure(&reason, 75, &source, true);
        }
        let child = self.singleflight(&scope);
        // The process exit of the DevelopmentCycle SLO is sampled after the
        // wrapped command's session drain and reap, as bash samples it after
        // the custody cleanup. It never moves earlier to the leader's exit.
        let process_exit_ms = hostproc::epoch_ms();
        if let Some(signal) = self.interrupted()
            && child
                .supervised
                .as_ref()
                .is_some_and(|run| run.interrupted_by.is_some())
        {
            return self.interrupted_owner(signal, child.supervised.as_ref());
        }
        let custody = self.write_supervision_terminal(
            child.supervised.as_ref(),
            "process_custody_workloads_complete",
        );
        let (custody_path, custody_digest) = match custody {
            Ok(value) => value,
            Err(end) => return end,
        };
        let custody_clean = child
            .supervised
            .as_ref()
            .is_none_or(supervise::Supervised::cleanup_complete);
        // Child receipt discovery and validation (#289). The digest is the
        // digest of the validated bytes; a receipt that cannot be listed,
        // read or confirmed is invalid, never missing or verified.
        let invalid_child = self.reason("child_receipt_invalid").0;
        let mut child_record = OwnerChildReceipt::refused(self.reason("child_receipt_missing").0);
        if child.wait_observed {
            match child_receipts(&child_dir, &scope, Some(std::process::id())) {
                Err(_) => child_record = OwnerChildReceipt::refused(invalid_child.clone()),
                Ok(current) => {
                    let fresh: Vec<&String> = current
                        .iter()
                        .filter(|path| !before.contains(path))
                        .collect();
                    if fresh.len() == 1 {
                        child_record = match read_child_receipt(
                            Path::new(fresh[0]),
                            child.wrapper_exit,
                            &scope,
                            &self.capture,
                            std::process::id() as i64,
                        ) {
                            Ok(verified) => {
                                self.capture.stdout = verified.captured.clone();
                                OwnerChildReceipt::verified(verified)
                            }
                            Err(_) => OwnerChildReceipt::refused(invalid_child.clone()),
                        };
                    }
                }
            }
        }
        // The receipt the owner names must still hold the validated bytes
        // when docgen and the verdict use it. A change revokes the
        // verification: no child receipt is named and the owner fails.
        child_record.revoke_if_changed(&invalid_child);
        let mut source_after = sourcegen::source_generation(&self.req.git, &self.req.repo_root)
            .unwrap_or_else(|_| "invalid".to_string());
        let mut source_stable = source_after == self.req.source_before;
        let mut docgen_rejected = false;
        if let Some(session) = &mut self.docgen_session {
            let successful = custody_clean
                && child_record.is_verified()
                && child.wrapper_exit == 0
                && child_record.status() == "done"
                && !child_record.blocked();
            let invocation = self.identity.as_ref().unwrap().invocation_digest.clone();
            docgen_rejected = session
                .finish_outputs(
                    &self.req.git,
                    &invocation,
                    &self.singleflight_digest,
                    Path::new(&child_record.path()),
                    child_record.digest(),
                    successful,
                )
                .is_err();
            source_after = session.source_after.clone();
            source_stable = session.stable;
            self.owner.docgen = session.evidence.clone();
        }
        if let Some(session) = &mut self.devcycle_session {
            source_stable = session
                .finish_source(&self.req.git, &source_after)
                .unwrap_or(false);
            self.owner.devcycle = session.evidence.clone();
        }
        let external_stable = self.external_still_matches();
        let semantic_stable = self.semantic_still_matches();
        let flights = self.roots().flights.clone();
        if custody_clean && source_stable && external_stable && semantic_stable {
            if let Some(session) = &mut self.devcycle_session {
                if let Err(error) = session.observe(
                    &source_after,
                    child.wrapper_exit,
                    process_exit_ms,
                    &self.req.command,
                    &flights,
                ) {
                    let path = session.report_failure("observation", &error).ok();
                    if let Some(path) = path {
                        self.evidence_line(&path);
                    }
                }
                self.owner.devcycle = self.devcycle_session.as_ref().unwrap().evidence.clone();
            }
        }
        let mut final_status = "awaiting_review".to_string();
        let mut final_blocked = true;
        // The last check of the child receipt before the verdict uses it.
        child_record.revoke_if_changed(&invalid_child);
        let mut final_reason = child_record.reason().to_string();
        let mut final_exit = child.wrapper_exit;
        if !custody_clean {
            let (reason, exit) = self.reason("process_custody_terminal_invalid");
            final_reason = reason;
            final_exit = exit;
        } else if docgen_rejected {
            let (reason, exit) = self.reason("docgen_transition_rejected");
            final_reason = reason;
            final_exit = exit;
        } else if !source_stable {
            let (reason, exit) = self.reason("source_changed_before_publish");
            final_reason = reason;
            final_exit = exit;
        } else if !external_stable {
            let (reason, exit) = self.reason("external_changed_before_publish");
            final_reason = reason;
            final_exit = exit;
        } else if !semantic_stable {
            let (reason, exit) = self.reason("semantic_changed_before_publish");
            final_reason = reason;
            final_exit = exit;
        } else if child.spawn_failed {
            let (reason, exit) = self.reason("wrapper_spawn_failed");
            final_reason = reason;
            final_exit = exit;
        } else if !child_record.is_verified() {
            final_exit = 78;
        } else if self
            .devcycle_session
            .as_ref()
            .is_some_and(|session| !session.observation_complete())
        {
            final_reason = self
                .devcycle_session
                .as_ref()
                .unwrap()
                .blocking_reason()
                .into();
            final_exit = 78;
        } else if child.wrapper_exit == 0
            && child_record.status() == "done"
            && !child_record.blocked()
        {
            final_status = "done".into();
            final_blocked = false;
            final_reason = "not_applicable".into();
            final_exit = 0;
        } else if final_exit == 0 {
            final_exit = 78;
        }
        if self.capture_session.is_some()
            && child_record.is_verified()
            && serde_json::from_str::<serde_json::Value>(&self.capture.stdout)
                .is_ok_and(|value| value["complete"] != true)
        {
            // Bash's capture transaction cannot prepare from an incomplete
            // producer, even when the child failure receipt itself is valid.
            // Preserve the original child status/exit in that receipt and the
            // wrapper exit, but close the broker's publication boundary as 78.
            final_status = "awaiting_review".into();
            final_blocked = true;
            final_reason = "captured_stdout_transaction_prepare_failed".into();
            final_exit = 78;
            source_stable = false;
        }
        let mut args = self.receipt_args(
            "owner",
            &final_status,
            final_blocked,
            &final_reason,
            final_exit,
        );
        args.source_after = source_after.clone();
        args.source_stable = source_stable;
        args.child_path = child_record.path();
        args.child_digest = child_record.digest().to_string();
        args.child_verified = child_record.is_verified();
        args.wrapper_exit = Some(child.wrapper_exit);
        if !custody_clean {
            // The exact ActiveV2 remains the recovery authority. Publishing a
            // failed request is allowed; retiring an unknown session is not.
            return self.owner_receipt_and_terminal(args);
        }
        if let Some((reason, exit)) = self.guest_failed_verdict()
            && (final_status != "awaiting_review"
                || !final_blocked
                || final_reason != reason
                || final_exit != exit)
        {
            // A typed guest failure and a different broker verdict are two
            // facts that cannot be one readable owner chain. Keep the Active
            // and its original records for review; never mix or retire.
            args.status = "awaiting_review".into();
            args.blocked = true;
            return self.owner_receipt_and_terminal(args);
        }
        self.publish_owner(args, &custody_path, &custody_digest)
    }

    /// The singleflight guard and the supervised child, in process.
    fn singleflight(&mut self, scope: &str) -> ChildOutcome {
        let roots = self.roots().clone();
        let mut outcome = ChildOutcome {
            wrapper_exit: 73,
            wait_observed: true,
            spawn_failed: false,
            supervised: None,
        };
        let mut guard = match Guard::prepare(&self.req.repo_root, &roots.git_common_dir, scope) {
            Ok(guard) => guard,
            Err(code) => {
                outcome.wrapper_exit = code;
                return outcome;
            }
        };
        let targets = self.req.targets.clone();
        // A producer that placed its origin runs no workload: it closes like a
        // guard-only request, with no wrapped command in its receipt.
        let command = if self.origin_placed() {
            Vec::new()
        } else {
            self.docgen_session
                .as_ref()
                .map(docgen::Session::command)
                .unwrap_or_else(|| self.req.command.clone())
        };
        let timeout = self
            .req
            .timeout_secs
            .or_else(|| self.docgen_session.as_ref().map(|_| 600));
        let timeout = match self
            .host_admission
            .as_ref()
            .and_then(|held| held.max_execution_ms())
        {
            Some(maximum) => {
                Some(timeout.map_or(maximum / 1000, |requested| requested.min(maximum / 1000)))
            }
            None => timeout,
        };
        let write = |guard: &Guard,
                     this: &mut Flight<'_>,
                     status: &str,
                     blocked: bool,
                     reason: &str,
                     exit: i32,
                     conflicts: &str,
                     stale: Option<i64>,
                     timed_out: bool,
                     duration: Option<i64>,
                     timing: &guard::TimingV1,
                     wrapped: Option<i32>|
         -> i32 {
            let args = guard::EvidenceArgs {
                capture: &this.capture,
                status,
                blocked,
                reason,
                exit_code: exit,
                conflicts,
                stale_lock_pid: stale,
                timed_out,
                duration_secs: duration,
                timeout_secs: timeout,
                timing,
                wrapped_exit: wrapped,
                targets: &targets,
                command: &command,
            };
            match guard::write_evidence(guard, &args) {
                Ok(()) => {
                    this.line(&format!("evidence={}", guard.evidence_relative));
                    exit
                }
                Err(code) => code,
            }
        };
        let no_timing = guard::TimingV1::default();
        if !guard.acquire() {
            let (_, exit) = self.reason("guard_active_lock");
            let reason = guard.failure_reason.clone();
            self.guard_pids = vec![guard.failure_pid];
            let conflicts = guard.lock_conflicts();
            let stale = guard.stale_removed;
            outcome.wrapper_exit = write(
                &guard,
                self,
                "awaiting_review",
                true,
                &reason,
                exit,
                &conflicts,
                stale,
                false,
                None,
                &no_timing,
                None,
            );
            return outcome;
        }
        let self_pid = std::process::id() as i64;
        // SAFETY: getppid has no preconditions.
        let self_ppid = unsafe { libc::getppid() } as i64;
        let ps = if cfg!(target_os = "macos") {
            Path::new("/bin/ps")
        } else {
            Path::new("/usr/bin/ps")
        };
        let scan_started = hostproc::monotonic_ms();
        #[cfg(test)]
        let injected = guard_scan_test_hook::injected();
        #[cfg(not(test))]
        let injected: Option<Option<String>> = None;
        let snapshot = injected.unwrap_or_else(|| hostproc::ps_snapshot(ps));
        let parsed = match &snapshot {
            None => Err("ps_enumeration_failed"),
            Some(text) => guard::parse_snapshot(text, self_pid, self_ppid),
        };
        let (rows, ancestors) = match parsed {
            Ok(parsed) => parsed,
            Err(detail) => {
                let (reason, exit) = self.reason("guard_scan_unavailable");
                let conflicts = guard::scan_failure_conflicts(detail);
                outcome.wrapper_exit = write(
                    &guard,
                    self,
                    "awaiting_review",
                    true,
                    &reason,
                    exit,
                    &conflicts,
                    None,
                    false,
                    None,
                    &no_timing,
                    None,
                );
                return outcome;
            }
        };
        let worktrees = worktree_roots(&self.req.git, &self.req.repo_root);
        let repo_text = self.req.repo_root.to_string_lossy().into_owned();
        let cwd_of = |pid: i64| {
            hostproc::process_cwd(pid as i32).map(|path| path.to_string_lossy().into_owned())
        };
        let scanner = guard::Scanner {
            repo_root: &repo_text,
            worktree_roots: &worktrees,
            targets: &targets,
            cwd_of: &cwd_of,
        };
        let conflicts = scanner.conflicts(&rows, &ancestors, self_pid);
        self.phase.guard_scan = Some((scan_started, hostproc::monotonic_ms()));
        if !conflicts.is_empty() {
            let (reason, exit) = self.reason("guard_unguarded_process");
            let rendered = guard::conflicts_json(&conflicts);
            self.guard_pids = guard::conflict_pids(&rendered);
            outcome.wrapper_exit = write(
                &guard,
                self,
                "awaiting_review",
                true,
                &reason,
                exit,
                &rendered,
                None,
                false,
                None,
                &no_timing,
                None,
            );
            return outcome;
        }
        if command.is_empty() {
            outcome.wrapper_exit = write(
                &guard,
                self,
                "done",
                false,
                "not_applicable",
                0,
                "[]",
                None,
                false,
                None,
                &no_timing,
                None,
            );
            return outcome;
        }
        self.guest_child_environment();
        // A capsule child runs the toolchain cargo directly; bind its nested
        // Rustup proxies to the toolchain the checkout pin selected, before
        // any capsule exists.
        let capsule_tool = self
            .capture_session
            .as_ref()
            .map(|session| &session.tool)
            .or(self.docgen_session.as_ref().map(|session| &session.tool));
        let pinned = match capsule_tool.map(CargoTool::pinned_environment) {
            None => None,
            Some(Ok(pinned)) => Some(pinned),
            Some(Err(_)) => {
                outcome.wrapper_exit = write(
                    &guard,
                    self,
                    "awaiting_review",
                    true,
                    "cargo_toolchain_pin_unavailable",
                    74,
                    "[]",
                    None,
                    false,
                    None,
                    &no_timing,
                    None,
                );
                guard.release();
                return outcome;
            }
        };
        let mut argv = command.clone();
        let capture_output = if let Some(session) = &mut self.capture_session {
            match session.prepare_execution() {
                Ok(file) => {
                    argv[0] = session.paths.capsule.as_os_str().as_bytes().to_vec();
                    Some(file)
                }
                Err(_) => {
                    outcome.wrapper_exit = write(
                        &guard,
                        self,
                        "awaiting_review",
                        true,
                        "captured_stdout_execution_capsule_prepare_failed",
                        74,
                        "[]",
                        None,
                        false,
                        None,
                        &no_timing,
                        None,
                    );
                    guard.release();
                    return outcome;
                }
            }
        } else {
            None
        };
        if let Some(session) = &mut self.docgen_session {
            if session.capsule.prepare(&session.tool).is_err() {
                outcome.wrapper_exit = write(
                    &guard,
                    self,
                    "awaiting_review",
                    true,
                    "docgen_execution_capsule_prepare_failed",
                    74,
                    "[]",
                    None,
                    false,
                    None,
                    &no_timing,
                    None,
                );
                guard.release();
                return outcome;
            }
            argv[0] = session
                .capsule
                .paths
                .executable
                .as_os_str()
                .as_bytes()
                .to_vec();
        }
        let mut env = self.child_env.clone();
        if let Some(pinned) = pinned {
            env.retain(|(name, _)| !pinned.iter().any(|(key, _)| key == name));
            env.extend(pinned);
        }
        let context = match self.issue_source_context(&argv, &env) {
            Ok(context) => context,
            Err(refusal) => {
                self.stderr_line(&format!("source_context_handoff_failed={refusal}"));
                outcome.wrapper_exit = write(
                    &guard,
                    self,
                    "awaiting_review",
                    true,
                    &refusal.code,
                    78,
                    "[]",
                    None,
                    false,
                    None,
                    &no_timing,
                    None,
                );
                guard.release();
                return outcome;
            }
        };
        if devcycle::clean_live_owner(&self.req.command) {
            let expected = self
                .prebuilt_consumer
                .as_ref()
                .and_then(|binding| binding["current"]["binary"]["sha256"].as_str());
            let issued = context.as_ref().and_then(|handoff| {
                handoff.record["bytes"]["compile_inputs"]["executable_sha256"].as_str()
            });
            if expected.is_none() || issued != expected {
                outcome.wrapper_exit = write(
                    &guard,
                    self,
                    "awaiting_review",
                    true,
                    "development_clean_owner_source_descriptor_mismatch",
                    78,
                    "[]",
                    None,
                    false,
                    None,
                    &no_timing,
                    None,
                );
                guard.release();
                return outcome;
            }
        }
        if let Some(issued) = &context {
            env.extend(issued.env.iter().cloned());
        }
        let spawn = supervise::Spawn {
            argv,
            env,
            cwd: self.req.repo_root.clone(),
            timeout_secs: timeout,
            stdout: capture_output,
        };
        let handoff = match self
            .host_admission
            .as_ref()
            .filter(|_| self.guest.is_none())
            .map(|held| held.handoff())
            .transpose()
        {
            Ok(value) => value,
            Err(error) => {
                self.stderr_line(&format!("host_admission_handoff_failed={error}"));
                outcome.wrapper_exit = write(
                    &guard,
                    self,
                    "awaiting_review",
                    true,
                    "host_admission_handoff_failed",
                    78,
                    "[]",
                    None,
                    false,
                    None,
                    &no_timing,
                    None,
                );
                guard.release();
                return outcome;
            }
        };
        let interrupt = self.req.interrupt;
        let record_launch = |birth: &hostproc::Observation| {
            if !self.active_matches_owner() {
                return Err(std::io::Error::other("native_launch_owner_fence_changed"));
            }
            if devcycle::clean_live_owner(&self.req.command) && !self.semantic_still_matches() {
                return Err(std::io::Error::other(
                    "development_clean_owner_changed_before_exec",
                ));
            }
            if let Some(held) = &self.host_admission {
                if self
                    .admission_jobs
                    .as_ref()
                    .is_some_and(|jobs| !jobs.grant_matches(held.budget_bytes(), &spawn.env))
                {
                    return Err(std::io::Error::other(
                        "host_admission_jobs_or_grant_changed",
                    ));
                }
                held.begin(self.req.interrupt)?;
            }
            if handoff.as_ref().is_some_and(|held| !held.unchanged()) {
                return Err(std::io::Error::other("host_admission_handoff_changed"));
            }
            if self.guest.is_some() {
                return self.guest_launch(birth);
            }
            let mut resources = if let Some(session) = &self.capture_session {
                session.launch_resources(spawn.stdout.as_ref().ok_or_else(|| {
                    std::io::Error::other("native_launch_capture_descriptor_missing")
                })?)?
            } else if let Some(session) = &self.docgen_session {
                crate::native_resources::Resources::capsule(session.capsule.launch_resource()?)
            } else {
                crate::native_resources::Resources::default()
            }
            .with_publications(
                self.publications
                    .as_ref()
                    .ok_or_else(|| std::io::Error::other("native_launch_publications_missing"))?
                    .bindings(),
            )
            .with_development_writer(
                self.devcycle_session
                    .as_ref()
                    .map(devcycle::session::Session::writer_claim)
                    .transpose()?,
            )
            .with_development_snapshot(
                self.devcycle_session
                    .as_ref()
                    .map(devcycle::session::Session::snapshot_root)
                    .transpose()?,
            )
            .with_development_copy_key(
                self.devcycle_session
                    .as_ref()
                    .map(devcycle::session::Session::copy_verification_key)
                    .transpose()?,
            );
            if let Some(producer) = &self.containerization {
                resources = resources.with_containerization_producer(producer.clone());
            }
            if let Some(held) = &handoff {
                resources = resources.with_host_admission(&held.descriptor())?;
            }
            self.publications.as_ref().unwrap().verify_empty()?;
            let payload = self
                .capture_session
                .as_ref()
                .and_then(capture::Session::payload_descriptor);
            resources.verify_before_exec(&self.owner_root, spawn.stdout.as_ref(), payload)?;
            let expected = self
                .owner_active_record
                .as_ref()
                .and_then(|active| active.value["process_custody"]["prebound_digest"].as_str())
                .ok_or_else(|| std::io::Error::other("native_launch_prebound_binding_missing"))?;
            let signer = self
                .launch_signer
                .as_mut()
                .ok_or_else(|| std::io::Error::other("native_launch_signer_missing"))?;
            crate::native_launch::publish(&self.owner_root, birth, expected, &resources, signer)?;
            resources.verify_before_exec(&self.owner_root, spawn.stdout.as_ref(), payload)?;
            if !self.active_matches_owner() {
                return Err(std::io::Error::other(
                    "native_launch_owner_fence_changed_after_record",
                ));
            }
            Ok(())
        };
        let run = supervise::run_flight_child(
            &spawn,
            interrupt,
            handoff.as_ref().map(|held| held.file()),
            context.as_ref().map(|issued| &issued.sealed),
            record_launch,
        );
        let run = match run {
            Ok(run) => run,
            Err(error) => {
                self.stderr_line(&format!("host_admission_descriptor_invalid={error}"));
                outcome.wrapper_exit = write(
                    &guard,
                    self,
                    "awaiting_review",
                    true,
                    "host_admission_descriptor_invalid",
                    78,
                    "[]",
                    None,
                    false,
                    None,
                    &no_timing,
                    None,
                );
                guard.release();
                return outcome;
            }
        };
        drop(spawn);
        #[cfg(test)]
        let run = prejoin_lifecycle_tests::observe_build(run);
        if !run.cleanup_complete()
            && let Some(held) = &self.host_admission
            && let Err(error) = held.unknown("native_child_cleanup_unconfirmed")
        {
            // Failure to publish the held observation never releases the
            // reservation or origin claim; recovery keeps the Active anchor.
            self.stderr_line(&format!("host_admission_hold_record_failed={error}"));
        }
        // Refused at the grant -> spawn edge (begin or the owner fence): the
        // workload never executed and the pre-exec process was reaped, so the
        // original handle closes a still-Reserved grant as NotStarted. A begun
        // (Started) grant is refused by the arbiter and stays with retirement.
        if run.launched.is_none()
            && run.cleanup_complete()
            && let Some(held) = &self.host_admission
            && let Err(error) = held.not_started()
        {
            self.stderr_line(&format!("host_admission_not_started_unrecorded={error}"));
        }
        self.phase.launched = run.launched.map(|sample| sample.mono_ms);
        self.phase.exited = run.exited.map(|sample| sample.mono_ms);
        self.phase.finished = Some(run.finished.mono_ms);
        let capture_finished = if let Some(session) = &mut self.capture_session {
            let result = session.finish_execution(&run);
            self.capture = session.capture.clone();
            result.is_ok()
        } else if let Some(session) = &mut self.docgen_session {
            session.capsule.finish(&session.tool, &run).is_ok()
        } else {
            true
        };
        if run.interrupted_by.is_some() {
            // bash: the signalled singleflight exits through its trap without
            // evidence; the broker closes the interrupted owner.
            guard.release();
            outcome.wrapper_exit = run.exit_code;
            outcome.wait_observed = false;
            outcome.supervised = Some(run);
            return outcome;
        }
        if let Some(error) = &run.spawn_error {
            let mut message = b"kagiroi-broker: ".to_vec();
            message.extend_from_slice(&command[0]);
            message.extend_from_slice(format!(": {error}\n").as_bytes());
            self.stderr.extend_from_slice(&message);
        }
        let timing = timing_v1(&run, timeout);
        let mut duration = (run.finished_epoch_secs - run.started_epoch_secs).max(0);
        let wall_secs = timing.wall_duration_ms.unwrap_or(0) / 1000;
        if wall_secs > duration {
            duration = wall_secs;
        }
        let mut timed_out = run.timed_out;
        let mut timing = timing;
        if let Some(limit) = timeout {
            let grace = 2u64;
            if timing.wall_duration_ms.unwrap_or(0) > ((limit + grace) * 1000) as i64
                || duration > (limit + grace) as i64
            {
                timing.deadline_exceeded = true;
                timed_out = true;
            }
        }
        let command_exit = run.exit_code;
        let (reason, exit, status, blocked) = if !capture_finished {
            (
                if self.docgen_session.is_some() {
                    "docgen_execution_capsule_custody_incomplete"
                } else {
                    "captured_stdout_producer_identity_changed"
                }
                .to_string(),
                74,
                "awaiting_review",
                true,
            )
        } else if timing.clock_discontinuous {
            let (reason, exit) = self.reason("host_clock_discontinuity");
            (reason, exit, "awaiting_review", true)
        } else if timing.host_suspended == Some(true) {
            let (reason, exit) = self.reason("host_suspended");
            (reason, exit, "awaiting_review", true)
        } else if timed_out {
            let reason = self.policy_timeout_reason();
            (
                reason,
                if command_exit == 0 { 124 } else { command_exit },
                "awaiting_review",
                true,
            )
        } else if command_exit == 0 {
            ("not_applicable".to_string(), 0, "done", false)
        } else {
            (
                self.reason("wrapped_command_failed").0,
                command_exit,
                "awaiting_review",
                true,
            )
        };
        outcome.wrapper_exit = write(
            &guard,
            self,
            status,
            blocked,
            &reason,
            exit,
            "[]",
            None,
            timed_out,
            Some(duration),
            &timing,
            Some(command_exit),
        );
        outcome.spawn_failed = false;
        outcome.supervised = Some(run);
        guard.release();
        outcome
    }

    fn policy_timeout_reason(&self) -> String {
        "wrapped_command_timeout".to_string()
    }

    // -----------------------------------------------------------------------
    // Owner publication.

    fn owner_receipt_and_terminal(&mut self, args: ReceiptArgs) -> End {
        let exit = args.exit_code;
        let reason = args.reason.clone();
        let status = args.status.clone();
        let blocked = args.blocked;
        match self.write_unique_receipt(&args) {
            Ok(path) => {
                let (nonce, source, epoch) = (
                    self.owner_nonce.clone(),
                    self.req.source_before.clone(),
                    self.lease_epoch,
                );
                match self.request_terminal(
                    "owner",
                    &status,
                    blocked,
                    &reason,
                    exit,
                    Some(&path),
                    None,
                    epoch,
                    &nonce,
                    &source,
                ) {
                    Ok(_) => End(exit),
                    Err(_) => End(73),
                }
            }
            Err(_) => End(73),
        }
    }

    /// Final publication: intent, lease fence, final source fences, result,
    /// publication, TerminalV2, ActiveV2 retirement.
    fn publish_owner(
        &mut self,
        mut args: ReceiptArgs,
        custody_path: &Path,
        custody_digest: &str,
    ) -> End {
        let roots = self.roots().clone();
        let transition = self.policy().flight.scheduler.transition_wait_ms;
        let deadline = hostproc::monotonic_ms() + transition;
        self.wait.deadline_kind = "bounded_terminal_publication_transition".into();
        self.wait.wait_phase = "owner_terminal_publication_intent".into();
        let intent = match scheduler::acquire_intent(&roots, deadline) {
            LockOutcome::Acquired(intent) => intent,
            _ => {
                let (reason, exit) = self.reason("publication_intent_unavailable");
                args.status = "awaiting_review".into();
                args.blocked = true;
                args.reason = reason;
                args.exit_code = exit;
                args.wait_ms = self.elapsed_ms();
                return self.owner_receipt_and_terminal(args);
            }
        };
        self.wait.wait_phase = "owner_terminal_publication_lock".into();
        let lock = match scheduler::acquire_scheduler_interruptibly(&roots, deadline) {
            LockOutcome::Acquired(lock) => lock,
            _ => {
                drop(intent);
                let (reason, exit) = self.reason("lease_fence_unavailable");
                args.status = "awaiting_review".into();
                args.blocked = true;
                args.reason = reason;
                args.exit_code = exit;
                args.wait_ms = self.elapsed_ms();
                return self.owner_receipt_and_terminal(args);
            }
        };
        drop(intent);
        args.wait_ms = self.elapsed_ms();
        if !self.active_matches_owner() {
            drop(lock);
            let (reason, exit) = self.reason("lease_fence_lost");
            args.status = "awaiting_review".into();
            args.blocked = true;
            args.reason = reason;
            args.exit_code = exit;
            return self.owner_receipt_and_terminal(args);
        }
        if self
            .capture_session
            .as_ref()
            .is_some_and(capture::Session::execution_custody_incomplete)
        {
            args.status = "awaiting_review".into();
            args.blocked = true;
            args.reason = "captured_stdout_execution_capsule_custody_incomplete".into();
            args.exit_code = 74;
            // Publish a request diagnostic only. No owner terminal or active
            // retirement may erase recovery custody of a partial executable.
            let end = self.owner_receipt_and_terminal(args);
            drop(lock);
            return end;
        }
        if self
            .docgen_session
            .as_ref()
            .is_some_and(|s| s.capsule.incomplete())
        {
            args.status = "awaiting_review".into();
            args.blocked = true;
            args.exit_code = 74;
            args.reason = "docgen_execution_capsule_custody_incomplete".into();
            args.source_stable = false;
            let end = self.owner_receipt_and_terminal(args);
            drop(lock);
            return end;
        }
        if args.status == "done"
            && !args.blocked
            && args.exit_code == 0
            && self
                .docgen_session
                .as_ref()
                .is_some_and(|s| !s.recheck(&self.req.git))
        {
            let (reason, exit) = self.reason("docgen_inputs_changed");
            args.status = "awaiting_review".into();
            args.blocked = true;
            args.exit_code = exit;
            args.reason = reason;
            args.source_stable = false;
            args.source_after = sourcegen::source_generation(&self.req.git, &self.req.repo_root)
                .unwrap_or_else(|_| "invalid".into());
        }
        if args.status == "done" && !args.blocked && args.exit_code == 0 {
            let final_source = sourcegen::source_generation(&self.req.git, &self.req.repo_root)
                .unwrap_or_else(|_| "invalid".to_string());
            let fence = if final_source != args.source_after {
                args.source_after = final_source;
                args.source_stable = false;
                Some("source_changed_before_final")
            } else if !self.external_still_matches() {
                Some("external_changed_before_final")
            } else if !self.semantic_still_matches() {
                Some("semantic_changed_before_final")
            } else if !self.guest_inputs_unchanged() {
                Some("qemu_projection_changed_before_final")
            } else if !self.active_matches_owner() {
                Some("lease_fence_lost_before_final")
            } else {
                None
            };
            if let Some(key) = fence {
                let (reason, exit) = self.reason(key);
                args.status = "awaiting_review".into();
                args.blocked = true;
                args.reason = reason;
                args.exit_code = exit;
            }
        }
        if args.status == "done"
            && !args.blocked
            && args.exit_code == 0
            && self.capture_session.is_some()
        {
            let prepared = self.capture_session.as_mut().unwrap().prepare_publication();
            let fresh = sourcegen::source_generation(&self.req.git, &self.req.repo_root)
                .unwrap_or_default();
            if prepared.is_err() || fresh != args.source_after {
                args.status = "awaiting_review".into();
                args.blocked = true;
                args.exit_code = 73;
                args.reason = if fresh != args.source_after {
                    "source_generation_changed_before_final_fence"
                } else {
                    "captured_stdout_transaction_prepare_failed"
                }
                .into();
                if !self.active_matches_owner()
                    || self
                        .capture_session
                        .as_mut()
                        .unwrap()
                        .rollback(custody_digest)
                        .is_err()
                {
                    args.reason = "captured_stdout_transaction_rollback_failed".into();
                    drop(lock);
                    return self.owner_receipt_and_terminal(args);
                }
            }
            self.capture = self.capture_session.as_ref().unwrap().capture.clone();
        }
        if (args.status != "done" || args.blocked || args.exit_code != 0)
            && self.docgen_session.is_some()
        {
            let session = self.docgen_session.as_mut().unwrap();
            session.revoke();
            self.owner.docgen = session.evidence.clone();
            args.source_stable = false;
            if session.publication_incomplete() {
                let end = self.owner_receipt_and_terminal(args);
                drop(lock);
                return end;
            }
        }
        if args.status == "done"
            && !args.blocked
            && args.exit_code == 0
            && self.devcycle_session.is_some()
        {
            if !self
                .devcycle_session
                .as_ref()
                .unwrap()
                .recheck(&self.req.git, &args.source_after)
            {
                args.status = "awaiting_review".into();
                args.blocked = true;
                args.reason = "development_cycle_publication_inputs_changed".into();
                args.exit_code = 78;
            } else {
                let candidate = match self.write_unique_receipt(&args) {
                    Ok(path) => path,
                    Err(end) => return end,
                };
                let Some(active) = self.current_active() else {
                    return End(73);
                };
                let result = self.devcycle_session.as_mut().unwrap().publish_snapshot(
                    &args.source_after,
                    &candidate,
                    &roots.active,
                    &active.digest,
                );
                if let Err(error) = result {
                    let session = self.devcycle_session.as_ref().unwrap();
                    let path = session.report_failure("snapshot", &error).ok();
                    let recover = session.recovery_required;
                    if let Some(path) = path {
                        self.evidence_line(&path);
                    }
                    args.status = "awaiting_review".into();
                    args.blocked = true;
                    args.reason = if error.to_string() == devcycle::snapshot::SIZE_LIMIT {
                        devcycle::snapshot::SIZE_LIMIT
                    } else {
                        "development_cycle_snapshot_publish_failed"
                    }
                    .into();
                    args.exit_code = if recover { 73 } else { 78 };
                    if recover {
                        return self.owner_receipt_and_terminal(args);
                    }
                } else if !self.active_matches_owner()
                    || !self
                        .devcycle_session
                        .as_ref()
                        .unwrap()
                        .recheck(&self.req.git, &args.source_after)
                {
                    args.status = "awaiting_review".into();
                    args.blocked = true;
                    args.reason = "development_cycle_snapshot_final_fence_failed".into();
                    args.exit_code = 73;
                    return self.owner_receipt_and_terminal(args);
                }
            }
        }
        let final_exit = args.exit_code;
        let end = self.publish_owner_chain(&args, custody_path, custody_digest);
        match end {
            Ok(terminal) => {
                drop(lock);
                self.evidence_line(&terminal);
                self.storage_lifecycle();
                End(final_exit)
            }
            Err(end) => {
                if self.capture_session.is_some() {
                    // Preserve ActiveV2 when publication is incomplete. Only
                    // this exact fenced owner may attempt a reversible rollback.
                    if self.active_matches_owner() {
                        let _ = self
                            .capture_session
                            .as_mut()
                            .unwrap()
                            .rollback(custody_digest);
                        self.capture = self.capture_session.as_ref().unwrap().capture.clone();
                    }
                    let mut failed = args;
                    failed.status = "awaiting_review".into();
                    failed.blocked = true;
                    failed.exit_code = end.0;
                    failed.reason = "captured_stdout_publication_incomplete".into();
                    // Diagnostic detail only: the reason and exit stay as is.
                    self.record_publication_failure();
                    let result = self.owner_receipt_and_terminal(failed);
                    drop(lock);
                    result
                } else {
                    drop(lock);
                    end
                }
            }
        }
    }

    /// Publishes one owner stem. The error names the stage it was
    /// attributed to (`publication_failure`); the protocol is unchanged.
    fn publish_reserved(&self, stem: &str, bytes: &[u8]) -> Result<String, Staged> {
        let trace = Trace::default();
        let publications = self.owner_publications().map_err(|error| Staged {
            stage: Stage::OwnerPublications,
            error,
        })?;
        let bindings = publications.bindings();
        let control = self
            .capture_session
            .as_ref()
            .and_then(capture::Session::control_binding);
        // Each fence check records itself when it refuses.
        let fenced = |stage: Stage, check: &dyn Fn() -> std::io::Result<()>| {
            #[cfg(test)]
            crate::publication_failure::test_hook::check(stem, stage)
                .inspect_err(|_| trace.fence_failed(stage))?;
            check().inspect_err(|_| trace.fence_failed(stage))
        };
        publications
            .publish_traced(
                &self.owner_root,
                stem,
                bytes,
                &mut || {
                    fenced(
                        Stage::FenceActiveOwner,
                        &|| match self.active_owner_mismatch() {
                            None => Ok(()),
                            Some(active) => Err(std::io::Error::other(format!(
                                "native_publication_owner_changed (active_v2={active})"
                            ))),
                        },
                    )?;
                    fenced(Stage::FenceGuestPublication, &|| {
                        self.guest_publication_fence()
                    })?;
                    fenced(Stage::FenceCheckNamespace, &|| {
                        bindings.check_namespace(&self.owner_root, control)
                    })
                },
                &|stage| {
                    trace.enter(stage);
                    #[cfg(test)]
                    crate::publication_failure::test_hook::check(stem, stage)?;
                    Ok(())
                },
            )
            .map_err(|error| Staged {
                stage: trace.stage(),
                error,
            })
    }

    /// Keeps the first owner-chain failure (diagnostic only).
    fn note_publication_failure(&mut self, step: Step, stage: Stage, error: &std::io::Error) {
        if self.publication_failure.is_none() {
            self.publication_failure = Some(PublicationFailure::observed(step, stage, error));
        }
    }

    /// Hands the noted failure to the owner's failure receipt, or records
    /// that the chain failed at an untraced point. It never changes the
    /// receipt's status, reason or exit code.
    fn record_publication_failure(&mut self) {
        let failure = self
            .publication_failure
            .clone()
            .unwrap_or_else(PublicationFailure::unattributed);
        self.owner.publication_failure = Some(failure);
    }

    /// result -> publication -> TerminalV2 -> retirement under the lock.
    fn publish_owner_chain(
        &mut self,
        args: &ReceiptArgs,
        custody_path: &Path,
        custody_digest: &str,
    ) -> Result<PathBuf, End> {
        self.note_stop(&args.reason, args.exit_code);
        let owner_root = self.owner_root.clone();
        let result_path = owner_root.join("result.json");
        let publication_path = owner_root.join("publication.json");
        let terminal_path = owner_root.join("terminal.json");
        let snapshot_reference = self
            .devcycle_session
            .as_ref()
            .and_then(|session| session.snapshot.as_ref())
            .map(|snapshot| snapshot.reference(&self.req.repo_root))
            .transpose()
            .map_err(|_| End(73))?;
        if !self.active_matches_owner() {
            return Err(End(73));
        }
        let decision = self
            .devcycle_session
            .as_ref()
            .and_then(|session| {
                session
                    .snapshot
                    .as_ref()
                    .map(|snapshot| (snapshot, &session.context))
            })
            .map(|(snapshot, context)| snapshot.decide(context))
            .transpose()
            .map_err(|_| End(73))?;
        let result_payload = decision
            .as_ref()
            .map_or_else(|| self.render(args), |decision| decision.result.clone());
        if self.containerization.is_some() {
            if args.status == "done" && !args.blocked && args.exit_code == 0 {
                return self.publish_containerization_owner(&result_payload);
            }
            // A normal failing child has never prepared a success plan.
            // Partial plans belong only to stopped-owner failure recovery.
            self.containerization
                .as_ref()
                .unwrap()
                .verify_empty(&owner_root)
                .map_err(|_| End(73))?;
        }
        let result_digest = match self.publish_reserved("result", &result_payload) {
            Ok(digest) => digest,
            Err(staged) => {
                self.note_publication_failure(Step::ResultPublish, staged.stage, &staged.error);
                return Err(End(73));
            }
        };
        let publication = decision.as_ref().map_or_else(
            || {
                evidence::publication(&evidence::Publication {
                    snapshot: snapshot_reference.as_ref(),
                    action_id: &self.action(),
                    source_generation: &args.source_after,
                    epoch: self.lease_epoch,
                    nonce: &self.owner_nonce,
                    result_path: &result_path.to_string_lossy(),
                    result_digest_hex: result_digest.trim_start_matches("sha256:"),
                    terminal_path: &terminal_path.to_string_lossy(),
                    transition: self.owner.source_transition(),
                })
            },
            |decision| decision.publication.clone(),
        );
        // Preserve the result, reservation and Active on every unknown
        // publication outcome. Recovery needs the original signed inode.
        let publication_digest = match self.publish_reserved("publication", &publication) {
            Ok(digest) => digest,
            Err(staged) => {
                self.note_publication_failure(
                    Step::PublicationPublish,
                    staged.stage,
                    &staged.error,
                );
                return Err(End(73));
            }
        };
        let success = args.status == "done" && !args.blocked && args.exit_code == 0;
        let capture_active = if success && self.capture_session.is_some() {
            if let Some(active) = self.active_owner_mismatch() {
                self.note_publication_failure(
                    Step::CaptureActiveRead,
                    Stage::FenceActiveOwner,
                    &std::io::Error::other(format!(
                        "capture_active_owner_changed (active_v2={active})"
                    )),
                );
                return Err(End(73));
            }
            match crate::protected_data::Blob::read(
                &self.roots().active,
                fsio::MAX_RECEIPT_BYTES,
                Some(0o600),
            ) {
                Ok(active) => Some(active),
                Err(error) => {
                    self.note_publication_failure(
                        Step::CaptureActiveRead,
                        Stage::NotApplicable,
                        &error,
                    );
                    return Err(End(73));
                }
            }
        } else {
            None
        };
        let mut commit_failure = None;
        if success && let Some(session) = &mut self.capture_session {
            let active = capture_active.as_ref().unwrap();
            let interrupt = self.req.interrupt;
            let mut fence = || {
                if interrupt.load(std::sync::atomic::Ordering::SeqCst) != 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Interrupted,
                        "capture commit interrupted",
                    ));
                }
                if !active.unchanged() {
                    return Err(std::io::Error::other("capture commit owner changed"));
                }
                Ok(())
            };
            commit_failure = session
                .commit(&result_digest, &publication_digest, &mut fence)
                .err();
        }
        if let Some(error) = commit_failure {
            self.note_publication_failure(Step::CaptureCommit, Stage::NotApplicable, &error);
            return Err(End(73));
        }
        let mut diagnostics = Vec::new();
        if success {
            let replacement = self
                .policy()
                .flight
                .native_replacement_contracts
                .get(&self.req.native_platform)
                .cloned()
                .unwrap_or_default();
            let diagnostic = if self.guest.is_some() {
                match self.guest_diagnostic() {
                    Ok(diagnostic) => diagnostic,
                    Err(error) => {
                        self.note_publication_failure(
                            Step::DiagnosticRender,
                            Stage::NotApplicable,
                            &error,
                        );
                        return Err(End(73));
                    }
                }
            } else {
                evidence::native_diagnostic(&evidence::NativeDiagnostic {
                    platform: &self.req.native_platform,
                    replacement_contract: &replacement,
                    execution_class: &self.req.class,
                    action_id: &self.action(),
                    epoch: self.lease_epoch,
                    nonce: &self.owner_nonce,
                    custody_terminal_path: &custody_path.to_string_lossy(),
                    custody_terminal_digest: custody_digest,
                })
            };
            let path = owner_root.join("native-same-posix-session-diagnostic.json");
            let digest =
                match self.publish_reserved("native-same-posix-session-diagnostic", &diagnostic) {
                    Ok(digest) => digest,
                    Err(staged) => {
                        self.note_publication_failure(
                            Step::DiagnosticPublish,
                            staged.stage,
                            &staged.error,
                        );
                        return Err(End(73));
                    }
                };
            diagnostics.push((path.to_string_lossy().into_owned(), digest));
        }
        let capture_refs = self
            .capture_session
            .as_ref()
            .map(|s| (s.control_reference(), s.capsule_reference()))
            .or_else(|| {
                self.docgen_session.as_ref().map(|s| {
                    (
                        json!({"required":false,"path":"","digest":"","transaction_identity":""}),
                        s.capsule.reference(),
                    )
                })
            });
        let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
            snapshot: snapshot_reference.as_ref(),
            capture_references: capture_refs.as_ref().map(|(a, b)| (a, b)),
            action_id: &self.action(),
            source_generation: &args.source_after,
            epoch: self.lease_epoch,
            nonce: &self.owner_nonce,
            result_path: &result_path.to_string_lossy(),
            result_digest: &result_digest,
            publication_path: &publication_path.to_string_lossy(),
            publication_digest: &publication_digest,
            diagnostics,
            custody_terminal_path: &custody_path.to_string_lossy(),
            custody_terminal_digest: custody_digest,
            status: &args.status,
            blocked: args.blocked,
            reason: &args.reason,
            exit_code: args.exit_code,
        });
        let prebuilt_publication = if success && !self.origin_placed() {
            let preparation = (|| {
                let Some(producer) = &self.prebuilt else {
                    return Ok(None);
                };
                let active = self.prebuilt_publication_active()?;
                let publication = prebuilt::publication::Publication::prepare(
                    producer,
                    &self.req.repo_root,
                    &self.req.source_before,
                    &self.action(),
                    &owner_root,
                    &fsio::sha256_label(&active.bytes),
                    &terminal,
                    &mut || self.prebuilt_publication_fence(&active),
                )?;
                self.prebuilt_publication_fence(&active)?;
                self.prebuilt_publication_active()?;
                Ok(Some(publication))
            })();
            match preparation {
                Ok(publication) => publication,
                Err(error) => {
                    return Err(self.reject_prebuilt_publication(
                        &owner_root,
                        &terminal_path,
                        &error,
                    ));
                }
            }
        } else {
            None
        };
        if let Err(staged) = self.publish_reserved("terminal", &terminal) {
            self.note_publication_failure(Step::TerminalPublish, staged.stage, &staged.error);
            let (reason, exit) = self.reason("terminal_publication_failed");
            let mut failed = args.clone();
            failed.status = "awaiting_review".into();
            failed.blocked = true;
            failed.reason = reason.clone();
            failed.exit_code = exit;
            // Diagnostic detail only: the reason and exit stay as is.
            self.record_publication_failure();
            let receipt = self.write_unique_receipt(&failed)?;
            let (nonce, source, epoch) = (
                self.owner_nonce.clone(),
                self.req.source_before.clone(),
                self.lease_epoch,
            );
            self.request_terminal(
                "owner",
                "awaiting_review",
                true,
                &reason,
                exit,
                Some(&receipt),
                None,
                epoch,
                &nonce,
                &source,
            )?;
            return Err(End(exit));
        }
        self.owner_publications()
            .map_err(|_| End(73))?
            .bindings()
            .verify_closed(&owner_root, success)
            .map_err(|_| End(73))?;
        if let Some(capture) = &self.capture_session {
            capture.verify_unused_control().map_err(|_| End(73))?;
        }

        if success && self.docgen_session.is_some() {
            let committed = self
                .docgen_session
                .as_mut()
                .unwrap()
                .commit(&self.req.git, &self.singleflight_digest);
            if let Err(error) = committed {
                let rejection = json!({"schema":"kagiroi.build_broker.docgen_commit_rejection.v1","contract":docgen::CONTRACT,
                    "blocked":true,"blocking_reason":"docgen_owner_commit_incomplete","exit_code":73,"detail":error.to_string(),
                    "owner_terminal_path":terminal_path,"active_retained":self.active_matches_owner(),
                    "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
                let path = owner_root.join("docgen-commit-rejection.json");
                if fsio::publish_fixed(
                    &path,
                    &path.with_extension("stage.json"),
                    &path.with_extension("write.json"),
                    format!("{}\n", fsio::canonical_json(&rejection)).as_bytes(),
                )
                .is_ok()
                {
                    self.evidence_line(&path);
                }
                return Err(End(73));
            }
        }
        if let Some(publication) = &prebuilt_publication {
            let result = (|| {
                let active = self.prebuilt_publication_active()?;
                publication.finish(&mut || self.prebuilt_publication_fence(&active))?;
                self.prebuilt_publication_active()?;
                Ok(())
            })();
            if let Err(error) = result {
                return Err(self.reject_prebuilt_publication(&owner_root, &terminal_path, &error));
            }
            self.seal_prebuilt_inputs(&terminal_path);
            self.publish_origin_route(&owner_root);
        }
        let active = match self.current_active() {
            Some(active)
                if active.pid == std::process::id() as i64 && active.nonce == self.owner_nonce =>
            {
                active
            }
            _ => return Err(End(73)),
        };
        if self
            .validate_owner_terminal(&active, OwnerPolicy::Current)
            .is_err()
        {
            return Err(End(73));
        }
        let mut retired_writer = None;
        let mut history_publication = None;
        if success && let Some(session) = &self.devcycle_session {
            let finalized = session.finalize(&self.roots().flights, &terminal_path, &mut || {
                if self.req.interrupt.load(std::sync::atomic::Ordering::SeqCst) != 0
                    || !self.active_matches_owner()
                {
                    return Err(std::io::Error::other(
                        "development_history_owner_changed_or_interrupted",
                    ));
                }
                Ok(())
            });
            match finalized {
                Ok(proof) => history_publication = proof,
                Err(error) => {
                    let path = session.report_failure("history-binding", &error).ok();
                    if let Some(path) = path {
                        self.evidence_line(&path);
                    }
                    return Err(End(73));
                }
            }
            if self
                .validate_owner_terminal(&active, OwnerPolicy::Current)
                .is_err()
            {
                return Err(End(73));
            }
            if let Some(decision) = &decision {
                let bundle = devcycle::history::validate_bundle(
                    &self.req.repo_root,
                    &self.roots().flights,
                    &terminal_path,
                )
                .map_err(|_| End(73))?;
                retired_writer = Some(
                    decision
                        .retire(&session.context, &active, &bundle, &mut || {
                            if let Some(history) = &history_publication {
                                history.require_current_closed()?;
                            }
                            if self.req.interrupt.load(std::sync::atomic::Ordering::SeqCst) != 0
                                || !self.active_matches_owner()
                                || self
                                    .validate_owner_terminal(&active, OwnerPolicy::Current)
                                    .is_err()
                            {
                                return Err(std::io::Error::other(
                                    "development_retirement_owner_changed_or_interrupted",
                                ));
                            }
                            Ok(())
                        })
                        .map_err(|_| End(73))?,
                );
            }
        }
        if let (Some(session), Some(retired)) = (&mut self.devcycle_session, &retired_writer) {
            session.writer_retired(retired).map_err(|_| End(73))?;
        }
        if let Some(retired) = &retired_writer {
            retired.require_current_closed().map_err(|_| End(73))?;
        }
        if let Some(history) = &history_publication {
            history.require_current_closed().map_err(|_| End(73))?;
        }
        self.retire_closed_owner(self.roots(), &active, OwnerPolicy::Current)
            .map_err(|_| End(73))?;
        self.owner_active = false;
        // A failed cycle may still have a managed child. Until Active retires
        // its original writer is evidence for the recovery reader.
        if let Some(session) = &mut self.devcycle_session {
            session.release_writer().map_err(|_| End(73))?;
        }
        Ok(terminal_path)
    }

    /// The exact C1 plan fixes every byte before result publication. Normal
    /// generic/capture/prebuilt publication order stays unchanged.
    fn publish_containerization_owner(&mut self, result: &[u8]) -> Result<PathBuf, End> {
        let binding = self.containerization.as_ref().ok_or(End(73))?.clone();
        let mut signer = self.containerization_signer.take().ok_or(End(73))?;
        let outcome = (|| -> std::io::Result<PathBuf> {
            if self.capture_session.is_some()
                || self.docgen_session.is_some()
                || self.devcycle_session.is_some()
                || self.prebuilt.is_some()
            {
                return Err(std::io::Error::other(
                    "containerization_producer_lane_conflict",
                ));
            }
            let frozen = self.prebuilt_publication_active()?;
            let active = self
                .current_active()
                .filter(|active| active.payload == frozen.bytes)
                .ok_or_else(|| std::io::Error::other("containerization_producer_active_changed"))?;
            let mut fence = || self.prebuilt_publication_fence(&frozen);
            let publication = crate::containerization_producer::publication::Publication::prepare(
                &self.roots().active,
                &active,
                &binding,
                result,
                &mut signer,
                &mut fence,
            )?;
            publication.finish(&mut fence)?;
            self.prebuilt_publication_active()?;
            self.publications
                .as_ref()
                .ok_or_else(|| {
                    std::io::Error::other("containerization_producer_publications_missing")
                })?
                .bindings()
                .verify_closed(&self.owner_root, true)?;
            self.validate_owner_terminal(&active, OwnerPolicy::Current)
                .map_err(|_| {
                    std::io::Error::other("containerization_producer_completion_invalid")
                })?;
            publication.require_closed()?;
            fence()?;
            self.retire_closed_owner(self.roots(), &active, OwnerPolicy::Current)
                .map_err(|_| {
                    std::io::Error::other("containerization_producer_retirement_failed")
                })?;
            Ok(active.terminal_path)
        })();
        match outcome {
            Ok(path) => {
                self.owner_active = false;
                Ok(path)
            }
            Err(error) => {
                let value = json!({"schema":"kagiroi.build_broker.containerization_producer_rejection.v1",
                    "action_id":self.action(),"lease_epoch":self.lease_epoch,"owner_nonce":self.owner_nonce,
                    "blocking_reason":"containerization_producer_publication_incomplete","blocked":true,"exit_code":73,
                    "detail":error.to_string(),"active_retained":self.active_matches_owner(),
                    "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
                let path = self
                    .owner_root
                    .join("containerization-producer-rejection.json");
                if fsio::publish_fixed(
                    &path,
                    &self
                        .owner_root
                        .join(".containerization-producer-rejection.stage.json"),
                    &self
                        .owner_root
                        .join(".containerization-producer-rejection.write.json"),
                    &crate::protected_data::encode(&value),
                )
                .is_ok()
                {
                    self.evidence_line(&path);
                }
                Err(End(73))
            }
        }
    }

    /// PrebuiltXtaskProducerInputsV1: after the v1 materialization is
    /// complete, and while still the active owner (every publication step is
    /// fenced on the Active record), require every toolchain file observed
    /// before the child to be unchanged and seal the observation beside the
    /// owner terminal. The v1 producer stands either way; a refusal is printed
    /// and seals nothing.
    fn seal_prebuilt_inputs(&mut self, terminal_path: &Path) {
        let sealed = (|| -> Result<PathBuf, String> {
            let profile = self
                .prebuilt
                .as_ref()
                .map(|producer| producer.profile)
                .ok_or("prebuilt_inputs_without_producer")?;
            let observed = match &self.prebuilt_inputs {
                Some(Ok(observed)) => observed,
                Some(Err(reason)) => return Err(reason.clone()),
                None => return Err("prebuilt_inputs_not_observed".into()),
            };
            prebuilt::inputs::recheck(observed)?;
            let active = self
                .prebuilt_publication_active()
                .map_err(|error| format!("prebuilt_inputs_owner_changed:{error}"))?;
            prebuilt::inputs::seal(
                &self.req.repo_root,
                terminal_path,
                profile,
                observed.toolchain(),
                &mut || self.prebuilt_publication_fence(&active),
            )
            .map_err(|error| format!("prebuilt_inputs_seal_failed:{error}"))
        })();
        if let Err(reason) = sealed {
            self.stderr_line(&format!("prebuilt_inputs_not_sealed={reason}"));
        }
    }

    fn origin_placed(&self) -> bool {
        matches!(
            self.origin_decision,
            Some(prebuilt::route::Decision::Placed(_))
        )
    }

    /// PrebuiltXtaskOriginRouteV1 before the child, under this owner: place
    /// the published origin of the key (no child then runs), claim a missing
    /// key, or refuse with the typed reason and build as v1. A placement whose
    /// route record cannot be sealed is retired again and the child builds.
    fn decide_origin_route(&mut self) {
        let Some(planned) = self.origin_plan.clone() else {
            return;
        };
        let owner = prebuilt::origin::LocalOwner {
            lease_epoch: self.lease_epoch,
            owner_nonce: self.owner_nonce.clone(),
        };
        let owner_root = self.owner_root.clone();
        let decided = match self.prebuilt_publication_active() {
            Ok(active) => prebuilt::route::decide(
                &planned,
                &self.req.repo_root,
                &owner_root,
                &owner,
                &self.child_env,
                &self.req.git,
                &mut || self.prebuilt_publication_fence(&active),
            ),
            Err(error) => prebuilt::route::Decided {
                decision: prebuilt::route::Decision::Refused(format!(
                    "prebuilt_origin_route_owner_unavailable:{error}"
                )),
                elapsed_ms: 0,
            },
        };
        let mut decision = decided.decision;
        let mut place_ms = decided.elapsed_ms;
        if matches!(decision, prebuilt::route::Decision::Miss { .. }) {
            // Another producer may be building the same inputs right now.
            if let Some(joined) = self.join_origin(&planned, &owner_root, &owner) {
                decision = joined.decision;
                place_ms = joined.elapsed_ms;
            }
        }
        if let prebuilt::route::Decision::Placed(placed) = &decision {
            let mut value = prebuilt::route::record(
                None,
                Some(&planned),
                prebuilt::route::PLACED,
                prebuilt::route::placed_value(placed, place_ms),
            );
            if let Some(join) = &self.origin_join {
                value["join"] = join.clone();
            }
            let sealed = self.prebuilt_publication_active().and_then(|active| {
                prebuilt::route::seal(&owner_root, &value, &mut || {
                    self.prebuilt_publication_fence(&active)
                })
            });
            if let Err(error) = sealed {
                let undone =
                    prebuilt::placement::retire_placement(&self.req.repo_root, planned.profile)
                        .map(|_| "retired")
                        .unwrap_or("retire_failed");
                decision = prebuilt::route::Decision::Refused(format!(
                    "prebuilt_origin_route_record_unsealed:{undone}:{error}"
                ));
            }
        }
        let line = match &decision {
            prebuilt::route::Decision::Placed(placed) => {
                format!("{}:{}", prebuilt::route::PLACED, placed.origin.key)
            }
            prebuilt::route::Decision::Miss { compared } => format!("miss:{compared}"),
            prebuilt::route::Decision::Refused(reason) => {
                format!("{}:{reason}", prebuilt::route::BUILT_REFUSED)
            }
        };
        self.stderr_line(&format!("prebuilt_origin_route={line}"));
        self.origin_decision = Some(decision);
    }

    /// PrebuiltXtaskOriginPrejoinV1 after a missed route check: forms the
    /// pre-build key (`cargo metadata` graph and the hashed inputs) and joins
    /// a producer already building it, or claims it. `Some` when the route
    /// check after joining decided (placed or refused); `None` when this
    /// owner builds (holding the in-flight claim, or without one with the
    /// typed reason). The join record goes into the route record.
    fn join_origin(
        &mut self,
        planned: &prebuilt::route::Planned,
        owner_root: &Path,
        local: &prebuilt::origin::LocalOwner,
    ) -> Option<prebuilt::route::Decided> {
        use prebuilt::prejoin;
        let started = hostproc::monotonic_ms();
        let root = self.req.repo_root.clone();
        let observed_owner = match self.owner_active_record.clone() {
            Some(owner) => owner,
            None => {
                self.origin_stop = Some(OriginStop::Reason(
                    "prebuilt_origin_observation_owner_missing".into(),
                ));
                return None;
            }
        };
        let observation_fence = match self.prebuilt_publication_active() {
            Ok(active) => active,
            Err(error) => {
                self.origin_stop = Some(OriginStop::Reason(format!(
                    "prebuilt_origin_observation_fence_failed:{error}"
                )));
                return None;
            }
        };
        if let Err(error) = prejoin::begin_observation(&observed_owner, &mut || {
            self.prebuilt_publication_fence(&observation_fence)
        }) {
            self.origin_stop = Some(OriginStop::Reason(format!(
                "prebuilt_origin_observation_intent_failed:{error}"
            )));
            return None;
        }
        let metadata = prejoin::observe_graph(
            &root,
            &planned.store,
            &self.child_env,
            self.req.interrupt,
            planned.profile,
        );
        if let Err(error) = prejoin::record_observation(&observed_owner, &metadata, &mut || {
            self.prebuilt_publication_fence(&observation_fence)
        }) {
            self.origin_stop = Some(OriginStop::DiscoveryStopped {
                reason: format!("prebuilt_origin_observation_not_saved:{error}"),
                end_unknown: true,
            });
            return None;
        }
        let graph_ms = hostproc::monotonic_ms().saturating_sub(started);
        let packages = match metadata {
            prejoin::Metadata::Graph { packages } => Ok(packages),
            prejoin::Metadata::Failed(reason) => Err(reason),
            prejoin::Metadata::EndUnknown { reason, run } => {
                self.origin_stop = Some(OriginStop::MetadataEndUnknown {
                    reason: reason.clone(),
                    run,
                });
                return self.join_record(prejoin::stopped_record(&reason), graph_ms, graph_ms);
            }
            prejoin::Metadata::Interrupted { run } => {
                self.origin_stop = Some(OriginStop::MetadataInterrupted { run });
                return self.join_record(
                    prejoin::stopped_record("prebuilt_origin_join_metadata_interrupted"),
                    graph_ms,
                    graph_ms,
                );
            }
            prejoin::Metadata::DiscoveryStopped {
                reason,
                end_unknown,
                ..
            } => {
                self.origin_stop = Some(OriginStop::DiscoveryStopped {
                    reason: reason.clone(),
                    end_unknown,
                });
                return self.join_record(prejoin::stopped_record(&reason), graph_ms, graph_ms);
            }
        };
        let prekey = packages.and_then(|packages| {
            prejoin::prekey(planned, &root, &packages, &self.child_env, &self.req.git)
        });
        let prekey_ms = hostproc::monotonic_ms().saturating_sub(started);
        let owner = prejoin::Owner::current(self.lease_epoch, &self.owner_nonce, &root);
        // Managed builds claim the key before asking for host RAM.
        let reserving = fsio::lexists(&root.join(crate::host_admission::CONFIG_PATH));
        let deadline_epoch_ms = self.flight_deadline_epoch_ms();
        let active = self
            .prebuilt_publication_active()
            .map_err(|error| format!("prebuilt_origin_join_owner_unavailable:{error}"));
        let record;
        let mut decided = None;
        match (prekey, owner, active) {
            (Ok(prekey), Ok(owner), Ok(active)) => {
                let claimant = prejoin::Claimant {
                    owner,
                    reserving,
                    deadline_epoch_ms,
                };
                let joined = prejoin::join(
                    &planned.store,
                    &prekey,
                    &claimant,
                    &prejoin::Wait::for_flight(deadline_epoch_ms),
                    &mut || {
                        prebuilt::route::decide(
                            planned,
                            &root,
                            owner_root,
                            local,
                            &self.child_env,
                            &self.req.git,
                            &mut || self.prebuilt_publication_fence(&active),
                        )
                    },
                    &|| self.prebuilt_publication_fence(&active).is_err(),
                );
                record = joined.record().clone();
                match joined {
                    prejoin::Joined::Build { claim, .. } => {
                        self.record_origin_build_claim(&planned.store, claim, &active);
                    }
                    prejoin::Joined::Decided { decided: d, .. } => decided = Some(d),
                    prejoin::Joined::Solo { .. } => self.stop_if_owner_changed(&active),
                    prejoin::Joined::Stop { reason, .. } => {
                        self.origin_stop = Some(OriginStop::Reason(reason));
                    }
                }
            }
            // Only confirmed metadata/prekey failure may proceed alone, and
            // only while this flight still owns the checkout.
            (Err(reason), Ok(_), Ok(active)) => {
                record = prejoin::unjoined(&reason, None);
                self.stop_if_owner_changed(&active);
            }
            (_, Err(reason), _) | (_, _, Err(reason)) => {
                self.origin_stop = Some(OriginStop::Reason(reason.clone()));
                record = prejoin::stopped_record(&reason);
            }
        }
        self.join_record(record, graph_ms, prekey_ms);
        decided
    }

    /// A flight that builds without a shared claim still has to own the
    /// checkout.
    fn stop_if_owner_changed(&mut self, active: &crate::protected_data::Blob) {
        if let Err(error) = self.prebuilt_publication_fence(active) {
            self.origin_stop = Some(OriginStop::Reason(format!(
                "prebuilt_origin_join_owner_changed:{error}"
            )));
        }
    }

    /// Records the claim under this flight's ActiveV2 owner, so supervision
    /// and recovery can retire it.
    fn record_origin_build_claim(
        &mut self,
        store: &Path,
        claim: prebuilt::prejoin::Claim,
        active: &crate::protected_data::Blob,
    ) {
        use prebuilt::prejoin;
        self.origin_claim = Some((store.to_path_buf(), claim.clone()));
        let recorded = self
            .owner_active_record
            .as_ref()
            .ok_or_else(|| std::io::Error::other("prejoin_claim_active_missing"))
            .and_then(|owner| {
                prejoin::record_claim(store, &claim, &self.req.repo_root, owner, &mut || {
                    self.prebuilt_publication_fence(active)
                })
            });
        if let Err(error) = recorded {
            // No producer child or heavy reservation has started here. A
            // later unknown end must instead retain this exact claim.
            let reason = format!("prebuilt_origin_join_claim_record_failed:{error}");
            self.finish_origin_claim(
                prejoin::FAILED,
                json!({"reason":reason,"build_started":false}),
            );
            self.origin_stop = Some(OriginStop::Reason(reason));
        }
    }

    /// Keeps the join record (and says what it was) for the route record.
    fn join_record(
        &mut self,
        mut record: Value,
        graph_ms: u64,
        prekey_ms: u64,
    ) -> Option<prebuilt::route::Decided> {
        record["graph_ms"] = json!(graph_ms);
        record["prekey_ms"] = json!(prekey_ms);
        let line = match record["reason"].as_str() {
            Some(reason) => format!("{}:{reason}", record["outcome"].as_str().unwrap_or("")),
            None => record["outcome"].as_str().unwrap_or("").to_string(),
        };
        self.stderr_line(&format!("prebuilt_origin_join={line}"));
        self.origin_join = Some(record);
        None
    }

    /// The wall-clock deadline of this flight (its timeout from the request's
    /// start), `None` without one.
    fn flight_deadline_epoch_ms(&self) -> Option<u64> {
        let seconds = self.req.timeout_secs?;
        let elapsed = hostproc::monotonic_ms().saturating_sub(self.req.request_started_mono_ms);
        Some(
            hostproc::epoch_ms()
                .saturating_sub(elapsed)
                .saturating_add(seconds.saturating_mul(1000)),
        )
    }

    /// A producer whose join phase stopped it ends before its child: its
    /// interrupt closes it as the flight's own interruption; otherwise it is
    /// blocked with the typed reason, and the `cargo metadata` run that
    /// decided it is sealed beside its artifacts. Nothing is reserved and no
    /// build starts.
    fn stop_before_child(&mut self, stop: OriginStop) -> End {
        let source = self.req.source_before.clone();
        match stop {
            OriginStop::Reason(reason) => self.terminalize_failure(&reason, 75, &source, true),
            OriginStop::MetadataInterrupted { run } => {
                if let Some(signal) = self.interrupted().or(run.interrupted_by) {
                    self.interrupted_owner(signal, None)
                } else {
                    self.terminalize_failure(
                        "prebuilt_origin_join_metadata_interrupted",
                        75,
                        &source,
                        true,
                    )
                }
            }
            OriginStop::MetadataEndUnknown { reason, run } => {
                debug_assert!(!run.cleanup_complete() || (run.spawned && run.exited.is_none()));
                // Keep Active and the sealed auxiliary intent/outcome. It
                // cannot be retired as a never-launched producer workload.
                self.preflight_rejection(&reason, 75)
            }
            OriginStop::DiscoveryStopped {
                reason,
                end_unknown,
            } => {
                if end_unknown {
                    self.preflight_rejection(&reason, 75)
                } else {
                    self.terminalize_failure(&reason, 75, &source, true)
                }
            }
        }
    }

    /// Only an actual build waits for host RAM. A placement needs no new
    /// admission and a joiner holds no reservation while it waits.
    fn acquire_host_admission(&mut self, scope: &str) -> Option<String> {
        use kagiroi_host_admission::managed::Phase;
        if self.origin_placed() {
            return None;
        }
        let configured = self
            .admission_requirement
            .as_ref()
            .is_some_and(|r| r.required());
        if self
            .admission_requirement
            .as_ref()
            .is_none_or(|r| r.unchanged().is_err())
        {
            return Some("host_admission_requirement_changed".into());
        }
        let controller_build = self
            .prebuilt
            .as_ref()
            .is_some_and(|p| p.profile.tool() == prebuilt::ToolKind::DevController);
        let controller_execution = self
            .req
            .command
            .iter()
            .any(|a| a == b"kagiroi_dev_controller" || a.ends_with(b"/kagiroi-dev-controller"));
        if !configured {
            // Never silently run an older checkout's producer without its
            // creator's RAM limit. A managed checkout already uses the ledger.
            if self.prebuilt.is_some()
                && !matches!(fs::symlink_metadata(self.req.repo_root.join(LEGACY_PRODUCER_GATE)),
                             Err(error) if error.kind() == std::io::ErrorKind::NotFound)
            {
                let reason = "host_admission_legacy_producer_config_required";
                self.finish_origin_claim(prebuilt::prejoin::FAILED, json!({"reason": reason}));
                return Some(reason.into());
            }
            return (controller_build || controller_execution)
                .then(|| "host_admission_controller_config_required".into());
        }
        let active = match self.owner_active_record.as_ref() {
            Some(active) => active,
            None => return Some("host_admission_original_owner_missing".into()),
        };
        let Some(timeout) = self.req.timeout_secs else {
            return Some("host_admission_bounded_timeout_required".into());
        };
        let end = self
            .req
            .request_started_mono_ms
            .saturating_add(timeout.saturating_mul(1000));
        let remaining = end.saturating_sub(hostproc::monotonic_ms());
        if remaining == 0 {
            return Some("host_admission_flight_deadline".into());
        }
        let phase = if self.prebuilt.is_some() {
            Phase::ProducerBuild
        } else if self.devcycle_session.is_some() {
            Phase::DevelopmentCycle
        } else if lanes::staged_gate_planner(&self.req.command) {
            Phase::HostGate
        } else if self.guest.is_some() {
            Phase::LiveTarget
        } else if self
            .req
            .command
            .first()
            .is_some_and(|a| crate::command::basename(a) == b"cargo")
        {
            Phase::CargoGate
        } else {
            Phase::HostGate
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(remaining);
        let result = {
            let longest = self
                .admission_requirement
                .as_ref()
                .and_then(|r| r.ram_config())
                .map_or(remaining, |ram| remaining.min(ram.admission_wait_ms));
            let _notices = Waiting::start(waiting::memory(), hostproc::monotonic_ms() + longest);
            crate::host_admission::OwnerAdmission::acquire(
                &self.req.repo_root,
                &self.roots().active,
                active,
                scope,
                phase,
                self.req.interrupt,
                deadline,
            )
        };
        match result {
            Ok(held) => {
                self.host_admission = Some(held);
                // Preserve CLAIMED -> BUILDING before any fork. Death after a
                // pre-exec child exists must never permit PID-only takeover.
                self.origin_claim.as_ref().and_then(|(store, claim)| {
                    match prebuilt::prejoin::started(store, claim) {
                        Ok(true) => None,
                        Ok(false) => Some("prebuilt_origin_join_claim_not_current".into()),
                        Err(error) => Some(format!(
                            "prebuilt_origin_join_claim_unreadable:{}",
                            error.reason()
                        )),
                    }
                })
            }
            Err(error) => Some(format!("host_admission_refused:{error}")),
        }
    }

    /// Records the terminal state of this owner's in-flight claim, once, and
    /// only while the claim is still the key's (a takeover fences it).
    fn finish_origin_claim(&mut self, state: &'static str, detail: Value) -> Option<Value> {
        let (store, claim) = self.origin_claim.take()?;
        let recorded = prebuilt::prejoin::finish(&store, &claim, state, detail);
        let value = match &recorded {
            Ok(true) => json!({"state": state, "recorded": true}),
            Ok(false) => {
                json!({"state": state, "recorded": false, "reason": "prebuilt_origin_join_claim_superseded"})
            }
            Err(error) => json!({"state": state, "recorded": false, "reason": error.reason()}),
        };
        if !matches!(recorded, Ok(true)) {
            self.stderr_line(&format!("prebuilt_origin_join_claim_not_finished={value}"));
        }
        Some(value)
    }

    /// After a successful v1 producer of an opted-in checkout has sealed its
    /// materialization and inputs: publish the claimed key, and record the
    /// route (published, hit, conflict, superseded, refused or unrouted) in
    /// the owner directory. Failures here leave the v1 producer unchanged.
    fn publish_origin_route(&mut self, owner_root: &Path) {
        use prebuilt::route;
        let (route_name, detail, planned) = match (&self.origin_decision, &self.origin_unrouted) {
            (Some(route::Decision::Miss { .. }), _) => {
                let Some(planned) = self.origin_plan.clone() else {
                    return;
                };
                let (name, detail) = route::publish(
                    &planned,
                    &self.req.repo_root,
                    &self.child_env,
                    &self.req.git,
                );
                (name, detail, Some(planned))
            }
            (Some(route::Decision::Refused(reason)), _) => (
                route::BUILT_REFUSED,
                json!({"reason": reason}),
                self.origin_plan.clone(),
            ),
            (None, Some(reason)) => (route::UNROUTED, json!({"reason": reason}), None),
            _ => return,
        };
        // The in-flight claim this owner built under: published (its waiters
        // place after their exact check), unshareable (they build on their
        // own) or failed (exactly one of them takes over).
        let state = match route_name {
            route::PUBLISHED | route::PUBLISHED_HIT => prebuilt::prejoin::PUBLISHED,
            route::UNSHAREABLE => prebuilt::prejoin::UNSHAREABLE,
            _ => prebuilt::prejoin::FAILED,
        };
        let terminal = self.finish_origin_claim(
            state,
            json!({"route": route_name, "reason": detail["reason"], "key": detail["key"]}),
        );
        let store = route::config(&self.req.repo_root).ok().flatten();
        let mut value = route::record(store.as_deref(), planned.as_ref(), route_name, detail);
        if let Some(join) = &self.origin_join {
            value["join"] = join.clone();
            if let Some(terminal) = terminal {
                value["join"]["terminal"] = terminal;
            }
        }
        let sealed = self.prebuilt_publication_active().and_then(|active| {
            route::seal(owner_root, &value, &mut || {
                self.prebuilt_publication_fence(&active)
            })
        });
        let outcome = value["detail"]["reason"]
            .as_str()
            .map(|reason| format!("{route_name}:{reason}"))
            .unwrap_or_else(|| route_name.to_string());
        self.stderr_line(&format!("prebuilt_origin_route={outcome}"));
        if let Err(error) = sealed {
            self.stderr_line(&format!("prebuilt_origin_route_not_recorded={error}"));
        }
    }

    fn prebuilt_publication_fence(
        &self,
        active: &crate::protected_data::Blob,
    ) -> std::io::Result<()> {
        if self.req.interrupt.load(std::sync::atomic::Ordering::SeqCst) != 0 || !active.unchanged()
        {
            return Err(std::io::Error::other(
                "prebuilt_publication_owner_changed_or_interrupted",
            ));
        }
        Ok(())
    }

    fn prebuilt_publication_active(&self) -> std::io::Result<crate::protected_data::Blob> {
        if !self.active_matches_owner()
            || sourcegen::source_generation(&self.req.git, &self.req.repo_root)
                .ok()
                .as_deref()
                != Some(self.req.source_before.as_str())
        {
            return Err(std::io::Error::other(
                "prebuilt_producer_source_or_owner_changed",
            ));
        }
        let active = crate::protected_data::Blob::read(
            &self.roots().active,
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        self.prebuilt_publication_fence(&active)?;
        Ok(active)
    }

    fn reject_prebuilt_publication(
        &mut self,
        owner_root: &Path,
        terminal_path: &Path,
        error: &std::io::Error,
    ) -> End {
        // Preserve the compile evidence and ActiveV2. Recovery requires the
        // original durable plan; a joiner cannot infer a replacement stamp.
        let rejection = json!({"schema":"kagiroi.build_broker.prebuilt_materialization_rejection.v1","contract":"KagiroiBrokerPrebuiltMaterializationRejectionV1","action_id":self.action(),"lease_epoch":self.lease_epoch,"owner_nonce":self.owner_nonce,"execution_class":self.req.class,"blocked":true,"blocking_reason":"prebuilt_xtask_materialization_not_complete_or_current","exit_code":73,"error_kind":format!("{:?}",error.kind()),"os_error":error.raw_os_error(),"detail":error.to_string(),"owner_terminal_path":terminal_path,"active_retained":self.active_matches_owner(),"materialization_complete":false,"role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
        let path = owner_root.join("prebuilt-materialization-rejection.json");
        let payload = format!("{}\n", fsio::canonical_json(&rejection));
        if fsio::publish_fixed(
            &path,
            &owner_root.join(".prebuilt-rejection.stage.json"),
            &owner_root.join(".prebuilt-rejection.write.json"),
            payload.as_bytes(),
        )
        .is_ok()
        {
            self.evidence_line(&path);
        }
        End(73)
    }

    /// `terminalize_current_owner_failure`.
    fn terminalize_failure(
        &mut self,
        reason: &str,
        exit: i32,
        observed_source: &str,
        observed_stable: bool,
    ) -> End {
        let custody = match self.write_supervision_terminal(None, "process_custody_owner_terminal")
        {
            Ok(value) => value,
            Err(end) => return end,
        };
        let roots = self.roots().clone();
        let transition = self.policy().flight.scheduler.transition_wait_ms;
        let deadline = hostproc::monotonic_ms() + transition;
        self.wait.deadline_kind = "bounded_owner_failure_terminalization".into();
        self.wait.wait_phase = "owner_failure_terminal_publication_intent".into();
        let LockOutcome::Acquired(intent) = scheduler::acquire_intent(&roots, deadline) else {
            return End(73);
        };
        self.wait.wait_phase = "owner_failure_terminal_publication_lock".into();
        let LockOutcome::Acquired(lock) =
            scheduler::acquire_scheduler_interruptibly(&roots, deadline)
        else {
            return End(73);
        };
        drop(intent);
        if !self.active_matches_owner() {
            drop(lock);
            return End(73);
        }
        let mut args = self.receipt_args("owner", "awaiting_review", true, reason, exit);
        args.source_after = observed_source.to_string();
        args.source_stable = observed_stable;
        let end = self.publish_owner_chain(&args, &custody.0, &custody.1);
        drop(lock);
        match end {
            Ok(terminal) => {
                self.evidence_line(&terminal);
                End(exit)
            }
            Err(end) => end,
        }
    }

    /// The owner path of a managed signal (`publish_signal_owned_interrupted_receipt`).
    fn interrupted_owner(
        &mut self,
        signal: i32,
        supervised: Option<&supervise::Supervised>,
    ) -> End {
        let custody =
            match self.write_supervision_terminal(supervised, "process_custody_broker_signal") {
                Ok(value) => value,
                Err(end) => return end,
            };
        let roots = self.roots().clone();
        let LockOutcome::Acquired(lock) =
            scheduler::acquire_scheduler_interruptibly(&roots, hostproc::monotonic_ms() + 2000)
        else {
            return End(crate::signals::exit_code(signal));
        };
        let exit = crate::signals::exit_code(signal);
        if !self.active_matches_owner() {
            drop(lock);
            return End(exit);
        }
        let (reason, _) = self.reason("interrupted");
        let mut args = self.receipt_args("owner", "awaiting_review", true, &reason, exit);
        args.source_stable = true;
        let end = self.publish_owner_chain(&args, &custody.0, &custody.1);
        drop(lock);
        match end {
            Ok(terminal) => {
                self.evidence_line(&terminal);
                End(exit)
            }
            Err(end) => end,
        }
    }

    /// StorageLifecycleV1 flight-end maintenance (opt-in by machine config).
    /// It runs on the host outside any candidate isolation, so only the
    /// helper closure committed at HEAD, unchanged in the index and the
    /// working tree, and from a private copy of the HEAD blobs; anything else
    /// is skipped with a typed stderr diagnostic (`storage_helper`).
    fn storage_lifecycle(&mut self) {
        if !flight_end_maintenance_opted_in(&self.req.class, &self.req.repo_root) {
            return;
        }
        let copy = match storage_helper::prepare(
            &self.req.git,
            &self.req.repo_root,
            &std::env::temp_dir(),
        ) {
            Ok(copy) => copy,
            Err(refusal) => {
                self.stderr_line(&refusal.diagnostic());
                return;
            }
        };
        let scrub = &self.policy().environment.helper_python_scrub_unset;
        let mut command = std::process::Command::new(&self.req.python);
        command.env_clear();
        for (name, value) in &self.projection_env {
            if !scrub.iter().any(|item| item.as_bytes() == name.as_slice()) {
                command.env(
                    std::ffi::OsString::from(std::ffi::OsStr::from_bytes(name)),
                    std::ffi::OsString::from(std::ffi::OsStr::from_bytes(value)),
                );
            }
        }
        let _ = command
            .args(["-I", "-S"])
            .arg(copy.helper())
            .args(["maintain", "--source"])
            .arg(&self.req.repo_root)
            .args(["--trigger", "flight-end"])
            .current_dir(&self.req.repo_root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        // The private copy is removed once the helper has exited.
        drop(copy);
    }
}

/// Whether the flight-end storage maintenance starts: only for an
/// authority-free flight whose checkout opted in with a regular `auto.json`,
/// or that is a lane whose creator opted in (`lane_creator_opted_in`). A
/// contained or guest flight never runs it; the exit status is unaffected.
/// Starting is not what may run: `storage_lifecycle` runs the helper only
/// through `storage_helper::prepare`, whichever condition admitted it.
pub(crate) fn flight_end_maintenance_opted_in(class: &str, repo_root: &Path) -> bool {
    let config = repo_root.join(STORAGE_AUTO_CONFIG);
    class == "authority-free-local-diagnostic"
        && (fs::symlink_metadata(config).is_ok_and(|metadata| metadata.is_file())
            || lane_creator_opted_in(repo_root))
}

const LEGACY_PRODUCER_GATE: &str = ".git/kagiroi/xtask-producer-gate";
const STORAGE_AUTO_CONFIG: &str = ".git/kagiroi/storage-lifecycle/auto.json";

/// Whether this checkout is a lane whose creator opted in. The lanes under a
/// workspace root are reclaimed by the checkout that created them, with its
/// own configuration; that reclaim only starts at the end of a flight, and
/// once work happens in lanes the creator has none. The helper is therefore
/// started for such a lane even when the lane has no configuration of its
/// own: it does nothing for the lane and gives the creator its turn. Whether
/// and what the creator reclaims stays the creator's helper's decision.
fn lane_creator_opted_in(repo_root: &Path) -> bool {
    let manifest = repo_root.join(".git/kagiroi/parallel-workspace.json");
    // Any read refusal is "not opted in": the helper is then not started.
    let Some(value) = fsio::stable_read(&manifest, 1 << 20, &[1], None)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return false;
    };
    let (Some(workspace), Some(creator)) = (
        value["workspace"].as_str(),
        value["source_repository"].as_str(),
    ) else {
        return false;
    };
    let creator = Path::new(creator);
    Path::new(workspace) == repo_root
        && creator.is_absolute()
        && creator != repo_root
        && fs::symlink_metadata(creator.join(STORAGE_AUTO_CONFIG))
            .is_ok_and(|metadata| metadata.is_file())
}

/// The execution input contract: one `O_NOFOLLOW | O_NONBLOCK` open, a
/// regular file of this uid with one link, at most 4 MiB (`fsio::stable_read`).
fn read_execution_input_contract(path: &Path) -> std::io::Result<Vec<u8>> {
    fsio::stable_read(path, EXECUTION_INPUT_CONTRACT_MAX_BYTES, &[1], None)
}

const EXECUTION_INPUT_CONTRACT_MAX_BYTES: usize = 4 << 20;

/// `timing_v1` from one supervised run.
fn timing_v1(run: &supervise::Supervised, _timeout: Option<u64>) -> guard::TimingV1 {
    let mut timing = guard::TimingV1 {
        clock_source: "rust_clock_gettime_monotonic".into(),
        wall_started_ms: Some(run.started.wall_ms),
        wall_finished_ms: Some(run.finished.wall_ms),
        ..guard::TimingV1::default()
    };
    let mut wall = run.finished.wall_ms as i64 - run.started.wall_ms as i64;
    if wall < 0 {
        timing.clock_discontinuous = true;
        wall = 0;
    }
    timing.wall_duration_ms = Some(wall);
    let mut awake = run.finished.mono_ms as i64 - run.started.mono_ms as i64;
    if awake < 0 {
        timing.clock_discontinuous = true;
        awake = 0;
    }
    timing.awake_duration_ms = Some(awake);
    let mut suspend = wall - awake;
    if suspend > 1000 {
        timing.host_suspended = Some(true);
    } else if suspend < -1000 {
        timing.clock_discontinuous = true;
        timing.host_suspended = None;
    } else {
        timing.host_suspended = Some(false);
        if suspend < 0 {
            suspend = 0;
        }
    }
    timing.suspend_estimate_ms = Some(suspend);
    timing
}

/// `git worktree list --porcelain` worktree paths.
fn worktree_roots(git: &Git, repo_root: &Path) -> Vec<String> {
    git.stdout(repo_root, &["worktree", "list", "--porcelain"])
        .map(|stdout| {
            String::from_utf8_lossy(&stdout)
                .lines()
                .filter_map(|line| line.strip_prefix("worktree "))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Validate both goal inputs before the development check.
pub fn goal_sources_tracked_regular(git: &Git, repo_root: &Path) -> bool {
    let tracked = |relative: &str| -> Option<Vec<u8>> {
        if relative.is_empty()
            || relative.starts_with('/')
            || relative.contains('\0')
            || relative.contains('\\')
            || relative == ".."
            || relative.starts_with("../")
            || relative
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return None;
        }
        let absolute = repo_root.join(relative);
        if fs::canonicalize(&absolute).ok()? != absolute {
            return None;
        }
        let output = git.stdout(
            repo_root,
            &[
                "ls-files",
                "--stage",
                "--error-unmatch",
                "-z",
                "--",
                relative,
            ],
        )?;
        let records: Vec<&[u8]> = output
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
            .collect();
        if records.len() != 1 {
            return None;
        }
        let tab = records[0].iter().position(|byte| *byte == b'\t')?;
        let fields: Vec<&[u8]> = records[0][..tab].split(|byte| *byte == b' ').collect();
        if &records[0][tab + 1..] != relative.as_bytes()
            || fields.len() != 3
            || !(fields[0] == b"100644" || fields[0] == b"100755")
            || fields[2] != b"0"
        {
            return None;
        }
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::symlink_metadata(&absolute).ok()?;
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.mode() & 0o022 != 0
            || metadata.len() > 16 * 1024 * 1024
        {
            return None;
        }
        fsio::stable_read(&absolute, 16 * 1024 * 1024, &[1], None).ok()
    };
    let Some(goal) = tracked("docs/goal.md") else {
        return false;
    };
    let Ok(text) = String::from_utf8(goal) else {
        return false;
    };
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return false;
    }
    let mut execution_path: Option<String> = None;
    let mut closed = false;
    for line in lines {
        let stripped = line.trim();
        if stripped == "---" {
            closed = true;
            break;
        }
        let Some((key, value)) = stripped.split_once(':') else {
            continue;
        };
        if key
            .trim()
            .eq_ignore_ascii_case("active_execution_goal_path")
        {
            if execution_path.is_some() {
                return false;
            }
            execution_path = Some(value.trim().trim_matches('`').to_string());
        }
    }
    match execution_path {
        Some(path) if closed && !path.is_empty() => tracked(&path).is_some(),
        _ => false,
    }
}

#[cfg(test)]
#[path = "flight_prejoin_lifecycle_tests.rs"]
mod prejoin_lifecycle_tests;

#[cfg(all(test, target_os = "macos"))]
#[path = "flight_host_admission_tests.rs"]
mod host_admission_tests;

#[cfg(test)]
#[path = "flight_publication_failure_tests.rs"]
mod publication_failure_tests;

/// Test-only replacement of the policy-pinned `ps` snapshot on this thread
/// (`None` inside = the enumeration failed). The production path always
/// reads `/bin/ps` (`/usr/bin/ps` on Linux).
#[cfg(test)]
pub(crate) mod guard_scan_test_hook {
    use std::cell::RefCell;
    thread_local! {
        static SNAPSHOT: RefCell<Option<Option<String>>> = const { RefCell::new(None) };
    }
    pub(crate) struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SNAPSHOT.with(|slot| slot.borrow_mut().take());
        }
    }
    pub(crate) fn set(snapshot: Option<String>) -> Reset {
        SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snapshot));
        Reset
    }
    pub(super) fn injected() -> Option<Option<String>> {
        SNAPSHOT.with(|slot| slot.borrow().clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_result_carries_the_seeded_requirement_record_canonically() {
        // F prep02: the seed carried host_admission_requirement_v1 but the
        // rendered final result did not, so every successful Containerization
        // producer was refused at publication (seed/result key-set check).
        let rendered = fsio::canonical_json(&json!({"schema":"s","status":"done","blocked":false}));
        let record = json!({"schema":"r","required":false,"config_path":"/x"});
        let bytes = Flight::with_requirement_record(rendered.as_bytes(), record.clone());
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value[crate::host_admission::REQUIREMENT_KEY], record);
        assert_eq!(value["status"], "done");
        assert_eq!(bytes, fsio::canonical_json(&value).into_bytes());
    }

    #[test]
    fn flight_end_maintenance_is_opt_in_and_bound_to_the_authority_free_class() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let config = root.join(STORAGE_AUTO_CONFIG);
        let free = "authority-free-local-diagnostic";
        assert!(!flight_end_maintenance_opted_in(free, root), "not opted in");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, b"{}").unwrap();
        assert!(flight_end_maintenance_opted_in(free, root));
        for class in [
            "descendant-contained",
            "qemu-guest-contained",
            "containerization-guest-contained",
        ] {
            assert!(!flight_end_maintenance_opted_in(class, root), "{class}");
        }
        let elsewhere = root.join("elsewhere.json");
        fs::write(&elsewhere, b"{}").unwrap();
        fs::remove_file(&config).unwrap();
        symlink(&elsewhere, &config).unwrap();
        assert!(
            !flight_end_maintenance_opted_in(free, root),
            "linked config"
        );
        fs::remove_file(&config).unwrap();
        fs::create_dir(&config).unwrap();
        assert!(
            !flight_end_maintenance_opted_in(free, root),
            "config not a file"
        );
        fs::remove_dir(&config).unwrap();
        // A lane without a configuration of its own whose creator opted in:
        // the maintenance starts so that the creator gets its turn.
        let creator = tempfile::tempdir().unwrap();
        let creator_config = creator.path().join(STORAGE_AUTO_CONFIG);
        let manifest = root.join(".git/kagiroi/parallel-workspace.json");
        let lane = |workspace: &Path, source: &Path| {
            fs::write(
                &manifest,
                serde_json::to_vec(&serde_json::json!({
                    "workspace": workspace, "source_repository": source,
                }))
                .unwrap(),
            )
            .unwrap();
        };
        lane(root, creator.path());
        assert!(
            !flight_end_maintenance_opted_in(free, root),
            "creator not opted in"
        );
        fs::create_dir_all(creator_config.parent().unwrap()).unwrap();
        fs::write(&creator_config, b"{}").unwrap();
        assert!(
            flight_end_maintenance_opted_in(free, root),
            "creator opted in, lane has no configuration"
        );
        assert!(!flight_end_maintenance_opted_in(
            "descendant-contained",
            root
        ));
        lane(creator.path(), creator.path());
        assert!(
            !flight_end_maintenance_opted_in(free, root),
            "a manifest that names another checkout as the lane"
        );
        lane(root, root);
        assert!(
            !flight_end_maintenance_opted_in(free, root),
            "a lane cannot be its own creator"
        );
        fs::write(&manifest, b"{not json").unwrap();
        assert!(!flight_end_maintenance_opted_in(free, root));
    }

    /// The OS-owned git of the production flight.
    fn production_git() -> Git {
        use crate::{policy::testing::checkout_policy, runtime};
        let loaded = checkout_policy();
        let governance = runtime::os_owned_runtime(
            &loaded.policy.preexec.os_owned_runtime,
            &runtime::host_identity().system,
        )
        .expect("OS-owned runtime");
        Git::new(&loaded.policy, &governance.git)
    }

    fn commit_all(git: &Git, root: &Path, message: &str) {
        git.stdout(root, &["add", "-A"]).unwrap();
        git.stdout(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--quiet",
                "-m",
                message,
            ],
        )
        .unwrap();
    }

    /// A checkout whose helper closure is committed, unchanged.
    fn helper_closure_checkout(git: &Git) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("repo");
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::write(root.join(storage_helper::CLOSURE[0]), "helper = 1\n").unwrap();
        fs::write(root.join(storage_helper::CLOSURE[1]), "sibling = 1\n").unwrap();
        git.stdout(&root, &["init", "--quiet"]).unwrap();
        commit_all(git, &root, "helper closure fixture");
        (temp, root)
    }

    /// The flight-end helper runs from a fresh private copy of the HEAD
    /// blobs of its whole closure, side by side; a later working-tree change
    /// does not reach the copy, and the copy is removed after use.
    #[test]
    fn the_flight_end_helper_closure_is_copied_from_head_into_a_private_directory() {
        use std::os::unix::fs::MetadataExt;
        let git = production_git();
        let (_temp, root) = helper_closure_checkout(&git);
        let parent = tempfile::tempdir().unwrap();
        let copy = storage_helper::prepare(&git, &root, parent.path()).expect("committed closure");
        let directory = copy.directory().to_path_buf();
        assert_eq!(
            directory.parent(),
            Some(fs::canonicalize(parent.path()).unwrap().as_path())
        );
        let name = directory.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(storage_helper::COPY_PREFIX), "{name}");
        assert!(
            fsio::private_dir(&directory),
            "mode 0700, owned, no symlink"
        );
        let mut listing: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        listing.sort();
        assert_eq!(
            listing,
            [
                "kagiroi_parallel_workspace.py",
                "kagiroi_storage_lifecycle.py"
            ]
        );
        assert_eq!(
            copy.helper(),
            directory.join("kagiroi_storage_lifecycle.py")
        );
        for name in &listing {
            let metadata = fs::symlink_metadata(directory.join(name)).unwrap();
            assert!(metadata.is_file() && metadata.nlink() == 1, "{name}");
        }
        fs::write(root.join(storage_helper::HELPER), "helper = 2\n").unwrap();
        assert_eq!(fs::read(copy.helper()).unwrap(), b"helper = 1\n");
        assert_eq!(
            fs::read(directory.join("kagiroi_parallel_workspace.py")).unwrap(),
            b"sibling = 1\n"
        );
        drop(copy);
        assert!(!directory.exists(), "the private copy is removed");
    }

    /// Everything the flight-end helper closure check refuses, with its
    /// typed reason: no HEAD, a working-tree, staged or staged-only change
    /// of either file, a symlink in the working tree or at HEAD, a missing
    /// or oversized file, and an untrusted parent for the private copy.
    #[test]
    fn the_flight_end_helper_closure_refuses_what_head_does_not_hold_exactly() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        use storage_helper::*;
        let git = production_git();
        let parent = tempfile::tempdir().unwrap();
        let refused = |root: &Path| {
            prepare(&git, root, parent.path())
                .err()
                .map(|refusal| (refusal.reason, refusal.member))
        };
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(refused(plain.path()), Some((HEAD_UNREADABLE, None)));
        let unborn = tempfile::tempdir().unwrap();
        git.stdout(unborn.path(), &["init", "--quiet"]).unwrap();
        assert_eq!(refused(unborn.path()), Some((HEAD_UNREADABLE, None)));

        let (_temp, root) = helper_closure_checkout(&git);
        let helper = root.join(HELPER);
        let sibling = root.join(CLOSURE[1]);
        let committed = fs::read(&helper).unwrap();
        // Changed in the working tree only.
        fs::write(&helper, "candidate = 1\n").unwrap();
        assert_eq!(refused(&root), Some((WORKING_TREE_DIFFERS, Some(HELPER))));
        // Staged, as `git apply --index` leaves a candidate.
        git.stdout(&root, &["add", "--", HELPER]).unwrap();
        assert_eq!(refused(&root), Some((INDEX_DIFFERS, Some(HELPER))));
        // Staged only: the working tree holds HEAD's bytes again.
        fs::write(&helper, &committed).unwrap();
        assert_eq!(refused(&root), Some((INDEX_DIFFERS, Some(HELPER))));
        git.stdout(&root, &["reset", "--quiet", "HEAD", "--", HELPER])
            .unwrap();
        assert!(refused(&root).is_none(), "restored");
        // The sibling the helper loads by `__file__`.
        fs::write(&sibling, "candidate = 1\n").unwrap();
        assert_eq!(
            refused(&root),
            Some((WORKING_TREE_DIFFERS, Some(CLOSURE[1])))
        );
        fs::write(&sibling, "sibling = 1\n").unwrap();
        // A working-tree symlink to identical bytes.
        let elsewhere = root.parent().unwrap().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("kagiroi_storage_lifecycle.py"), &committed).unwrap();
        fs::write(
            elsewhere.join("kagiroi_parallel_workspace.py"),
            "sibling = 1\n",
        )
        .unwrap();
        fs::remove_file(&helper).unwrap();
        symlink(elsewhere.join("kagiroi_storage_lifecycle.py"), &helper).unwrap();
        assert_eq!(refused(&root), Some((NOT_REGULAR_FILE, Some(HELPER))));
        fs::remove_file(&helper).unwrap();
        fs::write(&helper, &committed).unwrap();
        // `scripts/` itself a symlink to a directory with identical bytes.
        let real = root.parent().unwrap().join("real-scripts");
        fs::rename(root.join("scripts"), &real).unwrap();
        symlink(&elsewhere, root.join("scripts")).unwrap();
        assert_eq!(refused(&root), Some((NOT_REGULAR_FILE, Some(HELPER))));
        fs::remove_file(root.join("scripts")).unwrap();
        fs::rename(&real, root.join("scripts")).unwrap();
        assert!(refused(&root).is_none(), "restored");
        // The private copy needs a parent no other user can rename in.
        let open_parent = tempfile::tempdir().unwrap();
        fs::set_permissions(open_parent.path(), fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(
            prepare(&git, &root, open_parent.path()).err(),
            Some(Refusal {
                reason: PRIVATE_COPY_FAILED,
                member: None
            })
        );
        // A helper committed as a symlink.
        fs::remove_file(&helper).unwrap();
        symlink(elsewhere.join("kagiroi_storage_lifecycle.py"), &helper).unwrap();
        commit_all(&git, &root, "linked helper");
        assert_eq!(refused(&root), Some((NOT_REGULAR_AT_HEAD, Some(HELPER))));
        // Missing at HEAD.
        fs::remove_file(&helper).unwrap();
        commit_all(&git, &root, "no helper");
        assert_eq!(refused(&root), Some((MISSING_AT_HEAD, Some(HELPER))));
        // Larger than the bound.
        fs::write(&helper, vec![b'#'; MAX_FILE_BYTES as usize + 1]).unwrap();
        commit_all(&git, &root, "oversized helper");
        assert_eq!(refused(&root), Some((SIZE_CAP_EXCEEDED, Some(HELPER))));
        fs::write(&helper, &committed).unwrap();
        commit_all(&git, &root, "regular helper");
        assert!(refused(&root).is_none(), "committed again");
    }

    /// The private copy's parent and every directory above it must be owned
    /// by the caller or root and be either closed to group/other writes or
    /// sticky: a sticky directory of another user still lets that user
    /// rename the copy.
    #[test]
    fn the_private_copy_parent_keeps_its_entries_from_other_users() {
        use std::os::unix::fs::PermissionsExt;
        use storage_helper::*;
        let caller = fsio::uid();
        let other = caller.wrapping_add(1).max(1);
        for (owner, mode, kept) in [
            (caller, 0o40700, true),
            (caller, 0o40755, true),
            (0, 0o40755, true),
            (0, 0o41777, true),
            (caller, 0o41777, true),
            (caller, 0o40777, false),
            (caller, 0o40775, false),
            (other, 0o41777, false),
            (other, 0o40700, false),
            (other, 0o40755, false),
        ] {
            assert_eq!(
                keeps_entries(owner, mode, caller),
                kept,
                "owner {owner} mode {mode:o}"
            );
        }
        let git = production_git();
        let (_temp, root) = helper_closure_checkout(&git);
        let base = tempfile::tempdir().unwrap();
        let sticky = base.path().join("sticky");
        fs::create_dir(&sticky).unwrap();
        fs::set_permissions(&sticky, fs::Permissions::from_mode(0o1777)).unwrap();
        assert!(
            prepare(&git, &root, &sticky).is_ok(),
            "the caller's sticky directory"
        );
        let open = base.path().join("open");
        let below = open.join("below");
        fs::create_dir_all(&below).unwrap();
        fs::set_permissions(&below, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(
            prepare(&git, &root, &below).err(),
            Some(Refusal {
                reason: PRIVATE_COPY_FAILED,
                member: None
            }),
            "an ancestor others can write without the sticky bit"
        );
        fs::set_permissions(&open, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(prepare(&git, &root, &below).is_ok());
    }

    #[test]
    fn timing_flags_suspension_and_discontinuity() {
        let run = |wall: (u64, u64), mono: (u64, u64)| supervise::Supervised {
            pid: 1,
            start_token: String::new(),
            spawned: true,
            spawn_error: None,
            exit_code: 0,
            timed_out: false,
            interrupted_by: None,
            started: supervise::Sample {
                wall_ms: wall.0,
                mono_ms: mono.0,
            },
            launched: None,
            exited: None,
            finished: supervise::Sample {
                wall_ms: wall.1,
                mono_ms: mono.1,
            },
            started_epoch_secs: 0,
            finished_epoch_secs: 0,
            session_members_terminated: 0,
            surviving_members: Vec::new(),
            cleanup_error: None,
            output: None,
        };
        let normal = timing_v1(&run((1000, 1500), (10, 510)), None);
        assert_eq!(normal.host_suspended, Some(false));
        assert_eq!(normal.wall_duration_ms, Some(500));
        let suspended = timing_v1(&run((1000, 9000), (10, 1010)), None);
        assert_eq!(suspended.host_suspended, Some(true));
        let backwards = timing_v1(&run((9000, 1000), (10, 20)), None);
        assert!(backwards.clock_discontinuous);
    }

    /// The deleted singleflight `assert_process_scan_unavailable`, through
    /// the real in-process flight: a process snapshot that failed or cannot
    /// be trusted stops the singleflight guard with 75
    /// `process_scan_unavailable` before the child, and the guard evidence
    /// carries only the redacted `process_scan_unavailable` conflict.
    #[test]
    fn an_untrusted_process_snapshot_stops_the_flight_before_the_child() {
        use crate::{policy::testing::checkout_policy, runtime};
        let loaded = checkout_policy();
        let governance = runtime::os_owned_runtime(
            &loaded.policy.preexec.os_owned_runtime,
            &runtime::host_identity().system,
        )
        .expect("OS-owned runtime");
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        for (name, injected, detail) in [
            ("ps-failed", None, "ps_enumeration_failed"),
            ("empty", Some(String::new()), "empty_process_snapshot"),
            (
                "garbage",
                Some("garbage\n".to_string()),
                "invalid_process_snapshot_row_framing",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let base = fs::canonicalize(temp.path()).unwrap();
            let root = base.join("repo");
            for relative in [
                "xtask/support/execution-input-contract-v1.json",
                "xtask/support/broker-policy.v1.json",
                "xtask/support/broker-policy.v1.schema.json",
            ] {
                fs::create_dir_all(root.join(relative).parent().unwrap()).unwrap();
                fs::copy(checkout.join(relative), root.join(relative)).unwrap();
            }
            fs::write(root.join(".gitignore"), b"/out/\n").unwrap();
            fs::write(root.join("seed.txt"), b"seed\n").unwrap();
            let git = Git::new(&loaded.policy, &governance.git);
            git.stdout(&root, &["init", "--quiet"]).unwrap();
            git.stdout(&root, &["add", "."]).unwrap();
            git.stdout(
                &root,
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--quiet",
                    "-m",
                    "guard scan fixture",
                ],
            )
            .unwrap();
            let marker = base.join("child-ran");
            let interrupt = AtomicI32::new(0);
            let _hook = guard_scan_test_hook::set(injected);
            let outcome = run(Request {
                loaded: &loaded,
                git: git.clone(),
                python: governance.python.clone(),
                repo_root: root.clone(),
                scope: b"guard-scan-unavailable".to_vec(),
                class: "authority-free-local-diagnostic".into(),
                command: vec![
                    b"/usr/bin/touch".to_vec(),
                    marker.as_os_str().as_bytes().to_vec(),
                ],
                passthrough: vec![],
                targets: Targets::default(),
                timeout_secs: Some(30),
                broker_wait_secs: 30,
                capture_stdout: false,
                env: vec![(b"PATH".to_vec(), b"/usr/bin:/bin".to_vec())],
                native_platform: runtime::host_identity().system,
                source_before: sourcegen::source_generation(&git, &root).unwrap(),
                request_started_mono_ms: hostproc::monotonic_ms(),
                interrupt: &interrupt,
            });
            let Outcome::Finished {
                stdout, exit_code, ..
            } = outcome
            else {
                panic!("{name}: not a finished flight");
            };
            let stdout = String::from_utf8(stdout).unwrap();
            assert_eq!(exit_code, 75, "{name}: {stdout}");
            assert!(!marker.exists(), "{name}: the child ran");
            let guard_evidence = stdout
                .lines()
                .filter_map(|line| line.strip_prefix("evidence="))
                .find(|path| path.contains("build-singleflight"))
                .unwrap_or_else(|| panic!("{name}: no guard evidence in {stdout}"));
            let path = if Path::new(guard_evidence).is_absolute() {
                PathBuf::from(guard_evidence)
            } else {
                root.join(guard_evidence)
            };
            let value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            let text = value.to_string();
            assert!(text.contains("process_scan_unavailable"), "{name}: {text}");
            assert!(text.contains(detail), "{name}: {text}");
            assert!(text.contains("<redacted:process-argv>"), "{name}: {text}");
        }
    }

    /// #239: the execution input contract (also reachable through the
    /// override variable) is read through one `O_NOFOLLOW | O_NONBLOCK` open:
    /// a symbolic link or an oversized file is refused, never followed.
    #[test]
    fn the_execution_input_contract_reader_refuses_links_and_oversize() {
        let directory = tempfile::tempdir().unwrap();
        let real = directory.path().join("contract.json");
        fs::write(&real, b"{}\n").unwrap();
        assert_eq!(read_execution_input_contract(&real).unwrap(), b"{}\n");
        let link = directory.path().join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(read_execution_input_contract(&link).is_err());
        fs::write(&real, vec![b' '; EXECUTION_INPUT_CONTRACT_MAX_BYTES + 1]).unwrap();
        assert!(read_execution_input_contract(&real).is_err());
    }
}
