//! Finite, identity-bound worker requests. No PATH lookup or arbitrary shell.
use crate::cli::{DevLoopArgs, PreflightArgs};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub(crate) enum WorkerKind {
    Preflight,
    Live,
    BoundaryPolicy,
    TargetReclaim,
}
impl WorkerKind {
    fn name(self) -> &'static str {
        match self {
            Self::TargetReclaim => "target-reclaim",
            Self::Preflight => "preflight",
            Self::Live => "live",
            Self::BoundaryPolicy => "boundary-policy",
        }
    }
}

struct VerifiedWorker {
    executable: kagiroi_dev_controller::executable::BoundExecutable,
    materialization: Value,
    owner_binding: Value,
    root: PathBuf,
    git: kagiroi_broker::gitio::Git,
    base_generation: String,
    candidate_generation: String,
}
impl VerifiedWorker {
    fn open(root: &Path) -> Result<Self> {
        let profile = kagiroi_broker::prebuilt::Profile::Debug;
        let loaded = kagiroi_broker::policy::load_from(root)
            .map_err(|error| anyhow::anyhow!("CONTROLLER_WORKER_POLICY_INVALID:{error:?}"))?;
        let platform = kagiroi_broker::runtime::host_identity();
        let runtime = kagiroi_broker::runtime::os_owned_runtime(
            &loaded.policy.preexec.os_owned_runtime,
            &platform.system,
        )
        .context("CONTROLLER_WORKER_GIT_RUNTIME_UNAVAILABLE")?;
        let git = kagiroi_broker::gitio::Git::new(&loaded.policy, &runtime.git);
        let base_generation = kagiroi_broker::sourcegen::clean_head_generation(&git, root)
            .map_err(|error| anyhow::anyhow!("CONTROLLER_WORKER_BASE_UNAVAILABLE:{error:?}"))?;
        let candidate_generation = kagiroi_broker::sourcegen::source_generation(&git, root)
            .map_err(|error| anyhow::anyhow!("CONTROLLER_WORKER_SOURCE_UNAVAILABLE:{error:?}"))?;
        // The existing verifier chooses v1 only when the exact local stamp is
        // present, or v2 only when that stamp is absent and the exact placement
        // pointer verifies. A broken v1 never falls back to an origin.
        let owner_binding = kagiroi_broker::prebuilt::isolated_owner(
            root,
            root.join(profile.binary()).as_os_str().as_bytes(),
            &base_generation,
        )
        .map_err(|reason| {
            anyhow::anyhow!("CONTROLLER_WORKER_MATERIALIZATION_UNAVAILABLE:{reason}")
        })?;
        ensure!(
            matches!(
                owner_binding["contract"].as_str(),
                Some("PrebuiltIsolatedCycleOwnerV1" | "PrebuiltIsolatedCycleOwnerV2")
            ),
            "CONTROLLER_WORKER_PROVENANCE_CONTRACT_UNSUPPORTED"
        );
        // This is a source provenance observation, not the isolated execution
        // claimed by the verifier's separate cycle-owner eligibility result.
        // The original producer/materialization records remain unchanged.
        let mut materialization = owner_binding.clone();
        materialization
            .as_object_mut()
            .unwrap()
            .remove("candidate_execution");
        materialization["role"] = json!("verified_trusted_base_worker_provenance");
        materialization["tool_kind"] = json!("xtask");
        materialization["profile"] = json!("debug");
        let digest = owner_binding["binary"]["sha256"]
            .as_str()
            .context("worker binary digest missing")?;
        let executable = kagiroi_dev_controller::executable::BoundExecutable::open(
            &root.join(profile.binary()),
            digest,
        )?;
        Ok(Self {
            executable,
            materialization,
            owner_binding,
            root: root.into(),
            git,
            base_generation,
            candidate_generation,
        })
    }
    fn validate(&self) -> Result<()> {
        self.executable.validate()?;
        ensure!(
            kagiroi_broker::sourcegen::clean_head_generation(&self.git, &self.root)
                .ok()
                .as_deref()
                == Some(self.base_generation.as_str())
                && kagiroi_broker::sourcegen::source_generation(&self.git, &self.root)
                    .ok()
                    .as_deref()
                    == Some(self.candidate_generation.as_str()),
            "CONTROLLER_WORKER_SOURCE_CHANGED"
        );
        let current = kagiroi_broker::prebuilt::isolated_owner(
            &self.root,
            self.root
                .join(kagiroi_broker::prebuilt::Profile::Debug.binary())
                .as_os_str()
                .as_bytes(),
            &self.base_generation,
        )
        .map_err(|reason| anyhow::anyhow!("CONTROLLER_WORKER_PROVENANCE_CHANGED:{reason}"))?;
        ensure!(
            current == self.owner_binding,
            "CONTROLLER_WORKER_PROVENANCE_CHANGED"
        );
        Ok(())
    }
    fn execution_path(&self) -> Result<PathBuf> {
        self.executable.execution_path()
    }
}

fn run(kind: WorkerKind, args: Vec<String>, artifact_dir: &Path) -> Result<()> {
    let controller = crate::env::env_utils::controller_context()?;
    let root = controller.root().to_path_buf();
    // Adoption validates the immutable inherited FD201 and current ActiveV2;
    // it allocates no RAM. The bridge borrows only when the child is ready.
    let admission = kagiroi_broker::host_admission::adopt_parent_from_inherited_fd(&root)
        .context("CONTROLLER_WORKER_ADMISSION_HANDOFF_INVALID")?;
    let worker = VerifiedWorker::open(&root)?;
    ensure!(
        controller.view().digest()
            == Some(format!("sha256:{}", worker.candidate_generation).as_str()),
        "CONTROLLER_WORKER_SOURCE_CONTEXT_GENERATION_CHANGED"
    );
    fs::create_dir_all(artifact_dir)?;
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    let receipt_path = artifact_dir.join(format!(
        "controller-worker-{}-{}-{millis}.json",
        kind.name(),
        std::process::id()
    ));
    ensure!(!receipt_path.exists(), "CONTROLLER_WORKER_RECEIPT_EXISTS");
    let env = std::env::vars_os()
        .map(|(k, v)| {
            (
                k.as_os_str().as_bytes().to_vec(),
                v.as_os_str().as_bytes().to_vec(),
            )
        })
        .collect();
    let mut argv = vec![worker.execution_path()?.as_os_str().as_bytes().to_vec()];
    argv.extend(args.into_iter().map(String::into_bytes));
    worker.validate()?;
    // Retain and revalidate the descriptor around the exact pathname spawn,
    // as the existing host-gate executor does. The native launch grant also
    // checks it immediately before granting exec to the recorded child.
    let (outcome, source_descriptor_digest) = admission.supervise_xtask_worker(
        &kagiroi_broker::supervise::Spawn {
            argv,
            env,
            cwd: root,
            timeout_secs: Some(900),
            stdout: None,
        },
        controller, worker.executable.digest(),
        kagiroi_broker::signals::pending(),
        |observation, source_descriptor_digest| {
            worker
                .validate()
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            let launch = json!({"schema":"kagiroi.dev_controller.worker_launch.v1","kind":kind.name(),"source_descriptor_sha256":source_descriptor_digest,"pid":observation.pid,"start_token":observation.start_token,"process_group_id":observation.process_group_id,"session_id":observation.session_id,"parent_pid":observation.parent_pid,"executable_digest":worker.executable.digest(),"materialization":worker.materialization,"base_source_generation":format!("sha256:{}",worker.base_generation),"candidate_source_generation":format!("sha256:{}",worker.candidate_generation),"worker_execution_class":"authority-free-local-diagnostic","parent_action":std::env::var("KAGIROI_BUILD_BROKER_ACTION_ID").ok(),"parent_owner_episode":std::env::var("KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST").ok(),"source_generation":std::env::var("KAGIROI_BUILD_BROKER_SOURCE_GENERATION").ok(),"acceptance_eligible":false,"release_proof":false});
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(receipt_path.with_extension("launch.json"))?;
            use std::io::Write as _;
            file.write_all(&serde_json::to_vec_pretty(&launch)?)?;
            file.sync_all()
        },
    ).context("CONTROLLER_WORKER_MANAGED_SUPERVISION_FAILED")?;
    let identity_unchanged = worker.validate().is_ok();
    let clean = outcome.cleanup_complete();
    let accepted = outcome.spawned
        && outcome.exit_code == 0
        && !outcome.timed_out
        && outcome.interrupted_by.is_none()
        && clean
        && identity_unchanged;
    let receipt = json!({"schema":"kagiroi.dev_controller.worker_execution.v1","source_descriptor_sha256":source_descriptor_digest,"kind":kind.name(),"tool_kind":"xtask","materialization":worker.materialization,"base_source_generation":format!("sha256:{}",worker.base_generation),"candidate_source_generation":format!("sha256:{}",worker.candidate_generation),"worker_execution_class":"authority-free-local-diagnostic","executable_digest":worker.executable.digest(),"executable_descriptor":worker.executable.descriptor(),"descriptor_execution":false,"opened_descriptor_binding":true,"executable_identity_unchanged":identity_unchanged,"pid":outcome.pid,"start_token":outcome.start_token,"spawned":outcome.spawned,"spawn_error":outcome.spawn_error,"exit_code":outcome.exit_code,"timed_out":outcome.timed_out,"interrupted_by":outcome.interrupted_by,"cleanup_complete":clean,"surviving_members":outcome.surviving_members,"cleanup_error":outcome.cleanup_error,"started_wall_ms":outcome.started.wall_ms,"finished_wall_ms":outcome.finished.wall_ms,"status":if accepted {"done"}else{"blocked"},"role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&receipt_path)?;
    use std::io::Write as _;
    file.write_all(&serde_json::to_vec_pretty(&receipt)?)?;
    file.sync_all()?;
    ensure!(
        accepted,
        "CONTROLLER_WORKER_FAILED:{}:{}",
        kind.name(),
        receipt_path.display()
    );
    Ok(())
}

pub(crate) fn worker_host_gate(args: &crate::cli::HostGateArgs) -> Result<()> {
    let kind = match args.gate_id.as_str() {
        "boundary-policy" => WorkerKind::BoundaryPolicy,
        _ => bail!("CONTROLLER_WORKER_KIND_UNKNOWN"),
    };
    // The real feedback capability is inherited FD198, not an env value.
    // Its presence requires an exact inventory/supervision contract that this
    // worker bridge does not yet have. Unknown descriptor status also refuses.
    let feedback_fd = unsafe { libc::fcntl(198, libc::F_GETFD) };
    let definitely_absent =
        feedback_fd < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EBADF);
    ensure!(
        definitely_absent
            && std::env::var_os("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_FD").is_none()
            && std::env::var_os("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_ROOT").is_none(),
        "CONTROLLER_WORKER_FEEDBACK_SUPERVISION_BINDING_UNAVAILABLE"
    );
    let mut argv = vec![
        "autogenesis".into(),
        "host-gate".into(),
        "--gate-id".into(),
        args.gate_id.clone(),
        "--artifact-dir".into(),
        args.artifact_dir.to_string_lossy().into_owned(),
    ];
    if args.strict {
        argv.push("--strict".into());
    }
    run(kind, argv, &args.artifact_dir)
}
pub(crate) fn boundary_gate(_id: &str) -> Result<()> {
    bail!("CONTROLLER_WORKER_MUST_DISPATCH_BEFORE_HOST_RECEIPT")
}
pub(crate) fn run_preflight(args: &PreflightArgs) -> Result<()> {
    let mut argv = vec![
        "autogenesis".into(),
        "preflight".into(),
        "--mode".into(),
        args.mode.clone(),
        "--baseline".into(),
        args.baseline.clone(),
        "--artifact-dir".into(),
        args.artifact_dir.to_string_lossy().into_owned(),
    ];
    if let Some(target) = &args.target {
        argv.extend(["--target".into(), target.to_string_lossy().into_owned()]);
    }
    if args.strict {
        argv.push("--strict".into());
    }
    run(WorkerKind::Preflight, argv, &args.artifact_dir)
}
pub(crate) fn run_dev_loop(args: &DevLoopArgs) -> Result<()> {
    let mut argv = vec![
        "autogenesis".into(),
        "dev-loop".into(),
        "--baseline".into(),
        args.baseline.clone(),
        "--scenario".into(),
        args.scenario.clone(),
        "--artifact-dir".into(),
        args.artifact_dir.to_string_lossy().into_owned(),
        "--hotload".into(),
        args.hotload.clone(),
    ];
    for (name, value) in [("--target", args.target.as_ref())] {
        if let Some(value) = value {
            argv.extend([name.into(), value.to_string_lossy().into_owned()]);
        }
    }
    if let Some(value) = &args.hotload_service {
        argv.extend(["--hotload-service".into(), value.clone()]);
    }
    for (name, enabled) in [
        ("--ensure-target", args.ensure_target),
        (
            "--hotload-require-guest-receipt",
            args.hotload_require_guest_receipt,
        ),
        ("--strict", args.strict),
    ] {
        if enabled {
            argv.push(name.into());
        }
    }
    run(WorkerKind::Live, argv, &args.artifact_dir)
}
pub(crate) fn reclaim_dead_target_owned_resources(session: &Path) -> Result<Value> {
    let nonce = kagiroi_broker::hostproc::random_hex(16).context("worker nonce unavailable")?;
    let output = PathBuf::from("out/reactor/controller-worker-reclaim").join(nonce);
    run(
        WorkerKind::TargetReclaim,
        vec![
            "autogenesis".into(),
            "target".into(),
            "reclaim".into(),
            "--target".into(),
            session.to_string_lossy().into_owned(),
            "--artifact-dir".into(),
            output.to_string_lossy().into_owned(),
            "--strict".into(),
        ],
        &output,
    )?;
    let path = output.join("target-reclaim-receipt.json");
    let root = crate::env::env_utils::try_workspace_root()?;
    let blob = kagiroi_broker::protected_data::Blob::read(&root.join(&path), 16 << 20, None)?;
    let receipt = kagiroi_broker::protected_data::unique_json(&blob.bytes)?;
    ensure!(
        receipt["schema"] == "kagiroi.autogenesis.target_reclaim_receipt.v1"
            && receipt["acceptance_eligible"] == true
            && receipt["release_proof"] == false
            && receipt["target"] == session.to_string_lossy().as_ref(),
        "CONTROLLER_WORKER_RECLAIM_RECEIPT_REJECTED"
    );
    Ok(receipt)
}
pub(crate) fn target_owner_manifest_classification(path: &Path, manifest: &Value) -> &'static str {
    let Some(root) = path.parent() else {
        return "relocated_copy_without_authority";
    };
    let path_matches = manifest["owner_root"].as_str().is_some_and(|named| {
        Path::new(named) == root
            || Path::new(named)
                .canonicalize()
                .ok()
                .zip(root.canonicalize().ok())
                .is_some_and(|(a, b)| a == b)
    });
    let observed_identity = crate::target_files::target_owned_directory_identity(root).ok();
    let identity_matches = manifest
        .get("owner_root_identity")
        .zip(observed_identity.as_ref())
        .is_some_and(|(expected, observed)| expected == observed);
    if !path_matches || !identity_matches {
        return "relocated_copy_without_authority";
    }
    match manifest["owner_state"].as_str() {
        Some("reclaimed") => "terminal_reclaimed",
        Some("failed_start_cleaned") => "terminal_failed_start_cleaned",
        _ => "owner_record",
    }
}
