//! Persistent live target (QEMU) RAM root. A persistent target outlives the
//! flight that started it, so its RAM is its own `LiveTarget` root in the same
//! ledger, not a child of the starting flight's root: a surviving child would
//! keep that root, and its Active, unretirable. The root is taken once, right
//! before spawn, and is never waited for, because the starting flight may
//! already hold a root; a full ledger is a typed refusal before any QEMU
//! exists. The starting process exiting, a dropped handle and elapsed time
//! never release it. Only a stop/reclaim that observes the exact recorded QEMU
//! process identity gone publishes a terminal and ends the root; an
//! unobservable or unbound process keeps it Held. Accounting only: this is
//! cooperative admission, not an OS memory limit, and grants no authority.
use super::{CONFIG_PATH, Config, admission_error, invalid, io_error};
use crate::{fsio, hostproc, protected_data as data};
use kagiroi_host_admission::managed::{
    self, Attempt, Completion, ExecutionClass, FeedbackKind, Lease, Owner, Phase, Reference,
    RootRequest, Terminal, Work,
};
use kagiroi_host_admission::{
    self as admission, AdmissionError, HostRamConfig, TaskOwner, Verdict, Waiter, WaiterVerdict,
};
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Private directory next to the target descriptor.
pub const ADMISSION_DIR: &str = "host-admission";
const ROOT_FILE: &str = "live-target-root.json";
const TERMINAL_FILE: &str = "live-target-terminal.json";
const RELEASE_FILE: &str = "live-target-release.json";
const ROOT_SCHEMA: &str = "kagiroi.host_ram.live_target_root.v1";
const TERMINAL_SCHEMA: &str = "kagiroi.host_ram.live_target_terminal.v1";
const RELEASE_SCHEMA: &str = "kagiroi.host_ram.live_target_release.v1";
const OBSERVATION_SCOPE: &str = "live_target_exact_process_identity";
/// Typed refusal before spawn: the ledger cannot admit the target now and
/// the starting flight does not wait while it may hold a root itself.
pub const UNAVAILABLE: &str = "live_target_root_unavailable";
/// Host-side QEMU overhead added to the guest `-m` size. An estimate for
/// accounting, not an observed peak or an OS limit; the value is a policy
/// decision for the owner of the shared ledger.
pub const QEMU_OVERHEAD_BYTES: u64 = 512 << 20;
const MAX_RECORD: usize = 256 * 1024;

/// Estimated root bytes for a guest of `guest_mib` MiB (`-m`).
pub fn target_bytes(guest_mib: u64) -> Option<u64> {
    guest_mib
        .checked_mul(1 << 20)?
        .checked_add(QEMU_OVERHEAD_BYTES)
}

/// The guest `-m` MiB of a QEMU argv, when it is a plain integer.
pub fn guest_mib_from_argv(argv: &[String]) -> Option<u64> {
    let i = argv.iter().position(|a| a == "-m")?;
    let value = argv.get(i + 1)?;
    (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProcessState {
    Running,
    Ended(&'static str),
    Unknown,
}

/// Exact identity, never the PID alone. A PID that now names another
/// process means the recorded one ended; a failed observation is Unknown.
fn observe_process(pid: u32, identity: &str) -> ProcessState {
    if admission::process_gone(pid) {
        return ProcessState::Ended("process_absent");
    }
    let Ok(raw) = i32::try_from(pid) else {
        return ProcessState::Unknown;
    };
    match hostproc::observe(raw) {
        None => ProcessState::Unknown,
        Some(observed) if observed.start_token.strip_prefix("sha256:") != Some(identity) => {
            ProcessState::Ended("pid_names_another_process")
        }
        Some(observed) if observed.terminal_state => ProcessState::Ended("exited_unreaped"),
        Some(_) => ProcessState::Running,
    }
}

fn digest_hex(value: &str) -> String {
    value.trim_start_matches("sha256:").to_string()
}

struct TargetHost<'a> {
    /// Present only while starting: release never needs the live config.
    config: Option<&'a Config>,
    owner: &'a Owner,
    record: Option<&'a Value>,
    terminal: Option<&'a data::Blob>,
}
impl admission::Host for TargetHost<'_> {
    fn memory_bytes(&self) -> Option<u64> {
        let memory = admission::host_memory_bytes();
        // As in `Verifier`: the unit tests do not depend on the host's size.
        #[cfg(test)]
        let memory = memory.map(|bytes| bytes.max(16 << 30));
        memory
    }
    fn managed_family_lost(
        &self,
        root: &managed::RootGrant,
        children: &[&managed::ChildGrant],
    ) -> bool {
        super::lost_family::lost(root, children)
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
impl managed::Host for TargetHost<'_> {
    fn verify_owner(&self, owner: &Owner) -> Result<(), AdmissionError> {
        let config = self
            .config
            .ok_or_else(|| AdmissionError::Rejected("live_target_start_config_required".into()))?;
        config.unchanged().map_err(admission_error)?;
        if owner != self.owner
            || hostproc::pid_identity(owner.pid as i32).as_deref()
                != Some(owner.process_birth.as_str())
            || admission::boot_session().as_deref() != Some(owner.boot_session.as_str())
        {
            return Err(AdmissionError::Rejected("live_target_owner_unbound".into()));
        }
        Ok(())
    }
    fn verify_parent(&self, _: &Owner, _: &Owner) -> Result<(), AdmissionError> {
        Err(AdmissionError::Rejected(
            "live_target_root_has_no_children".into(),
        ))
    }
    fn verify_feedback(&self, _: &Owner, _: FeedbackKind) -> Result<(), AdmissionError> {
        Err(AdmissionError::Rejected(
            "live_target_feedback_refused".into(),
        ))
    }
    fn verify_terminal(&self, owner: &Owner, terminal: &Terminal) -> Result<(), AdmissionError> {
        let (Some(blob), Some(record)) = (self.terminal, self.record) else {
            return Err(AdmissionError::Rejected(
                "live_target_terminal_required".into(),
            ));
        };
        let result = (|| -> io::Result<()> {
            if owner != self.owner
                || !blob.unchanged()
                || terminal.reference != blob.path.to_string_lossy()
                || terminal.bytes_digest != digest_hex(&blob.digest)
                || terminal.observation_scope != OBSERVATION_SCOPE
            {
                return Err(invalid("live_target_terminal_changed"));
            }
            let value = blob.json()?;
            if value["schema"] != TERMINAL_SCHEMA
                || value["owner"] != json!(owner)
                || value["grant"] != record["grant"]
                || value["process"] != record["process"]
                || value["acceptance_eligible"] != false
                || value["release_proof"] != false
            {
                return Err(invalid("live_target_terminal_binding_mismatch"));
            }
            let pid = record["process"]["pid"]
                .as_u64()
                .and_then(|pid| u32::try_from(pid).ok())
                .ok_or_else(|| invalid("live_target_process_binding_missing"))?;
            let identity = record["process"]["identity"]
                .as_str()
                .ok_or_else(|| invalid("live_target_process_binding_missing"))?;
            // Re-observed now: a terminal written while the process ran, or a
            // copied one, never releases.
            match observe_process(pid, identity) {
                ProcessState::Ended(_) => Ok(()),
                _ => Err(invalid("live_target_process_not_observed_ended")),
            }
        })();
        result.map_err(admission_error)
    }
}

/// A started persistent target's root. Dropping it never releases: the root
/// lives as long as the target, past this process.
pub struct TargetRoot {
    config: Config,
    lease: Lease,
    record_path: PathBuf,
    record: Value,
}

pub enum Acquired {
    /// The checkout has no admission configuration: the same unmanaged
    /// behaviour as every other entry of such a checkout.
    Unmanaged,
    Managed(TargetRoot),
}

fn admission_dir(descriptor_dir: &Path) -> io::Result<PathBuf> {
    let dir = fs::canonicalize(descriptor_dir)?;
    Ok(dir.join(ADMISSION_DIR))
}

fn persist(path: &Path, value: &Value) -> io::Result<()> {
    // Creates the private directory (0700) and writes 0600 atomically.
    fsio::atomic_write(path, &data::encode(value), ".live-target.")
}

fn policy_digest(ram: &HostRamConfig) -> String {
    fsio::sha256_label(&data::encode(&json!(ram.policy())))
}

/// Takes the target's root once, before spawn. `source_generation` is the
/// generation the target image is built from (`sha256:<hex>` or `<hex>`).
pub fn acquire(
    repo: &Path,
    descriptor_dir: &Path,
    run_id: &str,
    bytes: u64,
    source_generation: &str,
) -> io::Result<Acquired> {
    let repo = fs::canonicalize(repo)?;
    if !repo.join(CONFIG_PATH).exists() {
        return Ok(Acquired::Unmanaged);
    }
    if bytes == 0 {
        return Err(invalid("live_target_guest_memory_unknown"));
    }
    let config = Config::read(&repo)?;
    let dir = admission_dir(descriptor_dir)?;
    let record_path = dir.join(ROOT_FILE);
    if record_path.exists() {
        return Err(invalid("live_target_root_record_exists"));
    }
    let pid = std::process::id();
    let owner = Owner {
        checkout: admission::path_text(&repo).map_err(io_error)?,
        checkout_identity: admission::dir_identity(&repo).map_err(io_error)?,
        action_digest: fsio::sha256_hex(
            format!("kagiroi.live_target|{}|{run_id}", dir.display()).as_bytes(),
        ),
        source_generation: digest_hex(source_generation),
        epoch: 1,
        nonce: run_id.into(),
        pid,
        process_birth: hostproc::pid_identity(pid as i32)
            .ok_or_else(|| invalid("live_target_owner_birth_unknown"))?,
        boot_session: admission::boot_session()
            .ok_or_else(|| invalid("host_admission_boot_unknown"))?,
        scope: format!("target/{run_id}"),
        phase: Phase::LiveTarget,
        execution_class: ExecutionClass::AuthorityFreeLocalDiagnostic,
    };
    owner.validate().map_err(io_error)?;
    let request = RootRequest {
        owner: owner.clone(),
        bytes,
        resident_bytes: bytes,
        work: Work::Heavy,
    };
    let host = TargetHost {
        config: Some(&config),
        owner: &owner,
        record: None,
        terminal: None,
    };
    let (observation, attempt) =
        managed::try_acquire_root(&config.ram, &request, None, &host).map_err(io_error)?;
    let lease = match attempt {
        Attempt::Admitted(lease) => lease,
        Attempt::Waiting { ticket, .. } => {
            // Never queue: the caller may hold a root, and its ticket would
            // also hold back every younger heavy request.
            managed::withdraw_root(&config.ram, &owner, ticket, "live_target_no_wait_refused")
                .map_err(io_error)?;
            return Err(invalid(&format!(
                "{UNAVAILABLE}:waiting_for_budget_or_older_ticket"
            )));
        }
        Attempt::Refused => {
            let reason = observation["reason"].as_str().unwrap_or("refused");
            return Err(invalid(&format!("{UNAVAILABLE}:{reason}")));
        }
    };
    let record = json!({"schema":ROOT_SCHEMA,"run_id":run_id,"grant":lease.reference(),
        "bytes":bytes,"bytes_basis":"estimated_guest_memory_plus_fixed_qemu_overhead",
        "ledger_dir":config.ram.ledger_dir,"policy_digest":policy_digest(&config.ram),
        "config_digest":config.blob.digest,"admission":observation,"process":Value::Null,
        "acceptance_eligible":false,"release_proof":false});
    let root = TargetRoot {
        config,
        lease,
        record_path,
        record,
    };
    if let Err(error) = persist(&root.record_path, &root.record) {
        let _ = root.not_started();
        return Err(error);
    }
    Ok(Acquired::Managed(root))
}

impl TargetRoot {
    pub fn reference(&self) -> &Reference {
        self.lease.reference()
    }
    fn host(&self) -> TargetHost<'_> {
        TargetHost {
            config: Some(&self.config),
            owner: &self.lease.reference().owner,
            record: None,
            terminal: None,
        }
    }
    /// The durable spawn edge: rechecks the owner, then marks Started.
    pub fn begin(&self) -> io::Result<Value> {
        managed::begin(&self.lease, &self.host()).map_err(io_error)
    }
    /// Spawn did not happen. Only this original handle may say so.
    pub fn not_started(self) -> io::Result<Value> {
        managed::finish(&self.lease, Completion::NotStarted, &self.host()).map_err(io_error)
    }
    /// Binds the exact spawned process. Without this binding a later release
    /// cannot tell the target ended and the root stays Held.
    pub fn bind_process(&mut self, pid: u32) -> io::Result<Value> {
        let identity = hostproc::pid_identity(
            i32::try_from(pid).map_err(|_| invalid("live_target_pid_invalid"))?,
        )
        .ok_or_else(|| invalid("live_target_process_identity_unobservable"))?;
        self.record["process"] = json!({"pid":pid,"identity":identity});
        persist(&self.record_path, &self.record)?;
        Ok(self.record.clone())
    }
}

fn release_result(outcome: &str, reason: Value, ledger: Value) -> Value {
    json!({"schema":RELEASE_SCHEMA,"outcome":outcome,"reason":reason,"ledger":ledger,
        "resource_accounting_only":true,"acceptance_eligible":false,"release_proof":false})
}

/// Called by a failed start, stop and reclaim after their own shutdown. Never
/// fails the caller: every refusal keeps the root. A managed outcome is also
/// kept next to the root record, so no caller receipt schema changes.
pub fn release_after_exit(descriptor_dir: &Path) -> Value {
    let result = match release_inner(descriptor_dir) {
        Ok(value) => value,
        Err(error) => release_result("kept", json!(error.to_string()), Value::Null),
    };
    if result["outcome"] != "unmanaged"
        && let Ok(dir) = admission_dir(descriptor_dir)
        && dir.join(ROOT_FILE).exists()
    {
        let mut recorded = result.clone();
        recorded["recorded_unix_ms"] = json!(hostproc::epoch_ms());
        if let Err(error) = persist(&dir.join(RELEASE_FILE), &recorded) {
            let mut result = result;
            result["release_record_error"] = json!(error.to_string());
            return result;
        }
    }
    result
}

/// Release never needs the live config: only the recorded binding and a
/// terminal verified against the exact process.
fn release_host<'a>(
    owner: &'a Owner,
    record: &'a Value,
    terminal: Option<&'a data::Blob>,
) -> TargetHost<'a> {
    TargetHost {
        config: None,
        owner,
        record: Some(record),
        terminal,
    }
}

fn release_inner(descriptor_dir: &Path) -> io::Result<Value> {
    let dir = admission_dir(descriptor_dir)?;
    let record_path = dir.join(ROOT_FILE);
    if !record_path.exists() {
        return Ok(release_result("unmanaged", Value::Null, Value::Null));
    }
    let record_blob = data::Blob::read(&record_path, MAX_RECORD, Some(0o600))?;
    let record = record_blob.json()?;
    if record["schema"] != ROOT_SCHEMA {
        return Err(invalid("live_target_root_record_invalid"));
    }
    let reference: Reference = serde_json::from_value(record["grant"].clone())
        .map_err(|_| invalid("live_target_root_record_invalid"))?;
    if reference.grant_id != reference.root_id || reference.owner.phase != Phase::LiveTarget {
        return Err(invalid("live_target_root_record_invalid"));
    }
    let ledger_dir = PathBuf::from(
        record["ledger_dir"]
            .as_str()
            .ok_or_else(|| invalid("live_target_root_record_invalid"))?,
    );
    // Retirement uses the ledger's own policy, bound by digest to the one the
    // root was granted under; the live config file may have changed since.
    let ledger = match admission::read_stored(&ledger_dir).map_err(io_error)? {
        admission::Stored::Ledger(ledger) => ledger,
        _ => return Err(invalid("live_target_ledger_unavailable")),
    };
    let ram = HostRamConfig {
        ledger_dir: Some(ledger_dir),
        budget_permille: ledger.policy.budget_permille,
        xtask_producer_build_bytes: ledger.policy.xtask_producer_build_bytes,
        development_cycle_bytes: ledger.policy.development_cycle_bytes,
        admission_wait_ms: 0,
        feedback: ledger.policy.feedback.clone(),
        max_root_grants: ledger.policy.max_root_grants,
    };
    if ram.policy() != ledger.policy || record["policy_digest"] != policy_digest(&ram) {
        return Err(invalid("host_ram_policy_mismatch"));
    }
    if !ledger
        .managed_roots
        .iter()
        .any(|root| root.grant_id == reference.grant_id)
    {
        let released = ledger.managed_history.iter().rev().find(|h| {
            h.grant_id.as_deref() == Some(reference.grant_id.as_str()) && h.owner == reference.owner
        });
        return Ok(match released {
            Some(history) => release_result("already_released", json!(history.reason), Value::Null),
            None => release_result("kept", json!("live_target_grant_missing"), Value::Null),
        });
    }
    let lease = managed::recovery_lease(&ram, &reference).map_err(io_error)?;
    let process = (
        record["process"]["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok()),
        record["process"]["identity"].as_str(),
    );
    let host = |terminal| release_host(&reference.owner, &record, terminal);
    let (Some(pid), Some(identity)) = process else {
        let held = managed::finish(
            &lease,
            Completion::Unknown("live_target_process_binding_missing".into()),
            &host(None),
        )
        .map_err(io_error)?;
        return Ok(release_result(
            "held",
            json!("live_target_process_binding_missing"),
            held,
        ));
    };
    let how = match observe_process(pid, identity) {
        ProcessState::Running => {
            return Ok(release_result(
                "kept",
                json!("live_target_process_running"),
                Value::Null,
            ));
        }
        ProcessState::Unknown => {
            let held = managed::finish(
                &lease,
                Completion::Unknown("live_target_process_unobservable".into()),
                &host(None),
            )
            .map_err(io_error)?;
            return Ok(release_result(
                "held",
                json!("live_target_process_unobservable"),
                held,
            ));
        }
        ProcessState::Ended(how) => how,
    };
    let terminal_path = dir.join(TERMINAL_FILE);
    if !terminal_path.exists() {
        persist(
            &terminal_path,
            &json!({"schema":TERMINAL_SCHEMA,"grant":record["grant"],"owner":reference.owner,
                "process":record["process"],"observation":how,"observed_unix_ms":hostproc::epoch_ms(),
                "acceptance_eligible":false,"release_proof":false}),
        )?;
    }
    let blob = data::Blob::read(&terminal_path, MAX_RECORD, Some(0o600))?;
    let terminal = Terminal {
        reference: blob.path.to_string_lossy().into_owned(),
        bytes_digest: digest_hex(&blob.digest),
        observation_scope: OBSERVATION_SCOPE.into(),
    };
    let ended = managed::finish(&lease, Completion::Ended(terminal), &host(Some(&blob)))
        .map_err(io_error)?;
    Ok(release_result("released", json!(how), ended))
}

#[cfg(test)]
mod tests {
    use super::super::CheckoutConfig;
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::Mutex;

    static SERIAL: Mutex<()> = Mutex::new(());
    const GENERATION: &str =
        "sha256:1111111111111111111111111111111111111111111111111111111111111111";

    struct Fixture {
        _temp: tempfile::TempDir,
        repo: PathBuf,
        ledger: PathBuf,
    }
    impl Fixture {
        fn new(max_root_grants: u32) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let repo = fs::canonicalize(temp.path()).unwrap();
            fs::create_dir_all(repo.join(".git/kagiroi")).unwrap();
            let ledger = repo.join("private-ledger/ram");
            let ram = HostRamConfig {
                max_root_grants,
                ..HostRamConfig::default()
            };
            let spec = CheckoutConfig {
                schema: super::super::CONFIG_SCHEMA.into(),
                mode: "isolated_fixture".into(),
                ledger_dir: ledger.clone(),
                policy: ram.policy(),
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
            Self {
                _temp: temp,
                repo,
                ledger,
            }
        }
        fn descriptor(&self, name: &str) -> PathBuf {
            let dir = self.repo.join("targets").join(name);
            fs::create_dir_all(&dir).unwrap();
            dir
        }
        fn ledger(&self) -> admission::Ledger {
            match admission::read_stored(&self.ledger).unwrap() {
                admission::Stored::Ledger(ledger) => ledger,
                _ => panic!("missing ledger"),
            }
        }
        fn acquire(&self, name: &str, bytes: u64) -> io::Result<TargetRoot> {
            match acquire(&self.repo, &self.descriptor(name), name, bytes, GENERATION)? {
                Acquired::Managed(root) => Ok(root),
                Acquired::Unmanaged => panic!("fixture is managed"),
            }
        }
    }

    /// A stand-in for QEMU in its own process group, as the target spawns it.
    fn spawn_stand_in() -> std::process::Child {
        Command::new("/bin/sleep")
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    #[test]
    fn target_root_outlives_its_handle_and_ends_only_on_observed_exit() {
        let _serial = SERIAL.lock().unwrap();
        let fixture = Fixture::new(4);
        let bytes = target_bytes(2048).unwrap();
        let mut root = fixture.acquire("target-a", bytes).unwrap();
        root.begin().unwrap();
        let mut child = spawn_stand_in();
        root.bind_process(child.id()).unwrap();
        let grant = root.reference().grant_id.clone();
        drop(root);
        let ledger = fixture.ledger();
        assert_eq!(ledger.managed_roots.len(), 1);
        let held = &ledger.managed_roots[0];
        assert_eq!(held.grant_id, grant);
        assert_eq!(held.owner.phase, Phase::LiveTarget);
        assert_eq!(held.bytes, bytes);
        assert_eq!(held.state, managed::State::Started);
        assert!(ledger.child_grants.is_empty() && ledger.managed_waiters.is_empty());
        let descriptor = fixture.descriptor("target-a");
        // Still running: nothing is released or written.
        let running = release_after_exit(&descriptor);
        assert_eq!(running["outcome"], "kept", "{running}");
        assert_eq!(running["reason"], "live_target_process_running");
        assert_eq!(fixture.ledger().managed_roots.len(), 1);
        assert!(!descriptor.join(ADMISSION_DIR).join(TERMINAL_FILE).exists());
        child.kill().unwrap();
        child.wait().unwrap();
        let released = release_after_exit(&descriptor);
        assert_eq!(released["outcome"], "released", "{released}");
        assert_eq!(released["reason"], "process_absent");
        let recorded: Value = serde_json::from_slice(
            &fs::read(descriptor.join(ADMISSION_DIR).join(RELEASE_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(recorded["outcome"], "released");
        let ledger = fixture.ledger();
        assert!(ledger.managed_roots.is_empty());
        let last = ledger.managed_history.last().unwrap();
        assert_eq!(last.grant_id.as_deref(), Some(grant.as_str()));
        assert_eq!(last.reason, "termination_confirmed");
        let terminal = last.terminal.as_ref().unwrap();
        let path = descriptor.join(ADMISSION_DIR).join(TERMINAL_FILE);
        assert_eq!(terminal.reference, path.to_string_lossy());
        assert_eq!(
            terminal.bytes_digest,
            fsio::sha256_hex(&fs::read(&path).unwrap())
        );
        // Idempotent: a second stop/reclaim finds it released.
        let again = release_after_exit(&descriptor);
        assert_eq!(again["outcome"], "already_released", "{again}");
    }

    #[test]
    fn target_root_never_waits_and_leaves_no_ticket() {
        let _serial = SERIAL.lock().unwrap();
        let fixture = Fixture::new(1);
        let first = fixture.acquire("target-a", 1 << 30).unwrap();
        let refused = fixture.acquire("target-b", 1 << 30).err().unwrap();
        assert!(refused.to_string().starts_with(UNAVAILABLE), "{refused}");
        let ledger = fixture.ledger();
        assert_eq!(ledger.managed_roots.len(), 1);
        assert!(ledger.managed_waiters.is_empty());
        let withdrawn = ledger.managed_history.last().unwrap();
        assert_eq!(withdrawn.reason, "live_target_no_wait_refused");
        assert!(withdrawn.grant_id.is_none() && withdrawn.ticket.is_some());
        assert!(
            !fixture
                .descriptor("target-b")
                .join(ADMISSION_DIR)
                .join(ROOT_FILE)
                .exists()
        );
        // Spawn never happened: the original handle closes it as such.
        let closed = first.not_started().unwrap();
        assert_eq!(closed["reason"], "not_started");
        assert!(fixture.ledger().managed_roots.is_empty());
    }

    #[test]
    fn unbound_or_forged_target_terminal_keeps_the_root() {
        let _serial = SERIAL.lock().unwrap();
        let fixture = Fixture::new(4);
        // Started but the process was never bound (lost between begin and bind).
        let unbound = fixture.acquire("target-a", 1 << 30).unwrap();
        unbound.begin().unwrap();
        drop(unbound);
        let held = release_after_exit(&fixture.descriptor("target-a"));
        assert_eq!(held["outcome"], "held", "{held}");
        let ledger = fixture.ledger();
        assert_eq!(
            ledger.managed_roots[0].state,
            managed::State::Held("live_target_process_binding_missing".into())
        );
        // A terminal planted while the target still runs never releases.
        let mut root = fixture.acquire("target-b", 1 << 30).unwrap();
        root.begin().unwrap();
        let mut child = spawn_stand_in();
        root.bind_process(child.id()).unwrap();
        drop(root);
        let descriptor = fixture.descriptor("target-b");
        let record: Value = serde_json::from_slice(
            &fs::read(descriptor.join(ADMISSION_DIR).join(ROOT_FILE)).unwrap(),
        )
        .unwrap();
        persist(
            &descriptor.join(ADMISSION_DIR).join(TERMINAL_FILE),
            &json!({"schema":TERMINAL_SCHEMA,"grant":record["grant"],"owner":record["grant"]["owner"],
                "process":record["process"],"observation":"process_absent","observed_unix_ms":0,
                "acceptance_eligible":false,"release_proof":false}),
        )
        .unwrap();
        let lease = managed::recovery_lease(
            &HostRamConfig {
                ledger_dir: Some(fixture.ledger.clone()),
                ..HostRamConfig::default()
            },
            &serde_json::from_value(record["grant"].clone()).unwrap(),
        )
        .unwrap();
        let blob = data::Blob::read(
            &descriptor.join(ADMISSION_DIR).join(TERMINAL_FILE),
            MAX_RECORD,
            Some(0o600),
        )
        .unwrap();
        let owner: Owner = serde_json::from_value(record["grant"]["owner"].clone()).unwrap();
        let forged = managed::finish(
            &lease,
            Completion::Ended(Terminal {
                reference: blob.path.to_string_lossy().into_owned(),
                bytes_digest: digest_hex(&blob.digest),
                observation_scope: OBSERVATION_SCOPE.into(),
            }),
            &TargetHost {
                config: None,
                owner: &owner,
                record: Some(&record),
                terminal: Some(&blob),
            },
        );
        assert!(forged.is_err());
        assert_eq!(release_after_exit(&descriptor)["outcome"], "kept");
        assert_eq!(fixture.ledger().managed_roots.len(), 2);
        child.kill().unwrap();
        child.wait().unwrap();
        // After the exact process ended, the same terminal binding verifies.
        assert_eq!(release_after_exit(&descriptor)["outcome"], "released");
        assert_eq!(fixture.ledger().managed_roots.len(), 1);
    }

    #[test]
    fn process_identity_not_pid_decides_target_exit() {
        let own = std::process::id();
        let identity = hostproc::pid_identity(own as i32).unwrap();
        assert_eq!(observe_process(own, &identity), ProcessState::Running);
        assert_eq!(
            observe_process(own, &"0".repeat(64)),
            ProcessState::Ended("pid_names_another_process")
        );
        assert_eq!(
            guest_mib_from_argv(&["-m".into(), "2048".into()]),
            Some(2048)
        );
        assert_eq!(guest_mib_from_argv(&["-m".into(), "2G".into()]), None);
        assert_eq!(target_bytes(2048), Some((2 << 30) + QEMU_OVERHEAD_BYTES));
    }

    #[test]
    fn unconfigured_checkout_stays_unmanaged() {
        let temp = tempfile::tempdir().unwrap();
        let repo = fs::canonicalize(temp.path()).unwrap();
        let descriptor = repo.join("target");
        fs::create_dir_all(&descriptor).unwrap();
        assert!(matches!(
            acquire(&repo, &descriptor, "target-a", 1 << 30, GENERATION).unwrap(),
            Acquired::Unmanaged
        ));
        assert_eq!(release_after_exit(&descriptor)["outcome"], "unmanaged");
    }
}
