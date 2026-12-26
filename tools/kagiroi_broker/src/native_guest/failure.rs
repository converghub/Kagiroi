//! A failed live owner may close only with its actual controller wait and
//! either a separately retained stopped-guest receipt or the exact absence of
//! any guest receipt (plan §12.30: the controller failed before writing one;
//! its drained POSIX session contained the QEMU child it may have started).
//! A present but invalid receipt and missing or unknown cleanup are preserved;
//! this writer never executes, signals, retries or repairs it.
use super::{
    guest_evidence::{self, Stopped},
    launch::Launch,
    prebound::{self, Frozen},
    qemu_profile::Selection,
    workload::Workload,
};
use crate::{fsio, hostproc, protected_data as data, supervise};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cell::Cell, fs, io, path::PathBuf};

pub const CONTRACT: &str = "NativeGuestFailedSupervisionV1";
pub(crate) const SCHEMA: &str = "kagiroi.build_broker.native_guest_failed_supervision.v1";
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    path: PathBuf,
    digest: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Controller {
    pid: i32,
    start_token: String,
    session_id: i32,
    process_group_id: i32,
    exit_code: i32,
    wait_observed: bool,
    cleanup_complete: bool,
    member_count: u64,
    timed_out: bool,
    interrupted_by: Option<i32>,
}
impl Controller {
    fn verdict(&self) -> io::Result<(&'static str, i32)> {
        if !(0..=255).contains(&self.exit_code)
            || !self.wait_observed
            || !self.cleanup_complete
            || self.member_count != 0
        {
            return Err(invalid());
        }
        if let Some(signal) = self.interrupted_by {
            // Exactly the handlers installed by signals::install. SIGKILL,
            // the child-status signal and arbitrary numbers are not managed broker
            // interruptions and cannot borrow the missing-child exception.
            if !matches!(signal, libc::SIGHUP | libc::SIGINT | libc::SIGTERM) {
                return Err(invalid());
            }
            // Exact policy.flight.reasons.interrupted and Flight's managed
            // signal mapping; preserve the distinct actual wait code above.
            Ok(("broker_interrupted", crate::signals::exit_code(signal)))
        } else if self.timed_out {
            // Flight::policy_timeout_reason and its zero-status timeout map.
            Ok((
                "wrapped_command_timeout",
                if self.exit_code == 0 {
                    124
                } else {
                    self.exit_code
                },
            ))
        } else if self.exit_code != 0 {
            Ok(("wrapped_command_failed", self.exit_code))
        } else {
            Err(invalid())
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: String,
    contract: String,
    implementation: String,
    role: String,
    execution_class: String,
    workload: Workload,
    action_id: String,
    lease_epoch: u64,
    owner_nonce: String,
    owner_pid: i32,
    owner_start_token: String,
    source_generation: String,
    policy_sha256: String,
    prebound_digest: String,
    launch_record: Reference,
    controller: Controller,
    guest_stopped: Value,
    guest_stopped_references: Vec<Value>,
    status: String,
    blocking_reason: String,
    verdict_exit_code: i32,
    cleanup_complete: bool,
    containment_scope: String,
    host_descendant_containment_claim: bool,
    guest_workload_containment_claim: bool,
    completion_deadline_monotonic_ms: u64,
    publication_started_monotonic_ms: u64,
    terminal_at: String,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
}
fn invalid() -> io::Error {
    data::invalid("native_guest_failure_terminal_invalid_or_changed")
}

/// The guest side of a failed owner: its retained stopped receipt, or (QEMU
/// only) the observed absence of `guest-terminal.json` in the projection's
/// evidence root. Absence is rechecked on every read; it never claims a guest
/// stop. A Containerization stop is always the runner-receipt record, which
/// itself records whether the runner's receipt was observed. One value lives
/// per failed owner, so the receipt variant is kept inline (not boxed) to keep
/// the `Receipt(Stopped::Qemu(_))` matches of both backends.
#[allow(clippy::large_enum_variant)]
pub enum GuestStop {
    Receipt(Stopped),
    Absent { path: PathBuf, deadline: u64 },
}
impl GuestStop {
    /// The receipt path of the launched projection (read-only).
    pub fn receipt_path(projection: &Value) -> io::Result<PathBuf> {
        let root = projection["evidence_root"].as_str().ok_or_else(invalid)?;
        Ok(PathBuf::from(root).join("guest-terminal.json"))
    }
    pub fn absent(projection: &Value, deadline: u64) -> io::Result<Self> {
        let stop = Self::Absent {
            path: Self::receipt_path(projection)?,
            deadline,
        };
        stop.check(deadline)?;
        Ok(stop)
    }
    pub fn value(&self) -> Value {
        match self {
            Self::Receipt(stopped) => stopped.value().clone(),
            Self::Absent { .. } => Value::Null,
        }
    }
    pub fn bindings(&self) -> Vec<Value> {
        match self {
            Self::Receipt(stopped) => stopped.bindings(),
            Self::Absent { .. } => Vec::new(),
        }
    }
    pub fn receipt_present(&self) -> bool {
        match self {
            Self::Receipt(Stopped::Qemu(_)) => true,
            Self::Receipt(Stopped::Containerization(stopped)) => {
                stopped.value()["stop_receipt_observed"] == true
            }
            Self::Absent { .. } => false,
        }
    }
    fn deadline(&self) -> u64 {
        match self {
            Self::Receipt(stopped) => stopped.deadline(),
            Self::Absent { deadline, .. } => *deadline,
        }
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        match self {
            Self::Receipt(stopped) => stopped.check(deadline),
            Self::Absent { .. } => self.metadata_check(deadline),
        }
    }
    pub fn metadata_check(&self, deadline: u64) -> io::Result<()> {
        match self {
            Self::Receipt(stopped) => stopped.metadata_check(deadline),
            Self::Absent {
                path,
                deadline: own,
            } => {
                if hostproc::monotonic_ms() >= deadline.min(*own) || fsio::lexists(path) {
                    return Err(invalid());
                }
                Ok(())
            }
        }
    }
}
fn selection(frozen: &Frozen) -> io::Result<Option<Selection>> {
    match frozen.workload() {
        Workload::QemuHvf(workload) => Ok(Some(Selection::new(workload))),
        Workload::Containerization(_) => {
            guest_evidence::containment_scope(frozen.workload()).map_err(|_| invalid())?;
            Ok(None)
        }
    }
}
/// Backend-specific binding of the stop evidence to the frozen projection.
fn stopped_binding(
    frozen: &Frozen,
    stopped: &Stopped,
    projection: &Value,
    action: &str,
    pid: i32,
) -> io::Result<bool> {
    let value = stopped.value();
    if !stopped.workload_matches(frozen)
        || value["projection_digest"] != projection["projection_digest"]
        || value["source_generation"] != projection["source_generation"]
        || value["action_id"] != format!("sha256:{action}")
    {
        return Ok(false);
    }
    Ok(match selection(frozen)? {
        Some(selected) => {
            value["workload"] == json!(selected.workload())
                && value["manifest_sha256"] == projection["manifest_sha256"]
                && value["qemu_process_id"] != pid
        }
        None => match frozen.workload() {
            Workload::Containerization(mode) => value["workload"] == json!(mode),
            Workload::QemuHvf(_) => false,
        },
    })
}
fn stages(frozen: &Frozen) -> [PathBuf; 2] {
    let p = prebound::directory(frozen.owner());
    [
        p.join(".terminal.stage.json"),
        p.join(".terminal.write.json"),
    ]
}
fn namespace(frozen: &Frozen, terminal: bool) -> io::Result<()> {
    if !frozen.unchanged() {
        return Err(invalid());
    }
    let allowed = if terminal {
        &[
            "prebound.json",
            "projection.json",
            "launch.json",
            "terminal.json",
        ][..]
    } else {
        &["prebound.json", "projection.json", "launch.json"][..]
    };
    let mut seen = std::collections::BTreeSet::new();
    for entry in fs::read_dir(prebound::directory(frozen.owner()))? {
        let name = entry?.file_name().into_string().map_err(|_| invalid())?;
        if !allowed.contains(&name.as_str()) || !seen.insert(name) {
            return Err(invalid());
        }
    }
    if seen.len() != allowed.len() || !frozen.unchanged() {
        return Err(invalid());
    }
    Ok(())
}
fn verify(
    frozen: &Frozen,
    launch: &Launch,
    stopped: &GuestStop,
    value: &Value,
) -> io::Result<Record> {
    selection(frozen)?;
    let scope = guest_evidence::containment_scope(frozen.workload()).map_err(|_| invalid())?;
    let record: Record = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    let pre = frozen.blob().json()?;
    let projection = launch.inputs().projection().json()?;
    let birth = launch.birth();
    let (reason, exit) = record.controller.verdict()?;
    if serde_json::to_value(&record).map_err(|_| invalid())? != *value
        || record.schema != SCHEMA
        || record.contract != CONTRACT
        || record.implementation != "kagiroi-broker"
        || record.role != "diagnostic_fallback"
        || record.execution_class != frozen.workload().execution_class()
        || record.workload != frozen.workload()
        || record.prebound_digest != frozen.blob().digest
        || record.launch_record.path.as_os_str() != launch.blob().path.as_os_str()
        || record.launch_record.digest != launch.blob().digest
        || record.controller.pid != birth.pid
        || record.controller.start_token != birth.start_token
        || record.controller.session_id != birth.session_id
        || record.controller.process_group_id != birth.process_group_id
        || record.guest_stopped != stopped.value()
        || record.guest_stopped_references != stopped.bindings()
        || record.status != "terminal_failed"
        || record.blocking_reason != reason
        || record.verdict_exit_code != exit
        || !record.cleanup_complete
        || record.containment_scope != scope
        || record.host_descendant_containment_claim
        || !record.guest_workload_containment_claim
        || record.publication_started_monotonic_ms == 0
        || record.publication_started_monotonic_ms >= record.completion_deadline_monotonic_ms
        || record.terminal_at.is_empty()
        || record.acceptance_eligible
        || record.release_proof
        || record.direct_merge
    {
        return Err(invalid());
    }
    match stopped {
        GuestStop::Receipt(receipt) => {
            if !stopped_binding(frozen, receipt, &projection, &record.action_id, birth.pid)? {
                return Err(invalid());
            }
        }
        GuestStop::Absent { path, .. } => {
            // Only the QEMU controller can fail before its guest receipt.
            if !matches!(frozen.workload(), Workload::QemuHvf(_))
                || *path != GuestStop::receipt_path(&projection)?
            {
                return Err(invalid());
            }
        }
    }
    for name in [
        "action_id",
        "lease_epoch",
        "owner_nonce",
        "owner_pid",
        "owner_start_token",
        "source_generation",
        "policy_sha256",
    ] {
        if value[name] != pre[name] {
            return Err(invalid());
        }
    }
    Ok(record)
}

pub struct Failed {
    record: data::HeldBlob,
    stopped: GuestStop,
    controller: Controller,
    invalidated: Cell<bool>,
}
impl Failed {
    pub fn read(frozen: &Frozen, launch: &Launch, deadline: u64) -> io::Result<Self> {
        if hostproc::monotonic_ms() >= deadline || !launch.unchanged(frozen) {
            return Err(invalid());
        }
        namespace(frozen, true)?;
        let blob = data::Blob::read(
            &prebound::terminal_path(frozen.owner()),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        let value = blob.json()?;
        if blob.bytes != data::encode(&value) {
            return Err(invalid());
        }
        let record = blob.hold()?;
        let projection = launch.inputs().projection().json()?;
        // The record selects its own guest variant; a receipt that appears
        // after an absent-receipt failure invalidates that record.
        let stopped = if value["guest_stopped"].is_null() {
            GuestStop::absent(&projection, deadline)?
        } else {
            GuestStop::Receipt(Stopped::read(frozen, &projection, deadline)?)
        };
        let verified = verify(frozen, launch, &stopped, &value)?;
        let failed = Self {
            record,
            stopped,
            controller: verified.controller,
            invalidated: Cell::new(false),
        };
        failed.check(frozen, launch, deadline)?;
        Ok(failed)
    }
    pub fn check(&self, frozen: &Frozen, launch: &Launch, deadline: u64) -> io::Result<()> {
        if self.invalidated.get() {
            return Err(invalid());
        }
        let result = (|| {
            if hostproc::monotonic_ms() >= deadline
                || !self.record.unchanged()
                || !launch.unchanged(frozen)
            {
                return Err(invalid());
            }
            namespace(frozen, true)?;
            self.stopped.check(deadline)?;
            verify(frozen, launch, &self.stopped, &self.record.blob.json()?)?;
            if !launch.unchanged(frozen) || !self.record.metadata_unchanged() {
                return Err(invalid());
            }
            namespace(frozen, true)?;
            self.stopped.metadata_check(deadline)
        })();
        if result.is_err() {
            self.invalidated.set(true);
        }
        result
    }
    pub fn blob(&self) -> &data::Blob {
        &self.record.blob
    }
    pub fn stopped(&self) -> &GuestStop {
        &self.stopped
    }
    pub fn reason(&self) -> &'static str {
        self.controller.verdict().expect("validated controller").0
    }
    pub fn exit_code(&self) -> i32 {
        self.controller.verdict().expect("validated controller").1
    }
    /// The original capture is never upgraded into the successful runtime
    /// wire value. A failed owner keeps its original prejoin separately.
    pub fn binding(&self) -> Value {
        json!({"schema":"kagiroi.build_broker.native_guest_failure_binding.v1","contract":"NativeGuestFailureBindingV1","required":true,"complete":true,
            "supervision_terminal":{"path":self.record.blob.path,"digest":self.record.blob.digest},"blocking_reason":self.reason(),"exit_code":self.exit_code(),
            "controller_wait_observed":true,"controller_exit_code":self.controller.exit_code,"guest_stopped":self.stopped.value(),"guest_stop_receipt_present":self.stopped.receipt_present(),
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }
}

/// The caller supplies its already-started absolute completion deadline and
/// original Active/source/policy fence. For a managed signal that fence must
/// permit this known failure publication: the observed run.interrupted_by,
/// not a fresh ambient flag, is the cause. No wait is inferred from a flag.
pub fn publish_failure(
    frozen: &Frozen,
    launch: &Launch,
    run: &supervise::Supervised,
    stopped: &GuestStop,
    deadline: u64,
    mut fence: impl FnMut() -> io::Result<()>,
) -> io::Result<Failed> {
    let deadline = deadline.min(stopped.deadline());
    selection(frozen)?;
    let exited = run.exited.as_ref().ok_or_else(invalid)?;
    if !run.spawned
        || run.spawn_error.is_some()
        || !run.cleanup_complete()
        || run.pid != launch.birth().pid
        || run.start_token != launch.birth().start_token
        || run.started.mono_ms > exited.mono_ms
        || exited.mono_ms > run.finished.mono_ms
    {
        return Err(invalid());
    }
    let controller = Controller {
        pid: run.pid,
        start_token: run.start_token.clone(),
        session_id: launch.birth().session_id,
        process_group_id: launch.birth().process_group_id,
        exit_code: run.exit_code,
        wait_observed: true,
        cleanup_complete: true,
        member_count: 0,
        timed_out: run.timed_out,
        interrupted_by: run.interrupted_by,
    };
    let (reason, exit) = controller.verdict()?;
    let mut checked = || {
        fence()?;
        let pre = frozen.blob().json()?;
        let owner = hostproc::observe_detail(std::process::id() as i32).map_err(|_| invalid())?;
        if hostproc::monotonic_ms() >= deadline
            || owner.terminal_state
            || pre["owner_pid"] != owner.pid
            || pre["owner_start_token"] != owner.start_token
            || !launch.unchanged(frozen)
        {
            return Err(invalid());
        }
        stopped.check(deadline)?;
        if !launch.unchanged(frozen) {
            return Err(invalid());
        }
        stopped.metadata_check(deadline)
    };
    checked()?;
    namespace(frozen, false)?;
    launch.resources().verify_empty_publications(frozen)?;
    let pre = frozen.blob().json()?;
    let text = |k: &str| pre[k].as_str().map(str::to_owned).ok_or_else(invalid);
    let record = Record {
        schema: SCHEMA.into(),
        contract: CONTRACT.into(),
        implementation: "kagiroi-broker".into(),
        role: "diagnostic_fallback".into(),
        execution_class: frozen.workload().execution_class().into(),
        workload: frozen.workload(),
        action_id: text("action_id")?,
        lease_epoch: pre["lease_epoch"].as_u64().ok_or_else(invalid)?,
        owner_nonce: text("owner_nonce")?,
        owner_pid: std::process::id() as i32,
        owner_start_token: text("owner_start_token")?,
        source_generation: text("source_generation")?,
        policy_sha256: text("policy_sha256")?,
        prebound_digest: frozen.blob().digest.clone(),
        launch_record: Reference {
            path: launch.blob().path.clone(),
            digest: launch.blob().digest.clone(),
        },
        controller,
        guest_stopped: stopped.value(),
        guest_stopped_references: stopped.bindings(),
        status: "terminal_failed".into(),
        blocking_reason: reason.into(),
        verdict_exit_code: exit,
        cleanup_complete: true,
        containment_scope: guest_evidence::containment_scope(frozen.workload())
            .map_err(|_| invalid())?
            .into(),
        host_descendant_containment_claim: false,
        guest_workload_containment_claim: true,
        completion_deadline_monotonic_ms: deadline,
        publication_started_monotonic_ms: hostproc::monotonic_ms(),
        terminal_at: hostproc::now_utc(),
        acceptance_eligible: false,
        release_proof: false,
        direct_merge: false,
    };
    let value = serde_json::to_value(record).map_err(|_| invalid())?;
    verify(frozen, launch, stopped, &value)?;
    let [stage, write] = stages(frozen);
    let path = prebound::terminal_path(frozen.owner());
    let bytes = data::encode(&value);
    checked()?;
    namespace(frozen, false)?;
    launch.resources().verify_empty_publications(frozen)?;
    fsio::publish_fixed(&path, &stage, &write, &bytes)?;
    let failed = Failed::read(frozen, launch, deadline)?;
    if failed.blob().bytes != bytes {
        return Err(invalid());
    }
    checked()?;
    failed.check(frozen, launch, deadline)?;
    Ok(failed)
}

#[cfg(test)]
pub(crate) mod tests;
