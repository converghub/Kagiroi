//! Stale native owners that never launched a workload: guard-only requests
//! and owners that stopped before their signed `NativeLaunchV1` record became
//! durable. The exec gate grants a workload only after that record is durable,
//! so its complete absence (no record, stage or write frontier) leaves no
//! session to observe or signal. Recovery closes the original ActiveV2 failure
//! seed through a separate immutable `NativePrelaunchRecoveryV1` record and a
//! frozen owner plan. It never replays a workload, invents a wait status,
//! adopts or rewrites the unsigned publication reservations, or removes the
//! git-common repository guard: the next guard acquisition retires a dead
//! holder through the singleflight stale-owner rule, exactly as for bash.
use super::{DEADLINE_MS, check_budget, owner, publication::Fixed};
use crate::{
    evidence, fsio, hostproc, native_launch, protected_data as data, reserved_publication,
    scheduler::{Active, Custody},
};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicI32,
};

pub const CONTRACT: &str = "NativePrelaunchRecoveryV1";
const RECORD: &str = "recovery-prelaunch.json";
const PLAN: &str = "recovery-prelaunch-plan.json";
const PREBOUND: &str = "supervision-prebound.json";
const SUPERVISION: &str = "supervision-terminal.json";
const OWNER_STEMS: [&str; 4] = [
    "result",
    "publication",
    "native-same-posix-session-diagnostic",
    "terminal",
];
/// Owner-side plans of the launched recovery and producer lanes. Any of them
/// without a launch record is an inconsistent frontier, never prelaunch.
const LAUNCHED_ONLY: [&str; 6] = [
    "recovery-owner-plan.json",
    "recovery-forward-plan.json",
    "prebuilt-publication-plan.json",
    "prebuilt-xtask-materialization.json",
    crate::containerization_producer::publication::PLAN,
    "containerization-unplanned-resources.json",
];

pub fn terminal_path(owner: &Path) -> PathBuf {
    owner.join("native-process-supervision-v1").join(RECORD)
}
fn plan_slots(owner: &Path) -> [PathBuf; 3] {
    [
        owner.join(PLAN),
        owner.join(format!(".{PLAN}.stage")),
        owner.join(format!(".{PLAN}.write")),
    ]
}
/// A frozen prelaunch plan exists in any publication state.
pub fn planned(active: &Active) -> bool {
    plan_slots(&active.owner_evidence_root)
        .iter()
        .any(|path| fsio::lexists(path))
}

/// Guard-only, ordinary and prebuilt producer owners only.
pub fn eligible(active: &Active) -> bool {
    let seed = &active.value["result_seed"];
    active.custody == Custody::Native
        && active.execution_class == "authority-free-local-diagnostic"
        && active.value["capture"]["required"] == false
        && active.value["wrapper_capsule"]["required"] == false
        && seed["development_cycle_parent_observation"]["required"] == false
        && seed["feedback_only_broker_observation"]["required"] == false
        && seed["artifact_writer"]["required"] == false
        && seed["command"] != json!(crate::docgen::COMMAND)
        && seed["command"]
            .as_array()
            .is_some_and(|args| args.iter().all(Value::is_string))
}

/// `Ok(true)` only when no part of a launch record exists. A launch stage or
/// write frontier, or a launched-recovery record without its launch, is never
/// reinterpreted as prelaunch.
pub fn route(active: &Active) -> io::Result<bool> {
    crate::prebuilt::prejoin::require_observation_closed(active)?;
    if !eligible(active) {
        return Ok(false);
    }
    let owner = &active.owner_evidence_root;
    let launch = native_launch::path(owner);
    if fsio::lexists(&launch) {
        return Ok(false);
    }
    let root = launch.parent().unwrap();
    for name in [
        ".supervision-launch.stage.json",
        ".supervision-launch.write.json",
        "recovery-intent.json",
        ".recovery-intent.json.stage",
        ".recovery-intent.json.write",
        "recovery-terminal.json",
        ".recovery-terminal.json.stage",
        ".recovery-terminal.json.write",
    ] {
        if fsio::lexists(&root.join(name)) {
            return Err(data::invalid("native_prelaunch_launch_frontier_incomplete"));
        }
    }
    for name in LAUNCHED_ONLY {
        for slot in [
            name.to_string(),
            format!(".{name}.stage"),
            format!(".{name}.write"),
        ] {
            if fsio::lexists(&owner.join(slot)) {
                return Err(data::invalid("native_prelaunch_launched_lane_frontier"));
            }
        }
    }
    Ok(true)
}

/// One empty, single-link, private reservation inode of the original owner.
/// It carries no signature, so it is observed and retained, never adopted.
#[derive(Clone)]
struct Reservation {
    stem: &'static str,
    path: PathBuf,
    identity: data::Identity,
}
impl Reservation {
    fn observe(owner: &Path) -> io::Result<(Directory, Vec<Self>)> {
        let stems = OWNER_STEMS.to_vec();
        let directory = owner.join(reserved_publication::DIRECTORY);
        let identity = Directory::private(&directory)?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&directory)? {
            names.push(
                entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| data::invalid("native_prelaunch_reservation_name_invalid"))?,
            );
            if names.len() > stems.len() {
                return Err(data::invalid("native_prelaunch_reservation_roster_invalid"));
            }
        }
        names.sort();
        let mut expected = stems
            .iter()
            .map(|stem| format!("{stem}.bin"))
            .collect::<Vec<_>>();
        expected.sort();
        if names != expected {
            return Err(data::invalid("native_prelaunch_reservation_roster_invalid"));
        }
        let mut reservations = Vec::new();
        for stem in stems {
            let path = reserved_publication::reservation(owner, stem);
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.file_type().is_file()
                || metadata.mode() & 0o7777 != 0o600
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.nlink() != 1
                || metadata.len() != 0
            {
                return Err(data::invalid("native_prelaunch_reservation_not_empty"));
            }
            reservations.push(Self {
                stem,
                identity: data::Identity::from(&metadata),
                path,
            });
        }
        if !identity.unchanged() {
            return Err(data::invalid("native_prelaunch_reservation_changed"));
        }
        Ok((identity, reservations))
    }
    fn value(&self) -> Value {
        json!({"stem":self.stem,"path":self.path,"device":self.identity.device,
            "inode":self.identity.inode,"byte_len":0})
    }
    fn unchanged(&self) -> bool {
        self.identity.unchanged(&self.path)
    }
}

/// The owner's own supervision terminal, when it closed its guard-only scan
/// or prelaunch failure. It must say that no workload was launched.
pub(crate) fn supervision_terminal(
    root: &Path,
    active: &Active,
    prebound: &Blob,
) -> io::Result<Option<Blob>> {
    let path = root.join(SUPERVISION);
    if !fsio::lexists(&path) {
        return Ok(None);
    }
    let blob = Blob::read(&path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let value = blob.json()?;
    let pre = prebound.json()?;
    let token = |v: &Value| {
        v.as_str().is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes().all(|b| {
                    b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || matches!(b, b'.' | b'_' | b':' | b'-')
                })
        })
    };
    if !data::keys(
        &value,
        &[
            "schema",
            "contract",
            "implementation",
            "role",
            "execution_class",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "prebound_digest",
            "launch_record",
            "launch_error",
            "observation_error",
            "leader_pid",
            "leader_start_token",
            "session_id",
            "process_group_id",
            "containment_scope",
            "escape_detected",
            "status",
            "cleanup_complete",
            "member_count",
            "members_terminated",
            "timed_out",
            "interrupted",
            "reason",
            "policy_sha256",
            "lanes",
            "terminal_at",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || blob.bytes != data::encode(&value)
        || value["schema"] != "kagiroi.build_broker.native_process_supervision_terminal.v1"
        || value["contract"] != "KagiroiBrokerNativeProcessSupervisionV1"
        || value["implementation"] != "kagiroi-broker"
        || value["role"] != "diagnostic_fallback"
        || value["execution_class"] != "authority-free-local-diagnostic"
        || value["action_id"] != active.action
        || value["lease_epoch"] != active.epoch
        || value["owner_nonce"] != active.nonce
        || value["prebound_digest"] != prebound.digest
        || value["policy_sha256"] != pre["policy_sha256"]
        || value["launch_record"] != json!({"required":false,"path":"","digest":""})
        || !value["launch_error"].is_null()
        || !value["observation_error"].is_null()
        || value["leader_pid"] != 0
        || value["leader_start_token"] != ""
        || value["session_id"] != 0
        || value["process_group_id"] != 0
        || value["containment_scope"] != "same_posix_session"
        || value["escape_detected"] != false
        || value["status"] != "terminal_clean"
        || value["cleanup_complete"] != true
        || value["member_count"] != 0
        || value["members_terminated"] != 0
        || value["timed_out"] != false
        || value["interrupted"] != false
        || !token(&value["reason"])
        || value["lanes"] != json!([])
        || value["terminal_at"].as_str().is_none_or(str::is_empty)
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
    {
        return Err(data::invalid(
            "native_prelaunch_supervision_terminal_invalid",
        ));
    }
    Ok(Some(blob))
}

struct Binding {
    root: Directory,
    owner: Directory,
    reservation_directory: Option<Directory>,
    prebound: Blob,
    supervision: Option<Blob>,
    reservations: Vec<Reservation>,
    record: Value,
}
impl Binding {
    /// `original` selects an owner that already published its own terminal
    /// through its reservations; recovery then observes no reservation.
    fn load(active: &Active, original: bool) -> io::Result<Self> {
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
            || !route(active)?
        {
            return Err(data::invalid("native_prelaunch_active_binding_invalid"));
        }
        let owner = Directory::private(&active.owner_evidence_root)?;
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
            || active.value["process_custody"]["prebound_path"]
                != root.path.join(PREBOUND).to_string_lossy().as_ref()
            || active.value["process_custody"]["terminal_path"]
                != root.path.join(SUPERVISION).to_string_lossy().as_ref()
            || pre["owner_pid"] != active.pid
            || pre["owner_start_token"] != format!("sha256:{}", active.identity)
        {
            return Err(data::invalid("native_prelaunch_prebound_not_frozen"));
        }
        // Only the prebound, the owner's own launch-free supervision terminal
        // and this recovery's record may exist. Any other entry is unknown.
        for entry in fs::read_dir(&root.path)? {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| data::invalid("native_prelaunch_supervision_name_invalid"))?;
            if ![
                PREBOUND.to_string(),
                SUPERVISION.to_string(),
                RECORD.to_string(),
                format!(".{RECORD}.stage"),
                format!(".{RECORD}.write"),
            ]
            .contains(&name)
            {
                return Err(data::invalid("native_prelaunch_supervision_roster_invalid"));
            }
        }
        let supervision = supervision_terminal(&root.path, active, &prebound)?;
        let (reservation_directory, reservations) = if original {
            (None, Vec::new())
        } else {
            let (directory, reservations) = Reservation::observe(&owner.path)?;
            (Some(directory), reservations)
        };
        let reference = |blob: &Blob| json!({"path":blob.path,"digest":blob.digest});
        let record = json!({"schema":"kagiroi.build_broker.native_prelaunch_recovery.v1","contract":CONTRACT,
            "role":"diagnostic_fallback","execution_class":"authority-free-local-diagnostic",
            "active_record":active.value,"active_digest":active.digest,"action_id":active.action,
            "lease_epoch":active.epoch,"owner_nonce":active.nonce,"prebound":reference(&prebound),
            "owner_supervision_terminal":supervision.as_ref().map(reference),
            "launch_record":{"path":native_launch::path(&active.owner_evidence_root),"present":false},
            "workload_launched":false,"containment_scope":"no_workload_launched",
            "cleanup_complete":true,"observed_members_after":[],"exit_status_observed":false,"exit_code":null,
            "publication_reservations":reservations.iter().map(Reservation::value).collect::<Vec<_>>(),
            "reservation_disposition":"unsigned_retained",
            "repository_guard_retirement":"next_acquisition_stale_owner_rule",
            "effect_class":"stale_prelaunch_owner_closure","authorization_mode":"validated_stale_owner_custody",
            "rollback_posture":"preserve_existing_frontiers",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let binding = Self {
            root,
            owner,
            reservation_directory,
            prebound,
            supervision,
            reservations,
            record,
        };
        if !binding.unchanged() {
            return Err(data::invalid("native_prelaunch_inputs_changed"));
        }
        Ok(binding)
    }
    fn unchanged(&self) -> bool {
        self.root.unchanged()
            && self.owner.unchanged()
            && self
                .reservation_directory
                .as_ref()
                .is_none_or(Directory::unchanged)
            && self.prebound.unchanged()
            && match &self.supervision {
                Some(blob) => blob.unchanged(),
                None => !fsio::lexists(&self.root.path.join(SUPERVISION)),
            }
            && self.reservations.iter().all(Reservation::unchanged)
            && !fsio::lexists(&native_launch::path(self.owner.path.as_path()))
    }
    fn fence(
        &self,
        active_path: &Path,
        active: &Active,
        interrupt: &AtomicI32,
        deadline: u64,
    ) -> io::Result<()> {
        check_budget(interrupt, deadline)?;
        let current = Blob::read(active_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if current.bytes != active.payload
            || current.digest != active.digest
            || !current.unchanged()
            || !self.unchanged()
            || !route(active)?
            || hostproc::identity_status(active.pid as i32, &active.identity)
                != hostproc::IDENTITY_STALE
        {
            return Err(data::invalid("native_prelaunch_owner_fence_changed"));
        }
        Ok(())
    }
}

struct Plan {
    value: Value,
    result: Vec<u8>,
    publication: Vec<u8>,
    terminal: Vec<u8>,
}
fn plan(active: &Active, record: &Blob, source: &str) -> io::Result<Plan> {
    if !data::hex64(source)
        || active.result_path != active.owner_evidence_root.join("result.json")
        || active.publication_path != active.owner_evidence_root.join("publication.json")
        || active.terminal_path != active.owner_evidence_root.join("terminal.json")
        || record.path != terminal_path(&active.owner_evidence_root)
    {
        return Err(data::invalid("native_prelaunch_owner_scope_invalid"));
    }
    let mut result = owner::validated_seed(active)?;
    // Observations made by recovery, never a fabricated child result.
    result["source_generation"]["after"] = json!(source);
    result["source_generation"]["stable"] = json!(source == active.generation);
    result["stale_owner_recovered"] = json!(true);
    let result_bytes = data::encode(&result);
    let result_digest = fsio::sha256_label(&result_bytes);
    let publication = evidence::publication(&evidence::Publication {
        snapshot: None,
        action_id: &active.action,
        source_generation: source,
        epoch: active.epoch,
        nonce: &active.nonce,
        result_path: &active.result_path.to_string_lossy(),
        result_digest_hex: result_digest.strip_prefix("sha256:").unwrap(),
        terminal_path: &active.terminal_path.to_string_lossy(),
        transition: &result["authorized_source_transition"],
    });
    let publication = data::encode(&data::unique_json(&publication)?);
    let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
        snapshot: None,
        capture_references: None,
        action_id: &active.action,
        source_generation: source,
        epoch: active.epoch,
        nonce: &active.nonce,
        result_path: &active.result_path.to_string_lossy(),
        result_digest: &result_digest,
        publication_path: &active.publication_path.to_string_lossy(),
        publication_digest: &fsio::sha256_label(&publication),
        diagnostics: Vec::new(),
        custody_terminal_path: &record.path.to_string_lossy(),
        custody_terminal_digest: &record.digest,
        status: "awaiting_review",
        blocked: true,
        reason: result["blocking_reason"].as_str().unwrap(),
        exit_code: 78,
    });
    let value = json!({"schema":"kagiroi.build_broker.native_prelaunch_owner_plan.v1","contract":CONTRACT,
        "state":"failure_planned","active_digest":active.digest,
        "prelaunch_record":{"path":record.path,"digest":record.digest},"source_after":source,
        "result":owner::payload(&active.result_path,&result_bytes),
        "publication":owner::payload(&active.publication_path,&publication),
        "terminal":owner::payload(&active.terminal_path,&terminal),
        "effect_class":"local_owner_failure_publication","authorization_mode":"validated_stale_owner_custody",
        "rollback_posture":"preserve_existing_frontiers","role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    Ok(Plan {
        value,
        result: result_bytes,
        publication,
        terminal,
    })
}

/// No owner publication, diagnostic, observation or launched-lane plan was
/// started.
fn require_untouched_owner(owner: &Path) -> io::Result<()> {
    for stem in OWNER_STEMS {
        if Fixed::owner(owner, stem)?.topology()?.0 != 0 {
            return Err(data::invalid("native_prelaunch_unplanned_owner_frontier"));
        }
    }
    if fsio::lexists(&owner.join("feedback-only-broker-observation.json"))
        || fs::read_dir(owner)?.try_fold(false, |seen, entry| -> io::Result<bool> {
            Ok(seen
                || entry?
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".feedback-only-broker-observation.invalidated."))
        })?
    {
        return Err(data::invalid("native_prelaunch_unplanned_owner_frontier"));
    }
    Ok(())
}

pub struct Chain {
    pub terminal: Blob,
    record: Blob,
    plan: Blob,
    result: Blob,
    publication: Blob,
    binding: Binding,
}
impl Chain {
    pub fn unchanged(&self) -> bool {
        self.binding.unchanged()
            && self.record.unchanged()
            && self.plan.unchanged()
            && self.result.unchanged()
            && self.publication.unchanged()
            && self.terminal.unchanged()
    }
    pub fn adoption_components(&self) -> Vec<Vec<u8>> {
        let mut bytes = vec![self.plan.bytes.clone(), self.record.bytes.clone()];
        bytes.push(self.binding.prebound.bytes.clone());
        if let Some(supervision) = &self.binding.supervision {
            bytes.push(supervision.bytes.clone());
        }
        bytes
    }
}

/// Caller holds the scheduler lock and supplies its validated exact ActiveV2.
/// The record and plan freeze every byte before the first owner slot, so a
/// later request resumes the same failure even if the source has changed.
pub fn recover(
    active_path: &Path,
    active: &Active,
    observed_source: &str,
    interrupt: &AtomicI32,
) -> io::Result<Chain> {
    let binding = Binding::load(active, false)?;
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    let mut fence = || binding.fence(active_path, active, interrupt, deadline);
    fence()?;
    let owner_root = &active.owner_evidence_root;
    let plan_file = Fixed::new(owner_root, PLAN)?;
    let saved = plan_file.candidate()?;
    let record_file = Fixed::new(&binding.root.path, RECORD)?;
    let record_bytes = data::encode(&binding.record);
    if record_file
        .candidate()?
        .is_some_and(|bytes| bytes != record_bytes)
    {
        return Err(data::invalid("native_prelaunch_record_invalid"));
    }
    if saved.is_none() {
        require_untouched_owner(owner_root)?;
    }
    let record = record_file.publish(&record_bytes, &mut fence)?;
    let source = match &saved {
        Some(bytes) => data::unique_json(bytes)?["source_after"]
            .as_str()
            .ok_or_else(|| data::invalid("native_prelaunch_plan_source_missing"))?
            .to_string(),
        None => observed_source.to_string(),
    };
    let decision = plan(active, &record, &source)?;
    if saved
        .as_ref()
        .is_some_and(|bytes| *bytes != data::encode(&decision.value))
    {
        return Err(data::invalid("native_prelaunch_plan_invalid"));
    }
    let result_file = Fixed::owner(owner_root, "result")?;
    let publication_file = Fixed::owner(owner_root, "publication")?;
    let terminal_file = Fixed::owner(owner_root, "terminal")?;
    // Inspect every slot before the first mutation. Without a frozen plan, or
    // with other bytes, an owner frontier is never overwritten or bypassed.
    for (file, expected) in [
        (&result_file, &decision.result),
        (&publication_file, &decision.publication),
        (&terminal_file, &decision.terminal),
    ] {
        if let Some(bytes) = file.candidate()?
            && (saved.is_none() || bytes != *expected)
        {
            return Err(data::invalid("native_prelaunch_unplanned_owner_frontier"));
        }
    }
    if Fixed::owner(owner_root, "native-same-posix-session-diagnostic")?
        .topology()?
        .0
        != 0
    {
        return Err(data::invalid("native_prelaunch_unplanned_owner_frontier"));
    }
    let plan_blob = plan_file.publish(&data::encode(&decision.value), &mut fence)?;
    let mut publication_fence = || {
        fence()?;
        if !plan_blob.unchanged() || !record.unchanged() {
            return Err(data::invalid("native_prelaunch_plan_changed"));
        }
        Ok(())
    };
    result_file.publish(&decision.result, &mut publication_fence)?;
    publication_file.publish(&decision.publication, &mut publication_fence)?;
    terminal_file.publish(&decision.terminal, &mut publication_fence)?;
    let chain = validate(active, None)?;
    publication_fence()?;
    Ok(chain)
}

/// Read-only historical validation for adoption; it never replaces
/// `recheck_current` at the scheduler's retirement boundary.
pub fn validate(active: &Active, expected_terminal_digest: Option<&str>) -> io::Result<Chain> {
    let binding = Binding::load(active, false)?;
    let record = Blob::read(
        &terminal_path(&active.owner_evidence_root),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    if record.bytes != data::encode(&binding.record) {
        return Err(data::invalid("native_prelaunch_record_invalid"));
    }
    for name in [format!(".{RECORD}.stage"), format!(".{RECORD}.write")] {
        if fsio::lexists(&binding.root.path.join(name)) {
            return Err(data::invalid("native_prelaunch_record_incomplete"));
        }
    }
    let [plan_path, plan_stage, plan_write] = plan_slots(&active.owner_evidence_root);
    if fsio::lexists(&plan_stage) || fsio::lexists(&plan_write) {
        return Err(data::invalid("native_prelaunch_plan_incomplete"));
    }
    let plan_blob = Blob::read(&plan_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let source = plan_blob.json()?["source_after"]
        .as_str()
        .ok_or_else(|| data::invalid("native_prelaunch_plan_source_missing"))?
        .to_string();
    let decision = plan(active, &record, &source)?;
    if plan_blob.bytes != data::encode(&decision.value) {
        return Err(data::invalid("native_prelaunch_plan_invalid"));
    }
    let root = &active.owner_evidence_root;
    let read = |stem: &str, expected: &[u8]| -> io::Result<Blob> {
        for name in [format!(".{stem}.stage.json"), format!(".{stem}.write.json")] {
            if fsio::lexists(&root.join(name)) {
                return Err(data::invalid("native_prelaunch_publication_incomplete"));
            }
        }
        let blob = Blob::read(
            &root.join(format!("{stem}.json")),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        if blob.bytes != expected {
            return Err(data::invalid("native_prelaunch_publication_invalid"));
        }
        Ok(blob)
    };
    let result = read("result", &decision.result)?;
    let publication = read("publication", &decision.publication)?;
    let terminal = read("terminal", &decision.terminal)?;
    if expected_terminal_digest.is_some_and(|expected| expected != terminal.digest) {
        return Err(data::invalid("native_prelaunch_terminal_digest_invalid"));
    }
    let chain = Chain {
        terminal,
        record,
        plan: plan_blob,
        result,
        publication,
        binding,
    };
    if !chain.unchanged() {
        return Err(data::invalid("native_prelaunch_changed_during_validation"));
    }
    Ok(chain)
}

/// Historical validation alone is never retirement authority. Call while the
/// scheduler lock is still held, immediately before retiring the exact Active.
pub fn recheck_current(
    active_path: &Path,
    active: &Active,
    chain: &Chain,
    interrupt: &AtomicI32,
) -> io::Result<()> {
    let binding = Binding::load(active, false)?;
    let deadline = hostproc::monotonic_ms().saturating_add(DEADLINE_MS);
    binding.fence(active_path, active, interrupt, deadline)?;
    if binding.record != chain.binding.record
        || chain.record.bytes != data::encode(&binding.record)
        || !chain.unchanged()
    {
        return Err(data::invalid("native_prelaunch_chain_changed"));
    }
    binding.fence(active_path, active, interrupt, deadline)
}

/// The owner closed its own launch-free terminal but did not retire ActiveV2.
/// Only the exact stale owner, its frozen prebound and the absence of every
/// launch frontier are rechecked; the caller validates that original
/// terminal with the existing owner reader and adds nothing to it.
pub fn recheck_original(
    active_path: &Path,
    active: &Active,
    interrupt: &AtomicI32,
) -> io::Result<()> {
    let binding = Binding::load(active, true)?;
    if binding.supervision.is_none()
        || planned(active)
        || fsio::lexists(&terminal_path(&active.owner_evidence_root))
    {
        return Err(data::invalid(
            "native_prelaunch_original_terminal_scope_invalid",
        ));
    }
    binding.fence(
        active_path,
        active,
        interrupt,
        hostproc::monotonic_ms().saturating_add(DEADLINE_MS),
    )
}
