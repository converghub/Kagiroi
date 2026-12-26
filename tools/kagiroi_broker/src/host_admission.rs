//! Broker owner-phase resource admission. Authority stays in the broker's
//! existing command/custody verifiers; a resource grant never substitutes for
//! them. Shared-host activation is an explicit checkout configuration, not an
//! environment flag. The only handoff channel is a pinned readonly FD 201.
use crate::{fsio, hostproc, protected_data as data, scheduler::Active, supervise};
use admission::managed::{
    self, Completion, ExecutionClass, FeedbackKind, Lease, Owner, Phase, Reference, RootRequest,
    Terminal, Work,
};
use kagiroi_host_admission::{
    self as admission, AdmissionError, HostRamConfig, Policy, TaskOwner, Verdict, Waiter,
    WaiterVerdict,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Instant;

#[path = "host_admission/storage.rs"]
mod storage;
pub use storage::TaskStorageContext;
#[path = "host_admission/cargo.rs"]
mod cargo;
pub use cargo::{CARGO_NONCE_KEY, CargoExecution, CargoPreparation};
#[path = "host_admission/gate_session.rs"]
mod gate_session;
#[path = "host_admission/live_target.rs"]
pub mod live_target;
#[path = "host_admission/lost_family.rs"]
mod lost_family;
#[path = "host_admission/native_cargo.rs"]
mod native_cargo;
#[path = "host_admission/recovery.rs"]
mod recovery;
pub(crate) use recovery::historical_missing_requirement;

pub const CONFIG_PATH: &str = ".git/kagiroi/host-admission.json";
pub const CONFIG_SCHEMA: &str = "kagiroi.host_ram.checkout_config.v1";
pub const HANDOFF_SCHEMA: &str = "kagiroi.host_ram.owner_handoff.v1";
pub const RECORD_SCHEMA: &str = "kagiroi.host_ram.owner_bridge.v1";
pub const REQUIREMENT_KEY: &str = "host_admission_requirement_v1";
pub const REQUIREMENT_SCHEMA: &str = "kagiroi.host_ram.requirement.v1";

/// The one shape of the frozen requirement record (`FrozenRequirement::record`)
/// that an owner's `result_seed` and final result carry under
/// [`REQUIREMENT_KEY`]. Readers that hold the owner's Active also compare the
/// value with the seed (`native_recovery::observed_result`); readers of a
/// closed owner (devcycle history, the xtask provisional-result reader) check
/// this shape, so both sides read one contract.
pub fn requirement_record_shape_valid(value: &Value) -> bool {
    const KEYS: [&str; 7] = [
        "schema",
        "required",
        "config_path",
        "config_digest",
        "config_identity",
        "ledger_dir",
        "policy_digest",
    ];
    let Some(object) = value.as_object() else {
        return false;
    };
    let config_path = value["config_path"]
        .as_str()
        .is_some_and(|path| Path::new(path).is_absolute() && path.ends_with(CONFIG_PATH));
    let managed = [
        "config_digest",
        "config_identity",
        "ledger_dir",
        "policy_digest",
    ];
    object.len() == KEYS.len()
        && KEYS.iter().all(|key| object.contains_key(*key))
        && value["schema"] == REQUIREMENT_SCHEMA
        && config_path
        && match value["required"].as_bool() {
            Some(false) => managed.iter().all(|key| value[*key].is_null()),
            Some(true) => {
                value["config_digest"].is_string()
                    && value["config_identity"].is_object()
                    && value["ledger_dir"].is_string()
                    && value["policy_digest"].is_string()
            }
            None => false,
        }
}
#[allow(
    dead_code,
    reason = "private root API is wired by the integration flight change"
)]
const ROOT_RECORD: &str = "host-admission-root.v1.json";
const MAX_HANDOFF: usize = 64 * 1024;
const MAX_CONFIG: usize = 64 * 1024;
#[cfg(test)]
thread_local! {
    static TEST_UNKNOWN_CLEANUP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_CHILD_PUBLICATION_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn invalid(reason: &str) -> io::Error {
    data::invalid(reason)
}
fn io_error(error: AdmissionError) -> io::Error {
    invalid(&error.to_string())
}
fn admission_error(error: io::Error) -> AdmissionError {
    AdmissionError::Rejected(error.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckoutConfig {
    pub schema: String,
    /// `shared` uses exactly default_dir; `isolated_fixture` is an explicit
    /// evaluation root. Neither mode creates a second production budget.
    pub mode: String,
    pub ledger_dir: PathBuf,
    pub policy: Policy,
    pub admission_wait_ms: u64,
    /// Explicit finite resident share for each delegating child.
    pub delegating_resident_bytes: u64,
    /// Typed transport only. The Task runtime rechecks its primary reservation.
    #[serde(default)]
    pub storage_parent: Option<TaskStorageContext>,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[derive(Clone)]
struct Config {
    blob: data::Blob,
    ram: HostRamConfig,
    delegating_resident_bytes: u64,
    storage_parent: Option<TaskStorageContext>,
    /// Rebuilt only for retirement from the Active's frozen requirement record
    /// after the live file changed. Never used to start or borrow.
    frozen_recovery: bool,
}
impl Config {
    fn read(repo: &Path) -> io::Result<Self> {
        let blob = data::Blob::read(&repo.join(CONFIG_PATH), MAX_CONFIG, Some(0o600))?;
        let value = blob.json()?;
        let spec: CheckoutConfig =
            serde_json::from_value(value).map_err(|_| invalid("host_admission_config_invalid"))?;
        if spec.schema != CONFIG_SCHEMA
            || spec.acceptance_eligible
            || spec.release_proof
            || spec.admission_wait_ms > 15 * 60 * 1000
            || !spec.ledger_dir.is_absolute()
            || data::normalized(&spec.ledger_dir)? != spec.ledger_dir
        {
            return Err(invalid("host_admission_config_invalid"));
        }
        let shared = admission::default_dir().map_err(io_error)?;
        if !matches!(spec.mode.as_str(), "shared" | "isolated_fixture")
            || (spec.mode == "shared" && spec.ledger_dir != shared)
            || (spec.mode == "isolated_fixture" && spec.ledger_dir == shared)
        {
            return Err(invalid("host_admission_ledger_scope_invalid"));
        }
        let ram = HostRamConfig {
            ledger_dir: Some(spec.ledger_dir),
            budget_permille: spec.policy.budget_permille,
            xtask_producer_build_bytes: spec.policy.xtask_producer_build_bytes,
            development_cycle_bytes: spec.policy.development_cycle_bytes,
            admission_wait_ms: spec.admission_wait_ms,
            feedback: spec.policy.feedback.clone(),
            max_root_grants: spec.policy.max_root_grants,
        };
        ram.validate().map_err(io_error)?;
        if spec.delegating_resident_bytes == 0
            || spec.delegating_resident_bytes > spec.policy.controller_headroom_bytes
        {
            return Err(invalid("host_admission_delegating_resident_invalid"));
        }
        if ram.policy() != spec.policy {
            return Err(invalid("host_admission_policy_unsupported"));
        }
        if let Some(context) = &spec.storage_parent {
            context.validate_transport(repo)?;
        }
        Ok(Self {
            blob,
            ram,
            delegating_resident_bytes: spec.delegating_resident_bytes,
            storage_parent: spec.storage_parent,
            frozen_recovery: false,
        })
    }
    /// Retirement-only view of the original frozen configuration, used when
    /// the live file no longer matches. It is rebuilt from the frozen record
    /// bound into the original Active (path, digest, identity, ledger, policy
    /// digest) and the ledger's own policy; release still requires the fully
    /// verified original terminal (Ended) or an already-absent grant. PID loss
    /// and time never release.
    fn frozen_recovery(binding: &Binding, active: &Active) -> io::Result<Self> {
        let record = &active.value["result_seed"][REQUIREMENT_KEY];
        if record["schema"] != REQUIREMENT_SCHEMA
            || record["required"] != true
            || record["config_path"].as_str() != binding.config_path.to_str()
            || record["config_digest"].as_str() != Some(binding.config_digest.as_str())
            || binding.active_payload != active.value
        {
            return Err(invalid("host_admission_frozen_recovery_record_mismatch"));
        }
        let identity: data::Identity = serde_json::from_value(record["config_identity"].clone())
            .map_err(|_| invalid("host_admission_frozen_recovery_record_mismatch"))?;
        let ledger_dir = PathBuf::from(
            record["ledger_dir"]
                .as_str()
                .ok_or_else(|| invalid("host_admission_frozen_recovery_record_mismatch"))?,
        );
        if !ledger_dir.is_absolute() || data::normalized(&ledger_dir)? != ledger_dir {
            return Err(invalid("host_admission_frozen_recovery_record_mismatch"));
        }
        let policy = match admission::read_stored(&ledger_dir).map_err(io_error)? {
            admission::Stored::Ledger(ledger) => ledger.policy,
            _ => return Err(invalid("host_admission_retirement_ledger_unavailable")),
        };
        if record["policy_digest"].as_str()
            != Some(fsio::sha256_label(&data::encode(&json!(policy))).as_str())
        {
            return Err(invalid("host_ram_policy_mismatch"));
        }
        let ram = HostRamConfig {
            ledger_dir: Some(ledger_dir),
            budget_permille: policy.budget_permille,
            xtask_producer_build_bytes: policy.xtask_producer_build_bytes,
            development_cycle_bytes: policy.development_cycle_bytes,
            admission_wait_ms: 0,
            feedback: policy.feedback.clone(),
            max_root_grants: policy.max_root_grants,
        };
        if ram.policy() != policy {
            return Err(invalid("host_ram_policy_mismatch"));
        }
        Ok(Self {
            blob: data::Blob {
                path: binding.config_path.clone(),
                identity,
                bytes: Vec::new(),
                digest: binding.config_digest.clone(),
            },
            ram,
            delegating_resident_bytes: 0,
            storage_parent: binding.storage_parent.clone(),
            frozen_recovery: true,
        })
    }
    fn unchanged(&self) -> io::Result<()> {
        if let Some(context) = &self.storage_parent {
            context.validate_transport(
                self.blob
                    .path
                    .ancestors()
                    .nth(3)
                    .ok_or_else(|| invalid("host_admission_config_path_invalid"))?,
            )?;
        }
        if self.frozen_recovery || self.blob.unchanged() {
            Ok(())
        } else {
            Err(invalid("host_admission_config_changed"))
        }
    }
}

/// Read-only configuration freeze before action/origin identity. This has no
/// ledger effect. Physical ownership is kept out of semantic policy identity.
#[derive(Clone)]
pub(crate) struct FrozenRequirement {
    repo: PathBuf,
    config: Option<Config>,
}
#[allow(
    dead_code,
    reason = "configuration freeze is wired by preexec/Flight integration"
)]
impl FrozenRequirement {
    pub(crate) fn required(&self) -> bool {
        self.config.is_some()
    }
    pub(crate) fn ram_config(&self) -> Option<&HostRamConfig> {
        self.config.as_ref().map(|c| &c.ram)
    }
    pub(crate) fn record(&self) -> Value {
        match &self.config {
            Some(config) => json!({"schema":REQUIREMENT_SCHEMA,"required":true,
                "config_path":config.blob.path,"config_digest":config.blob.digest,"config_identity":config.blob.identity,
                "ledger_dir":config.ram.ledger_dir,"policy_digest":fsio::sha256_label(&data::encode(&json!(config.ram.policy())))}),
            None => {
                json!({"schema":REQUIREMENT_SCHEMA,"required":false,"config_path":self.repo.join(CONFIG_PATH),
                "config_digest":null,"config_identity":null,"ledger_dir":null,"policy_digest":null})
            }
        }
    }
    pub(crate) fn semantic_record(&self) -> Value {
        match &self.config {
            Some(config) => json!({"schema":"kagiroi.host_ram.semantic_policy.v1","managed":true,
                "policy_digest":fsio::sha256_label(&data::encode(&json!(config.ram.policy()))),
                "delegating_resident_bytes":config.delegating_resident_bytes}),
            None => json!({"schema":"kagiroi.host_ram.semantic_policy.v1","managed":false}),
        }
    }
    pub(crate) fn unchanged(&self) -> io::Result<()> {
        match &self.config {
            Some(config) => config.unchanged(),
            None if !fsio::lexists(&self.repo.join(CONFIG_PATH)) => Ok(()),
            None => Err(invalid("host_admission_requirement_changed")),
        }
    }
}
// private entry/Flight integration is supplied by the lead change.
#[allow(
    dead_code,
    reason = "configuration freeze is wired by preexec/Flight integration"
)]
pub(crate) fn freeze_requirement(repo: &Path) -> io::Result<FrozenRequirement> {
    let config = if fsio::lexists(&repo.join(CONFIG_PATH)) {
        Some(Config::read(repo)?)
    } else {
        None
    };
    Ok(FrozenRequirement {
        repo: repo.into(),
        config,
    })
}
#[allow(
    dead_code,
    reason = "configuration freeze is wired by preexec/Flight integration"
)]
pub(crate) fn frozen_requirement_required(active: &Active) -> io::Result<bool> {
    let value = &active.value["result_seed"][REQUIREMENT_KEY];
    if value.is_null() {
        return Ok(false);
    } // historical unmanaged Active only; signed V6 is checked independently
    if value["schema"] != REQUIREMENT_SCHEMA
        || !value["required"].is_boolean()
        || value["config_path"].as_str()
            != Path::new(
                active.value["owner_repo_root"]
                    .as_str()
                    .ok_or_else(|| invalid("host_admission_owner_repo_missing"))?,
            )
            .join(CONFIG_PATH)
            .to_str()
    {
        return Err(invalid("host_admission_frozen_requirement_invalid"));
    }
    Ok(value["required"] == true)
}
fn frozen_config(repo: &Path, active: &Active) -> io::Result<Config> {
    let current = freeze_requirement(repo)?;
    if !current.required() || active.value["result_seed"][REQUIREMENT_KEY] != current.record() {
        return Err(invalid(
            "host_admission_frozen_requirement_changed_or_missing",
        ));
    }
    current
        .config
        .ok_or_else(|| invalid("host_admission_config_required"))
}

/// Pure capability description. It does not activate a policy, grant bytes or
/// attest that the caller has installed a checkout configuration.
pub fn entry_contract() -> Value {
    json!({"schema":"kagiroi.host_admission.entry.v1","ledger_schema":admission::SCHEMA,
        "owner_phase_admission":true,"outer_reservation_required":false,
        "acceptance_eligible":false,"release_proof":false})
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    repo: PathBuf,
    active_path: PathBuf,
    active_digest: String,
    active_payload: Value,
    owner_root: PathBuf,
    root_owner: Owner,
    config_path: PathBuf,
    config_digest: String,
    #[serde(default)]
    storage_parent: Option<TaskStorageContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    feedback_plan: Option<recovery::PlanReference>,
}
impl Binding {
    #[allow(
        dead_code,
        reason = "private root API is wired by the integration flight change"
    )]
    fn from_active(
        repo: &Path,
        active_path: &Path,
        active: &Active,
        scope: &str,
        phase: Phase,
        config: &Config,
    ) -> io::Result<Self> {
        let execution_class = match active.execution_class.as_str() {
            "authority-free-local-diagnostic" => ExecutionClass::AuthorityFreeLocalDiagnostic,
            "descendant-contained" => ExecutionClass::DescendantContained,
            "qemu-guest-contained" => ExecutionClass::QemuGuestContained,
            "containerization-guest-contained" => ExecutionClass::ContainerizationGuestContained,
            _ => return Err(invalid("host_admission_execution_class_invalid")),
        };
        let owner = Owner {
            checkout: admission::path_text(repo).map_err(io_error)?,
            checkout_identity: admission::dir_identity(repo).map_err(io_error)?,
            action_digest: active.action.clone(),
            source_generation: active.generation.trim_start_matches("sha256:").into(),
            epoch: active.epoch,
            nonce: active.nonce.clone(),
            pid: u32::try_from(active.pid).map_err(|_| invalid("host_admission_pid_invalid"))?,
            process_birth: active.identity.clone(),
            boot_session: admission::boot_session()
                .ok_or_else(|| invalid("host_admission_boot_unknown"))?,
            scope: scope.into(),
            phase,
            execution_class,
        };
        owner.validate().map_err(io_error)?;
        if active.value["owner_repo_root"].as_str() != repo.to_str()
            || active.value["action_id"] != owner.action_digest
            || active.value["owner_nonce"] != owner.nonce
            || active.value["source_generation"]
                .as_str()
                .map(|s| s.trim_start_matches("sha256:"))
                != Some(owner.source_generation.as_str())
            || active.value["pid_identity"] != owner.process_birth
            || active.value["lease_epoch"] != owner.epoch
        {
            return Err(invalid("host_admission_active_owner_mismatch"));
        }
        let binding = Self {
            repo: repo.into(),
            active_path: active_path.into(),
            active_digest: active.digest.clone(),
            active_payload: active.value.clone(),
            owner_root: active.owner_evidence_root.clone(),
            root_owner: owner,
            config_path: config.blob.path.clone(),
            config_digest: config.blob.digest.clone(),
            storage_parent: config.storage_parent.clone(),
            feedback_plan: None,
        };
        binding.check_frozen_config(config)?;
        binding.check_active(true)?;
        Ok(binding)
    }
    fn check_frozen_config(&self, config: &Config) -> io::Result<()> {
        let frozen = FrozenRequirement {
            repo: self.repo.clone(),
            config: Some(config.clone()),
        };
        if self.config_digest != config.blob.digest
            || self.storage_parent != config.storage_parent
            || self.active_payload["result_seed"][REQUIREMENT_KEY] != frozen.record()
        {
            return Err(invalid("host_admission_frozen_owner_binding_mismatch"));
        }
        Ok(())
    }
    fn check_active(&self, live: bool) -> io::Result<()> {
        if let Some(context) = &self.storage_parent {
            context.validate_transport(&self.repo)?;
        }
        if fs::canonicalize(&self.repo)? != self.repo
            || fs::canonicalize(&self.active_path)? != self.active_path
            || self.config_path != self.repo.join(CONFIG_PATH)
            || !self.owner_root.is_absolute()
        {
            return Err(invalid("host_admission_binding_path_invalid"));
        }
        if self.root_owner.checkout != self.repo.to_string_lossy()
            || self.active_payload["action_id"] != self.root_owner.action_digest
            || self.active_payload["owner_nonce"] != self.root_owner.nonce
            || self.active_payload["lease_epoch"] != self.root_owner.epoch
            || self.active_payload["pid"] != self.root_owner.pid
            || self.active_payload["pid_identity"] != self.root_owner.process_birth
            || self.active_payload["execution_class"] != json!(self.root_owner.execution_class)
            || self.active_payload["source_generation"]
                .as_str()
                .map(|s| s.trim_start_matches("sha256:"))
                != Some(self.root_owner.source_generation.as_str())
        {
            return Err(invalid("host_admission_binding_owner_fields_mismatch"));
        }
        let payload = fsio::stable_read(&self.active_path, 1024 * 1024, &[1, 2], Some(0o600))?;
        if fsio::sha256_label(&payload) != self.active_digest
            || data::unique_json(&payload)? != self.active_payload
            || self.active_payload["owner_evidence_root"].as_str() != self.owner_root.to_str()
            || self.active_payload["owner_repo_root"].as_str() != self.repo.to_str()
            || admission::dir_identity(&self.repo).map_err(io_error)?
                != self.root_owner.checkout_identity
        {
            return Err(invalid("host_admission_active_changed"));
        }
        if live
            && (hostproc::pid_identity(self.root_owner.pid as i32).as_deref()
                != Some(self.root_owner.process_birth.as_str())
                || admission::boot_session().as_deref()
                    != Some(self.root_owner.boot_session.as_str()))
        {
            return Err(invalid("host_admission_owner_birth_changed"));
        }
        Ok(())
    }
}

fn descended_from(pid: u32, parent: &Owner) -> bool {
    let mut current = pid as i32;
    for _ in 0..128 {
        let Some(observed) = hostproc::observe(current) else {
            return false;
        };
        if observed.terminal_state {
            return false;
        }
        if current == parent.pid as i32 {
            return observed.start_token == format!("sha256:{}", parent.process_birth);
        }
        if observed.parent_pid <= 1 || observed.parent_pid == current {
            return false;
        }
        current = observed.parent_pid;
    }
    false
}

enum Proof<'a> {
    None,
    #[allow(
        dead_code,
        reason = "private root API is wired by the integration flight change"
    )]
    Owner(&'a crate::flight::OwnerVerdict),
    Child(&'a data::Blob),
}
struct Verifier<'a> {
    binding: &'a Binding,
    config: &'a Config,
    child: Option<&'a Owner>,
    interrupt: Option<&'a AtomicI32>,
    proof: Proof<'a>,
}
impl admission::Host for Verifier<'_> {
    fn prior_boot_handoff_matches(&self, root: &managed::RootGrant, device: u64) -> bool {
        recovery::verify_remounted_handoff(root, device).is_ok()
    }
    fn managed_family_lost(
        &self,
        root: &managed::RootGrant,
        children: &[&managed::ChildGrant],
    ) -> bool {
        lost_family::lost(root, children)
    }

    fn memory_bytes(&self) -> Option<u64> {
        let memory = admission::host_memory_bytes();
        // The unit tests reserve what a full build does. They only account for
        // it, so they run on a host that is too small for that build, too.
        #[cfg(test)]
        let memory = memory.map(|bytes| bytes.max(16 << 30));
        memory
    }
    fn boot_session(&self) -> Option<String> {
        admission::boot_session()
    }
    fn settle_task_owner(&self, _: &TaskOwner) -> Verdict {
        Verdict::Keep
    }
    fn probe_waiter_owner(&self, _: &Waiter) -> WaiterVerdict {
        WaiterVerdict::Live
    }
    fn probe_managed_waiter(&self, waiter: &managed::RootWaiter) -> WaiterVerdict {
        if admission::process_gone(waiter.owner.pid) {
            WaiterVerdict::Remove("unstarted_waiter_process_gone".into())
        } else {
            WaiterVerdict::Live
        }
    }
}
impl managed::Host for Verifier<'_> {
    fn storage_relief(&self, owner: &Owner) -> bool {
        owner == &self.binding.root_owner
            && owner.execution_class == ExecutionClass::AuthorityFreeLocalDiagnostic
            && matches!(owner.phase, Phase::HostGate | Phase::CargoGate)
            && storage::relief_command(
                &self.binding.repo,
                &self.binding.active_payload["result_seed"]["command"],
            )
    }
    fn verify_owner(&self, owner: &Owner) -> Result<(), AdmissionError> {
        self.config.unchanged().map_err(admission_error)?;
        self.binding
            .check_frozen_config(self.config)
            .map_err(admission_error)?;
        self.binding.check_active(true).map_err(admission_error)?;
        if self
            .interrupt
            .is_some_and(|signal| signal.load(Ordering::SeqCst) != 0)
        {
            return Err(AdmissionError::Rejected("host_admission_cancelled".into()));
        }
        if owner == &self.binding.root_owner {
            return Ok(());
        }
        // Borrowed owners are bound to the original root and an exact live
        // supervising process. A parent may be a previous borrowed owner.
        if owner.checkout != self.binding.root_owner.checkout
            || owner.checkout_identity != self.binding.root_owner.checkout_identity
            || owner.source_generation != self.binding.root_owner.source_generation
            || owner.epoch != self.binding.root_owner.epoch
            || owner.boot_session != self.binding.root_owner.boot_session
            || owner.execution_class != self.binding.root_owner.execution_class
            || hostproc::pid_identity(owner.pid as i32).as_deref()
                != Some(owner.process_birth.as_str())
            || !descended_from(owner.pid, &self.binding.root_owner)
        {
            return Err(AdmissionError::Rejected(
                "host_admission_child_owner_unbound".into(),
            ));
        }
        Ok(())
    }
    fn verify_parent(&self, parent: &Owner, child: &Owner) -> Result<(), AdmissionError> {
        self.verify_owner(parent)?;
        self.verify_owner(child)?;
        if !descended_from(child.pid, parent) {
            return Err(AdmissionError::Rejected(
                "host_admission_parent_process_mismatch".into(),
            ));
        }
        Ok(())
    }
    fn verify_feedback(&self, _owner: &Owner, _kind: FeedbackKind) -> Result<(), AdmissionError> {
        Err(AdmissionError::Rejected(
            "host_admission_feedback_retired".into(),
        ))
    }
    fn verify_terminal(&self, owner: &Owner, terminal: &Terminal) -> Result<(), AdmissionError> {
        self.config.unchanged().map_err(admission_error)?;
        self.binding
            .check_frozen_config(self.config)
            .map_err(admission_error)?;
        self.binding.check_active(false).map_err(admission_error)?;
        let result = (|| -> io::Result<()> {
            match &self.proof {
                Proof::None => Err(invalid("host_admission_verified_terminal_required")),
                Proof::Owner(proof) => {
                    let (path, expected) = proof.terminal_binding();
                    let blob = data::Blob::read(path, 16 * 1024 * 1024, Some(0o600))?;
                    if owner != &self.binding.root_owner
                        || terminal.reference != path.to_string_lossy()
                        || terminal.bytes_digest != blob.digest.trim_start_matches("sha256:")
                        || expected != blob.digest
                        || !data::hex64(proof.snapshot_digest().trim_start_matches("sha256:"))
                    {
                        return Err(invalid("host_admission_original_terminal_mismatch"));
                    }
                    let value = blob.json()?;
                    if value["action_id"] != owner.action_digest
                        || value["owner_nonce"] != owner.nonce
                        || value["lease_epoch"] != owner.epoch
                    {
                        return Err(invalid("host_admission_terminal_owner_mismatch"));
                    }
                    Ok(())
                }
                Proof::Child(blob) => {
                    if self.child != Some(owner)
                        || !blob.unchanged()
                        || terminal.reference != blob.path.to_string_lossy()
                        || terminal.bytes_digest != blob.digest.trim_start_matches("sha256:")
                    {
                        return Err(invalid("host_admission_child_terminal_changed"));
                    }
                    // Created only after actual native supervision or a bound
                    // actual wait + fresh strict tree receipt. No public API
                    // turns caller JSON into Proof.
                    Ok(())
                }
            }
        })();
        result.map_err(admission_error)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    dead_code,
    reason = "private root API is wired by the integration flight change"
)]
struct RootRecord {
    schema: String,
    binding: Binding,
    grant: Reference,
    admission: Vec<Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HandoffRecord {
    schema: String,
    binding: Binding,
    grant: Reference,
}

pub struct Handoff {
    file: File,
    blob: data::Blob,
}
impl Handoff {
    pub fn file(&self) -> &File {
        &self.file
    }
    /// Bind these bytes/identity into the existing native launch resource
    /// descriptor. The displayed record is not a substitute for the open FD.
    pub fn descriptor(&self) -> Value {
        json!({"schema":HANDOFF_SCHEMA,"fd":supervise::ADMISSION_FD,
        "path":self.blob.path,"digest":self.blob.digest,"identity":self.blob.identity,
        "bytes":self.blob.bytes.len(),"readonly":true})
    }
    pub fn unchanged(&self) -> bool {
        self.blob.unchanged()
            && self
                .file
                .metadata()
                .is_ok_and(|m| data::Identity::from(&m) == self.blob.identity)
    }
}
fn handoff(binding: &Binding, grant: &Reference) -> io::Result<Handoff> {
    let directory = binding.owner_root.join("host-admission-handoffs");
    if !directory.exists() {
        fs::create_dir(&directory)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    }
    data::Directory::private(&directory)?;
    let path = directory.join(format!("{}.json", grant.grant_id));
    if fsio::lexists(&path) {
        return Err(invalid("host_admission_handoff_already_published"));
    }
    data::write_json(
        &path,
        &serde_json::to_value(HandoffRecord {
            schema: HANDOFF_SCHEMA.into(),
            binding: binding.clone(),
            grant: grant.clone(),
        })
        .unwrap(),
    )?;
    let blob = data::Blob::read(&path, MAX_HANDOFF, Some(0o600))?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)?;
    if data::Identity::from(&file.metadata()?) != blob.identity {
        return Err(invalid("host_admission_handoff_replaced"));
    }
    Ok(Handoff { file, blob })
}
fn persist(root: &Path, name: &str, value: &Value) -> io::Result<()> {
    #[cfg(test)]
    if name.starts_with("host-admission-child-")
        && name.ends_with("-grant.json")
        && TEST_CHILD_PUBLICATION_FAILURE.with(|fault| fault.replace(false))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "injected_child_record_publication_failure",
        ));
    }
    if data::encode(value).len() > 16 * 1024 * 1024 {
        return Err(invalid("host_admission_record_budget_exceeded"));
    }
    data::Directory::private(root)?;
    let path = root.join(name);
    if fsio::lexists(&path) {
        return Err(invalid("host_admission_record_already_published"));
    }
    data::write_json(&path, value)
}

#[allow(
    dead_code,
    reason = "private root API is wired by the integration flight change"
)]
pub(crate) struct OwnerAdmission {
    config: Config,
    binding: Binding,
    lease: Lease,
}
#[allow(
    dead_code,
    reason = "private root API is wired by the integration flight change"
)]
impl OwnerAdmission {
    /// Call only after queue/join/origin routing selected this actual owner,
    /// outside scheduler/store locks. The existing broker source/class check
    /// remains the execution authority before this accounting step.
    pub(crate) fn acquire(
        repo: &Path,
        active_path: &Path,
        active: &Active,
        scope: &str,
        phase: Phase,
        interrupt: &AtomicI32,
        deadline: Instant,
    ) -> io::Result<Self> {
        let config = frozen_config(repo, active)?;
        let binding = Binding::from_active(repo, active_path, active, scope, phase, &config)?;
        let bytes = match phase {
            Phase::ProducerBuild => config.ram.xtask_producer_build_bytes,
            _ => config.ram.development_cycle_bytes,
        };
        let resident = if matches!(
            phase,
            Phase::DevelopmentCycle | Phase::HostGate | Phase::Worker
        ) {
            admission::CONTROLLER_HEADROOM_BYTES
        } else {
            bytes
        };
        Self::acquire_bound(
            config,
            binding,
            bytes,
            resident,
            Work::Heavy,
            interrupt,
            deadline,
        )
    }
    fn acquire_bound(
        config: Config,
        binding: Binding,
        bytes: u64,
        resident: u64,
        work: Work,
        interrupt: &AtomicI32,
        deadline: Instant,
    ) -> io::Result<Self> {
        let host = Verifier {
            binding: &binding,
            config: &config,
            child: None,
            interrupt: Some(interrupt),
            proof: Proof::None,
        };
        let acquired = managed::acquire_root(
            &config.ram,
            &RootRequest {
                owner: binding.root_owner.clone(),
                bytes,
                resident_bytes: resident,
                work,
            },
            deadline,
            &host,
        );
        let (records, lease) = match acquired {
            Ok(result) => result,
            Err(failure) => {
                persist(
                    &binding.owner_root,
                    "host-admission-failure.v1.json",
                    &json!({"schema":RECORD_SCHEMA,
                    "binding":binding,"attempts":failure.records,"error":failure.error.to_string(),"child_started":false,
                    "acceptance_eligible":false,"release_proof":false}),
                )?;
                return Err(io_error(failure.error));
            }
        };
        if let Err(error) = persist(
            &binding.owner_root,
            ROOT_RECORD,
            &serde_json::to_value(RootRecord {
                schema: RECORD_SCHEMA.into(),
                binding: binding.clone(),
                grant: lease.reference().clone(),
                admission: records,
            })
            .unwrap(),
        ) {
            let settlement = managed::finish(&lease, Completion::NotStarted, &host);
            let failure = json!({"schema":RECORD_SCHEMA,"binding":binding,"grant":lease.reference(),
                "publication_error":error.to_string(),"child_started":false,
                "settlement":settlement.as_ref().ok(),"settlement_error":settlement.as_ref().err().map(ToString::to_string),
                "acceptance_eligible":false,"release_proof":false});
            let _ = persist(
                &binding.owner_root,
                "host-admission-publication-failure.v1.json",
                &failure,
            );
            return Err(invalid(&format!(
                "host_admission_root_publication_failed:{error}:settlement={:?}",
                settlement.as_ref().err()
            )));
        }
        Ok(Self {
            config,
            binding,
            lease,
        })
    }
    pub(crate) fn budget_bytes(&self) -> u64 {
        self.lease.bytes
    }
    pub(crate) fn grant_reference(&self) -> &Reference {
        self.lease.reference()
    }
    pub(crate) fn per_job_memory_bytes(&self) -> u64 {
        self.config.ram.policy().per_job_memory_bytes
    }
    /// Enforce this as a phase deadline, never as a reservation TTL.
    pub(crate) fn max_execution_ms(&self) -> Option<u64> {
        self.lease.max_execution_ms
    }

    pub(crate) fn begin(&self, interrupt: &AtomicI32) -> io::Result<Value> {
        #[cfg(test)]
        begin_test_hook::run(&self.binding.repo);
        let host = Verifier {
            binding: &self.binding,
            config: &self.config,
            child: None,
            interrupt: Some(interrupt),
            proof: Proof::None,
        };
        let value = managed::begin(&self.lease, &host).map_err(io_error)?;
        persist(
            &self.binding.owner_root,
            "host-admission-start.v1.json",
            &value,
        )?;
        Ok(value)
    }
    pub(crate) fn unknown(&self, reason: &str) -> io::Result<Value> {
        let host = Verifier {
            binding: &self.binding,
            config: &self.config,
            child: None,
            interrupt: None,
            proof: Proof::None,
        };
        let value = managed::finish(&self.lease, Completion::Unknown(reason.into()), &host)
            .map_err(io_error)?;
        persist(
            &self.binding.owner_root,
            "host-admission-held.v1.json",
            &value,
        )?;
        Ok(value)
    }
    pub(crate) fn handoff(&self) -> io::Result<Handoff> {
        handoff(&self.binding, self.lease.reference())
    }
    pub(crate) fn not_started(&self) -> io::Result<Value> {
        #[cfg(test)]
        if begin_test_hook::handle_lost(&self.binding.repo) {
            return Err(io::Error::other("injected_original_handle_lost"));
        }
        let host = Verifier {
            binding: &self.binding,
            config: &self.config,
            child: None,
            interrupt: None,
            proof: Proof::None,
        };
        let value =
            managed::finish(&self.lease, Completion::NotStarted, &host).map_err(io_error)?;
        persist(
            &self.binding.owner_root,
            "host-admission-unstarted.v1.json",
            &value,
        )?;
        Ok(value)
    }
}

/// Test-only action run at the grant -> spawn edge of one checkout (after the
/// root grant, before `managed::begin`). Production builds have no hook. Only
/// the macOS flight tests set one: managed admission runs on macOS only.
#[cfg(test)]
pub(crate) mod begin_test_hook {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    type Action = Box<dyn FnOnce() + Send>;
    static HOOKS: Mutex<Vec<(PathBuf, Action)>> = Mutex::new(Vec::new());
    #[cfg(target_os = "macos")]
    pub(crate) fn set(repo: &Path, action: impl FnOnce() + Send + 'static) {
        HOOKS
            .lock()
            .unwrap()
            .push((repo.to_path_buf(), Box::new(action)));
    }
    static LOST: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    /// Simulate an owner that lost its original handle (crash) before it
    /// could close a refused grant as NotStarted.
    #[cfg(target_os = "macos")]
    pub(crate) fn lose_handle(repo: &Path) {
        LOST.lock().unwrap().push(repo.to_path_buf());
    }
    pub(super) fn handle_lost(repo: &Path) -> bool {
        LOST.lock().unwrap().iter().any(|path| path == repo)
    }
    pub(super) fn run(repo: &Path) {
        let action = {
            let mut hooks = HOOKS.lock().unwrap();
            hooks
                .iter()
                .position(|(path, _)| path == repo)
                .map(|i| hooks.remove(i).1)
        };
        if let Some(action) = action {
            action();
        }
    }
}

#[allow(dead_code, reason = "private root retirement integration pending")]
fn original_owner_has_root(active: &Active) -> io::Result<bool> {
    let repo = Path::new(
        active.value["owner_repo_root"]
            .as_str()
            .ok_or_else(|| invalid("host_admission_owner_repo_missing"))?,
    );
    let required = frozen_requirement_required(active)?;
    if required || fsio::lexists(&repo.join(CONFIG_PATH)) {
        let config = if required {
            frozen_config(repo, active)?
        } else {
            Config::read(repo)?
        };
        match admission::read_stored(&config.ram.dir().map_err(io_error)?).map_err(io_error)? {
            admission::Stored::Ledger(ledger) => {
                if ledger.managed_roots.iter().any(|root| {
                    root.owner.action_digest == active.action
                        && root.owner.epoch == active.epoch
                        && root.owner.nonce == active.nonce
                        && root.owner.pid as i64 == active.pid
                        && root.owner.checkout == repo.to_string_lossy()
                }) {
                    return Ok(true);
                }
            }
            admission::Stored::Absent => {}
            admission::Stored::OtherContract(_) => {
                return Err(invalid("host_ram_contract_mismatch"));
            }
        }
    }
    Ok(false)
}

/// The only normal/recovery root-release entry. OwnerVerdict has private
/// fields and is created by flight's full existing terminal validator.
#[allow(
    dead_code,
    reason = "private root API is wired by the integration flight change"
)]
pub(crate) fn retire_verified(
    active: &Active,
    verdict: &crate::flight::OwnerVerdict,
) -> io::Result<Option<Value>> {
    let path = active.owner_evidence_root.join(ROOT_RECORD);
    if !fsio::lexists(&path) {
        if original_owner_has_root(active)? {
            return Err(invalid(
                "host_admission_root_publication_missing_but_reservation_held",
            ));
        }
        return Ok(None);
    }
    let blob = data::Blob::read(&path, 16 * 1024 * 1024, Some(0o600))?;
    let record: RootRecord = serde_json::from_value(blob.json()?)
        .map_err(|_| invalid("host_admission_root_record_invalid"))?;
    if record.schema != RECORD_SCHEMA
        || record.binding.active_digest != active.digest
        || record.binding.active_payload != active.value
        || record.binding.owner_root != active.owner_evidence_root
        || record.grant.owner != record.binding.root_owner
        || record.grant.root_id != record.grant.grant_id
    {
        return Err(invalid("host_admission_retirement_owner_mismatch"));
    }
    // A live config change after the freeze (the owner lost its start
    // capability) must not strand the original root: retire against the
    // frozen record instead. Its release rules are unchanged.
    let config = match frozen_config(&record.binding.repo, active) {
        Ok(config) => config,
        Err(live) => Config::frozen_recovery(&record.binding, active)
            .map_err(|recovery| invalid(&format!("{live}:frozen_recovery={recovery}")))?,
    };
    if config.blob.digest != record.binding.config_digest
        || config.storage_parent != record.binding.storage_parent
    {
        return Err(invalid("host_admission_config_changed"));
    }
    let host = Verifier {
        binding: &record.binding,
        config: &config,
        child: None,
        interrupt: None,
        proof: Proof::Owner(verdict),
    };
    let (path, digest) = verdict.terminal_binding();
    let terminal = Terminal {
        reference: path.to_string_lossy().into_owned(),
        bytes_digest: digest.trim_start_matches("sha256:").into(),
        observation_scope: "validated_original_owner_terminal".into(),
    };
    // A previous NotStarted close or a crash after ledger release can leave
    // the Active retirement to retry. Only the same fully verified terminal
    // permits an idempotent already-absent observation; PID/TTL never does.
    managed::Host::verify_terminal(&host, &record.binding.root_owner, &terminal)
        .map_err(io_error)?;
    let ledger =
        match admission::read_stored(&config.ram.dir().map_err(io_error)?).map_err(io_error)? {
            admission::Stored::Ledger(ledger) => ledger,
            _ => return Err(invalid("host_admission_retirement_ledger_unavailable")),
        };
    if ledger.policy != config.ram.policy() {
        return Err(invalid("host_ram_policy_mismatch"));
    }
    recovery::retire_leaves(active, &record, &config, verdict, &ledger)?;
    let result = if ledger
        .managed_roots
        .iter()
        .any(|root| root.grant_id == record.grant.grant_id)
    {
        let lease = managed::recovery_lease(&config.ram, &record.grant).map_err(io_error)?;
        managed::finish(&lease, Completion::Ended(terminal), &host).map_err(io_error)?
    } else {
        json!({"schema":RECORD_SCHEMA,"grant":record.grant,"released":false,
            "already_absent_after_verified_terminal":true,"acceptance_eligible":false,"release_proof":false})
    };
    let release_path = record
        .binding
        .owner_root
        .join("host-admission-release.v1.json");
    if fsio::lexists(&release_path) {
        let prior = data::Blob::read(&release_path, 1024 * 1024, Some(0o600))?.json()?;
        if prior["original_terminal"].as_str() != path.to_str()
            || prior["terminal_digest"] != digest
            || prior["snapshot_digest"] != verdict.snapshot_digest()
        {
            return Err(invalid("host_admission_prior_release_mismatch"));
        }
    } else {
        persist(
            &record.binding.owner_root,
            "host-admission-release.v1.json",
            &json!({"schema":RECORD_SCHEMA,"settlement":result,"original_terminal":path,
                "terminal_digest":digest,"snapshot_digest":verdict.snapshot_digest()}),
        )?;
    }
    Ok(Some(result))
}

#[derive(Clone, Copy, Debug)]
pub enum ChildKind {
    Worker,
    HostGate,
    CargoGate,
}
impl ChildKind {
    fn phase(self) -> Phase {
        match self {
            Self::Worker => Phase::Worker,
            Self::HostGate => Phase::HostGate,
            Self::CargoGate => Phase::CargoGate,
        }
    }
}
enum ChildLaunch<'a> {
    #[cfg(test)]
    Inherited,
    WorkerDescriptor(&'a autogenesis_core::source_context::launch::Sealed),
    Captured {
        stderr: &'a File,
        limit: Option<u64>,
    },
}

pub struct ParentCapability {
    config: Config,
    binding: Binding,
    parent: Reference,
    held: Handoff,
}

/// Adoption itself allocates no RAM. The raw inherited FD must identify the
/// immutable owner-created handoff file, not a copied/env-supplied grant ID.
pub fn adopt_parent_from_inherited_fd(repo: &Path) -> io::Result<ParentCapability> {
    let status = unsafe { libc::fcntl(supervise::ADMISSION_FD, libc::F_GETFL) };
    if status < 0 || status & libc::O_ACCMODE != libc::O_RDONLY {
        return Err(invalid("host_admission_fd_missing_or_writable"));
    }
    let fd = unsafe { libc::fcntl(supervise::ADMISSION_FD, libc::F_DUPFD_CLOEXEC, 202) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let file = unsafe { File::from_raw_fd(fd) };
    // Consume ambient inheritance: future children receive a capability only
    // through the explicit pre_exec handoff, never by accidentally inheriting
    // the parent's original resource descriptor.
    let inherited_flags = unsafe { libc::fcntl(supervise::ADMISSION_FD, libc::F_GETFD) };
    if inherited_flags < 0
        || unsafe {
            libc::fcntl(
                supervise::ADMISSION_FD,
                libc::F_SETFD,
                inherited_flags | libc::FD_CLOEXEC,
            )
        } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o7777 != 0o600
        || metadata.len() > MAX_HANDOFF as u64
    {
        return Err(invalid("host_admission_fd_identity_invalid"));
    }
    // pread preserves the inherited open-file-description offset across
    // repeated adoption and concurrent children.
    let mut raw = vec![0u8; metadata.len() as usize];
    file.read_exact_at(&mut raw, 0)?;
    let value = data::unique_json(&raw)?;
    let record: HandoffRecord = serde_json::from_value(value)
        .map_err(|_| invalid("host_admission_handoff_shape_invalid"))?;
    if record.schema != HANDOFF_SCHEMA
        || record.binding.repo != repo
        || record.binding.config_path != repo.join(CONFIG_PATH)
    {
        return Err(invalid("host_admission_handoff_scope_mismatch"));
    }
    if !record
        .grant
        .grant_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || record.grant.grant_id.is_empty()
    {
        return Err(invalid("host_admission_grant_id_invalid"));
    }
    let path = record
        .binding
        .owner_root
        .join("host-admission-handoffs")
        .join(format!("{}.json", record.grant.grant_id));
    let blob = data::Blob::read(&path, MAX_HANDOFF, Some(0o600))?;
    if blob.bytes != raw
        || data::Identity::from(&metadata) != blob.identity
        || data::Identity::from(&file.metadata()?) != blob.identity
    {
        return Err(invalid("host_admission_handoff_not_original_file"));
    }
    let config = Config::read(repo)?;
    if config.blob.digest != record.binding.config_digest
        || config.storage_parent != record.binding.storage_parent
    {
        return Err(invalid("host_admission_config_changed"));
    }
    record.binding.check_frozen_config(&config)?;
    record.binding.check_active(true)?;
    if !descended_from(std::process::id(), &record.grant.owner) {
        return Err(invalid("host_admission_not_owner_descendant"));
    }
    let host = Verifier {
        binding: &record.binding,
        config: &config,
        child: None,
        interrupt: None,
        proof: Proof::None,
    };
    managed::reopen(&config.ram, &record.grant, &host).map_err(io_error)?;
    Ok(ParentCapability {
        config,
        binding: record.binding,
        parent: record.grant,
        held: Handoff { file, blob },
    })
}

impl ParentCapability {
    /// Original Task storage transport carried by the validated FD. This is
    /// not a storage grant: the runtime must reobserve the consumer lane and
    /// match its primary reservation before using any shared area.
    pub fn storage_parent(&self) -> Option<&TaskStorageContext> {
        self.binding.storage_parent.as_ref()
    }
    /// Owns the actual supervision call: no caller-provided result object can
    /// be relabelled as verified cleanup. Original failures and unknown ends
    /// remain in the owner directory and ledger.
    #[cfg(test)]
    pub(crate) fn supervise_child(
        &self,
        kind: ChildKind,
        spawn: &supervise::Spawn,
        interrupt: &AtomicI32,
        record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
    ) -> io::Result<supervise::Supervised> {
        self.supervise_child_inner(kind, spawn, interrupt, ChildLaunch::Inherited, None, record)
    }
    /// Launch the checkout's materialized xtask as a worker with its own
    /// sealed source descriptor and its separately accounted FD201.
    pub fn supervise_xtask_worker(
        &self,
        spawn: &supervise::Spawn,
        controller: &autogenesis_core::source_context::SourceContext<
            autogenesis_core::source_context::ControllerCheckout,
        >,
        worker_digest: &str,
        interrupt: &AtomicI32,
        record: impl FnOnce(&hostproc::Observation, &str) -> io::Result<()>,
    ) -> io::Result<(supervise::Supervised, String)> {
        let path = self
            .binding
            .repo
            .join(crate::prebuilt::Profile::Debug.binary());
        if spawn.cwd != self.binding.repo
            || spawn.argv.first().map(Vec::as_slice) != Some(path.as_os_str().as_bytes())
        {
            return Err(invalid("host_admission_worker_executable_mismatch"));
        }
        let owner = &self.binding.root_owner;
        let descriptor = controller
            .worker_descriptor(
                &self.binding.repo,
                &format!("sha256:{}", owner.source_generation),
                &owner.action_digest,
                &owner.nonce,
                worker_digest,
            )
            .map_err(io::Error::other)?;
        let sealed =
            autogenesis_core::source_context::launch::seal(&descriptor, &self.binding.owner_root)
                .map_err(io::Error::other)?;
        let run = self.supervise_child_inner(
            ChildKind::Worker,
            spawn,
            interrupt,
            ChildLaunch::WorkerDescriptor(&sealed),
            None,
            |birth| record(birth, sealed.sha256()),
        )?;
        Ok((run, sealed.sha256().to_owned()))
    }

    pub fn supervise_child_captured_limited(
        &self,
        kind: ChildKind,
        spawn: &supervise::Spawn,
        interrupt: &AtomicI32,
        stderr: &File,
        output_limit_bytes: u64,
        record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
    ) -> io::Result<supervise::Supervised> {
        supervise::validate_captured_output(spawn, stderr, output_limit_bytes)?;
        self.supervise_child_inner(
            kind,
            spawn,
            interrupt,
            ChildLaunch::Captured {
                stderr,
                limit: Some(output_limit_bytes),
            },
            None,
            record,
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn supervise_child_inner(
        &self,
        kind: ChildKind,
        spawn: &supervise::Spawn,
        interrupt: &AtomicI32,
        output: ChildLaunch<'_>,
        native_cargo: Option<&native_cargo::Prepared>,
        record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
    ) -> io::Result<supervise::Supervised> {
        let output_limit_bytes = match output {
            ChildLaunch::Captured { limit, .. } => limit,
            #[cfg(test)]
            ChildLaunch::Inherited => None,
            ChildLaunch::WorkerDescriptor(_) => None,
        };
        if self.binding.root_owner.execution_class != ExecutionClass::AuthorityFreeLocalDiagnostic {
            return Err(invalid("host_admission_native_worker_class_unsupported"));
        }
        if spawn.argv.is_empty()
            || !spawn
                .timeout_secs
                .is_some_and(|seconds| (1..=1800).contains(&seconds))
        {
            return Err(invalid("host_admission_bounded_child_command_required"));
        }
        if fs::canonicalize(&spawn.cwd)? != self.binding.repo {
            return Err(invalid("host_admission_worker_checkout_mismatch"));
        }
        if matches!(kind, ChildKind::CargoGate) && native_cargo.is_none() {
            return Err(invalid(
                "host_admission_cargo_requires_existing_jobs_and_tree_verifier",
            ));
        }
        if !self.held.unchanged() {
            return Err(invalid("host_admission_parent_handoff_changed"));
        }
        let ledger = match admission::read_stored(&self.config.ram.dir().map_err(io_error)?)
            .map_err(io_error)?
        {
            admission::Stored::Ledger(ledger) => ledger,
            admission::Stored::Absent => return Err(invalid("host_admission_ledger_missing")),
            admission::Stored::OtherContract(_) => {
                return Err(invalid("host_ram_contract_mismatch"));
            }
        };
        // The whole child budget, siblings not subtracted: any recorded sibling
        // (reserved, started or held with an unknown end) makes
        // `managed::borrow_child` refuse the borrow under the ledger lock.
        let available = if self.parent.grant_id == self.parent.root_id {
            let root = ledger
                .managed_roots
                .iter()
                .find(|root| root.grant_id == self.parent.grant_id)
                .ok_or_else(|| invalid("host_admission_parent_missing"))?;
            root.bytes.saturating_sub(root.resident_bytes)
        } else {
            let child = ledger
                .child_grants
                .iter()
                .find(|child| child.grant_id == self.parent.grant_id)
                .ok_or_else(|| invalid("host_admission_parent_missing"))?;
            child.bytes.saturating_sub(child.resident_bytes)
        };
        if available == 0 {
            return Err(invalid("host_admission_parent_has_no_child_budget"));
        }
        if let Some(native) = native_cargo {
            native.check(spawn, available)?;
        }
        let action = fsio::sha256_hex(&data::encode(
            &json!({"argv":spawn.argv,"cwd":spawn.cwd,"phase":kind.phase(),"timeout_secs":spawn.timeout_secs,
                "captured_output_limit_bytes":output_limit_bytes}),
        ));
        let mut owner = self.binding.root_owner.clone();
        owner.pid = std::process::id();
        owner.process_birth = hostproc::pid_identity(owner.pid as i32)
            .ok_or_else(|| invalid("host_admission_child_birth_unknown"))?;
        let mut signer = (gate_session::recovery_scope(self.binding.root_owner.phase).is_some()
            && self.parent.grant_id == self.parent.root_id
            && matches!(kind, ChildKind::HostGate | ChildKind::CargoGate))
        .then(crate::native_launch::LaunchSigner::new)
        .transpose()?;
        if let Some(key) = &signer {
            let id = crate::fsio::sha256_hex(key.verification_key().as_bytes());
            owner.scope = format!("{}/{}", owner.scope, id);
            owner.nonce = format!("{}{}", gate_session::NONCE_PREFIX, id);
        } else {
            owner.nonce = hostproc::random_hex(32)
                .ok_or_else(|| invalid("host_admission_child_nonce_unknown"))?;
            owner.scope = format!("{}/{}", owner.scope, owner.nonce);
        }
        owner.action_digest = action;
        owner.phase = kind.phase();
        let host = Verifier {
            binding: &self.binding,
            config: &self.config,
            child: Some(&owner),
            interrupt: Some(interrupt),
            proof: Proof::None,
        };
        // Every delegating process keeps an explicit finite resident share.
        // A nested worker can borrow only what its own parent has left.
        let resident = if matches!(kind, ChildKind::CargoGate) {
            available
        } else {
            self.config.delegating_resident_bytes
        };
        if resident > available {
            return Err(invalid("host_admission_child_below_resident_budget"));
        }
        let (grant_record, lease) = managed::borrow_child(
            &self.config.ram,
            &self.parent,
            owner.clone(),
            available,
            resident,
            &host,
        )
        .map_err(io_error)?;
        let stem = format!("host-admission-child-{}", owner.nonce);
        let prepared = (|| -> io::Result<Handoff> {
            persist(
                &self.binding.owner_root,
                &format!("{stem}-grant.json"),
                &json!({"schema":RECORD_SCHEMA,"grant":lease.reference(),"resident_bytes":resident,"record":grant_record}),
            )?;
            handoff(&self.binding, lease.reference())
        })();
        let handoff = match prepared {
            Ok(handoff) => handoff,
            Err(error) => {
                let settlement = managed::finish(&lease, Completion::NotStarted, &host);
                let _ = persist(
                    &self.binding.owner_root,
                    &format!("{stem}-preparation-failure.json"),
                    &json!({"schema":RECORD_SCHEMA,"grant":lease.reference(),"child_started":false,"error":error.to_string(),
                        "settlement":settlement.as_ref().ok(),"settlement_error":settlement.as_ref().err().map(ToString::to_string)}),
                );
                return Err(invalid(&format!(
                    "host_admission_child_preparation_failed:{error}:settlement={:?}",
                    settlement.as_ref().err()
                )));
            }
        };
        if signer.is_none()
            && let Err(error) = managed::begin(&lease, &host)
        {
            let settlement =
                managed::finish(&lease, Completion::NotStarted, &host).map_err(io_error)?;
            persist(
                &self.binding.owner_root,
                &format!("{stem}-unstarted.json"),
                &settlement,
            )?;
            return Err(io_error(error));
        }
        let record_checked = |birth: &hostproc::Observation| {
            if let Some(native) = native_cargo {
                native.check(spawn, available)?;
            }
            record(birth)?;
            if let Some(key) = &mut signer {
                gate_session::publish(&self.binding, lease.reference(), &handoff, birth, key)?;
                // The handshake releases the child only after this commit. A
                // Reserved grant can never have executed its gate workload.
                managed::begin(&lease, &host).map_err(io_error)?;
            }
            Ok(())
        };
        let outcome = match output {
            ChildLaunch::Captured {
                stderr,
                limit: Some(limit),
            } => supervise::run_with_admission_fd_captured_limited(
                spawn,
                interrupt,
                handoff.file(),
                stderr,
                limit,
                record_checked,
            ),
            ChildLaunch::Captured {
                stderr,
                limit: None,
            } => supervise::run_with_admission_fd_captured(
                spawn,
                interrupt,
                handoff.file(),
                stderr,
                record_checked,
            ),
            #[cfg(test)]
            ChildLaunch::Inherited => {
                supervise::run_with_admission_fd(spawn, interrupt, handoff.file(), record_checked)
            }
            ChildLaunch::WorkerDescriptor(source) => supervise::run_flight_child(
                spawn,
                interrupt,
                Some(handoff.file()),
                Some(source),
                record_checked,
            ),
        };
        let run = match outcome {
            Ok(run) => run,
            Err(error) => {
                let settlement = managed::finish(
                    &lease,
                    Completion::Unknown(format!("supervisor_dispatch_error:{error}")),
                    &host,
                )
                .map_err(io_error)?;
                persist(
                    &self.binding.owner_root,
                    &format!("{stem}-held.json"),
                    &settlement,
                )?;
                return Err(error);
            }
        };
        #[cfg(test)]
        let run = TEST_UNKNOWN_CLEANUP.with(|fault| {
            let mut observed = run;
            if fault.replace(false) {
                observed.cleanup_error = Some("injected_after_real_child_ended".into());
            }
            observed
        });
        let terminal_path = self
            .binding
            .owner_root
            .join(format!("{stem}-supervision.json"));
        persist(
            &self.binding.owner_root,
            &format!("{stem}-supervision.json"),
            &json!({"schema":RECORD_SCHEMA,"grant":lease.reference(),
            "binding":self.binding,"execution":{"pid":run.pid,"birth":run.start_token,"spawned":run.spawned,"spawn_error":run.spawn_error,
            "exit_code":run.exit_code,"timed_out":run.timed_out,"interrupted_by":run.interrupted_by,"cleanup_complete":run.cleanup_complete(),
            "surviving_members":run.surviving_members,"cleanup_error":run.cleanup_error,"captured_output":run.output},"handoff":handoff.descriptor(),
            "acceptance_eligible":false,"release_proof":false}),
        )?;
        let terminal = data::Blob::read(&terminal_path, 1024 * 1024, Some(0o600))?;
        let host = Verifier {
            binding: &self.binding,
            config: &self.config,
            child: Some(&owner),
            interrupt: None,
            proof: Proof::Child(&terminal),
        };
        let known = run.cleanup_complete()
            && handoff.unchanged()
            && run
                .output
                .as_ref()
                .is_none_or(|output| output.io_error.is_none());
        let completion = if known {
            Completion::Ended(Terminal {
                reference: terminal_path.to_string_lossy().into_owned(),
                bytes_digest: terminal.digest.trim_start_matches("sha256:").into(),
                observation_scope: "native_same_posix_session".into(),
            })
        } else {
            Completion::Unknown("child_cleanup_or_handoff_unknown".into())
        };
        let settlement = managed::finish(&lease, completion, &host).map_err(io_error)?;
        persist(
            &self.binding.owner_root,
            &format!("{stem}-settlement.json"),
            &settlement,
        )?;
        if !known {
            return Err(invalid("host_admission_child_cleanup_or_handoff_unknown"));
        }
        Ok(run)
    }
}

#[cfg(test)]
#[path = "host_admission/child_share_tests.rs"]
mod child_share_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::Custody;
    use std::os::fd::AsRawFd;
    use std::sync::Mutex;
    use std::time::Duration;
    pub(super) static FD_TEST: Mutex<()> = Mutex::new(());
    pub(super) struct Fixture {
        _temp: tempfile::TempDir,
        pub(super) repo: PathBuf,
        active_path: PathBuf,
        pub(super) active: Active,
    }
    impl Fixture {
        pub(super) fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let repo = fs::canonicalize(temp.path()).unwrap();
            fs::create_dir_all(repo.join(".git/kagiroi")).unwrap();
            let owner = repo.join("owner");
            fs::create_dir(&owner).unwrap();
            fs::set_permissions(&owner, fs::Permissions::from_mode(0o700)).unwrap();
            let spec = CheckoutConfig {
                schema: CONFIG_SCHEMA.into(),
                mode: "isolated_fixture".into(),
                ledger_dir: repo.join("private-ledger/ram"),
                policy: HostRamConfig::default().policy(),
                admission_wait_ms: 0,
                delegating_resident_bytes: 256 << 20,
                storage_parent: None,
                acceptance_eligible: false,
                release_proof: false,
            };
            data::write_json(
                &repo.join(CONFIG_PATH),
                &serde_json::to_value(spec).unwrap(),
            )
            .unwrap();
            let pid = std::process::id() as i64;
            let identity = hostproc::pid_identity(pid as i32).unwrap();
            let value = json!({"schema":"kagiroi.build_flight_broker.active.v2", "owner_repo_root":repo,
                "owner_evidence_root":owner,"action_id":"a".repeat(64),"source_generation":"b".repeat(64),
                "owner_nonce":"c".repeat(64),"lease_epoch":1,"pid":pid,"pid_identity":identity,
                "execution_class":"authority-free-local-diagnostic",
                "result_seed":{(REQUIREMENT_KEY):freeze_requirement(&repo).unwrap().record()}});
            let active_path = repo.join(".git/kagiroi/active.json");
            data::write_json(&active_path, &value).unwrap();
            let payload = fs::read(&active_path).unwrap();
            let active = Active {
                digest: fsio::sha256_label(&payload),
                value,
                payload,
                nlink: 1,
                pid,
                epoch: 1,
                action: "a".repeat(64),
                generation: "b".repeat(64),
                nonce: "c".repeat(64),
                identity,
                execution_class: "authority-free-local-diagnostic".into(),
                custody: Custody::Native,
                owner_evidence_root: owner.clone(),
                terminal_path: owner.join("terminal.json"),
                terminal_stage_path: owner.join("terminal-stage.json"),
                terminal_write_stage_path: owner.join("terminal-write.json"),
                result_path: owner.join("result.json"),
                publication_path: owner.join("publication.json"),
            };
            Self {
                _temp: temp,
                repo,
                active_path,
                active,
            }
        }
        pub(super) fn root(&self) -> OwnerAdmission {
            self.root_for_phase(Phase::DevelopmentCycle)
        }
        pub(super) fn root_for_phase(&self, phase: Phase) -> OwnerAdmission {
            OwnerAdmission::acquire(
                &self.repo,
                &self.active_path,
                &self.active,
                "fixture",
                phase,
                &AtomicI32::new(0),
                Instant::now() + Duration::from_secs(10),
            )
            .unwrap()
        }
        pub(super) fn ledger(&self) -> admission::Ledger {
            match admission::read_stored(&self.repo.join("private-ledger/ram")).unwrap() {
                admission::Stored::Ledger(ledger) => ledger,
                _ => panic!("missing ledger"),
            }
        }
    }
    pub(super) struct Inherited {
        saved: i32,
    }
    impl Inherited {
        pub(super) fn new(file: &File) -> Self {
            let saved = unsafe { libc::fcntl(supervise::ADMISSION_FD, libc::F_DUPFD_CLOEXEC, 210) };
            assert!(unsafe { libc::dup2(file.as_raw_fd(), supervise::ADMISSION_FD) } >= 0);
            Self { saved }
        }
    }
    impl Drop for Inherited {
        fn drop(&mut self) {
            unsafe {
                if self.saved >= 0 {
                    libc::dup2(self.saved, supervise::ADMISSION_FD);
                    libc::close(self.saved);
                } else {
                    libc::close(supervise::ADMISSION_FD);
                }
            }
        }
    }
    #[test]
    fn inherited_fd_is_repeatable_readonly_and_bound_to_original_owner_file() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let first = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        let second = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        assert_eq!(
            first.parent, second.parent,
            "pread must not consume the inherited offset"
        );
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
        assert!(adopt_parent_from_inherited_fd(&f.repo.join("another-checkout")).is_err());
        let forged = f.repo.join("copy.json");
        fs::write(&forged, &handoff.blob.bytes).unwrap();
        fs::set_permissions(&forged, fs::Permissions::from_mode(0o600)).unwrap();
        let copy = File::open(forged).unwrap();
        let _copy = Inherited::new(&copy);
        assert!(adopt_parent_from_inherited_fd(&f.repo).is_err());
    }
    #[test]
    fn worker_uses_real_supervision_and_releases_only_its_child_allocation() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        let before = unsafe { libc::fcntl(supervise::ADMISSION_FD, libc::F_GETFD) };
        let output = parent
            .supervise_child(
                ChildKind::Worker,
                &supervise::Spawn {
                    argv: vec![b"/usr/bin/true".to_vec()],
                    env: vec![],
                    cwd: f.repo.clone(),
                    timeout_secs: Some(10),
                    stdout: None,
                },
                &AtomicI32::new(0),
                |_| Ok(()),
            )
            .unwrap();
        assert!(output.spawned && output.cleanup_complete());
        assert_eq!(output.exit_code, 0);
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
        assert!(f.ledger().child_grants.is_empty());
        assert_eq!(
            before,
            unsafe { libc::fcntl(supervise::ADMISSION_FD, libc::F_GETFD) },
            "parent FD is untouched"
        );
    }
    #[test]
    fn cancellation_and_old_contract_leave_no_hidden_fallback() {
        let f = Fixture::new();
        assert!(
            OwnerAdmission::acquire(
                &f.repo,
                &f.active_path,
                &f.active,
                "fixture",
                Phase::DevelopmentCycle,
                &AtomicI32::new(libc::SIGTERM),
                Instant::now() + Duration::from_secs(2)
            )
            .is_err()
        );
        assert!(
            f.active
                .owner_evidence_root
                .join("host-admission-failure.v1.json")
                .is_file()
        );
        assert!(!f.repo.join("private-ledger/ram/ledger.v1.json").exists());
        let root = f.root();
        root.not_started().unwrap();
        assert_eq!(f.ledger().held_bytes(), 0);
        let path = f.repo.join("private-ledger/ram/ledger.v1.json");
        let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value["schema"] = json!("kagiroi.host_ram.ledger.v2");
        data::write_json(&path, &value).unwrap();
        assert!(
            admission::read_stored(&f.repo.join("private-ledger/ram"))
                .is_ok_and(|s| matches!(s, admission::Stored::OtherContract(_)))
        );
    }
    #[test]
    fn config_requires_finite_nested_resident_and_exact_policy() {
        let f = Fixture::new();
        let path = f.repo.join(CONFIG_PATH);
        let mut value = data::Blob::read(&path, MAX_CONFIG, Some(0o600))
            .unwrap()
            .json()
            .unwrap();
        value["delegating_resident_bytes"] = json!(0);
        data::write_json(&path, &value).unwrap();
        assert!(Config::read(&f.repo).is_err());
        value["delegating_resident_bytes"] = json!(256_u64 << 20);
        value["mode"] = json!("shared");
        data::write_json(&path, &value).unwrap();
        assert!(Config::read(&f.repo).is_err());
    }
    #[test]
    fn failed_root_publication_refunds_unstarted_grant_and_missing_record_blocks_retirement() {
        let f = Fixture::new();
        let path = f.active.owner_evidence_root.join(ROOT_RECORD);
        data::write_json(
            &path,
            &json!({"fixture":"occupied output must remain unchanged"}),
        )
        .unwrap();
        let before = fs::read(&path).unwrap();
        assert!(
            OwnerAdmission::acquire(
                &f.repo,
                &f.active_path,
                &f.active,
                "fixture",
                Phase::DevelopmentCycle,
                &AtomicI32::new(0),
                Instant::now() + Duration::from_secs(2)
            )
            .is_err()
        );
        assert_eq!(f.ledger().held_bytes(), 0);
        assert_eq!(fs::read(&path).unwrap(), before);
        let failed = data::Blob::read(
            &f.active
                .owner_evidence_root
                .join("host-admission-publication-failure.v1.json"),
            1024 * 1024,
            Some(0o600),
        )
        .unwrap()
        .json()
        .unwrap();
        assert_eq!(failed["child_started"], false);
        assert_eq!(failed["settlement"]["released"], true);
        let other = Fixture::new();
        let root = other.root();
        // Deliberately missing publication in this isolated fixture must not
        // let the original Active retire over a still-reserved root.
        fs::remove_file(other.active.owner_evidence_root.join(ROOT_RECORD)).unwrap();
        assert!(original_owner_has_root(&other.active).unwrap());
        assert!(other.active_path.is_file());
        root.not_started().unwrap();
        assert!(!original_owner_has_root(&other.active).unwrap());
    }
    #[test]
    fn unknown_real_child_observation_is_not_success_and_retains_child_and_root() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        TEST_UNKNOWN_CLEANUP.with(|fault| fault.set(true));
        let result = parent.supervise_child(
            ChildKind::Worker,
            &supervise::Spawn {
                argv: vec![b"/usr/bin/true".to_vec()],
                env: vec![],
                cwd: f.repo.clone(),
                timeout_secs: Some(10),
                stdout: None,
            },
            &AtomicI32::new(0),
            |_| Ok(()),
        );
        assert!(result.is_err());
        assert_eq!(f.ledger().child_grants.len(), 1);
        assert!(matches!(
            f.ledger().child_grants[0].state,
            managed::State::Held(_)
        ));
        root.unknown("child_termination_unconfirmed").unwrap();
        assert!(matches!(
            f.ledger().managed_roots[0].state,
            managed::State::Held(_)
        ));
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
    }
    #[test]
    fn native_worker_does_not_downgrade_another_execution_class() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let mut parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        parent.binding.root_owner.execution_class = ExecutionClass::DescendantContained;
        assert!(
            parent
                .supervise_child(
                    ChildKind::Worker,
                    &supervise::Spawn {
                        argv: vec![b"/usr/bin/true".to_vec()],
                        env: vec![],
                        cwd: f.repo.clone(),
                        timeout_secs: Some(10),
                        stdout: None
                    },
                    &AtomicI32::new(0),
                    |_| panic!("must not launch")
                )
                .is_err()
        );
        assert!(f.ledger().child_grants.is_empty());
    }
    #[test]
    fn failed_child_publication_returns_reserved_child_without_spawning() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        TEST_CHILD_PUBLICATION_FAILURE.with(|fault| fault.set(true));
        assert!(
            parent
                .supervise_child(
                    ChildKind::Worker,
                    &supervise::Spawn {
                        argv: vec![b"/usr/bin/true".to_vec()],
                        env: vec![],
                        cwd: f.repo.clone(),
                        timeout_secs: Some(10),
                        stdout: None
                    },
                    &AtomicI32::new(0),
                    |_| panic!("must not launch")
                )
                .is_err()
        );
        assert!(f.ledger().child_grants.is_empty());
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
        assert!(
            f.ledger()
                .managed_history
                .iter()
                .any(|event| event.reason == "not_started")
        );
    }
    #[test]
    fn requirement_record_shape_accepts_both_frozen_records_and_rejects_drift() {
        let managed = Fixture::new();
        let managed = freeze_requirement(&managed.repo).unwrap().record();
        let unmanaged = tempfile::tempdir().unwrap();
        let unmanaged = freeze_requirement(unmanaged.path()).unwrap().record();
        assert_eq!(managed["required"], true);
        assert_eq!(unmanaged["required"], false);
        for record in [&managed, &unmanaged] {
            assert!(requirement_record_shape_valid(record));
            let mut extra = record.clone();
            extra["unexpected"] = json!(1);
            assert!(!requirement_record_shape_valid(&extra));
            let mut missing = record.clone();
            missing.as_object_mut().unwrap().remove("ledger_dir");
            assert!(!requirement_record_shape_valid(&missing));
            let mut schema = record.clone();
            schema["schema"] = json!("kagiroi.host_ram.requirement.v0");
            assert!(!requirement_record_shape_valid(&schema));
            let mut relative = record.clone();
            relative["config_path"] = json!(CONFIG_PATH);
            assert!(!requirement_record_shape_valid(&relative));
            let mut flipped = record.clone();
            flipped["required"] = json!(record["required"] != true);
            assert!(!requirement_record_shape_valid(&flipped));
        }
        assert!(!requirement_record_shape_valid(&Value::Null));
    }
    #[test]
    fn frozen_requirement_survives_missing_config_and_keeps_semantics_path_independent() {
        let first = Fixture::new();
        let second = Fixture::new();
        let a = freeze_requirement(&first.repo).unwrap();
        let b = freeze_requirement(&second.repo).unwrap();
        assert_eq!(a.semantic_record(), b.semantic_record());
        assert_ne!(a.record(), b.record());
        assert_eq!(
            a.ram_config().unwrap().development_cycle_bytes,
            12_u64 << 30
        );
        assert!(a.unchanged().is_ok());
        let root = first.root();
        fs::remove_file(first.repo.join(CONFIG_PATH)).unwrap();
        fs::remove_file(first.active.owner_evidence_root.join(ROOT_RECORD)).unwrap();
        assert!(frozen_requirement_required(&first.active).unwrap());
        assert!(a.unchanged().is_err());
        assert!(original_owner_has_root(&first.active).is_err());
        assert_eq!(first.ledger().held_bytes(), 12_u64 << 30);
        // Only this fixture's original prelaunch handle can cancel its own
        // reservation despite configuration removal; a reader cannot infer it.
        root.not_started().unwrap();
        assert_eq!(first.ledger().held_bytes(), 0);
    }
    #[test]
    fn managed_child_captures_stderr_without_changing_spawn_shape() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        let output = f.repo.join("stderr.txt");
        let create = |path: &Path| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .unwrap()
        };
        let file = create(&output);
        let stdout = create(&f.repo.join("stdout.txt"));
        let run = parent
            .supervise_child_captured_limited(
                ChildKind::Worker,
                &supervise::Spawn {
                    argv: vec![
                        b"/usr/bin/python3".to_vec(),
                        b"-I".to_vec(),
                        b"-S".to_vec(),
                        b"-c".to_vec(),
                        b"import os; os.write(2,b'captured-stderr')".to_vec(),
                    ],
                    env: vec![],
                    cwd: f.repo.clone(),
                    timeout_secs: Some(10),
                    stdout: Some(stdout),
                },
                &AtomicI32::new(0),
                &file,
                4096,
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(run.exit_code, 0);
        assert!(run.cleanup_complete());
        assert_eq!(fs::read(&output).unwrap(), b"captured-stderr");
        assert!(f.ledger().child_grants.is_empty());
    }
    #[test]
    fn captured_limit_stops_zero_exit_child_without_claiming_a_hard_quota() {
        captured_limit_fixture(false);
    }
    #[test]
    fn captured_identity_unknown_retains_the_child_allocation() {
        captured_limit_fixture(true);
    }
    fn captured_limit_fixture(unknown: bool) {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        let stdout = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(f.repo.join("spool-stdout"))
            .unwrap();
        let stderr = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(f.repo.join("spool-stderr"))
            .unwrap();
        let script = if unknown {
            "import os,time\nos.fchmod(1,0o640)\ntime.sleep(20)\n"
        } else {
            "import os,signal,sys,time\nsignal.signal(signal.SIGTERM,lambda *_:sys.exit(0))\nos.write(1,b'x'*65536)\nos.write(2,b'y'*65536)\ntime.sleep(20)\n"
        };
        let spawn = supervise::Spawn {
            argv: vec![
                b"/usr/bin/python3".to_vec(),
                b"-I".to_vec(),
                b"-S".to_vec(),
                b"-c".to_vec(),
                script.as_bytes().to_vec(),
            ],
            env: vec![],
            cwd: f.repo.clone(),
            timeout_secs: Some(10),
            stdout: Some(stdout),
        };
        assert!(
            parent
                .supervise_child_captured_limited(
                    ChildKind::HostGate,
                    &spawn,
                    &AtomicI32::new(0),
                    &stderr,
                    0,
                    |_| panic!("invalid limit must not spawn")
                )
                .is_err()
        );
        assert!(f.ledger().child_grants.is_empty());
        let result = parent.supervise_child_captured_limited(
            ChildKind::HostGate,
            &spawn,
            &AtomicI32::new(0),
            &stderr,
            4096,
            |_| Ok(()),
        );
        let ledger = f.ledger();
        println!(
            "captured_output_unknown={unknown} evidence={}",
            f._temp.keep().display()
        );
        if unknown {
            assert!(result.is_err());
            assert_eq!(ledger.child_grants.len(), 1);
            assert!(matches!(
                ledger.child_grants[0].state,
                managed::State::Held(_)
            ));
        } else {
            let run = result.unwrap();
            assert_eq!(
                run.exit_code, 0,
                "the actual exit remains distinct from the output failure"
            );
            assert!(run.cleanup_complete());
            assert!(!run.timed_out && run.interrupted_by.is_none());
            let output = run.output.unwrap();
            assert!(output.limit_exceeded);
            assert!(output.max_observed_bytes > output.limit_bytes);
            assert!(output.io_error.is_none());
            assert!(!output.hard_quota && output.unobserved_growth_between_samples);
            assert!(ledger.child_grants.is_empty());
        }
        assert_eq!(ledger.held_bytes(), 12_u64 << 30);
    }
    #[test]
    fn native_cargo_discovery_unknown_holds_parent_and_never_starts_build() {
        native_cargo_fixture(true);
    }
    #[test]
    fn native_cargo_uses_one_root_and_returns_discovery_and_build_children() {
        native_cargo_fixture(false);
    }
    fn native_cargo_fixture(unknown: bool) {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        fs::create_dir(f.repo.join("src")).unwrap();
        fs::write(f.repo.join("Cargo.toml"), "[package]\nname='admission_native_fixture'\nversion='0.1.0'\nedition='2021'\n[workspace]\n").unwrap();
        fs::write(f.repo.join("src/lib.rs"), "pub fn fixture() -> u32 { 1 }\n").unwrap();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        let home = crate::cargo_tool::account_home().unwrap();
        let env = vec![
            (
                b"PATH".to_vec(),
                format!("{}/.cargo/bin:/usr/bin:/bin", home.display()).into_bytes(),
            ),
            (b"HOME".to_vec(), home.to_string_lossy().as_bytes().to_vec()),
            (b"CARGO_BUILD_JOBS".to_vec(), b"1".to_vec()),
            (b"CARGO_INCREMENTAL".to_vec(), b"0".to_vec()),
        ];
        let stdout = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(f.repo.join("stdout"))
            .unwrap();
        let stderr = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(f.repo.join("stderr"))
            .unwrap();
        let spawn = supervise::Spawn {
            argv: vec![b"cargo".to_vec(), b"build".to_vec(), b"--offline".to_vec()],
            env,
            cwd: f.repo.clone(),
            timeout_secs: Some(30),
            stdout: Some(stdout),
        };
        let injection = unknown.then(|| crate::cargo_tool::discovery_test_hook::set(1));
        let mut build_count = 0;
        let run = parent.supervise_native_cargo(&spawn, &AtomicI32::new(0), &stderr, |_| {
            build_count += 1;
            Ok(())
        });
        drop(injection);
        if unknown {
            assert!(run.is_err());
            assert_eq!(build_count, 0);
            assert!(!f.repo.join("target").exists());
            let ledger = f.ledger();
            assert_eq!(ledger.child_grants.len(), 1);
            assert!(matches!(
                ledger.child_grants[0].state,
                managed::State::Held(_)
            ));
            assert!(matches!(
                ledger.managed_roots[0].state,
                managed::State::Held(_)
            ));
            assert!(
                parent
                    .supervise_native_cargo(&spawn, &AtomicI32::new(0), &stderr, |_| panic!(
                        "must not spawn"
                    ))
                    .is_err()
            );
            assert_eq!(f.ledger().child_grants.len(), 1);
            assert!(f.active_path.exists());
        } else {
            let run = run.unwrap();
            assert_eq!(
                run.exit_code,
                0,
                "{}",
                fs::read_to_string(f.repo.join("stderr")).unwrap()
            );
            assert!(run.cleanup_complete());
            assert_eq!(build_count, 1);
            assert!(
                f.repo
                    .join("target/debug/libadmission_native_fixture.rlib")
                    .is_file()
            );
            assert!(f.ledger().child_grants.is_empty());
        }
        assert_eq!(f.ledger().managed_roots.len(), 1);
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
        println!(
            "native_cargo_fixture_unknown={unknown} evidence={}",
            f._temp.keep().display()
        );
    }
    #[test]
    fn storage_context_is_original_transport_and_not_semantic_identity() {
        let _guard = FD_TEST.lock().unwrap();
        let mut f = Fixture::new();
        let initial_semantic = freeze_requirement(&f.repo).unwrap().semantic_record();
        let store = f.repo.join("task-store");
        fs::create_dir(&store).unwrap();
        let store_meta = fs::metadata(&store).unwrap();
        let lane_meta = fs::metadata(&f.repo).unwrap();
        let context = TaskStorageContext {
            store_root: store.clone(),
            store_device: store_meta.dev(),
            store_inode: store_meta.ino(),
            task_id: format!("task-{}", "d".repeat(64)),
            reservation_generation: 1,
            owner_nonce: "75522-1794610457593-1".into(),
            ledger_revision: 1,
            lane_path: f.repo.clone(),
            lane_device: lane_meta.dev(),
            lane_inode: lane_meta.ino(),
            lane_lease_generation: 1,
            lane_lease_sha256: "f".repeat(64),
        };
        let config_path = f.repo.join(CONFIG_PATH);
        let mut config = data::unique_json(&fs::read(&config_path).unwrap()).unwrap();
        config["storage_parent"] = json!(context);
        data::write_json(&config_path, &config).unwrap();
        let frozen = freeze_requirement(&f.repo).unwrap();
        assert_eq!(frozen.semantic_record(), initial_semantic);
        f.active.value["result_seed"][REQUIREMENT_KEY] = frozen.record();
        data::write_json(&f.active_path, &f.active.value).unwrap();
        f.active.payload = fs::read(&f.active_path).unwrap();
        f.active.digest = fsio::sha256_label(&f.active.payload);
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        assert_eq!(parent.storage_parent(), Some(&context));
        fs::rename(&store, f.repo.join("retained-store")).unwrap();
        fs::create_dir(&store).unwrap();
        assert!(parent.config.unchanged().is_err());
        assert!(adopt_parent_from_inherited_fd(&f.repo).is_err());
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
    }

    fn cargo_command_fixture(f: &Fixture, nonce: &str, jobs: u64) -> std::process::Command {
        let output = f.repo.join(format!("cargo-{nonce}"));
        fs::create_dir(&output).unwrap();
        fs::set_permissions(&output, fs::Permissions::from_mode(0o700)).unwrap();
        let workspace = output.join("workspace");
        let cargo_home = output.join("cargo-home");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&cargo_home).unwrap();
        fs::write(workspace.join("Cargo.toml"),b"[package]\nname='admission_fixture'\nversion='0.0.0'\nedition='2024'\n[lib]\npath='lib.rs'\n").unwrap();
        fs::write(workspace.join("lib.rs"), b"pub const VALUE: u8 = 1;\n").unwrap();
        let profile = output.join("profile.sb");
        fs::write(&profile, b"(version 1)\n(allow default)\n").unwrap();
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o600)).unwrap();
        // A real installed Cargo, but only the tiny fixture's metadata. The
        // test profile is diagnostic; it is not a sandbox acceptance test.
        let cargo = fs::canonicalize(env!("CARGO")).unwrap();
        let launcher =
            fs::canonicalize("/Library/Developer/CommandLineTools/usr/bin/python3").unwrap();
        let root = launcher
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n == "3.9"))
            .unwrap();
        let interpreter =
            fs::canonicalize(root.join("Resources/Python.app/Contents/MacOS/Python")).unwrap();
        let rustc = cargo.parent().unwrap().join("rustc");
        let spec = json!({"argv":["/usr/bin/sandbox-exec","-f",profile,cargo,"metadata","--no-deps","--format-version","1","--offline"],
            "cwd":workspace,"env":[["CARGO_HOME",cargo_home],["CARGO_BUILD_JOBS",jobs.to_string()],
                ["HOME",output],["PATH","/usr/bin:/bin"],["RUSTC",rustc]],"timeout_ms":10000,
            "receipt":output.join("supervisor.json"),"limits":{"memory_stop_bytes":8_u64<<30,"fsize_bytes":1_u64<<30,"nofile":256},
            "scan_roots":[workspace],"marked_roots":[],(CARGO_NONCE_KEY):nonce});
        let mut command = std::process::Command::new(interpreter);
        command
            .args([
                "-I",
                "-S",
                "-B",
                "-c",
                include_str!("../../../crates/kagiroi_task_runtime/src/supervisor_tree.py"),
            ])
            .arg(spec.to_string())
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin");
        command
    }
    #[test]
    #[cfg_attr(
        not(target_os = "macos"),
        ignore = "requires the existing Apple Cargo sandbox interpreter"
    )]
    fn cargo_prepare_and_bad_jobs_do_not_reserve_or_start() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        let first = parent.prepare_cargo_child().unwrap();
        let second = parent.prepare_cargo_child().unwrap();
        assert_ne!(first.expected_spec_nonce(), second.expected_spec_nonce());
        assert_eq!(first.budget_bytes(), 8_u64 << 30);
        assert!(f.ledger().child_grants.is_empty());
        assert!(
            first
                .bind_and_acquire(
                    &std::process::Command::new("/usr/bin/true"),
                    &AtomicI32::new(0)
                )
                .is_err()
        );
        let command = cargo_command_fixture(&f, second.expected_spec_nonce(), 64);
        assert!(
            second
                .bind_and_acquire(&command, &AtomicI32::new(0))
                .is_err()
        );
        assert!(f.ledger().child_grants.is_empty());
    }
    #[test]
    #[cfg_attr(
        not(target_os = "macos"),
        ignore = "requires the existing Apple Cargo sandbox interpreter"
    )]
    fn cargo_new_config_before_launch_is_refused_and_unstarted_is_returned() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        let preparation = parent.prepare_cargo_child().unwrap();
        let nonce = preparation.expected_spec_nonce().to_string();
        let command = cargo_command_fixture(&f, &nonce, 4);
        let mut execution = preparation
            .bind_and_acquire(&command, &AtomicI32::new(0))
            .unwrap();
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
        assert_eq!(f.ledger().child_grants.len(), 1);
        let configdir = f.repo.join(format!("cargo-{nonce}/workspace/.cargo"));
        fs::create_dir(&configdir).unwrap();
        fs::write(configdir.join("config.toml"), b"[build]\njobs=64\n").unwrap();
        assert!(execution.begin(&command, &AtomicI32::new(0)).is_err());
        execution.not_started().unwrap();
        assert!(f.ledger().child_grants.is_empty());
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
    }
    #[test]
    #[cfg_attr(
        not(target_os = "macos"),
        ignore = "requires the existing Apple Cargo sandbox interpreter"
    )]
    fn cargo_started_reservation_rejects_unrelated_real_wait_and_stays_held() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
        let preparation = parent.prepare_cargo_child().unwrap();
        let command = cargo_command_fixture(&f, preparation.expected_spec_nonce(), 4);
        let mut execution = preparation
            .bind_and_acquire(&command, &AtomicI32::new(0))
            .unwrap();
        execution.begin(&command, &AtomicI32::new(0)).unwrap();
        let mut other = admission::process_observation::OwnedChild::spawn(
            &mut std::process::Command::new("/usr/bin/true"),
        )
        .unwrap();
        assert!(execution.finish(&other.wait().unwrap()).is_err());
        assert_eq!(f.ledger().child_grants.len(), 1);
        assert!(matches!(
            f.ledger().child_grants[0].state,
            managed::State::Held(_)
        ));
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
    }
    #[test]
    #[cfg_attr(
        not(target_os = "macos"),
        ignore = "requires the existing Apple Cargo sandbox interpreter"
    )]
    fn cargo_actual_wait_requires_the_original_fresh_nonce_receipt() {
        use admission::process_observation::OwnedChild;
        use std::process::Stdio;
        let _guard = FD_TEST.lock().unwrap();
        for fault in ["none", "wrong_nonce", "unknown_cleanup", "missing_receipt"] {
            let f = Fixture::new();
            let root = f.root();
            root.begin(&AtomicI32::new(0)).unwrap();
            let handoff = root.handoff().unwrap();
            let _inherited = Inherited::new(handoff.file());
            let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
            let preparation = parent.prepare_cargo_child().unwrap();
            let nonce = preparation.expected_spec_nonce().to_string();
            let mut command = cargo_command_fixture(&f, &nonce, 4);
            let mut execution = preparation
                .bind_and_acquire(&command, &AtomicI32::new(0))
                .unwrap();
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            execution.begin(&command, &AtomicI32::new(0)).unwrap();
            let mut child = OwnedChild::spawn(&mut command).unwrap();
            let liveness = child.take_stdin().unwrap();
            let observed = child.wait().unwrap();
            drop(liveness);
            assert!(observed.status().success());
            let path = f.repo.join(format!("cargo-{nonce}/supervisor.json"));
            let original = fs::read(&path).unwrap();
            let original_value = data::unique_json(&original).unwrap();
            assert_eq!(original_value["outcome"], "exited", "{original_value}");
            assert_eq!(original_value["exit_code"], 0, "{original_value}");
            assert_eq!(original_value[CARGO_NONCE_KEY], nonce);
            fs::write(
                f.repo.join("original-supervisor-before-fault.json"),
                &original,
            )
            .unwrap();
            match fault {
                "wrong_nonce" => {
                    let mut value = original_value.clone();
                    value[CARGO_NONCE_KEY] = json!("0".repeat(64));
                    data::write_json(&path, &value).unwrap();
                }
                "unknown_cleanup" => {
                    let mut value = original_value.clone();
                    value["observation_complete"] = json!(false);
                    value["observation_errors"] = json!(["injected_after_actual_child_ended"]);
                    data::write_json(&path, &value).unwrap();
                }
                "missing_receipt" => {
                    fs::rename(&path, f.repo.join("original-supervisor-moved.json")).unwrap();
                }
                _ => {}
            }
            let result = execution.finish(&observed);
            assert_eq!(result.is_ok(), fault == "none", "fault={fault}: {result:?}");
            let ledger = f.ledger();
            assert_eq!(ledger.held_bytes(), 12_u64 << 30);
            if fault == "none" {
                assert!(ledger.child_grants.is_empty());
            } else {
                assert_eq!(ledger.child_grants.len(), 1);
                assert!(matches!(
                    ledger.child_grants[0].state,
                    managed::State::Held(_)
                ));
            }
            data::write_json(&f.repo.join("cargo-verified.json"),&json!({"fault":fault,"original_receipt_sha256":fsio::sha256_label(&original),
                "actual_wait_status":observed.status().code(),"result":result.as_ref().ok(),"error":result.as_ref().err().map(ToString::to_string),
                "ledger":ledger,"fault_injection_after_actual_child_end":fault!="none","acceptance_eligible":false,"release_proof":false})).unwrap();
            // This small real-child evidence remains reviewable after tests.
            let path = f._temp.keep();
            eprintln!("managed_cargo_evidence={}", path.display());
        }
    }
    #[test]
    fn rewritten_config_and_handoff_cannot_replace_the_original_active_requirement() {
        let _guard = FD_TEST.lock().unwrap();
        let f = Fixture::new();
        let root = f.root();
        root.begin(&AtomicI32::new(0)).unwrap();
        let handoff = root.handoff().unwrap();
        let _inherited = Inherited::new(handoff.file());
        let config_path = f.repo.join(CONFIG_PATH);
        let mut config = data::unique_json(&fs::read(&config_path).unwrap()).unwrap();
        config["delegating_resident_bytes"] = json!(512_u64 << 20);
        fs::write(&config_path, data::encode(&config)).unwrap();
        let mut record = data::unique_json(&fs::read(&handoff.blob.path).unwrap()).unwrap();
        record["binding"]["config_digest"] =
            json!(fsio::sha256_label(&fs::read(&config_path).unwrap()));
        // Mutate the already-open file in place, so the FD still names it.
        fs::write(&handoff.blob.path, data::encode(&record)).unwrap();
        let error = adopt_parent_from_inherited_fd(&f.repo)
            .err()
            .expect("original frozen Active must win");
        assert_eq!(
            error.to_string(),
            "host_admission_frozen_owner_binding_mismatch"
        );
        assert_eq!(f.ledger().held_bytes(), 12_u64 << 30);
        assert!(f.ledger().child_grants.is_empty());
    }
}
