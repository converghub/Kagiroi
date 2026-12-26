//! Finite native Cargo gates under an existing Heavy root. No shell or new
//! root/queue is introduced; discovery uses a small child of the same parent.
use super::*;
use crate::{
    cargo_tool::{CargoTool, ObservationFailure, ObservationState},
    envscan::Env,
    host_jobs,
};
use std::os::unix::ffi::OsStrExt;

pub(super) struct Prepared {
    tool: CargoTool,
    jobs: host_jobs::Plan,
    argv: Vec<Vec<u8>>,
    env: Env,
    cwd: PathBuf,
}
impl Prepared {
    pub(super) fn check(&self, spawn: &supervise::Spawn, bytes: u64) -> io::Result<()> {
        if spawn.argv != self.argv
            || spawn.env != self.env
            || spawn.cwd != self.cwd
            || !self.tool.still_matches()
            || !self.jobs.grant_matches(bytes, &spawn.env)
        {
            return Err(invalid(
                "host_admission_native_cargo_inputs_or_budget_changed",
            ));
        }
        Ok(())
    }
}

fn finite_command(argv: &[Vec<u8>]) -> io::Result<()> {
    if argv.len() < 2
        || argv[0] != b"cargo"
        || !matches!(
            argv[1].as_slice(),
            b"build" | b"check" | b"test" | b"metadata"
        )
        || argv
            .iter()
            .any(|a| std::str::from_utf8(a).is_err() || a.contains(&0))
        || argv.iter().any(|a| {
            a == b"-C"
                || a.starts_with(b"-C")
                || a == b"--directory"
                || a.starts_with(b"--directory=")
        })
    {
        return Err(invalid(
            "host_admission_native_cargo_finite_command_required",
        ));
    }
    Ok(())
}
/// The bytes this native Cargo gate may use: the parent's whole child budget.
/// Discovery and the build each stay inside it.
fn remaining(parent: &ParentCapability) -> io::Result<u64> {
    if parent.binding.root_owner.phase == Phase::Feedback
        || parent.binding.root_owner.execution_class != ExecutionClass::AuthorityFreeLocalDiagnostic
        || !parent.held.unchanged()
    {
        return Err(invalid("host_admission_native_cargo_heavy_parent_required"));
    }
    let host = Verifier {
        binding: &parent.binding,
        config: &parent.config,
        child: None,
        interrupt: None,
        proof: Proof::None,
    };
    managed::reopen(&parent.config.ram, &parent.parent, &host).map_err(io_error)?;
    let ledger = match admission::read_stored(&parent.config.ram.dir().map_err(io_error)?)
        .map_err(io_error)?
    {
        admission::Stored::Ledger(value) => value,
        _ => {
            return Err(invalid(
                "host_admission_ledger_missing_or_contract_mismatch",
            ));
        }
    };
    let (bytes, resident) = if parent.parent.grant_id == parent.parent.root_id {
        let root = ledger
            .managed_roots
            .iter()
            .find(|r| r.grant_id == parent.parent.grant_id)
            .ok_or_else(|| invalid("host_admission_parent_missing"))?;
        if root.work != Work::Heavy || root.state != managed::State::Started {
            return Err(invalid("host_admission_native_cargo_heavy_parent_required"));
        }
        (root.bytes, root.resident_bytes)
    } else {
        let child = ledger
            .child_grants
            .iter()
            .find(|c| c.grant_id == parent.parent.grant_id)
            .ok_or_else(|| invalid("host_admission_parent_missing"))?;
        if child.state != managed::State::Started {
            return Err(invalid("host_admission_native_cargo_parent_held"));
        }
        (child.bytes, child.resident_bytes)
    };
    bytes
        .checked_sub(resident)
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("host_admission_parent_has_no_child_budget"))
}
fn observation(run: &supervise::Supervised) -> Value {
    json!({"pid":run.pid,"start_token":run.start_token,"spawned":run.spawned,"spawn_error":run.spawn_error,
        "exit_code":run.exit_code,"exit_observed":run.exited.is_some(),"timed_out":run.timed_out,
        "interrupted_by":run.interrupted_by,"cleanup_complete":run.cleanup_complete(),
        "surviving_members":run.surviving_members,"cleanup_error":run.cleanup_error})
}

/// The original query intent and result live under the same ActiveV2 owner.
/// A query whose end is unknown retains this child, preventing root/claim
/// retirement even if the outer controller happens to exit successfully.
fn discover(parent: &ParentCapability, env: &Env, interrupt: &AtomicI32) -> io::Result<CargoTool> {
    let bytes = remaining(parent)?.min(parent.config.delegating_resident_bytes);
    let nonce =
        hostproc::random_hex(32).ok_or_else(|| invalid("host_admission_child_nonce_unknown"))?;
    let argv = json!([
        crate::cargo_tool::account_home()?.join(".cargo/bin/rustup"),
        "which",
        "cargo"
    ]);
    let action = fsio::sha256_hex(&data::encode(
        &json!({"argv":argv,"cwd":parent.binding.repo,
        "environment_digest":fsio::sha256_label(&data::encode(&json!(env))),"phase":"cargo_discovery"}),
    ));
    let mut owner = parent.binding.root_owner.clone();
    owner.pid = std::process::id();
    owner.process_birth = hostproc::pid_identity(owner.pid as i32)
        .ok_or_else(|| invalid("host_admission_child_birth_unknown"))?;
    owner.action_digest = action;
    owner.nonce = nonce;
    owner.phase = Phase::Worker;
    owner.scope = format!("{}/cargo-discovery/{}", owner.scope, owner.nonce);
    let host = Verifier {
        binding: &parent.binding,
        config: &parent.config,
        child: Some(&owner),
        interrupt: Some(interrupt),
        proof: Proof::None,
    };
    let (record, lease) = managed::borrow_child(
        &parent.config.ram,
        &parent.parent,
        owner.clone(),
        bytes,
        bytes,
        &host,
    )
    .map_err(io_error)?;
    let stem = format!("host-admission-cargo-discovery-{}", owner.nonce);
    let intent = persist(
        &parent.binding.owner_root,
        &format!("{stem}-intent.json"),
        &json!({"schema":RECORD_SCHEMA,"binding":parent.binding,"grant":lease.reference(),
            "admission":record,"argv":argv,"budget_bytes":bytes,"main_build_started":false,
            "acceptance_eligible":false,"release_proof":false}),
    );
    if let Err(error) = intent {
        let settlement = managed::finish(&lease, Completion::NotStarted, &host);
        let _ = persist(
            &parent.binding.owner_root,
            &format!("{stem}-preparation-failure.json"),
            &json!({"schema":RECORD_SCHEMA,"error":error.to_string(),"child_started":false,
                "settlement":settlement.as_ref().ok(),"settlement_error":settlement.as_ref().err().map(ToString::to_string)}),
        );
        return Err(error);
    }
    if let Err(error) = managed::begin(&lease, &host) {
        let result = managed::finish(&lease, Completion::NotStarted, &host).map_err(io_error)?;
        persist(
            &parent.binding.owner_root,
            &format!("{stem}-unstarted.json"),
            &result,
        )?;
        return Err(io_error(error));
    }
    let result = CargoTool::discover_recorded(&parent.binding.repo, env, interrupt);
    let (value, known) = match &result {
        Ok((tool, run)) => (
            json!({"tool":tool.value,"supervision":observation(run),"state":"ended"}),
            run.cleanup_complete() && run.exited.is_some(),
        ),
        Err(error) => match ObservationFailure::from_error(error) {
            Some(failure) => (
                failure.record(),
                failure.state != ObservationState::EndUnknown,
            ),
            None => (
                json!({"state":"end_unknown","error":error.to_string()}),
                false,
            ),
        },
    };
    let name = format!("{stem}-supervision.json");
    persist(
        &parent.binding.owner_root,
        &name,
        &json!({"schema":RECORD_SCHEMA,"binding":parent.binding,"grant":lease.reference(),
            "observation":value,"end_confirmed":known,"main_build_started":false,
            "acceptance_eligible":false,"release_proof":false}),
    )?;
    let blob = data::Blob::read(
        &parent.binding.owner_root.join(name),
        1024 * 1024,
        Some(0o600),
    )?;
    let host = Verifier {
        binding: &parent.binding,
        config: &parent.config,
        child: Some(&owner),
        interrupt: None,
        proof: if known {
            Proof::Child(&blob)
        } else {
            Proof::None
        },
    };
    let completion = if known {
        Completion::Ended(Terminal {
            reference: blob.path.to_string_lossy().into_owned(),
            bytes_digest: blob.digest.trim_start_matches("sha256:").into(),
            observation_scope: "native_same_posix_session".into(),
        })
    } else {
        Completion::Unknown("cargo_discovery_end_unknown".into())
    };
    let settlement = managed::finish(&lease, completion, &host).map_err(io_error)?;
    persist(
        &parent.binding.owner_root,
        &format!("{stem}-settlement.json"),
        &settlement,
    )?;
    if !known {
        let parent_host = Verifier {
            binding: &parent.binding,
            config: &parent.config,
            child: None,
            interrupt: None,
            proof: Proof::None,
        };
        let parent_lease =
            managed::reopen(&parent.config.ram, &parent.parent, &parent_host).map_err(io_error)?;
        let held = managed::finish(
            &parent_lease,
            Completion::Unknown("cargo_discovery_child_end_unknown".into()),
            &parent_host,
        )
        .map_err(io_error)?;
        persist(
            &parent.binding.owner_root,
            &format!("{stem}-parent-held.json"),
            &held,
        )?;
    }
    result.map(|(tool, _)| tool)
}

impl ParentCapability {
    /// Only Cargo's finite gate subcommands, with its verified toolchain.
    /// stdout/stderr remain caller-opened files; this is not an OS hard quota.
    #[cfg(test)]
    pub(crate) fn supervise_native_cargo(
        &self,
        spawn: &supervise::Spawn,
        interrupt: &AtomicI32,
        stderr: &File,
        record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
    ) -> io::Result<supervise::Supervised> {
        self.supervise_native_cargo_inner(spawn, interrupt, stderr, None, record)
    }
    pub fn supervise_native_cargo_limited(
        &self,
        spawn: &supervise::Spawn,
        interrupt: &AtomicI32,
        stderr: &File,
        output_limit_bytes: u64,
        record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
    ) -> io::Result<supervise::Supervised> {
        supervise::validate_captured_output(spawn, stderr, output_limit_bytes)?;
        self.supervise_native_cargo_inner(
            spawn,
            interrupt,
            stderr,
            Some(output_limit_bytes),
            record,
        )
    }
    fn supervise_native_cargo_inner(
        &self,
        spawn: &supervise::Spawn,
        interrupt: &AtomicI32,
        stderr: &File,
        output_limit_bytes: Option<u64>,
        record: impl FnOnce(&hostproc::Observation) -> io::Result<()>,
    ) -> io::Result<supervise::Supervised> {
        finite_command(&spawn.argv)?;
        if spawn.cwd != self.binding.repo
            || !spawn.timeout_secs.is_some_and(|n| (1..=1800).contains(&n))
        {
            return Err(invalid(
                "host_admission_native_cargo_scope_or_deadline_invalid",
            ));
        }
        let bytes = remaining(self)?;
        let mut env = spawn.env.clone();
        let jobs = host_jobs::prepare(&self.binding.repo, &spawn.argv, &mut env, bytes)?
            .ok_or_else(|| invalid("host_admission_native_cargo_jobs_missing"))?;
        // Invalid jobs/settings stop before even the small discovery child.
        let tool = discover(self, &env, interrupt)?;
        for (name, value) in tool.pinned_environment()? {
            env.retain(|(key, _)| *key != name);
            env.push((name, value));
        }
        let mut argv = spawn.argv.clone();
        argv[0] = tool.executable.as_os_str().as_bytes().to_vec();
        let prepared = Prepared {
            tool,
            jobs,
            argv: argv.clone(),
            env: env.clone(),
            cwd: spawn.cwd.clone(),
        };
        let native = supervise::Spawn {
            argv,
            env,
            cwd: spawn.cwd.clone(),
            timeout_secs: spawn.timeout_secs,
            stdout: spawn.stdout.as_ref().map(File::try_clone).transpose()?,
        };
        prepared.check(&native, bytes)?;
        let name = format!(
            "host-admission-native-cargo-plan-{}.json",
            hostproc::random_hex(32)
                .ok_or_else(|| invalid("host_admission_child_nonce_unknown"))?
        );
        persist(
            &self.binding.owner_root,
            &name,
            &json!({"schema":RECORD_SCHEMA,"binding":self.binding,
            "tool":prepared.tool.value,"jobs":prepared.jobs.semantic(),"argv":native.argv,
            "environment_digest":fsio::sha256_label(&data::encode(&json!(native.env))),
            "budget_bytes":bytes,"acceptance_eligible":false,"release_proof":false}),
        )?;
        self.supervise_child_inner(
            ChildKind::CargoGate,
            &native,
            interrupt,
            super::ChildLaunch::Captured {
                stderr,
                limit: output_limit_bytes,
            },
            Some(&prepared),
            record,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_gate_is_not_a_shell_or_cargo_alias_or_cwd_override() {
        let argv = |items: &[&str]| {
            items
                .iter()
                .map(|s| s.as_bytes().to_vec())
                .collect::<Vec<_>>()
        };
        for items in [
            vec!["cargo", "test", "--lib"],
            vec!["cargo", "check", "-j2"],
            vec!["cargo", "build"],
            vec!["cargo", "metadata"],
        ] {
            assert!(finite_command(&argv(&items)).is_ok());
        }
        for items in [
            vec!["sh", "-c", "cargo test"],
            vec!["cargo", "run"],
            vec!["cargo", "fmt"],
            vec!["cargo", "+nightly", "test"],
            vec!["cargo", "test", "-Celsewhere"],
            vec!["/tmp/cargo", "test"],
        ] {
            assert!(finite_command(&argv(&items)).is_err());
        }
    }
}
