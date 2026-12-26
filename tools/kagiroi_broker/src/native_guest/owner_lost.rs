//! Failure-only closure of a native Containerization owner whose broker
//! process is gone (for example SIGKILL while the VM ran, or a stop before
//! its signed launch). The workload is never replayed and no process is
//! signalled.
//!
//! Before launch: the exec gate grants the workload only after the signed
//! launch record is durable, so the complete absence of the record and its
//! stage/write frontier leaves no workload or session to observe (the same
//! contract as the generic `NativePrelaunchRecoveryV1`, and as the Bash
//! broker, which closes a dead owner with its `stale_owner_process_exit`
//! seed). Its owner records are published with the fixed no-replace protocol
//! because the reservations were never signed.
//!
//! Admission: the original frozen prebound and signed launch, no terminal of
//! any kind, the original owner identity stale, the original controller's
//! exact birth no longer live and its session and process group empty. The
//! runner's own stop receipt is held when present; its absence is recorded
//! as `vm_stop_observed=false`. The wait of the original controller was not
//! observed and is recorded as such. The owner records are published only
//! into the original signed reservations, with the Active's own failure seed.
use super::{
    guest_evidence::{self, Stopped},
    launch::Launch,
    prebound::{self, Frozen},
    workload::Workload,
};
use crate::{
    docgen, evidence, fsio, hostproc, protected_data as data, reserved_publication,
    scheduler::{Active, Custody},
};
use serde_json::{Value, json};
use std::{io, path::Path};

pub const CONTRACT: &str = "NativeContainerizationOwnerLostV1";
const SCHEMA: &str = "kagiroi.build_broker.native_containerization_owner_lost.v1";
pub const REASON: &str = "stale_owner_process_exit";
pub const EXIT: i32 = 78;

fn invalid() -> io::Error {
    data::invalid("native_containerization_owner_lost_invalid_or_changed")
}

fn native(frozen: &Frozen) -> io::Result<()> {
    if frozen.workload() != Workload::Containerization(crate::containerization_projection::MODE) {
        return Err(invalid());
    }
    Ok(())
}

/// The observation of the original controller: never a wait. The exact
/// birth must be stale and its session and process group must be empty.
fn controller(birth: &hostproc::Observation) -> io::Result<Value> {
    controller_evaluated(birth, &mut ControllerEvaluation::default())
}

/// What `controller` evaluated, in its order. A check after the first one
/// that refused is not evaluated (`None`); nothing is observed again.
#[derive(Debug, Default)]
pub(crate) struct ControllerEvaluation {
    pub identity_status: Option<i32>,
    /// The members, or the observation's error (with its kind and errno).
    pub session_members: Option<Result<Vec<hostproc::Observation>, String>>,
    /// `kill -0 -pgid`: live, and the errno when it was refused.
    pub process_group: Option<(bool, Option<i32>)>,
}

/// `controller`, recording each value it judged.
pub(crate) fn controller_evaluated(
    birth: &hostproc::Observation,
    evaluation: &mut ControllerEvaluation,
) -> io::Result<Value> {
    let refused = || data::invalid("native_containerization_owner_lost_controller_live_or_unknown");
    let hex = birth
        .start_token
        .strip_prefix("sha256:")
        .ok_or_else(invalid)?;
    let identity = hostproc::identity_status(birth.pid, hex);
    evaluation.identity_status = Some(identity);
    if identity != hostproc::IDENTITY_STALE {
        return Err(refused());
    }
    let members = hostproc::session_members(birth.session_id, &[]);
    evaluation.session_members = Some(match &members {
        Ok(members) => Ok(members.clone()),
        Err(error) => Err(format!(
            "{error} (kind {:?}, raw_os_error {:?})",
            error.kind(),
            error.raw_os_error()
        )),
    });
    if !members?.is_empty() {
        return Err(refused());
    }
    let group = hostproc::group_liveness(birth.process_group_id);
    evaluation.process_group = Some(group);
    if group.0 {
        return Err(refused());
    }
    Ok(controller_shape(birth))
}

fn owner_stale(active: &Active) -> io::Result<()> {
    if hostproc::identity_status(active.pid as i32, &active.identity) != hostproc::IDENTITY_STALE {
        return Err(invalid());
    }
    Ok(())
}

fn controller_shape(birth: &hostproc::Observation) -> Value {
    json!({"pid":birth.pid,"start_token":birth.start_token,"session_id":birth.session_id,
        "process_group_id":birth.process_group_id,"wait_observed":false,"identity_status":"stale",
        "session_member_count":0,"process_group_live":false})
}

fn launch_frontier(owner: &Path) -> bool {
    let directory = prebound::directory(owner);
    [
        prebound::launch_path(owner),
        directory.join(".launch.stage.json"),
        directory.join(".launch.write.json"),
    ]
    .iter()
    .any(|p| fsio::lexists(p))
}

fn record(
    frozen: &Frozen,
    launch: Option<&Launch>,
    stopped: Option<&Stopped>,
    controller: Value,
) -> io::Result<Value> {
    let pre = frozen.blob().json()?;
    let mut value = json!({"schema":SCHEMA,"contract":CONTRACT,"implementation":"kagiroi-broker",
        "role":"diagnostic_fallback","execution_class":frozen.workload().execution_class(),
        "workload":frozen.workload(),"prebound_digest":frozen.blob().digest,
        "launched":launch.is_some(),
        "launch_record":launch.map(|l| json!({"path":l.blob().path,"digest":l.blob().digest})),
        "controller":controller,"guest_stopped":stopped.map(Stopped::value),
        "guest_stopped_references":stopped.map(Stopped::bindings).unwrap_or_default(),
        "status":if launch.is_some() {"terminal_owner_lost"} else {"terminal_owner_lost_before_launch"},
        "blocking_reason":REASON,"verdict_exit_code":EXIT,"cleanup_complete":true,
        "workload_replayed":false,"host_descendant_containment_claim":false,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    for key in [
        "action_id",
        "lease_epoch",
        "owner_nonce",
        "owner_pid",
        "owner_start_token",
        "source_generation",
        "policy_sha256",
    ] {
        value[key] = pre[key].clone();
    }
    Ok(value)
}

/// The exact owner records of the closure: the Active's own failure seed,
/// its publication and TerminalV2 naming the owner-lost record as custody.
fn owner_records(active: &Active, custody: &data::Blob) -> io::Result<[(String, Vec<u8>); 3]> {
    let seed = &active.value["result_seed"];
    if seed["status"] != "awaiting_review"
        || seed["blocked"] != true
        || seed["blocking_reason"] != REASON
        || seed["action_identity"]["digest"] != active.action
    {
        return Err(invalid());
    }
    let result = data::encode(seed);
    let result_digest = fsio::sha256_label(&result);
    let publication = evidence::publication(&evidence::Publication {
        snapshot: None,
        action_id: &active.action,
        source_generation: &active.generation,
        epoch: active.epoch,
        nonce: &active.nonce,
        result_path: &active.result_path.to_string_lossy(),
        result_digest_hex: result_digest.strip_prefix("sha256:").ok_or_else(invalid)?,
        terminal_path: &active.terminal_path.to_string_lossy(),
        transition: &docgen::Evidence::default().transition,
    });
    let publication = data::encode(&data::unique_json(&publication)?);
    let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
        snapshot: None,
        capture_references: None,
        action_id: &active.action,
        source_generation: &active.generation,
        epoch: active.epoch,
        nonce: &active.nonce,
        result_path: &active.result_path.to_string_lossy(),
        result_digest: &result_digest,
        publication_path: &active.publication_path.to_string_lossy(),
        publication_digest: &fsio::sha256_label(&publication),
        diagnostics: vec![],
        custody_terminal_path: &custody.path.to_string_lossy(),
        custody_terminal_digest: &custody.digest,
        status: "awaiting_review",
        blocked: true,
        reason: REASON,
        exit_code: EXIT,
    });
    let terminal = data::encode(&data::unique_json(&terminal)?);
    Ok([
        ("result".into(), result),
        ("publication".into(), publication),
        ("terminal".into(), terminal),
    ])
}

/// The caller holds the scheduler lock and has already failed to read a
/// complete original success or failure chain for this exact Active.
pub fn close(active: &Active, deadline: u64) -> io::Result<()> {
    if active.custody != Custody::NativeGuest
        || active.nlink != 1
        || active.execution_class != "descendant-contained"
        || hostproc::monotonic_ms() >= deadline
    {
        return Err(invalid());
    }
    owner_stale(active)?;
    let frozen = Frozen::read(active)?;
    native(&frozen)?;
    let owner = frozen.owner().to_path_buf();
    let custody_path = prebound::terminal_path(&owner);
    let directory = prebound::directory(&owner);
    if [
        &custody_path,
        &directory.join(".terminal.stage.json"),
        &directory.join(".terminal.write.json"),
        &active.result_path,
        &active.publication_path,
        &active.terminal_path,
    ]
    .iter()
    .any(|p| fsio::lexists(p))
    {
        // A partial or foreign frontier is preserved, never completed.
        return Err(invalid());
    }
    let launched = launch_frontier(&owner);
    let launch = launched.then(|| Launch::read(&frozen)).transpose()?;
    let (controller, stopped) = match &launch {
        Some(launch) => {
            let controller = controller(launch.birth())?;
            let projection = launch.inputs().projection().json()?;
            (
                controller,
                Some(guest_evidence::Stopped::read(
                    &frozen,
                    &projection,
                    deadline,
                )?),
            )
        }
        None => (Value::Null, None),
    };
    let value = record(&frozen, launch.as_ref(), stopped.as_ref(), controller)?;
    let fence = || -> io::Result<()> {
        owner_stale(active)?;
        if hostproc::monotonic_ms() >= deadline
            || !frozen.unchanged()
            || launch.as_ref().is_some_and(|l| !l.unchanged(&frozen))
            || (launch.is_none() && launch_frontier(&owner))
        {
            return Err(invalid());
        }
        stopped.as_ref().map_or(Ok(()), |s| s.check(deadline))
    };
    fence()?;
    fsio::publish_fixed(
        &custody_path,
        &directory.join(".terminal.stage.json"),
        &directory.join(".terminal.write.json"),
        &data::encode(&value),
    )?;
    let custody = data::Blob::read(&custody_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    if custody.bytes != data::encode(&value) {
        return Err(invalid());
    }
    let mut publish_fence = || -> io::Result<()> {
        fence()?;
        if !custody.unchanged() {
            return Err(invalid());
        }
        Ok(())
    };
    for (stem, bytes) in owner_records(active, &custody)? {
        match &launch {
            Some(launch) => {
                let bindings = launch.resources().owner_publication_bindings();
                let slots = reserved_publication::owner_slots(&owner, &stem)?;
                let file = bindings.files.get(&stem).ok_or_else(invalid)?;
                let reserved = reserved_publication::Reserved::open(
                    file,
                    &slots,
                    reserved_publication::OWNER_MASKS,
                )?;
                reserved.publish_owner(&owner, &stem, &bytes, &mut publish_fence)?;
            }
            // Unsigned reservations are never adopted or rewritten.
            None => {
                crate::native_recovery::publication::Fixed::owner(&owner, &stem)?
                    .publish(&bytes, &mut publish_fence)?;
            }
        }
    }
    Chain::open(active, deadline)?;
    Ok(())
}

/// Read-only validation of a completed owner-lost closure.
pub struct Chain {
    held: Vec<data::HeldBlob>,
    stopped: Option<Stopped>,
    digest: String,
}
impl Chain {
    pub fn open(active: &Active, deadline: u64) -> io::Result<Self> {
        if active.custody != Custody::NativeGuest
            || !matches!(active.nlink, 1 | 2)
            || active.execution_class != "descendant-contained"
        {
            return Err(invalid());
        }
        let frozen = Frozen::read(active)?;
        native(&frozen)?;
        let owner = frozen.owner().to_path_buf();
        let read = |path: &Path| -> io::Result<data::HeldBlob> {
            data::Blob::read(path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?.hold()
        };
        let custody = read(&prebound::terminal_path(&owner))?;
        let value = custody.blob.json()?;
        if custody.blob.bytes != data::encode(&value) || value["contract"] != CONTRACT {
            return Err(invalid());
        }
        let launch = match value["launched"].as_bool() {
            Some(true) => Some(Launch::read(&frozen)?),
            Some(false) if !launch_frontier(&owner) => None,
            _ => return Err(invalid()),
        };
        let stopped = match &launch {
            Some(launch) => {
                let projection = launch.inputs().projection().json()?;
                Some(guest_evidence::Stopped::read(
                    &frozen,
                    &projection,
                    deadline,
                )?)
            }
            None => None,
        };
        let controller = launch
            .as_ref()
            .map_or(Value::Null, |l| controller_shape(l.birth()));
        let expected = record(&frozen, launch.as_ref(), stopped.as_ref(), controller)?;
        if value != expected {
            return Err(invalid());
        }
        let records = owner_records(active, &custody.blob)?;
        let mut held = vec![custody];
        for ((_, bytes), path) in records.iter().zip([
            &active.result_path,
            &active.publication_path,
            &active.terminal_path,
        ]) {
            let blob = read(path)?;
            if blob.blob.bytes != *bytes {
                return Err(invalid());
            }
            held.push(blob);
        }
        if let Some(launch) = &launch {
            launch
                .resources()
                .verify_failed_owner_publications(&frozen)?;
        }
        let mut bytes =
            b"BuildFlightBrokerTerminalV2.native-containerization-owner-lost.v1\0".to_vec();
        bytes.extend(&active.payload);
        for blob in &held {
            bytes.extend(data::encode(
                &json!({"path":blob.blob.path,"identity":blob.blob.identity}),
            ));
            bytes.extend(&blob.blob.bytes);
        }
        let chain = Self {
            held,
            stopped,
            digest: fsio::sha256_label(&bytes),
        };
        chain.check(deadline)?;
        Ok(chain)
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        if self.held.iter().any(|b| !b.unchanged()) {
            return Err(invalid());
        }
        self.stopped.as_ref().map_or(Ok(()), |s| s.check(deadline))
    }
    pub fn terminal_digest(&self) -> &str {
        &self.held[3].blob.digest
    }
    pub fn adoption_digest(&self) -> &str {
        &self.digest
    }
}

#[cfg(test)]
mod tests;
