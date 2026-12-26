//! Resource settlement for the existing Task Cargo/tree supervisor. This
//! does not replace that sandbox, supervisor, deadline or output loop.
use super::*;
use admission::cargo_jobs::{self, JobsError, JobsLookup};
use admission::process_observation::{WaitObservation, command_digest};
use admission::termination::{TREE_SUPERVISOR_SCHEMA, supervisor_termination_confirmed};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::process::Command;

pub const CARGO_NONCE_KEY: &str = "host_admission_nonce";
const SUPERVISOR: &str =
    include_str!("../../../../crates/kagiroi_task_runtime/src/supervisor_tree.py");
const MAX_SPEC: usize = 1024 * 1024;

/// No reservation is acquired here. The nonce and remaining parent budget
/// let the caller build its existing Cargo sandbox/spec before borrowing.
pub struct CargoPreparation<'a> {
    parent: &'a ParentCapability,
    nonce: String,
    bytes: u64,
}
/// A single leaf reservation with an immutable, fresh supervisor intent.
/// No Drop releases it. Only original prelaunch cancellation or actual wait
/// plus the matching strict receipt can release its bytes inside the parent.
pub struct CargoExecution<'a> {
    parent: &'a ParentCapability,
    lease: Lease,
    owner: Owner,
    command: PreparedCommand,
    stem: String,
    started: bool,
}
struct PreparedCommand {
    digest: String,
    spec_digest: String,
    nonce: String,
    argv: Value,
    receipt_path: PathBuf,
    receipt_directory: data::Directory,
    cwd: data::Directory,
    interpreter_path: PathBuf,
    interpreter_identity: data::Identity,
    cargo_path: PathBuf,
    cargo_identity: data::Identity,
    profile: data::Blob,
    inputs: BTreeMap<PathBuf, Option<data::Blob>>,
    jobs: Value,
}

impl ParentCapability {
    pub fn prepare_cargo_child(&self) -> io::Result<CargoPreparation<'_>> {
        if self.binding.root_owner.execution_class != ExecutionClass::AuthorityFreeLocalDiagnostic {
            return Err(invalid("host_admission_cargo_class_unsupported"));
        }
        if !self.held.unchanged() {
            return Err(invalid("host_admission_parent_handoff_changed"));
        }
        let host = Verifier {
            binding: &self.binding,
            config: &self.config,
            child: None,
            interrupt: None,
            proof: Proof::None,
        };
        managed::reopen(&self.config.ram, &self.parent, &host).map_err(io_error)?;
        let ledger = match admission::read_stored(&self.config.ram.dir().map_err(io_error)?)
            .map_err(io_error)?
        {
            admission::Stored::Ledger(ledger) => ledger,
            _ => {
                return Err(invalid(
                    "host_admission_ledger_missing_or_contract_mismatch",
                ));
            }
        };
        let bytes = if self.parent.grant_id == self.parent.root_id {
            let grant = ledger
                .managed_roots
                .iter()
                .find(|r| r.grant_id == self.parent.grant_id)
                .ok_or_else(|| invalid("host_admission_parent_missing"))?;
            grant.bytes.checked_sub(grant.resident_bytes)
        } else {
            let grant = ledger
                .child_grants
                .iter()
                .find(|r| r.grant_id == self.parent.grant_id)
                .ok_or_else(|| invalid("host_admission_parent_missing"))?;
            grant.bytes.checked_sub(grant.resident_bytes)
        }
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("host_admission_parent_has_no_child_budget"))?;
        cargo_jobs::granted_jobs(bytes, 1).map_err(|e| invalid(&e.to_string()))?;
        Ok(CargoPreparation {
            parent: self,
            bytes,
            nonce: hostproc::random_hex(32)
                .ok_or_else(|| invalid("host_admission_child_nonce_unknown"))?,
        })
    }
}
impl CargoPreparation<'_> {
    pub fn expected_spec_nonce(&self) -> &str {
        &self.nonce
    }
    pub fn budget_bytes(&self) -> u64 {
        self.bytes
    }
    pub fn per_job_memory_bytes(&self) -> u64 {
        self.parent.config.ram.policy().per_job_memory_bytes
    }
}
impl<'a> CargoPreparation<'a> {
    pub fn bind_and_acquire(
        self,
        command: &Command,
        interrupt: &AtomicI32,
    ) -> io::Result<CargoExecution<'a>> {
        let prepared = PreparedCommand::read(command, &self.nonce, self.bytes, self.parent)?;
        let mut owner = self.parent.binding.root_owner.clone();
        owner.pid = std::process::id();
        owner.process_birth = hostproc::pid_identity(owner.pid as i32)
            .ok_or_else(|| invalid("host_admission_child_birth_unknown"))?;
        owner.action_digest = prepared.digest.clone();
        owner.nonce = self.nonce;
        owner.phase = Phase::CargoGate;
        owner.scope = format!("{}/cargo/{}", owner.scope, owner.nonce);
        let host = Verifier {
            binding: &self.parent.binding,
            config: &self.parent.config,
            child: Some(&owner),
            interrupt: Some(interrupt),
            proof: Proof::None,
        };
        let (record, lease) = managed::borrow_child(
            &self.parent.config.ram,
            &self.parent.parent,
            owner.clone(),
            self.bytes,
            self.bytes,
            &host,
        )
        .map_err(io_error)?;
        let stem = format!("host-admission-cargo-{}", owner.nonce);
        let publication = persist(
            &self.parent.binding.owner_root,
            &format!("{stem}-intent.json"),
            &json!({"schema":RECORD_SCHEMA,"binding":self.parent.binding,"grant":lease.reference(),
                "admission":record,"command_digest":prepared.digest,"spec_digest":prepared.spec_digest,
                "nonce":owner.nonce,"receipt_path":prepared.receipt_path,"argv_digest":fsio::sha256_label(&data::encode(&prepared.argv)),
                "jobs":prepared.jobs,"budget_bytes":self.bytes,"leaf":true,
                "acceptance_eligible":false,"release_proof":false}),
        );
        if let Err(error) = publication {
            let settlement = managed::finish(&lease, Completion::NotStarted, &host);
            let _ = persist(
                &self.parent.binding.owner_root,
                &format!("{stem}-preparation-failure.json"),
                &json!({"schema":RECORD_SCHEMA,"grant":lease.reference(),"child_started":false,
                    "error":error.to_string(),"settlement":settlement.as_ref().ok(),
                    "settlement_error":settlement.as_ref().err().map(ToString::to_string)}),
            );
            return Err(error);
        }
        Ok(CargoExecution {
            parent: self.parent,
            lease,
            owner,
            command: prepared,
            stem,
            started: false,
        })
    }
}

fn program_identity(path: &Path, os_owned: bool) -> io::Result<data::Identity> {
    if !path.is_absolute() || fs::canonicalize(path)? != path {
        return Err(invalid("host_admission_cargo_program_not_canonical"));
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.mode() & 0o022 != 0
        || metadata.mode() & 0o111 == 0
        || (os_owned && metadata.uid() != 0)
        || (!os_owned && metadata.uid() != unsafe { libc::geteuid() })
    {
        return Err(invalid("host_admission_cargo_program_identity_invalid"));
    }
    Ok(data::Identity::from(&metadata))
}
fn known_interpreter(path: &Path) -> bool {
    [
        "/Library/Developer/CommandLineTools/usr/bin/python3",
        "/Applications/Xcode.app/Contents/Developer/usr/bin/python3",
    ]
    .iter()
    .any(|program| {
        let Ok(launcher) = fs::canonicalize(program) else {
            return false;
        };
        let Some(root) = launcher
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n == "3.9"))
        else {
            return false;
        };
        fs::canonicalize(root.join("Resources/Python.app/Contents/MacOS/Python"))
            .ok()
            .as_deref()
            == Some(path)
    })
}
impl PreparedCommand {
    fn read(
        command: &Command,
        nonce: &str,
        bytes: u64,
        parent: &ParentCapability,
    ) -> io::Result<Self> {
        let args: Vec<_> = command
            .get_args()
            .map(|arg| {
                arg.to_str()
                    .ok_or_else(|| invalid("host_admission_cargo_non_utf8_argv"))
            })
            .collect::<io::Result<_>>()?;
        if args.len() != 6
            || args[..4] != ["-I", "-S", "-B", "-c"]
            || args[4] != SUPERVISOR
            || args[5].len() > MAX_SPEC
            || command.get_current_dir() != Some(Path::new("/"))
        {
            return Err(invalid("host_admission_cargo_supervisor_shape_invalid"));
        }
        let interpreter_path = PathBuf::from(command.get_program());
        if !known_interpreter(&interpreter_path) {
            return Err(invalid(
                "host_admission_cargo_supervisor_interpreter_invalid",
            ));
        }
        let interpreter_identity = program_identity(&interpreter_path, true)?;
        let spec = data::unique_json(args[5].as_bytes())?;
        if !data::keys(
            &spec,
            &[
                "argv",
                "cwd",
                "env",
                "timeout_ms",
                "receipt",
                "limits",
                "scan_roots",
                "marked_roots",
                CARGO_NONCE_KEY,
            ],
        ) || spec[CARGO_NONCE_KEY] != nonce
            || !spec["timeout_ms"]
                .as_u64()
                .is_some_and(|n| (1..=1_800_000).contains(&n))
            || !spec["limits"]["memory_stop_bytes"]
                .as_u64()
                .is_some_and(|n| n > 0 && n <= bytes)
        {
            return Err(invalid("host_admission_cargo_spec_invalid"));
        }
        let strings = |value: &Value| -> io::Result<Vec<String>> {
            value
                .as_array()
                .ok_or_else(|| invalid("host_admission_cargo_argv_invalid"))?
                .iter()
                .map(|v| {
                    v.as_str()
                        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("host_admission_cargo_argv_invalid"))
                })
                .collect()
        };
        let argv = strings(&spec["argv"])?;
        if argv.len() < 5
            || argv[..2] != ["/usr/bin/sandbox-exec", "-f"]
            || !matches!(argv[4].as_str(), "build" | "check" | "test" | "metadata")
        {
            return Err(invalid("host_admission_cargo_command_not_finite"));
        }
        let cargo_path = PathBuf::from(&argv[3]);
        if cargo_path.file_name().is_none_or(|name| name != "cargo")
            || cargo_path
                .parent()
                .and_then(Path::file_name)
                .is_none_or(|name| name != "bin")
        {
            return Err(invalid("host_admission_cargo_tool_shape_invalid"));
        }
        let cargo_identity = program_identity(&cargo_path, false)?;
        let profile = data::Blob::read(Path::new(&argv[2]), MAX_SPEC, Some(0o600))?;
        let cwd_path = Path::new(
            spec["cwd"]
                .as_str()
                .ok_or_else(|| invalid("host_admission_cargo_cwd_missing"))?,
        );
        let receipt_path = PathBuf::from(
            spec["receipt"]
                .as_str()
                .ok_or_else(|| invalid("host_admission_cargo_receipt_missing"))?,
        );
        if !cwd_path.starts_with(&parent.binding.repo)
            || !receipt_path.starts_with(&parent.binding.repo)
            || data::normalized(&receipt_path)? != receipt_path
            || fsio::lexists(&receipt_path)
        {
            return Err(invalid("host_admission_cargo_receipt_or_cwd_scope_invalid"));
        }
        let cwd = data::Directory::protected(cwd_path)?;
        let receipt_directory = data::Directory::private(
            receipt_path
                .parent()
                .ok_or_else(|| invalid("host_admission_cargo_receipt_parent_missing"))?,
        )?;
        if !profile.path.starts_with(&receipt_directory.path) {
            return Err(invalid("host_admission_cargo_profile_scope_invalid"));
        }
        let mut env = BTreeMap::new();
        for pair in spec["env"]
            .as_array()
            .ok_or_else(|| invalid("host_admission_cargo_environment_invalid"))?
        {
            let fields = strings(pair)?;
            if fields.len() != 2
                || fields[0].contains('=')
                || fields[0] == "KAGIROI_TREE_MARKER"
                || env.insert(fields[0].clone(), fields[1].clone()).is_some()
            {
                return Err(invalid("host_admission_cargo_environment_invalid"));
            }
        }
        let cargo_home = PathBuf::from(
            env.get("CARGO_HOME")
                .ok_or_else(|| invalid("host_admission_cargo_home_missing"))?,
        );
        data::Directory::protected(&cargo_home)?;
        let inputs: RefCell<BTreeMap<PathBuf, Option<data::Blob>>> = RefCell::new(BTreeMap::new());
        let visible = |path: &Path| {
            let exists = fsio::lexists(path);
            if !exists {
                inputs.borrow_mut().insert(path.to_path_buf(), None);
            }
            exists
        };
        let read_file = |path: &Path| -> Result<Vec<u8>, JobsError> {
            let blob = data::Blob::read(path, cargo_jobs::CONFIG_MAX_BYTES, None)
                .map_err(|e| JobsError(e.to_string()))?;
            let bytes = blob.bytes.clone();
            inputs.borrow_mut().insert(path.to_path_buf(), Some(blob));
            Ok(bytes)
        };
        let parallelism = std::thread::available_parallelism()
            .map_err(|_| invalid("host_admission_parallelism_unknown"))?
            .get() as u64;
        let lookup = JobsLookup {
            cwd: cwd_path,
            cargo_home: &cargo_home,
            visible: &visible,
            read_file: &read_file,
            parallelism,
            cargo_build_jobs: env.get("CARGO_BUILD_JOBS").map(String::as_str),
        };
        let cargo_args: Vec<_> = argv[4..].iter().map(String::as_str).collect();
        let settings =
            cargo_jobs::jobs_settings(&cargo_args, &lookup).map_err(|e| invalid(&e.to_string()))?;
        let decision = cargo_jobs::constrained_jobs(&settings, bytes, parallelism)
            .map_err(|e| invalid(&e.to_string()))?;
        if decision.jobs_env.is_some() && decision.allowed < parallelism {
            return Err(invalid("host_admission_cargo_jobs_not_applied"));
        }
        let jobs = json!({"allowed":decision.allowed,"effective":decision.effective,
            "source":decision.effective_source,"libtest_threads_limited":false});
        let result = Self {
            digest: command_digest(command)?,
            spec_digest: fsio::sha256_hex(args[5].as_bytes()),
            nonce: nonce.into(),
            argv: spec["argv"].clone(),
            receipt_path,
            receipt_directory,
            cwd,
            interpreter_path,
            interpreter_identity,
            cargo_path,
            cargo_identity,
            profile,
            inputs: inputs.into_inner(),
            jobs,
        };
        result.unchanged(true)?;
        Ok(result)
    }
    fn unchanged(&self, before_start: bool) -> io::Result<()> {
        if !self.cwd.unchanged()
            || !self.receipt_directory.unchanged()
            || !self.interpreter_identity.unchanged(&self.interpreter_path)
            || !self.cargo_identity.unchanged(&self.cargo_path)
            || !self.profile.unchanged()
            || (before_start && fsio::lexists(&self.receipt_path))
            || self.inputs.iter().any(|(path, blob)| match blob {
                Some(blob) => !blob.unchanged(),
                None => fsio::lexists(path),
            })
        {
            return Err(invalid("host_admission_cargo_inputs_changed"));
        }
        Ok(())
    }
}
impl CargoExecution<'_> {
    pub fn grant_reference(&self) -> &Reference {
        self.lease.reference()
    }
    pub fn budget_bytes(&self) -> u64 {
        self.lease.bytes
    }
    pub fn begin(&mut self, command: &Command, interrupt: &AtomicI32) -> io::Result<()> {
        if self.started
            || command_digest(command)? != self.command.digest
            || !self.parent.held.unchanged()
        {
            return Err(invalid("host_admission_cargo_launch_binding_changed"));
        }
        self.command.unchanged(true)?;
        let host = Verifier {
            binding: &self.parent.binding,
            config: &self.parent.config,
            child: Some(&self.owner),
            interrupt: Some(interrupt),
            proof: Proof::None,
        };
        let record = managed::begin(&self.lease, &host).map_err(io_error)?;
        self.started = true;
        persist(
            &self.parent.binding.owner_root,
            &format!("{}-begin.json", self.stem),
            &record,
        )
    }
    pub fn not_started(self) -> io::Result<Value> {
        if self.started {
            return Err(invalid("host_admission_started_cargo_cannot_be_unstarted"));
        }
        self.settle(Completion::NotStarted, None)
    }
    pub fn unknown(self, reason: &str) -> io::Result<Value> {
        self.settle(Completion::Unknown(reason.into()), None)
    }
    pub fn finish(self, observation: &WaitObservation) -> io::Result<Value> {
        let verified = (|| -> io::Result<data::Blob> {
            if !self.started
                || observation.command_digest() != self.command.digest
                || observation.owner_pid() != self.owner.pid
                || !observation.status().success()
                || !self.parent.held.unchanged()
            {
                return Err(invalid("host_admission_cargo_wait_not_original"));
            }
            self.command.unchanged(false)?;
            let receipt = data::Blob::read(&self.command.receipt_path, MAX_SPEC, Some(0o600))?;
            let value = receipt.json()?;
            if value[CARGO_NONCE_KEY] != self.command.nonce
                || !supervisor_termination_confirmed(
                    &value,
                    TREE_SUPERVISOR_SCHEMA,
                    &self.command.argv,
                )
            {
                return Err(invalid("host_admission_cargo_termination_unknown"));
            }
            // Keep the original bytes even when the Task later retires its copy.
            let path = self
                .parent
                .binding
                .owner_root
                .join(format!("{}-tree-receipt.json", self.stem));
            let mut retained = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&path)?;
            retained.write_all(&receipt.bytes)?;
            crate::fsio::sync_file(&retained)?;
            crate::fsio::sync_file(&File::open(&self.parent.binding.owner_root)?)?;
            if !receipt.unchanged() {
                return Err(invalid("host_admission_cargo_receipt_changed"));
            }
            persist(
                &self.parent.binding.owner_root,
                &format!("{}-supervision.json", self.stem),
                &json!({"schema":RECORD_SCHEMA,"grant":self.lease.reference(),"binding":self.parent.binding,
                    "command_digest":self.command.digest,"spec_digest":self.command.spec_digest,"nonce":self.command.nonce,
                    "wait":{"child_pid":observation.child_pid(),"owner_pid":observation.owner_pid(),
                        "observation_id":observation.observation_id(),"supervisor_exit_code":observation.status().code()},
                    "original_receipt":{"path":receipt.path,"digest":receipt.digest,"identity":receipt.identity},
                    "retained_receipt":{"path":path,"digest":receipt.digest},
                    "observation_scope":"process_group_plus_sampled_descendants","acceptance_eligible":false,"release_proof":false}),
            )?;
            data::Blob::read(
                &self
                    .parent
                    .binding
                    .owner_root
                    .join(format!("{}-supervision.json", self.stem)),
                MAX_SPEC,
                Some(0o600),
            )
        })();
        match verified {
            Ok(blob) => self.settle(
                Completion::Ended(Terminal {
                    reference: blob.path.to_string_lossy().into_owned(),
                    bytes_digest: blob.digest.trim_start_matches("sha256:").into(),
                    observation_scope: "process_group_plus_sampled_descendants".into(),
                }),
                Some(&blob),
            ),
            Err(error) => {
                let _ = self.settle(
                    Completion::Unknown(format!("cargo_verification_failed:{error}")),
                    None,
                );
                Err(error)
            }
        }
    }
    fn settle(self, completion: Completion, proof: Option<&data::Blob>) -> io::Result<Value> {
        let host = Verifier {
            binding: &self.parent.binding,
            config: &self.parent.config,
            child: Some(&self.owner),
            interrupt: None,
            proof: proof.map_or(Proof::None, Proof::Child),
        };
        let result = managed::finish(&self.lease, completion, &host).map_err(io_error)?;
        persist(
            &self.parent.binding.owner_root,
            &format!("{}-settlement.json", self.stem),
            &json!({"schema":RECORD_SCHEMA,"grant":self.lease.reference(),"settlement":result}),
        )?;
        Ok(result)
    }
}
