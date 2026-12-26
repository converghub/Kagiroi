//! Success-only no-auth guest closure. A clean host session is insufficient:
//! the original signed guest launch and structured same-run runtime must both
//! close. Failure/recovery remain separate and cannot enter this constructor.
use super::{
    guest_evidence::{self, Runtime},
    launch::Launch,
    prebound::{self, Frozen},
    workload::Workload,
};
use crate::{fsio, hostproc, protected_data as data, supervise};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, path::PathBuf};

pub const CONTRACT: &str = "NativeGuestProcessSupervisionV1";
pub(crate) const SCHEMA: &str = "kagiroi.build_broker.native_guest_process_supervision.v1";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    path: PathBuf,
    digest: String,
}

#[derive(Serialize, Deserialize)]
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
    interrupted: bool,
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
    runtime_binding: Value,
    runtime_references: Vec<Value>,
    status: String,
    cleanup_complete: bool,
    containment_scope: String,
    host_descendant_containment_claim: bool,
    guest_workload_containment_claim: bool,
    terminal_at: String,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
}

fn invalid() -> io::Error {
    data::invalid("native_guest_success_terminal_invalid_or_changed")
}
fn stages(frozen: &Frozen) -> [PathBuf; 2] {
    let directory = prebound::directory(frozen.owner());
    [
        directory.join(".terminal.stage.json"),
        directory.join(".terminal.write.json"),
    ]
}
/// The workload's fixed containment scope; also rejects every retired or
/// non-native Containerization mode before a terminal can be read or written.
fn scope(frozen: &Frozen) -> io::Result<&'static str> {
    guest_evidence::containment_scope(frozen.workload()).map_err(|_| invalid())
}
fn owner_current(frozen: &Frozen) -> io::Result<()> {
    let pre = frozen.blob().json()?;
    let owner = hostproc::observe_detail(std::process::id() as i32).map_err(|_| invalid())?;
    if owner.terminal_state
        || pre["owner_pid"] != owner.pid
        || pre["owner_start_token"] != owner.start_token
        || !frozen.unchanged()
    {
        return Err(invalid());
    }
    Ok(())
}

fn verify_record(
    frozen: &Frozen,
    launch: &Launch,
    runtime: &Runtime,
    value: &Value,
) -> io::Result<()> {
    let scope = scope(frozen)?;
    let record: Record = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    let pre = frozen.blob().json()?;
    let birth = launch.birth();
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
        || record.controller.exit_code != 0
        || !record.controller.wait_observed
        || !record.controller.cleanup_complete
        || record.controller.member_count != 0
        || record.controller.timed_out
        || record.controller.interrupted
        || record.runtime_binding != *runtime.value()
        || record.runtime_references != runtime.bindings()
        || record.status != "terminal_clean"
        || !record.cleanup_complete
        || record.containment_scope != scope
        || !runtime.workload_matches(frozen)
        || record.host_descendant_containment_claim
        || !record.guest_workload_containment_claim
        || record.terminal_at.is_empty()
        || record.acceptance_eligible
        || record.release_proof
        || record.direct_merge
    {
        return Err(invalid());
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
    Ok(())
}

pub struct Successful {
    record: data::HeldBlob,
    runtime: Runtime,
}
impl Successful {
    pub fn read(frozen: &Frozen, launch: &Launch, deadline: u64) -> io::Result<Self> {
        if hostproc::monotonic_ms() >= deadline
            || !launch.unchanged(frozen)
            || stages(frozen).iter().any(|p| fsio::lexists(p))
        {
            return Err(invalid());
        }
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
        let runtime = Runtime::read(frozen, &projection, &value["runtime_binding"], deadline)?;
        verify_record(frozen, launch, &runtime, &value)?;
        let successful = Self { record, runtime };
        successful.check(frozen, launch, deadline)?;
        Ok(successful)
    }
    pub fn check(&self, frozen: &Frozen, launch: &Launch, deadline: u64) -> io::Result<()> {
        if hostproc::monotonic_ms() >= deadline
            || !launch.unchanged(frozen)
            || !self.record.unchanged()
            || stages(frozen).iter().any(|p| fsio::lexists(p))
        {
            return Err(invalid());
        }
        self.runtime.unchanged(deadline)?;
        if !launch.unchanged(frozen) || !self.record.metadata_unchanged() {
            return Err(invalid());
        }
        self.runtime.metadata_unchanged(deadline)
    }
    pub fn blob(&self) -> &data::Blob {
        &self.record.blob
    }
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }
}

/// The caller retains its original Active/source/projection fence. Both the
/// controller's observed wait and the independent structured guest runtime
/// are mandatory; timeout, signal, unknown wait or partial runtime cannot pass.
pub fn publish_success(
    frozen: &Frozen,
    launch: &Launch,
    run: &supervise::Supervised,
    runtime: &Runtime,
    deadline: u64,
    mut fence: impl FnMut() -> io::Result<()>,
) -> io::Result<Successful> {
    let scope = scope(frozen)?;
    if !runtime.workload_matches(frozen) {
        return Err(invalid());
    }
    if !run.spawned
        || run.spawn_error.is_some()
        || run.exit_code != 0
        || run.timed_out
        || run.interrupted_by.is_some()
        || run.exited.is_none()
        || !run.cleanup_complete()
        || run.pid != launch.birth().pid
        || run.start_token != launch.birth().start_token
    {
        return Err(invalid());
    }
    let mut checked = || {
        fence()?;
        owner_current(frozen)?;
        if hostproc::monotonic_ms() >= deadline || !launch.unchanged(frozen) {
            return Err(invalid());
        }
        runtime.unchanged(deadline)?;
        if !launch.unchanged(frozen) {
            return Err(invalid());
        }
        runtime.metadata_unchanged(deadline)
    };
    checked()?;
    let pre = frozen.blob().json()?;
    let text = |key: &str| pre[key].as_str().map(str::to_owned).ok_or_else(invalid);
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
        controller: Controller {
            pid: run.pid,
            start_token: run.start_token.clone(),
            session_id: launch.birth().session_id,
            process_group_id: launch.birth().process_group_id,
            exit_code: 0,
            wait_observed: true,
            cleanup_complete: true,
            member_count: 0,
            timed_out: false,
            interrupted: false,
        },
        runtime_binding: runtime.value().clone(),
        runtime_references: runtime.bindings(),
        status: "terminal_clean".into(),
        cleanup_complete: true,
        containment_scope: scope.into(),
        host_descendant_containment_claim: false,
        guest_workload_containment_claim: true,
        terminal_at: hostproc::now_utc(),
        acceptance_eligible: false,
        release_proof: false,
        direct_merge: false,
    };
    let value = serde_json::to_value(record).map_err(|_| invalid())?;
    verify_record(frozen, launch, runtime, &value)?;
    let path = prebound::terminal_path(frozen.owner());
    let [stage, write] = stages(frozen);
    if [&path, &stage, &write].iter().any(|p| fsio::lexists(p)) {
        return Err(invalid());
    }
    checked()?;
    let payload = data::encode(&value);
    fsio::publish_fixed(&path, &stage, &write, &payload)?;
    let result = Successful::read(frozen, launch, deadline)?;
    if result.blob().bytes != payload {
        return Err(invalid());
    }
    checked()?;
    result.check(frozen, launch, deadline)?;
    Ok(result)
}
