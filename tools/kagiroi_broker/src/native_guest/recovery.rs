//! Stale no-auth guest owner closure (plan §12.30). The bash custodian closes
//! the same three frontiers with the Active's stale failure seed, and so does
//! this closure:
//! - a launched owner without a custody terminal: the signed controller
//!   birth's session is emptied with the existing recorded-signal closer;
//! - a launched owner whose original custody terminal (success or failure,
//!   validated by its own reader) is durable but whose result slot is empty
//!   (bash `unpublished_owner_terminal`): the custody is bound, never upgraded;
//! - a prelaunch owner (no signed launch, stage or write frontier; the exec
//!   gate never granted a workload, as `NativePrelaunchRecoveryV1`): published
//!   through the fixed owner names; the unsigned reservations stay empty.
//! The workload is never replayed and no exit status, guest stop or capture
//! success is inferred. A complete original result is forwarded by
//! `forward`, never replaced. Any other frontier (a partial custody or result,
//! an auth or Containerization family, foreign bytes) is preserved and rejected.
use super::{
    failure::Failed,
    launch::Launch,
    prebound::{self, Frozen},
    retirement,
    terminal::Successful,
    workload::Workload,
};
use crate::{
    docgen, evidence, fsio, hostproc,
    native_recovery::{self, publication::Fixed},
    protected_data as data, reserved_publication,
    scheduler::{Active, Custody, StateRoots},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicI32, Ordering},
};

pub const CONTRACT: &str = "NativeGuestStaleOwnerRecoveryV1";
const TERMINAL_SCHEMA: &str = "kagiroi.build_broker.native_guest_recovery_terminal.v1";
const PLAN_SCHEMA: &str = "kagiroi.build_broker.native_guest_recovery_owner_plan.v1";
const BINDING_SCHEMA: &str = "kagiroi.build_broker.native_guest_recovery_binding.v1";
const DIRECTORY: &str = "native-guest-recovery-v1";
const INTENT: &str = "recovery-intent.json";
const TERMINAL: &str = "recovery-terminal.json";
const PLAN: &str = "guest-owner-plan.json";
/// The same bound as the generic native session closure.
const DEADLINE_MS: u64 = 10_000;
pub const REASON: &str = "stale_owner_process_exit";
pub const EXIT_CODE: i32 = 78;
const PUBLISHED: [&str; 3] = ["result", "publication", "terminal"];
const OWNER_STEMS: [&str; 4] = [
    "result",
    "publication",
    "native-same-posix-session-diagnostic",
    "terminal",
];

fn invalid() -> io::Error {
    data::invalid("native_guest_recovery_invalid_or_changed")
}
pub fn directory(owner: &Path) -> PathBuf {
    owner.join(DIRECTORY)
}
fn reference(blob: &Blob) -> Value {
    json!({"path":blob.path,"digest":blob.digest})
}
fn controller(birth: &hostproc::Observation) -> Value {
    json!({"pid":birth.pid,"start_token":birth.start_token,"session_id":birth.session_id,
        "process_group_id":birth.process_group_id})
}
fn payload(path: &Path, bytes: &[u8]) -> Value {
    json!({"path":path,"digest":fsio::sha256_label(bytes),"payload_b64":STANDARD.encode(bytes)})
}

/// The recovered frontier. `launch` is absent only for a prelaunch owner;
/// `custody` is the original custody terminal of a launched owner.
struct Scope {
    frozen: Frozen,
    launch: Option<Launch>,
    custody: Option<data::HeldBlob>,
}
impl Scope {
    fn frontier(&self) -> &'static str {
        match (&self.launch, &self.custody) {
            (None, _) => "prelaunch",
            (Some(_), None) => "launched_without_custody",
            (Some(_), Some(_)) => "launched_custody_result_unpublished",
        }
    }
    fn unchanged(&self) -> bool {
        self.frozen.unchanged()
            && self
                .launch
                .as_ref()
                .is_none_or(|launch| launch.unchanged(&self.frozen))
            && self.custody.as_ref().is_none_or(data::HeldBlob::unchanged)
    }
}

/// Read the original custody terminal with its own schema-specific reader.
/// A custody that does not verify is never bound or upgraded.
pub(super) fn verified_custody(
    frozen: &Frozen,
    launch: &Launch,
    deadline: u64,
) -> io::Result<data::HeldBlob> {
    let path = prebound::terminal_path(frozen.owner());
    let blob = Blob::read(&path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let held = blob.hold()?;
    let digest = match blob.json()?["schema"].as_str() {
        Some(super::terminal::SCHEMA) => Successful::read(frozen, launch, deadline)?
            .blob()
            .digest
            .clone(),
        Some(super::failure::SCHEMA) => Failed::read(frozen, launch, deadline)?
            .blob()
            .digest
            .clone(),
        _ => return Err(invalid()),
    };
    if digest != blob.digest || !held.unchanged() {
        return Err(invalid());
    }
    Ok(held)
}

/// The only family this closure accepts: the fixed QEMU
/// workload in one of the three frontiers above.
fn family(active: &Active, linked: bool, deadline: u64) -> io::Result<Scope> {
    if active.custody != Custody::NativeGuest
        || active.execution_class != "qemu-guest-contained"
        || active.nlink != if linked { 2 } else { 1 }
        || data::unique_json(&active.payload)? != active.value
        || fsio::sha256_label(&active.payload) != active.digest
    {
        return Err(invalid());
    }
    let owner = &active.owner_evidence_root;
    if active.result_path != owner.join("result.json")
        || active.publication_path != owner.join("publication.json")
        || active.terminal_path != owner.join("terminal.json")
    {
        return Err(invalid());
    }
    let frozen = Frozen::read(active)?;
    match frozen.workload() {
        Workload::QemuHvf(_) => {}
        Workload::Containerization(_) => return Err(invalid()),
    }
    let custody = prebound::directory(owner);
    // A partially written custody or launch record is an unknown frontier.
    for name in [
        ".terminal.stage.json",
        ".terminal.write.json",
        ".launch.stage.json",
        ".launch.write.json",
    ] {
        if fsio::lexists(&custody.join(name)) {
            return Err(invalid());
        }
    }
    if !fsio::lexists(&prebound::launch_path(owner)) {
        // Prelaunch: exactly the frozen prebound and its projection.
        let mut names = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(&custody)? {
            names.insert(entry?.file_name().into_string().map_err(|_| invalid())?);
        }
        if names
            != ["prebound.json", "projection.json"]
                .map(String::from)
                .into_iter()
                .collect()
            || !frozen.unchanged()
        {
            return Err(invalid());
        }
        return Ok(Scope {
            frozen,
            launch: None,
            custody: None,
        });
    }
    let launch = Launch::read(&frozen)?;
    let custody = if fsio::lexists(&prebound::terminal_path(owner)) {
        Some(verified_custody(&frozen, &launch, deadline)?)
    } else {
        None
    };
    Ok(Scope {
        frozen,
        launch: Some(launch),
        custody,
    })
}

/// A prelaunch owner's unsigned reservations stay empty single-link inodes.
fn reservations_empty(owner: &Path) -> io::Result<()> {
    let directory = owner.join(reserved_publication::DIRECTORY);
    if !fsio::lexists(&directory) {
        return Ok(());
    }
    for entry in std::fs::read_dir(&directory)? {
        let entry = entry?;
        let name = entry.file_name().into_string().map_err(|_| invalid())?;
        let stem = name.strip_suffix(".bin").ok_or_else(invalid)?;
        let metadata = std::fs::symlink_metadata(entry.path())?;
        use std::os::unix::fs::MetadataExt;
        if !OWNER_STEMS.contains(&stem)
            || !metadata.is_file()
            || metadata.len() != 0
            || metadata.nlink() != 1
            || metadata.mode() & 0o7777 != 0o600
        {
            return Err(invalid());
        }
    }
    Ok(())
}

/// The Active's original failure seed, unchanged except for the explicit
/// recovery observations. Its wrapper exit stays null (never observed).
fn seed(active: &Active) -> io::Result<Value> {
    let result = active.value["result_seed"].clone();
    if result["schema"] != "kagiroi.build_flight_broker.v1"
        || result["contract"] != "BuildFlightBrokerV1"
        || result["status"] != "awaiting_review"
        || result["blocked"] != true
        || result["blocking_reason"] != REASON
        || result["execution"]["exit_code"] != EXIT_CODE
        || result["execution"]["role"] != "owner"
        || result["execution"]["pid"] != active.pid
        || result["execution"].get("wrapper_exit_code") != Some(&Value::Null)
        || result["lease"]["epoch"] != active.epoch
        || result["lease"]["owner_nonce"] != active.nonce
        || result["lease"]["owner_pid"] != active.pid
        || result["action_identity"]["digest"] != active.action
        || result["action_identity"]["execution_class"] != active.execution_class
        || result["action_identity"]["qemu_guest_projection_in_identity"] != true
        || result["source_generation"]["before"] != active.generation
        || result["acceptance_eligible"] != false
        || result["release_proof"] != false
        || result["publication_complete"] != false
        || result["child_receipt"] != json!({"path":"","digest":"","verified":false})
        || result["request_metadata"]["qemu_guest_consumer_failure"]
            != json!({"required":false,"contract":"not_applicable"})
        || result["authorized_source_transition"] != docgen::Evidence::default().transition
    {
        return Err(invalid());
    }
    Ok(result)
}

fn intent_value(active: &Active, scope: &Scope) -> Value {
    json!({"schema":"kagiroi.build_broker.native_guest_recovery_intent.v1","contract":CONTRACT,
        "role":"diagnostic_fallback","execution_class":"qemu-guest-contained","workload":scope.frozen.workload(),
        "frontier":scope.frontier(),
        "active_record":active.value,"active_digest":active.digest,"prebound":reference(scope.frozen.blob()),
        "launch":scope.launch.as_ref().map(|l| reference(l.blob())),
        "controller":scope.launch.as_ref().map(|l| controller(l.birth())),
        "custody_terminal":scope.custody.as_ref().map(|c| reference(&c.blob)),
        "signals":[{"signal":"SIGSTOP","effect_class":"exact_birth_process_suspension","target":"live_session_anchor"},
            {"signal":"SIGKILL","effect_class":"exact_birth_process_termination","target":"recorded_session_member"}],
        "signal_reentry":"same_birth_recorded_signals_only","workload_replay":false,
        "deadline_ms":DEADLINE_MS,"effect_class":"exact_birth_session_closure_then_owner_failure_publication",
        "authorization_mode":"validated_stale_owner_custody","rollback_posture":"preserve_existing_frontiers",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

fn terminal_value(
    active: &Active,
    scope: &Scope,
    intent: &Blob,
    signals: &[Blob],
    observer: &hostproc::Observation,
    observed_at: &str,
) -> Value {
    json!({"schema":TERMINAL_SCHEMA,"contract":CONTRACT,"role":"diagnostic_fallback",
        "execution_class":"qemu-guest-contained","workload":scope.frozen.workload(),"intent":reference(intent),
        "frontier":scope.frontier(),
        "active_digest":active.digest,"action_id":active.action,"lease_epoch":active.epoch,"owner_nonce":active.nonce,
        "launch":scope.launch.as_ref().map(|l| reference(l.blob())),
        "controller":scope.launch.as_ref().map(|l| controller(l.birth())),
        "custody_terminal":scope.custody.as_ref().map(|c| reference(&c.blob)),
        "workload_launched":scope.launch.is_some(),
        "cleanup_complete":true,"observed_members_after":[],"exit_status_observed":false,"exit_code":null,
        "guest_stopped_observed":false,"capture_success_proven":false,"workload_replayed":false,
        "signal_intents":signals.iter().map(reference).collect::<Vec<_>>(),
        "observer":{"pid":observer.pid,"start_token":observer.start_token},"observed_at":observed_at,
        "host_descendant_containment_claim":false,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

/// A saved terminal is the same record except its own observer and time.
fn validate_terminal(
    value: &Value,
    active: &Active,
    scope: &Scope,
    intent: &Blob,
    signals: &[Blob],
) -> io::Result<()> {
    let observer = &value["observer"];
    let observed_at = value["observed_at"].as_str().ok_or_else(invalid)?;
    let pid = observer["pid"].as_i64().ok_or_else(invalid)?;
    let token = observer["start_token"].as_str().ok_or_else(invalid)?;
    if pid <= 1
        || pid > i64::from(i32::MAX)
        || !token.strip_prefix("sha256:").is_some_and(data::hex64)
        || observed_at.is_empty()
        || !data::keys(observer, &["pid", "start_token"])
    {
        return Err(invalid());
    }
    let expected = terminal_value(
        active,
        scope,
        intent,
        signals,
        &hostproc::Observation {
            pid: pid as i32,
            start_token: token.into(),
            session_id: 0,
            process_group_id: 0,
            parent_pid: 0,
            terminal_state: false,
        },
        observed_at,
    );
    if *value != expected {
        return Err(invalid());
    }
    Ok(())
}

struct Plan {
    value: Value,
    result: Vec<u8>,
    publication: Vec<u8>,
    terminal: Vec<u8>,
}

fn binding(recovery: &Blob) -> Value {
    json!({"schema":BINDING_SCHEMA,"contract":CONTRACT,"required":true,"complete":true,
        "recovery_terminal":reference(recovery),"blocking_reason":REASON,"exit_code":EXIT_CODE,
        "controller_wait_observed":false,"guest_stopped_observed":false,"capture_success_proven":false,
        "workload_replayed":false,"acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

fn plan(active: &Active, recovery: &Blob, source_after: &str) -> io::Result<Plan> {
    if !data::hex64(source_after) {
        return Err(invalid());
    }
    let mut result = seed(active)?;
    // Recovery observations only; the original wait was never observed.
    result["source_generation"]["after"] = json!(source_after);
    result["source_generation"]["stable"] = json!(source_after == active.generation);
    result["stale_owner_recovered"] = json!(true);
    result["request_metadata"]["qemu_guest_consumer_failure"] = binding(recovery);
    let result = data::encode(&result);
    let result_digest = fsio::sha256_label(&result);
    let publication = data::encode(&data::unique_json(&evidence::publication(
        &evidence::Publication {
            snapshot: None,
            action_id: &active.action,
            source_generation: source_after,
            epoch: active.epoch,
            nonce: &active.nonce,
            result_path: &active.result_path.to_string_lossy(),
            result_digest_hex: result_digest.strip_prefix("sha256:").ok_or_else(invalid)?,
            terminal_path: &active.terminal_path.to_string_lossy(),
            transition: &docgen::Evidence::default().transition,
        },
    ))?);
    let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
        snapshot: None,
        capture_references: None,
        action_id: &active.action,
        source_generation: source_after,
        epoch: active.epoch,
        nonce: &active.nonce,
        result_path: &active.result_path.to_string_lossy(),
        result_digest: &result_digest,
        publication_path: &active.publication_path.to_string_lossy(),
        publication_digest: &fsio::sha256_label(&publication),
        diagnostics: vec![],
        custody_terminal_path: &recovery.path.to_string_lossy(),
        custody_terminal_digest: &recovery.digest,
        status: "awaiting_review",
        blocked: true,
        reason: REASON,
        exit_code: EXIT_CODE,
    });
    let value = json!({"schema":PLAN_SCHEMA,"contract":CONTRACT,"state":"failure_planned",
        "active_digest":active.digest,"recovery_terminal":reference(recovery),"source_after":source_after,
        "result":payload(&active.result_path,&result),"publication":payload(&active.publication_path,&publication),
        "terminal":payload(&active.terminal_path,&terminal),"effect_class":"local_owner_failure_publication",
        "authorization_mode":"validated_stale_owner_custody","rollback_posture":"preserve_existing_frontiers",
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    Ok(Plan {
        value,
        result,
        publication,
        terminal,
    })
}

impl Plan {
    fn bytes(&self, stem: &str) -> &[u8] {
        match stem {
            "result" => &self.result,
            "publication" => &self.publication,
            _ => &self.terminal,
        }
    }
}

/// A saved plan must be exactly the plan this Active and recovery terminal
/// produce for its own recorded source observation.
fn saved_plan(bytes: &[u8], active: &Active, recovery: &Blob) -> io::Result<Plan> {
    let value = data::unique_json(bytes)?;
    if data::encode(&value) != bytes {
        return Err(invalid());
    }
    let source = value["source_after"].as_str().ok_or_else(invalid)?;
    let expected = plan(active, recovery, source)?;
    if expected.value != value {
        return Err(invalid());
    }
    Ok(expected)
}

/// Caller holds the scheduler lock, has authenticated `active` at
/// `active_path`, observed its owner identity stale, and supplies a fresh
/// source observation. Re-entry repeats only the recorded closure frontier.
pub fn recover(
    active_path: &Path,
    active: &Active,
    source_after: &str,
    interrupt: &AtomicI32,
) -> io::Result<()> {
    recover_with(active_path, active, source_after, interrupt, &|active| {
        hostproc::identity_status(active.pid as i32, &active.identity) == hostproc::IDENTITY_STALE
    })
}

/// `recover` with the owner liveness observation as a test seam.
fn recover_with(
    active_path: &Path,
    active: &Active,
    source_after: &str,
    interrupt: &AtomicI32,
    owner_stale: &dyn Fn(&Active) -> bool,
) -> io::Result<()> {
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    let scope = family(active, false, deadline)?;
    if !owner_stale(active) {
        return Err(invalid());
    }
    let owner = active.owner_evidence_root.clone();
    let root = directory(&owner);
    if !fsio::lexists(&root) {
        // Nothing may be published before the closure root exists.
        match &scope.launch {
            Some(launch) => launch
                .resources()
                .verify_empty_publications(&scope.frozen)?,
            None => untouched(&owner)?,
        }
        std::fs::DirBuilder::new().mode(0o700).create(&root)?;
        fsio::fsync_dir(&owner)?;
    }
    let directory_identity = Directory::private(&root)?;
    let fence = || -> io::Result<()> {
        if interrupt.load(Ordering::SeqCst) != 0 || hostproc::monotonic_ms() >= deadline {
            return Err(invalid());
        }
        let current = Blob::read(active_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if current.bytes != active.payload
            || current.digest != active.digest
            || !current.unchanged()
            || !directory_identity.unchanged()
            || !scope.unchanged()
            || !owner_stale(active)
            || (scope.launch.is_none() && fsio::lexists(&prebound::launch_path(&owner)))
        {
            return Err(invalid());
        }
        Ok(())
    };
    fence()?;
    let intent = Fixed::new(&root, INTENT)?
        .publish(&data::encode(&intent_value(active, &scope)), &mut || {
            fence()
        })?;
    let signals = match &scope.launch {
        Some(launch) => {
            native_recovery::close_recorded_session(&root, &intent, launch.birth(), &fence)?
        }
        None => Vec::new(),
    };
    fence()?;
    let terminal = Fixed::new(&root, TERMINAL)?;
    let recovery = match terminal.candidate()? {
        Some(bytes) => {
            let value = data::unique_json(&bytes)?;
            if data::encode(&value) != bytes {
                return Err(invalid());
            }
            validate_terminal(&value, active, &scope, &intent, &signals)?;
            terminal.publish(&bytes, &mut || fence())?
        }
        None => {
            let observer = hostproc::observe(std::process::id() as i32)
                .ok_or_else(|| data::invalid("native_guest_recovery_actor_unavailable"))?;
            let value = terminal_value(
                active,
                &scope,
                &intent,
                &signals,
                &observer,
                &hostproc::now_utc(),
            );
            terminal.publish(&data::encode(&value), &mut || fence())?
        }
    };
    if let Some(launch) = &scope.launch {
        native_recovery::require_session_closed(launch.birth(), &root, &intent)?;
    }
    let saved = Fixed::new(&root, PLAN)?;
    let planned = match saved.candidate()? {
        Some(bytes) => saved_plan(&bytes, active, &recovery)?,
        None => plan(active, &recovery, source_after)?,
    };
    saved.publish(&data::encode(&planned.value), &mut || fence())?;
    match &scope.launch {
        Some(launch) => {
            let bindings = launch.resources().owner_publications();
            for stem in PUBLISHED {
                let file = bindings.files.get(stem).ok_or_else(invalid)?;
                let slots = reserved_publication::owner_slots(&owner, stem)?;
                reserved_publication::Reserved::open(
                    file,
                    &slots,
                    reserved_publication::OWNER_MASKS,
                )?
                .publish_owner(&owner, stem, planned.bytes(stem), &mut || fence())?;
            }
        }
        None => {
            // As NativePrelaunchRecoveryV1: the fixed owner names, with the
            // unsigned reservations retained empty and never adopted.
            for stem in PUBLISHED {
                Fixed::owner(&owner, stem)?.publish(planned.bytes(stem), &mut || {
                    fence()?;
                    reservations_empty(&owner)
                })?;
            }
        }
    }
    fence()?;
    let closed = Chain::open(active, hostproc::monotonic_ms() + DEADLINE_MS)?;
    closed.check(deadline)?;
    if let Some(launch) = &scope.launch {
        native_recovery::require_session_closed(launch.birth(), &root, &intent)?;
    }
    fence()
}

/// A prelaunch owner published nothing: no owner slot frontier at all.
fn untouched(owner: &Path) -> io::Result<()> {
    for stem in OWNER_STEMS {
        if Fixed::owner(owner, stem)?.topology()?.0 != 0 {
            return Err(invalid());
        }
    }
    reservations_empty(owner)
}

/// Read-only closure of a recovered guest owner (also through the shared
/// exact two-alias retirement witness). It grants no actor rights.
pub struct Chain {
    original: Active,
    scope: Scope,
    root: Directory,
    intent: data::HeldBlob,
    recovery: data::HeldBlob,
    plan: data::HeldBlob,
    published: Vec<data::HeldBlob>,
    linked: Option<retirement::Linked>,
    invalidated: Cell<bool>,
}
impl Chain {
    pub fn open(active: &Active, deadline: u64) -> io::Result<Self> {
        Self::read(active, None, deadline)
    }
    pub(crate) fn open_linked_retirement(
        active: &Active,
        roots: &StateRoots,
        deadline: u64,
    ) -> io::Result<Self> {
        let linked = retirement::Linked::open(active, roots)?;
        Self::read(active, Some(linked), deadline)
    }
    fn read(
        active: &Active,
        linked: Option<retirement::Linked>,
        deadline: u64,
    ) -> io::Result<Self> {
        if hostproc::monotonic_ms() >= deadline {
            return Err(invalid());
        }
        let scope = family(active, linked.is_some(), deadline)?;
        let path = directory(&active.owner_evidence_root);
        let root = Directory::private(&path)?;
        let read = |path: &Path| {
            Blob::read(path, fsio::MAX_RECEIPT_BYTES, Some(0o600)).and_then(|blob| blob.hold())
        };
        let published = PUBLISHED
            .iter()
            .map(|stem| read(&active.owner_evidence_root.join(format!("{stem}.json"))))
            .collect::<io::Result<Vec<_>>>()?;
        let chain = Self {
            original: active.clone(),
            intent: read(&path.join(INTENT))?,
            recovery: read(&path.join(TERMINAL))?,
            plan: read(&path.join(PLAN))?,
            scope,
            root,
            published,
            linked,
            invalidated: Cell::new(false),
        };
        chain.check(deadline)?;
        Ok(chain)
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        if self.invalidated.get() {
            return Err(invalid());
        }
        let result = (|| {
            if let Some(linked) = &self.linked {
                linked.check()?;
            }
            let held = || {
                [&self.intent, &self.recovery, &self.plan]
                    .into_iter()
                    .chain(self.published.iter())
                    .all(|b| b.unchanged())
            };
            if hostproc::monotonic_ms() >= deadline
                || !held()
                || !self.root.unchanged()
                || !self.scope.unchanged()
            {
                return Err(invalid());
            }
            // Only the closure's own records; any other entry is unknown.
            let mut names = std::collections::BTreeSet::new();
            for entry in std::fs::read_dir(&self.root.path)? {
                let name = entry?.file_name().into_string().map_err(|_| invalid())?;
                if !(name == INTENT
                    || name == TERMINAL
                    || name == PLAN
                    || name
                        .strip_prefix("recovery-signal-")
                        .and_then(|n| n.strip_suffix(".json"))
                        .is_some_and(data::hex64))
                {
                    return Err(invalid());
                }
                names.insert(name);
            }
            let intent = &self.intent.blob;
            if intent.json()? != intent_value(&self.original, &self.scope) {
                return Err(invalid());
            }
            let recovery = self.recovery.blob.json()?;
            let signals = recovery["signal_intents"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .map(|r| {
                    let path = PathBuf::from(r["path"].as_str().ok_or_else(invalid)?);
                    let blob = Blob::read(&path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
                    if path.parent() != Some(self.root.path.as_path()) || r["digest"] != blob.digest
                    {
                        return Err(invalid());
                    }
                    Ok(blob)
                })
                .collect::<io::Result<Vec<_>>>()?;
            if names.len() != 3 + signals.len() {
                return Err(invalid());
            }
            validate_terminal(&recovery, &self.original, &self.scope, intent, &signals)?;
            let planned = saved_plan(&self.plan.blob.bytes, &self.original, &self.recovery.blob)?;
            for (stem, held) in PUBLISHED.iter().zip(&self.published) {
                if held.blob.bytes != planned.bytes(stem) {
                    return Err(invalid());
                }
            }
            match &self.scope.launch {
                Some(launch) => launch
                    .resources()
                    .verify_failed_owner_publications(&self.scope.frozen)?,
                None => {
                    reservations_empty(&self.original.owner_evidence_root)?;
                    let diagnostic = Fixed::owner(
                        &self.original.owner_evidence_root,
                        "native-same-posix-session-diagnostic",
                    )?;
                    if diagnostic.topology()?.0 != 0 {
                        return Err(invalid());
                    }
                }
            }
            if !held()
                || [&self.intent, &self.recovery, &self.plan]
                    .into_iter()
                    .chain(self.published.iter())
                    .any(|b| !b.metadata_unchanged())
                || !self.scope.unchanged()
            {
                return Err(invalid());
            }
            if let Some(linked) = &self.linked {
                linked.check()?;
            }
            Ok(())
        })();
        if result.is_err() {
            self.invalidated.set(true);
        }
        result
    }
    pub fn result(&self) -> &Blob {
        &self.published[0].blob
    }
    pub fn terminal(&self) -> &Blob {
        &self.published[2].blob
    }
    pub fn adoption_digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"BuildFlightBrokerTerminalV2.native-guest-recovered-owner-adoption.v1\0");
        let mut add = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        };
        add(&self.original.payload);
        if let Some(linked) = &self.linked {
            add(&linked.comparison());
        }
        let launched = self
            .scope
            .launch
            .iter()
            .flat_map(|l| [l.inputs().projection(), l.blob()]);
        for blob in [self.scope.frozen.blob()]
            .into_iter()
            .chain(launched)
            .chain(self.scope.custody.iter().map(|c| &c.blob))
            .chain([&self.intent.blob, &self.recovery.blob, &self.plan.blob])
            .chain(self.published.iter().map(|b| &b.blob))
        {
            add(&data::encode(
                &json!({"path":blob.path,"identity":blob.identity}),
            ));
            add(&blob.bytes);
        }
        format!("sha256:{}", hex::encode(hash.finalize()))
    }
}

/// Whether this Active is in the closure's family and namespace at all.
pub fn present(active: &Active) -> bool {
    fsio::lexists(&directory(&active.owner_evidence_root))
}

#[cfg(test)]
mod tests;
