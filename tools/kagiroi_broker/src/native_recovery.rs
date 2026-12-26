//! Exact stale-owner session cleanup. This produces a new cleanup witness;
//! it never invents the old command's exit status or rewrites its terminal.
use crate::{
    fsio, hostproc, native_launch, protected_data as data,
    scheduler::{Active, Custody},
};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicI32, Ordering},
    time::Duration,
};
mod capsule;
pub mod capture_commit;
mod capture_inputs;
pub mod capture_journal;
mod capture_provisional;
pub mod capture_resources;
pub(crate) mod containerization;
pub mod docgen;
pub mod forward;
mod observed_result;
pub mod owner;
pub mod prebuilt;
pub mod prelaunch;
pub(crate) mod publication;
pub mod snapshot;
use publication::Fixed;

pub const CONTRACT: &str = "NativeRecoveryV1";
const DEADLINE_MS: u64 = 10_000;
const MAX_SIGNALS: usize = 1024;
const INTENT: &str = "recovery-intent.json";
const TERMINAL: &str = "recovery-terminal.json";

pub(crate) struct ContainerizationResult {
    pub value: Value,
    pub custody: Blob,
    pub child: Blob,
    pub prebound: Blob,
    pub launch: Blob,
    pub publications: crate::reserved_publication::Bindings,
}

/// Shared original wait/child validation, limited to the signed V5 producer
/// kind. This read-only helper makes no publication or recovery decision.
pub(crate) fn containerization_result(
    active: &Active,
    producer: &crate::containerization_producer::Binding,
    bytes: &[u8],
) -> io::Result<ContainerizationResult> {
    containerization_result_inner(active, producer, bytes, false)
}

/// A historical producer is entered only from a strictly validated immutable
/// retirement anchor. Failure of the live-owner path never selects this path.
pub(crate) fn containerization_retired_result(
    context: &crate::scheduler::ActiveContext<'_>,
    anchor_path: &Path,
    producer: &crate::containerization_producer::Binding,
    bytes: &[u8],
) -> io::Result<(Box<Active>, Blob, ContainerizationResult)> {
    let crate::scheduler::ActiveRead::Valid(active) = crate::scheduler::read_active(
        context,
        anchor_path,
        crate::scheduler::ActiveKind::Retirement,
    ) else {
        return Err(data::invalid(
            "native_containerization_retirement_anchor_invalid",
        ));
    };
    let anchor = Blob::read(anchor_path, 1 << 20, Some(0o600))?;
    if anchor.bytes != active.payload || anchor.digest != active.digest {
        return Err(data::invalid(
            "native_containerization_retirement_anchor_changed",
        ));
    }
    let result = containerization_result_inner(&active, producer, bytes, true)?;
    if !anchor.unchanged() {
        return Err(data::invalid(
            "native_containerization_retirement_anchor_changed",
        ));
    }
    Ok((active, anchor, result))
}

fn containerization_result_inner(
    active: &Active,
    producer: &crate::containerization_producer::Binding,
    bytes: &[u8],
    historical: bool,
) -> io::Result<ContainerizationResult> {
    producer.validate_active(active)?;
    let binding = Binding::load(active)?;
    if binding.launch.resources.containerization_producer.as_ref() != Some(producer) {
        return Err(data::invalid(
            "native_containerization_producer_signature_mismatch",
        ));
    }
    let observed = if historical {
        observed_result::validate_containerization_historical(
            active,
            bytes,
            &binding.prebound.digest,
        )?
    } else {
        // The live producer owner closes itself under the current policy.
        observed_result::validate(
            active,
            bytes,
            None,
            crate::native_supervision::PolicyRule::Current,
        )?
    };
    if observed.value["status"] != "done"
        || observed.value["blocked"] != false
        || observed.value["execution"]["exit_code"] != 0
        || !binding.prebound.unchanged()
        || !binding.launch.blob.unchanged()
    {
        return Err(data::invalid(
            "native_containerization_producer_success_unobserved",
        ));
    }
    Ok(ContainerizationResult {
        value: observed.value,
        custody: observed.custody,
        child: observed.child,
        prebound: binding.prebound,
        publications: binding
            .launch
            .resources
            .owner_publications
            .clone()
            .ok_or_else(|| {
                data::invalid("native_containerization_producer_publications_missing")
            })?,
        launch: binding.launch.blob,
    })
}

fn check_budget(interrupt: &AtomicI32, deadline: u64) -> io::Result<()> {
    if interrupt.load(Ordering::SeqCst) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "native_recovery_interrupted",
        ));
    }
    if hostproc::monotonic_ms() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "native_recovery_deadline",
        ));
    }
    Ok(())
}

pub fn terminal_path(owner: &Path) -> PathBuf {
    owner.join("native-process-supervision-v1").join(TERMINAL)
}

fn record_ref(blob: &Blob) -> Value {
    json!({"path":blob.path,"digest":blob.digest})
}
fn identity(value: &hostproc::Observation) -> Value {
    json!({"pid":value.pid,"start_token":value.start_token,"session_id":value.session_id,"process_group_id":value.process_group_id})
}
fn parse_identity(value: &Value, sid: i32) -> io::Result<hostproc::Observation> {
    let pid = |v: &Value| {
        v.as_i64()
            .filter(|p| *p > 1 && *p <= i32::MAX as i64)
            .map(|p| p as i32)
    };
    if !data::keys(
        value,
        &["pid", "start_token", "session_id", "process_group_id"],
    ) || pid(&value["pid"]).is_none()
        || pid(&value["process_group_id"]).is_none()
        || value["session_id"] != sid
        || !value["start_token"]
            .as_str()
            .is_some_and(|s| s.strip_prefix("sha256:").is_some_and(data::hex64))
    {
        return Err(data::invalid("native_recovery_process_identity_invalid"));
    }
    Ok(hostproc::Observation {
        pid: pid(&value["pid"]).unwrap(),
        start_token: value["start_token"].as_str().unwrap().into(),
        session_id: sid,
        process_group_id: pid(&value["process_group_id"]).unwrap(),
        parent_pid: 0,
        terminal_state: false,
    })
}

struct Binding {
    root: Directory,
    prebound: Blob,
    launch: native_launch::Launch,
    intent_value: Value,
}
impl Binding {
    fn load(active: &Active) -> io::Result<Self> {
        if active.custody != Custody::Native
            || active.execution_class != "authority-free-local-diagnostic"
            || active.value["schema"] != "kagiroi.build_flight_broker.active.v2"
            || data::encode(&active.value) != active.payload
            || fsio::sha256_label(&active.payload) != active.digest
            || active.value["owner_evidence_root"]
                != active.owner_evidence_root.to_string_lossy().as_ref()
            || active.value["pid"] != active.pid
            || active.value["pid_identity"] != active.identity
            || active.value["action_id"] != active.action
            || active.value["lease_epoch"] != active.epoch
            || active.value["owner_nonce"] != active.nonce
            || active.value["source_generation"] != active.generation
            || active.value["execution_class"] != active.execution_class
        {
            return Err(data::invalid("native_recovery_active_binding_invalid"));
        }
        let root = Directory::private(
            &active
                .owner_evidence_root
                .join("native-process-supervision-v1"),
        )?;
        let prebound = native_launch::read_prebound(
            &active.owner_evidence_root,
            &active.action,
            active.epoch,
            &active.nonce,
        )?;
        let pre = prebound.json()?;
        if active.value["process_custody"]["prebound_digest"] != prebound.digest
            || pre["owner_pid"] != active.pid
            || pre["owner_start_token"] != format!("sha256:{}", active.identity)
        {
            return Err(data::invalid("native_recovery_prebound_not_frozen"));
        }
        let launch = native_launch::read_launch(&active.owner_evidence_root, &prebound)?;
        launch.resources.validate_active(active)?;
        launch
            .resources
            .check_publication_namespace(&active.owner_evidence_root)?;
        let intent_value = json!({"schema":"kagiroi.build_broker.native_recovery_intent.v2","contract":CONTRACT,
            "role":"diagnostic_fallback","execution_class":"authority-free-local-diagnostic",
            "active_record":active.value,"active_digest":active.digest,"prebound":record_ref(&prebound),"launch":record_ref(&launch.blob),
            "signals":[Kind::Stop.declaration(),Kind::Kill.declaration()],
            "signal_reentry":"same_birth_recorded_signals_only","suspension_release":"sigkill_after_anchor_only_closure",
            "deadline_ms":DEADLINE_MS,"max_signal_intents":MAX_SIGNALS,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        Ok(Self {
            root,
            prebound,
            launch,
            intent_value,
        })
    }
    fn unchanged(&self) -> bool {
        self.root.unchanged()
            && self.prebound.unchanged()
            && self.launch.blob.unchanged()
            && self
                .launch
                .resources
                .check_publication_namespace(self.root.path.parent().unwrap())
                .is_ok()
    }
    fn fence(
        &self,
        path: &Path,
        active: &Active,
        interrupt: &AtomicI32,
        deadline: u64,
    ) -> io::Result<()> {
        check_budget(interrupt, deadline)?;
        let current = Blob::read(path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if current.bytes != active.payload
            || current.digest != active.digest
            || !current.unchanged()
            || !self.unchanged()
            || hostproc::identity_status(active.pid as i32, &active.identity)
                != hostproc::IDENTITY_STALE
        {
            return Err(data::invalid("native_recovery_owner_fence_changed"));
        }
        Ok(())
    }
}

struct Signal {
    blob: Blob,
    target: hostproc::Observation,
    kind: Kind,
}
/// The signal a record authorizes for one exact birth. A stop freezes the
/// live anchor so that it cannot fork while the rest of its session is
/// closed; a kill terminates a recorded member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Stop,
    Kill,
}
impl Kind {
    fn signal(self) -> &'static str {
        match self {
            Self::Stop => "SIGSTOP",
            Self::Kill => "SIGKILL",
        }
    }
    fn number(self) -> i32 {
        match self {
            Self::Stop => libc::SIGSTOP,
            Self::Kill => libc::SIGKILL,
        }
    }
    fn effect_class(self) -> &'static str {
        match self {
            Self::Stop => "exact_birth_process_suspension",
            Self::Kill => "exact_birth_process_termination",
        }
    }
    fn declaration(self) -> Value {
        let target = match self {
            Self::Stop => "live_session_anchor",
            Self::Kill => "recorded_session_member",
        };
        json!({"signal":self.signal(),"effect_class":self.effect_class(),"target":target})
    }
}
fn signal_value(
    intent: &Blob,
    target: &hostproc::Observation,
    anchor: &hostproc::Observation,
    kind: Kind,
) -> Value {
    json!({"schema":"kagiroi.build_broker.native_recovery_signal.v2","contract":CONTRACT,
        "intent_digest":intent.digest,"target":identity(target),"anchor":identity(anchor),"signal":kind.signal(),
        "effect_class":kind.effect_class(),"authorization_mode":"validated_stale_owner_custody",
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}
fn signal_name(value: &Value) -> String {
    format!(
        "recovery-signal-{}.json",
        fsio::sha256_hex(&data::encode(value))
    )
}
fn parse_signal(
    value: &Value,
    intent: &Blob,
    sid: i32,
) -> io::Result<(hostproc::Observation, hostproc::Observation, Kind)> {
    let target = parse_identity(&value["target"], sid)?;
    let anchor = parse_identity(&value["anchor"], sid)?;
    let kind = [Kind::Stop, Kind::Kill]
        .into_iter()
        .find(|kind| value == &signal_value(intent, &target, &anchor, *kind))
        .ok_or_else(|| data::invalid("native_recovery_signal_invalid"))?;
    Ok((target, anchor, kind))
}
fn signal_files(root: &Path) -> io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let mut count = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        count += 1;
        if count > MAX_SIGNALS * 3 + 32 {
            return Err(data::invalid("native_recovery_roster_limit"));
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| data::invalid("native_recovery_name_invalid"))?;
        let name = if let Some(name) = name.strip_prefix('.') {
            name.strip_suffix(".stage")
                .or_else(|| name.strip_suffix(".write"))
                .unwrap_or(&name)
                .to_string()
        } else {
            name
        };
        if let Some(hex) = name
            .strip_prefix("recovery-signal-")
            .and_then(|s| s.strip_suffix(".json"))
        {
            if !data::hex64(hex) {
                return Err(data::invalid("native_recovery_signal_name_invalid"));
            }
            names.insert(name);
        } else if name.starts_with("recovery-") && name != INTENT && name != TERMINAL {
            return Err(data::invalid("native_recovery_unknown_frontier"));
        }
    }
    if names.len() > MAX_SIGNALS {
        return Err(data::invalid("native_recovery_signal_limit"));
    }
    Ok(names)
}
fn signals(
    binding: &Binding,
    intent: &Blob,
    fence: &mut impl FnMut() -> io::Result<()>,
    resume: bool,
) -> io::Result<Vec<Signal>> {
    signals_at(
        &binding.root.path,
        &binding.launch.birth,
        intent,
        fence,
        resume,
    )
}
fn signals_at(
    root: &Path,
    birth: &hostproc::Observation,
    intent: &Blob,
    fence: &mut impl FnMut() -> io::Result<()>,
    resume: bool,
) -> io::Result<Vec<Signal>> {
    let mut pending = Vec::new();
    for name in signal_files(root)? {
        let file = Fixed::new(root, &name)?;
        let bytes = file
            .candidate()?
            .ok_or_else(|| data::invalid("native_recovery_signal_missing"))?;
        let value = data::unique_json(&bytes)?;
        if data::encode(&value) != bytes {
            return Err(data::invalid("native_recovery_signal_encoding_invalid"));
        }
        let (target, anchor, kind) = parse_signal(&value, intent, birth.session_id)?;
        if name != signal_name(&value) {
            return Err(data::invalid("native_recovery_signal_digest_name_mismatch"));
        }
        pending.push((file, bytes, target, anchor, kind));
    }
    // Every observed member must connect back to the originally recorded
    // session birth. Cycles or an unrelated numeric SID cannot grant signals.
    let key = |p: &hostproc::Observation| fsio::sha256_hex(&data::encode(&identity(p)));
    let origin = key(birth);
    let mut known = BTreeSet::from([origin]);
    let mut targets = BTreeSet::new();
    for (_, _, target, _, kind) in &pending {
        if !targets.insert((key(target), kind.signal())) {
            return Err(data::invalid("native_recovery_duplicate_signal_target"));
        }
    }
    for _ in 0..=pending.len() {
        let before = known.len();
        for (_, _, target, anchor, _) in &pending {
            if known.contains(&key(anchor)) {
                known.insert(key(target));
            }
        }
        if before == known.len() {
            break;
        }
    }
    if pending.iter().any(|(_, _, target, anchor, _)| {
        !known.contains(&key(anchor)) || !known.contains(&key(target))
    }) {
        return Err(data::invalid("native_recovery_signal_lineage_invalid"));
    }
    let mut records = Vec::new();
    for (file, bytes, target, _, kind) in pending {
        let blob = if resume {
            file.publish(&bytes, fence)?
        } else {
            Blob::read(&file.path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?
        };
        records.push(Signal { blob, target, kind });
    }
    Ok(records)
}
fn matches_live(expected: &hostproc::Observation) -> io::Result<bool> {
    match hostproc::observe_detail(expected.pid) {
        Ok(observed) if observed.terminal_state || observed.start_token != expected.start_token => {
            Ok(false)
        }
        Ok(observed)
            if observed.session_id != expected.session_id
                || observed.process_group_id != expected.process_group_id =>
        {
            Err(data::invalid("native_recovery_live_member_changed_scope"))
        }
        Ok(_) => Ok(true),
        Err(_)
            if hostproc::identity_status(
                expected.pid,
                expected.start_token.strip_prefix("sha256:").unwrap_or(""),
            ) == hostproc::IDENTITY_STALE =>
        {
            Ok(false)
        }
        Err(unavailable) => Err(hostproc::indeterminate_with(
            io::ErrorKind::InvalidData,
            expected.pid,
            unavailable,
            "native_recovery_process_observation_unknown",
        )),
    }
}
fn anchor(witnesses: &[hostproc::Observation]) -> io::Result<Option<hostproc::Observation>> {
    for candidate in witnesses {
        if matches_live(candidate)? {
            return Ok(Some(candidate.clone()));
        }
    }
    Ok(None)
}

/// A live member of any credential (for example a running setuid-root
/// `/bin/ps`) is a member; an unreadable one is an observation error.
fn require_no_session_members(session_id: i32) -> io::Result<()> {
    if !hostproc::session_members(session_id, &[])?.is_empty() {
        return Err(data::invalid(
            "native_recovery_saved_closure_has_live_members",
        ));
    }
    Ok(())
}

pub struct Cleanup {
    pub terminal: Blob,
    pub active_digest: String,
    inputs: Vec<Blob>,
    directory: Directory,
    birth: hostproc::Observation,
    signaled: Vec<hostproc::Observation>,
}
impl Cleanup {
    pub fn reference(&self) -> Value {
        json!({"required":true,"terminal_path":self.terminal.path,"terminal_digest":self.terminal.digest})
    }
    pub fn unchanged(&self) -> bool {
        self.directory.unchanged()
            && self.terminal.unchanged()
            && self.inputs.iter().all(Blob::unchanged)
    }
    fn require_empty_session(&self) -> io::Result<()> {
        require_no_session_members(self.birth.session_id)?;
        if matches_live(&self.birth)? {
            return Err(data::invalid(
                "native_recovery_saved_closure_has_live_members",
            ));
        }
        for target in &self.signaled {
            if matches_live(target)? {
                return Err(data::invalid(
                    "native_recovery_saved_closure_has_live_members",
                ));
            }
        }
        Ok(())
    }
}

/// The stale no-auth guest owner recovery (plan §12.30) closes its signed
/// controller birth with this same closer and durable signal journal, under
/// its own root and intent. It returns the recorded signal intents; it never
/// observes an exit status, replays the workload or decides a verdict.
pub(crate) fn close_recorded_session(
    root: &Path,
    intent: &Blob,
    birth: &hostproc::Observation,
    fence: &dyn Fn() -> io::Result<()>,
) -> io::Result<Vec<Blob>> {
    let recorded = signals_at(root, birth, intent, &mut || fence(), true)?;
    let mut journal = FixedJournal {
        root,
        intent,
        recorded,
        fence,
    };
    close_session(
        birth,
        &mut journal,
        fence,
        &mut |sid| hostproc::session_members(sid, &[]),
        &mut |_, _| Ok(()),
    )?;
    Ok(journal.recorded.into_iter().map(|s| s.blob).collect())
}

/// Fresh OS observation for a saved guest closure: its session is empty and
/// neither the signed birth nor any recorded target is alive.
pub(crate) fn require_session_closed(
    birth: &hostproc::Observation,
    root: &Path,
    intent: &Blob,
) -> io::Result<()> {
    require_no_session_members(birth.session_id)?;
    if matches_live(birth)? {
        return Err(data::invalid(
            "native_recovery_saved_closure_has_live_members",
        ));
    }
    for signal in signals_at(root, birth, intent, &mut || Ok(()), false)? {
        if matches_live(&signal.target)? {
            return Err(data::invalid(
                "native_recovery_saved_closure_has_live_members",
            ));
        }
    }
    Ok(())
}

/// Historical validation alone is never retirement authority. Call while the
/// scheduler lock is still held, immediately before retiring the exact Active.
pub fn recheck_current(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<()> {
    let binding = Binding::load(active)?;
    binding.fence(
        active_path,
        active,
        interrupt,
        hostproc::monotonic_ms() + DEADLINE_MS,
    )?;
    if cleanup.active_digest != active.digest || !cleanup.unchanged() {
        return Err(data::invalid("native_recovery_cleanup_binding_changed"));
    }
    cleanup.require_empty_session()?;
    binding.fence(
        active_path,
        active,
        interrupt,
        hostproc::monotonic_ms() + DEADLINE_MS,
    )
}

/// Caller holds the scheduler lock and supplies its validated exact ActiveV2.
/// Re-entry may repeat only recorded, birth-checked SIGSTOP / SIGKILL signals.
pub fn recover(active_path: &Path, active: &Active, interrupt: &AtomicI32) -> io::Result<Cleanup> {
    let binding = Binding::load(active)?;
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    let mut fence = || binding.fence(active_path, active, interrupt, deadline);
    fence()?;
    let intent = Fixed::new(&binding.root.path, INTENT)?
        .publish(&data::encode(&binding.intent_value), &mut fence)?;
    let recorded = signals(&binding, &intent, &mut fence, true)?;
    // Persistent signal intents are an audit trail, not independent authority
    // for a possibly reused SID. Only the signed launch and observations made
    // in this process while a known generation is alive can authorize signals.
    let witnesses = vec![binding.launch.birth.clone()];
    let terminal = Fixed::new(&binding.root.path, TERMINAL)?;
    if let Some(candidate) = terminal.candidate()? {
        if data::encode(&data::unique_json(&candidate)?) != candidate {
            return Err(data::invalid("native_recovery_terminal_encoding_invalid"));
        }
        validate_terminal_value(
            &binding,
            &intent,
            &recorded,
            &data::unique_json(&candidate)?,
        )?;
        // A historical record is not current cleanup authority. Re-entry
        // needs fresh OS observations before it can support Active retirement.
        fence()?;
        if !hostproc::session_members(binding.launch.birth.session_id, &[])?.is_empty()
            || anchor(&witnesses)?.is_some()
        {
            return Err(data::invalid(
                "native_recovery_saved_closure_has_live_members",
            ));
        }
        for signal in &recorded {
            if matches_live(&signal.target)? {
                return Err(data::invalid(
                    "native_recovery_saved_closure_has_live_members",
                ));
            }
        }
        terminal.publish(&candidate, &mut fence)?;
        let closed = validate(active, None)?;
        fence()?;
        return Ok(closed);
    }
    let mut journal = FixedJournal {
        root: &binding.root.path,
        intent: &intent,
        recorded,
        fence: &fence,
    };
    close_session(
        &binding.launch.birth,
        &mut journal,
        &fence,
        &mut |sid| hostproc::session_members(sid, &[]),
        &mut |_, _| Ok(()),
    )?;
    let recorded = journal.recorded;
    let observer = hostproc::observe(std::process::id() as i32)
        .ok_or_else(|| data::invalid("native_recovery_actor_unavailable"))?;
    let value = json!({"schema":"kagiroi.build_broker.native_recovery_terminal.v1","contract":CONTRACT,
        "role":"diagnostic_fallback","execution_class":"authority-free-local-diagnostic","containment_scope":"same_posix_session",
        "intent":record_ref(&intent),"active_digest":active.digest,"action_id":active.action,"lease_epoch":active.epoch,"owner_nonce":active.nonce,
        "cleanup_complete":true,"observed_members_after":[],"exit_status_observed":false,"exit_code":null,
        "signal_intents":recorded.iter().map(|s| record_ref(&s.blob)).collect::<Vec<_>>(),
        "observer":{"pid":observer.pid,"start_token":observer.start_token},"observed_at":hostproc::now_utc(),"acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    validate_terminal_value(&binding, &intent, &recorded, &value)?;
    terminal.publish(&data::encode(&value), &mut fence)?;
    let closed = validate(active, None)?;
    fence()?;
    Ok(closed)
}

/// The durable signal journal of one recovery. `record` publishes the
/// authorization before the signal can be sent.
pub(crate) trait Journal {
    fn recorded(&self, target: &hostproc::Observation, kind: Kind) -> bool;
    fn record(
        &mut self,
        target: &hostproc::Observation,
        anchor: &hostproc::Observation,
        kind: Kind,
    ) -> io::Result<()>;
    fn targets(&self) -> Vec<hostproc::Observation>;
    fn check(&self) -> io::Result<()>;
}

struct FixedJournal<'a> {
    root: &'a Path,
    intent: &'a Blob,
    recorded: Vec<Signal>,
    fence: &'a dyn Fn() -> io::Result<()>,
}
impl Journal for FixedJournal<'_> {
    fn recorded(&self, target: &hostproc::Observation, kind: Kind) -> bool {
        self.recorded
            .iter()
            .any(|s| s.kind == kind && identity(&s.target) == identity(target))
    }
    fn record(
        &mut self,
        target: &hostproc::Observation,
        anchor: &hostproc::Observation,
        kind: Kind,
    ) -> io::Result<()> {
        if self.recorded.len() >= MAX_SIGNALS {
            return Err(data::invalid("native_recovery_signal_limit"));
        }
        let value = signal_value(self.intent, target, anchor, kind);
        let file = Fixed::new(self.root, &signal_name(&value))?;
        let blob = file.publish(&data::encode(&value), &mut || (self.fence)())?;
        self.recorded.push(Signal {
            blob,
            target: target.clone(),
            kind,
        });
        self.recorded.sort_by(|a, b| a.blob.path.cmp(&b.blob.path));
        Ok(())
    }
    fn targets(&self) -> Vec<hostproc::Observation> {
        self.recorded.iter().map(|s| s.target.clone()).collect()
    }
    fn check(&self) -> io::Result<()> {
        if !self.intent.unchanged() || self.recorded.iter().any(|s| !s.blob.unchanged()) {
            return Err(data::invalid("native_recovery_journal_changed"));
        }
        Ok(())
    }
}

/// A recovery failure with the raw facts of its last round. The facts are
/// `role=diagnostic_fallback` and never feed a decision; the error keeps the
/// kind and the message of the failure it wraps.
#[derive(Debug)]
pub struct Diagnosed {
    error: io::Error,
    observation: Value,
}
impl std::fmt::Display for Diagnosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for Diagnosed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// The diagnostic observation attached by `recover`, when there is one.
pub fn recovery_observation(error: &io::Error) -> Option<&Value> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<Diagnosed>())
        .map(|diagnosed| &diagnosed.observation)
}

/// Members of the session being closed (`hostproc::session_members` in
/// production).
pub(crate) type Members<'a> = &'a mut dyn FnMut(i32) -> io::Result<Vec<hostproc::Observation>>;
/// Test seam called after a round is recorded and before any signal.
pub(crate) type Probe<'a> =
    &'a mut dyn FnMut(&[hostproc::Observation], &hostproc::Observation) -> io::Result<()>;

struct Closer {
    session_id: i32,
    witnesses: Vec<hostproc::Observation>,
    /// The anchor that was observed stopped in the previous round.
    stopped: Option<Value>,
    anchor: Option<hostproc::Observation>,
    members: Vec<hostproc::Observation>,
    rounds: u64,
    transient: Option<io::Error>,
}
impl Closer {
    /// One round. `Ok(true)` once the session is observed empty and every
    /// recorded birth and witness is gone.
    fn round(
        &mut self,
        journal: &mut dyn Journal,
        fence: &dyn Fn() -> io::Result<()>,
        members_of: Members,
        probe: Probe,
    ) -> io::Result<bool> {
        journal.check()?;
        let members = members_of(self.session_id)?;
        self.members = members.clone();
        self.anchor = None;
        if members.is_empty() {
            if anchor(&self.witnesses)?.is_some() {
                return Err(data::invalid(
                    "native_recovery_empty_observation_inconsistent",
                ));
            }
            for target in journal.targets() {
                if matches_live(&target)? {
                    return Err(data::invalid(
                        "native_recovery_empty_observation_inconsistent",
                    ));
                }
            }
            return Ok(true);
        }
        if members.len() > MAX_SIGNALS {
            return Err(data::invalid("native_recovery_member_limit"));
        }
        // Record the whole observed set while a known generation is still
        // alive, before signaling any of its members (including the anchor).
        let current = anchor(&self.witnesses)?
            .ok_or_else(|| data::invalid("native_recovery_session_generation_unknown"))?;
        self.anchor = Some(current.clone());
        for member in &members {
            fence()?;
            if !matches_live(&current)? {
                return Err(data::invalid("native_recovery_anchor_changed"));
            }
            if !self
                .witnesses
                .iter()
                .any(|known| identity(known) == identity(member))
            {
                self.witnesses.push(member.clone());
            }
            if !journal.recorded(member, Kind::Kill) {
                journal.record(member, &current, Kind::Kill)?;
            }
        }
        probe(&members, &current)?;
        // A stopped anchor cannot fork. Every member it or a dying member can
        // still create is then enumerated while the anchor is a live witness.
        let stopped = hostproc::stopped_exact(&current);
        if !stopped {
            if !journal.recorded(&current, Kind::Stop) {
                journal.record(&current, &current, Kind::Stop)?;
            }
            self.signal(journal, fence, &current, Kind::Stop)?;
        }
        for member in &members {
            if identity(member) != identity(&current) {
                self.signal(journal, fence, member, Kind::Kill)?;
            }
        }
        // The anchor goes last, only when it is the sole member and was seen
        // stopped in this and the previous round (no fork since the earlier
        // enumeration). A process resumed from outside starts the count over.
        let key = identity(&current);
        let alone = members.len() == 1 && identity(&members[0]) == key;
        if alone && stopped && self.stopped.as_ref() == Some(&key) {
            self.signal(journal, fence, &current, Kind::Kill)?;
        }
        self.stopped = stopped.then_some(key);
        Ok(false)
    }

    fn signal(
        &self,
        journal: &mut dyn Journal,
        fence: &dyn Fn() -> io::Result<()>,
        target: &hostproc::Observation,
        kind: Kind,
    ) -> io::Result<()> {
        fence()?;
        if journal.check().is_err() || !journal.recorded(target, kind) {
            return Err(data::invalid("native_recovery_signal_changed"));
        }
        // Neither signal has a user handler. A prior unknown delivery is
        // never converted into workload replay or another TERM delivery.
        if matches_live(target)? {
            hostproc::signal_observed(target, kind.number())?;
        }
        Ok(())
    }

    fn diagnosed(&mut self, error: io::Error, journal: &dyn Journal) -> io::Error {
        // At the deadline a round that was still transient decides with the
        // same error it would have raised without observing again.
        let error = match self.transient.take() {
            Some(transient) if error.kind() == io::ErrorKind::TimedOut => transient,
            _ => error,
        };
        let recorded = |member: &hostproc::Observation| {
            [Kind::Stop, Kind::Kill]
                .into_iter()
                .filter(|kind| journal.recorded(member, *kind))
                .map(Kind::signal)
                .collect::<Vec<_>>()
        };
        let members = self
            .members
            .iter()
            .map(|member| {
                json!({"identity":identity(member),"parent_pid":member.parent_pid,
                    "witnessed":self.witnesses.iter().any(|w| identity(w) == identity(member)),
                    "recorded":recorded(member),"raw":hostproc::diagnostic(member.pid)})
            })
            .collect::<Vec<_>>();
        let witnesses = self
            .witnesses
            .iter()
            .map(|w| json!({"identity":identity(w),"raw":hostproc::diagnostic(w.pid)}))
            .collect::<Vec<_>>();
        let observation = json!({"role":"diagnostic_fallback","decision_input":false,
            "session_id":self.session_id,"rounds":self.rounds,
            "anchor":self.anchor.as_ref().map(identity),"members":members,"witnesses":witnesses,
            "transient_pid":hostproc::transient_pid(&error),"error":error.to_string()});
        io::Error::new(error.kind(), Diagnosed { error, observation })
    }
}

/// Empty the recorded session. Every signal targets an exact birth observed
/// in this process while a known session generation (`birth` or a member
/// seen while a witness was alive) is still alive; a member nothing alive
/// can vouch for is `native_recovery_session_generation_unknown`. The live
/// anchor is stopped first and killed last, so no member it creates can
/// outlive every witness. A typed transient observation is observed again in
/// the next round until the existing deadline.
pub(crate) fn close_session(
    birth: &hostproc::Observation,
    journal: &mut dyn Journal,
    fence: &dyn Fn() -> io::Result<()>,
    members_of: Members,
    probe: Probe,
) -> io::Result<()> {
    let mut closer = Closer {
        session_id: birth.session_id,
        witnesses: vec![birth.clone()],
        stopped: None,
        anchor: None,
        members: Vec::new(),
        rounds: 0,
        transient: None,
    };
    loop {
        if let Err(error) = fence() {
            return Err(closer.diagnosed(error, journal));
        }
        closer.rounds += 1;
        match closer.round(journal, fence, &mut *members_of, &mut *probe) {
            Ok(true) => return Ok(()),
            Ok(false) => closer.transient = None,
            Err(error) if hostproc::transient_pid(&error).is_some() => {
                closer.transient = Some(error);
            }
            Err(error) => return Err(closer.diagnosed(error, journal)),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn validate_terminal_value(
    binding: &Binding,
    intent: &Blob,
    signals: &[Signal],
    value: &Value,
) -> io::Result<()> {
    let active = &binding.intent_value["active_record"];
    if !data::keys(
        value,
        &[
            "schema",
            "contract",
            "role",
            "execution_class",
            "containment_scope",
            "intent",
            "active_digest",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "cleanup_complete",
            "observed_members_after",
            "exit_status_observed",
            "exit_code",
            "signal_intents",
            "observer",
            "observed_at",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ],
    ) || value["schema"] != "kagiroi.build_broker.native_recovery_terminal.v1"
        || value["contract"] != CONTRACT
        || value["role"] != "diagnostic_fallback"
        || value["execution_class"] != "authority-free-local-diagnostic"
        || value["containment_scope"] != "same_posix_session"
        || value["intent"] != record_ref(intent)
        || value["active_digest"] != binding.intent_value["active_digest"]
        || value["action_id"] != active["action_id"]
        || value["lease_epoch"] != active["lease_epoch"]
        || value["owner_nonce"] != active["owner_nonce"]
        || value["cleanup_complete"] != true
        || value["observed_members_after"] != json!([])
        || value["exit_status_observed"] != false
        || !value["exit_code"].is_null()
        || value["signal_intents"]
            != json!(
                signals
                    .iter()
                    .map(|s| record_ref(&s.blob))
                    .collect::<Vec<_>>()
            )
        || !value["observed_at"].as_str().is_some_and(|s| !s.is_empty())
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
        || value["direct_merge"] != false
    {
        return Err(data::invalid("native_recovery_terminal_invalid"));
    }
    let actor = &value["observer"];
    if !data::keys(actor, &["pid", "start_token"])
        || !actor["pid"]
            .as_i64()
            .is_some_and(|pid| pid > 1 && pid <= i32::MAX as i64)
        || !actor["start_token"]
            .as_str()
            .is_some_and(|s| s.strip_prefix("sha256:").is_some_and(data::hex64))
    {
        return Err(data::invalid("native_recovery_actor_invalid"));
    }
    Ok(())
}

pub fn validate(active: &Active, expected_digest: Option<&str>) -> io::Result<Cleanup> {
    let binding = Binding::load(active)?;
    let intent = Blob::read(
        &binding.root.path.join(INTENT),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    if intent.bytes != data::encode(&binding.intent_value) {
        return Err(data::invalid("native_recovery_intent_invalid"));
    }
    let records = signals(&binding, &intent, &mut || Ok(()), false)?;
    for name in [INTENT, TERMINAL] {
        for suffix in ["stage", "write"] {
            if fsio::lexists(&binding.root.path.join(format!(".{name}.{suffix}"))) {
                return Err(data::invalid("native_recovery_publication_incomplete"));
            }
        }
    }
    let terminal = Blob::read(
        &terminal_path(&active.owner_evidence_root),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    if expected_digest.is_some_and(|expected| expected != terminal.digest)
        || terminal.bytes != data::encode(&terminal.json()?)
    {
        return Err(data::invalid("native_recovery_terminal_digest_invalid"));
    }
    validate_terminal_value(&binding, &intent, &records, &terminal.json()?)?;
    let mut inputs = vec![intent, binding.prebound, binding.launch.blob];
    let signaled = records.iter().map(|s| s.target.clone()).collect();
    inputs.extend(records.into_iter().map(|s| s.blob));
    let cleanup = Cleanup {
        terminal,
        active_digest: active.digest.clone(),
        inputs,
        directory: binding.root,
        birth: binding.launch.birth,
        signaled,
    };
    if !cleanup.unchanged() {
        return Err(data::invalid("native_recovery_changed_during_validation"));
    }
    Ok(cleanup)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::hostproc::test_support::SetuidSession;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
    use std::time::{Duration, Instant};

    /// A `/bin/sh` session leader that forks one `/bin/sleep 60` per input
    /// line and prints its pid: the fork happens exactly when a test asks.
    struct Forker {
        leader: Child,
        input: ChildStdin,
        lines: BufReader<ChildStdout>,
        children: Vec<i32>,
    }
    impl Forker {
        fn start() -> Self {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", "while read -r line; do /bin/sleep 60 & echo $!; done"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            // SAFETY: setsid() is async-signal-safe and touches no Rust state.
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let mut leader = command.spawn().unwrap();
            let input = leader.stdin.take().unwrap();
            let lines = BufReader::new(leader.stdout.take().unwrap());
            Self {
                leader,
                input,
                lines,
                children: Vec::new(),
            }
        }
        fn birth(&self) -> hostproc::Observation {
            let pid = self.leader.id() as i32;
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(birth) = hostproc::observe(pid).filter(|b| b.session_id == pid) {
                    return birth;
                }
                assert!(Instant::now() < deadline, "forker leader not observed");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        /// Fork one member now and return it once it is observable.
        fn fork(&mut self) -> hostproc::Observation {
            writeln!(self.input, "fork").unwrap();
            self.input.flush().unwrap();
            let mut line = String::new();
            assert_ne!(self.lines.read_line(&mut line).unwrap(), 0, "forker exited");
            let pid: i32 = line.trim().parse().unwrap();
            self.children.push(pid);
            let sid = self.leader.id() as i32;
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(child) = hostproc::observe(pid).filter(|c| c.session_id == sid) {
                    return child;
                }
                assert!(Instant::now() < deadline, "forked member not observed");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        fn pid(&self) -> i32 {
            self.leader.id() as i32
        }
    }
    impl Drop for Forker {
        fn drop(&mut self) {
            for pid in self.children.iter().copied().chain([self.pid()]) {
                // SAFETY: signaling has no memory-safety preconditions. The
                // pids are this fixture's own children and grandchildren.
                unsafe {
                    libc::kill(pid, libc::SIGCONT);
                    libc::kill(pid, libc::SIGKILL);
                }
            }
            let _ = self.leader.wait();
        }
    }

    /// The in-memory journal of a test recovery.
    #[derive(Default)]
    struct Memory {
        records: Vec<(hostproc::Observation, hostproc::Observation, Kind)>,
    }
    impl Journal for Memory {
        fn recorded(&self, target: &hostproc::Observation, kind: Kind) -> bool {
            self.records
                .iter()
                .any(|(t, _, k)| identity(t) == identity(target) && *k == kind)
        }
        fn record(
            &mut self,
            target: &hostproc::Observation,
            anchor: &hostproc::Observation,
            kind: Kind,
        ) -> io::Result<()> {
            self.records.push((target.clone(), anchor.clone(), kind));
            Ok(())
        }
        fn targets(&self) -> Vec<hostproc::Observation> {
            self.records.iter().map(|(t, _, _)| t.clone()).collect()
        }
        fn check(&self) -> io::Result<()> {
            Ok(())
        }
    }

    fn fence_until(deadline: Instant) -> impl Fn() -> io::Result<()> {
        move || {
            if Instant::now() >= deadline {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "native_recovery_deadline",
                ))
            } else {
                Ok(())
            }
        }
    }

    fn gone(observation: &hostproc::Observation) -> bool {
        hostproc::observe(observation.pid)
            .is_none_or(|o| o.terminal_state || o.start_token != observation.start_token)
    }

    fn live_members(sid: i32) -> io::Result<Vec<hostproc::Observation>> {
        hostproc::session_members(sid, &[])
    }

    /// The flight race, deterministically: the leader forks after the round
    /// was enumerated and recorded and before any signal. The new member is
    /// born while the leader is a live witness, so it must be closed too.
    #[test]
    fn a_member_forked_after_the_recorded_round_is_closed_under_a_live_anchor() {
        let mut forker = Forker::start();
        let birth = forker.birth();
        let mut memory = Memory::default();
        let mut forked = None;
        let fence = fence_until(Instant::now() + Duration::from_secs(10));
        let result = close_session(
            &birth,
            &mut memory,
            &fence,
            &mut live_members,
            &mut |members, anchor| {
                if forked.is_none() {
                    assert_eq!(members.len(), 1, "the first round sees the leader only");
                    assert_eq!(identity(anchor), identity(&birth));
                    forked = Some(forker.fork());
                }
                Ok(())
            },
        );
        let child = forked.expect("the probe forked");
        assert!(result.is_ok(), "{result:?}");
        assert!(gone(&birth) && gone(&child));
        assert!(memory.recorded(&birth, Kind::Stop));
        assert!(memory.recorded(&birth, Kind::Kill));
        let (_, anchor, _) = memory
            .records
            .iter()
            .find(|(t, _, k)| identity(t) == identity(&child) && *k == Kind::Kill)
            .expect("the forked member is recorded");
        assert_eq!(identity(anchor), identity(&birth));
        assert!(
            !memory.recorded(&child, Kind::Stop),
            "only the anchor is suspended"
        );
    }

    /// A member that nothing alive can vouch for stays fail-closed, and the
    /// failure carries the raw facts of the residual member.
    #[test]
    fn a_member_left_after_the_anchor_dies_externally_is_generation_unknown() {
        let mut forker = Forker::start();
        let birth = forker.birth();
        let mut memory = Memory::default();
        let mut forked = None;
        let fence = fence_until(Instant::now() + Duration::from_secs(10));
        let leader = forker.pid();
        let result = close_session(
            &birth,
            &mut memory,
            &fence,
            &mut live_members,
            &mut |_, _| {
                if forked.is_none() {
                    forked = Some(forker.fork());
                    // SAFETY: the fixture's own leader, killed from outside
                    // the recovery after its child was forked.
                    assert_eq!(unsafe { libc::kill(leader, libc::SIGKILL) }, 0);
                }
                Ok(())
            },
        );
        let child = forked.expect("the probe forked");
        let error = result.unwrap_err();
        assert_eq!(
            error.to_string(),
            "native_recovery_session_generation_unknown"
        );
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!gone(&child), "an unvouched member was signaled");
        assert!(!memory.recorded(&child, Kind::Kill));
        let observation = recovery_observation(&error).expect("diagnostic observation");
        assert_eq!(observation["role"], "diagnostic_fallback");
        assert_eq!(observation["decision_input"], false);
        assert!(observation["anchor"].is_null());
        let members = observation["members"].as_array().unwrap();
        assert_eq!(members.len(), 1, "{observation}");
        assert_eq!(members[0]["identity"], identity(&child));
        assert_eq!(members[0]["witnessed"], false);
        assert_eq!(members[0]["recorded"], json!([]));
        let raw = &members[0]["raw"];
        assert_eq!(raw["pid"], child.pid);
        assert_eq!(raw["sid"], birth.session_id);
        assert_eq!(raw["pgid"], child.process_group_id);
        for key in ["ppid", "p_stat", "birth_sec", "birth_usec"] {
            assert!(raw[key].is_i64(), "{key}: {raw}");
        }
    }

    /// A stopped anchor resumed from outside forks again: the new member is
    /// still recorded under the live anchor, and the anchor is not killed on
    /// the stale "stopped last round" fact.
    #[test]
    fn an_anchor_resumed_from_outside_is_not_closed_early() {
        let mut forker = Forker::start();
        let birth = forker.birth();
        let leader = forker.pid();
        let mut memory = Memory::default();
        let mut calls = 0;
        let mut forked = None;
        let fence = fence_until(Instant::now() + Duration::from_secs(10));
        let result = close_session(
            &birth,
            &mut memory,
            &fence,
            &mut live_members,
            &mut |members, anchor| {
                calls += 1;
                assert!(!gone(&birth), "anchor killed before probe call {calls}");
                assert_eq!(identity(anchor), identity(&birth));
                if calls == 3 {
                    // Rounds 1 and 2 stopped the anchor and saw it stopped once.
                    assert!(hostproc::stopped_exact(anchor));
                    assert_eq!(members.len(), 1);
                    // SAFETY: the fixture's own leader.
                    assert_eq!(unsafe { libc::kill(leader, libc::SIGCONT) }, 0);
                    forked = Some(forker.fork());
                }
                if calls == 4 {
                    let child = forked.as_ref().unwrap();
                    assert!(members.iter().any(|m| identity(m) == identity(child)));
                }
                Ok(())
            },
        );
        assert!(result.is_ok(), "{result:?}");
        let child = forked.expect("the probe forked");
        assert!(
            calls >= 5,
            "closure needs two stopped rounds again: {calls}"
        );
        assert!(gone(&birth) && gone(&child));
        assert!(memory.recorded(&child, Kind::Kill));
    }

    /// An anchor resumed from outside on every round never closes: the
    /// recovery fails at its deadline and never kills the anchor early.
    #[test]
    fn an_anchor_kept_running_from_outside_fails_at_the_deadline() {
        let forker = Forker::start();
        let birth = forker.birth();
        let leader = forker.pid();
        let mut memory = Memory::default();
        let fence = fence_until(Instant::now() + Duration::from_millis(1500));
        let result = close_session(
            &birth,
            &mut memory,
            &fence,
            &mut live_members,
            &mut |_, _| {
                // SAFETY: the fixture's own leader.
                assert_eq!(unsafe { libc::kill(leader, libc::SIGCONT) }, 0);
                Ok(())
            },
        );
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "native_recovery_deadline");
        assert!(!gone(&birth), "a resumed anchor was killed");
        assert!(memory.recorded(&birth, Kind::Stop));
        drop(forker);
    }

    /// The retired custodian never signalled a live birth twice. Natively a
    /// signal is authorized once, by its durable record, and only an exact
    /// live birth is ever delivered to: a killed member that is gone (or a
    /// zombie) is never recorded or signalled again in later rounds, and an
    /// anchor resumed from outside on every round keeps its one recorded
    /// SIGSTOP (the redelivery of that same idempotent stop is the only
    /// repeat) while its one recorded SIGKILL is never delivered. The
    /// recovery still fails at its original deadline.
    #[test]
    fn a_signalled_birth_is_recorded_once_and_the_deadline_is_kept() {
        let mut forker = Forker::start();
        let birth = forker.birth();
        let leader = forker.pid();
        let mut memory = Memory::default();
        let mut forked = None;
        let mut rounds = 0;
        let mut seen_after_kill = 0;
        let started = Instant::now();
        let fence = fence_until(started + Duration::from_millis(1500));
        let result = close_session(
            &birth,
            &mut memory,
            &fence,
            &mut live_members,
            &mut |members, _| {
                rounds += 1;
                if let Some(child) = forked.as_ref()
                    && rounds > 2
                    && members.iter().any(|m| identity(m) == identity(child))
                {
                    seen_after_kill += 1;
                }
                if forked.is_none() {
                    forked = Some(forker.fork());
                }
                // SAFETY: the fixture's own leader.
                assert_eq!(unsafe { libc::kill(leader, libc::SIGCONT) }, 0);
                Ok(())
            },
        );
        let elapsed = started.elapsed();
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "native_recovery_deadline");
        assert!(elapsed >= Duration::from_millis(1500), "{elapsed:?}");
        assert!(
            elapsed < Duration::from_millis(3000),
            "deadline extended: {elapsed:?}"
        );
        assert!(rounds >= 5, "too few rounds to show a repeat: {rounds}");
        let child = forked.expect("the probe forked");
        assert!(gone(&child), "the recorded member survived its SIGKILL");
        assert_eq!(seen_after_kill, 0, "a killed member was enumerated again");
        assert!(!gone(&birth), "a resumed anchor was killed");
        let count = |target: &hostproc::Observation, kind: Kind| {
            memory
                .records
                .iter()
                .filter(|(t, _, k)| identity(t) == identity(target) && *k == kind)
                .count()
        };
        // The anchor's SIGKILL is recorded with the first observed set but,
        // with the anchor resumed every round, is never delivered.
        assert_eq!(count(&birth, Kind::Stop), 1);
        assert_eq!(count(&birth, Kind::Kill), 1);
        assert_eq!(count(&child, Kind::Kill), 1);
        assert_eq!(count(&child, Kind::Stop), 0);
        assert_eq!(memory.records.len(), 3, "{} records", memory.records.len());
        drop(forker);
    }

    fn transient(pid: i32) -> io::Error {
        io::Error::other(hostproc::TransientIndeterminate {
            pid,
            reason: "session_member_identity_unavailable",
        })
    }

    /// Only the typed transient shape is observed again, and only until the
    /// deadline, where it decides with its original error.
    #[test]
    fn only_a_typed_transient_observation_is_observed_again() {
        let fence = || fence_until(Instant::now() + Duration::from_secs(10));
        // A transient round in the middle of the closure is retried.
        let forker = Forker::start();
        let birth = forker.birth();
        let mut memory = Memory::default();
        let mut calls = 0;
        let result = close_session(
            &birth,
            &mut memory,
            &fence(),
            &mut |sid| {
                calls += 1;
                if calls == 2 {
                    return Err(transient(sid));
                }
                live_members(sid)
            },
            &mut |_, _| Ok(()),
        );
        assert!(result.is_ok(), "{result:?}");
        assert!(gone(&birth));
        drop(forker);
        // The same error without the transient type is not retried.
        let forker = Forker::start();
        let birth = forker.birth();
        let mut calls = 0;
        let error = close_session(
            &birth,
            &mut Memory::default(),
            &fence(),
            &mut |sid| {
                calls += 1;
                if calls == 2 {
                    return Err(io::Error::other("session_member_identity_unavailable"));
                }
                live_members(sid)
            },
            &mut |_, _| Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "session_member_identity_unavailable");
        assert_eq!(calls, 2);
        assert!(!gone(&birth), "an untyped failure must stop at once");
        drop(forker);
        // A transient shape that never resolves keeps its own error at the
        // deadline; the anchor is not closed on it.
        let forker = Forker::start();
        let birth = forker.birth();
        let mut calls = 0;
        let error = close_session(
            &birth,
            &mut Memory::default(),
            &fence_until(Instant::now() + Duration::from_millis(500)),
            &mut |sid| {
                calls += 1;
                if calls == 1 {
                    return live_members(sid);
                }
                Err(transient(sid))
            },
            &mut |_, _| Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "session_member_identity_unavailable");
        assert_eq!(
            recovery_observation(&error).unwrap()["transient_pid"],
            birth.session_id
        );
        assert!(calls > 2, "the transient round was not observed again");
        assert!(!gone(&birth));
        drop(forker);
    }

    #[test]
    fn a_live_setuid_member_keeps_the_saved_closure_open() {
        let session = SetuidSession::start();
        let sid = session.session();
        assert_eq!(
            require_no_session_members(sid).unwrap_err().to_string(),
            "native_recovery_saved_closure_has_live_members"
        );
        drop(session);
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Err(error) = require_no_session_members(sid) {
            assert_eq!(
                error.to_string(),
                "native_recovery_saved_closure_has_live_members"
            );
            assert!(Instant::now() < deadline, "session {sid} never emptied");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
