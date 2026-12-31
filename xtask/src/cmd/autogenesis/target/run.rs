use super::*;
use crate::paths::target_resource_paths::{
    TargetResourceFile, ensure_outside_tool_owned_out_roots,
};
use std::io::Write as _;

pub(super) fn run_target_start(args: &TargetStartArgs) -> Result<()> {
    run_target_start_for_profile(args, AutogenesisProfile::parse(&args.profile)?)
}

pub(super) fn run_storage_target_start(args: &TargetStartArgs) -> Result<()> {
    run_target_start_for_profile(args, AutogenesisProfile::QemuAarch64Storage)
}

fn run_target_start_for_profile(args: &TargetStartArgs, profile: AutogenesisProfile) -> Result<()> {
    // The artifact dir owns every target resource of this run; reject a
    // tool-owned `out/` subtree before creating it or spawning QEMU.
    ensure_outside_tool_owned_out_roots(&args.artifact_dir, "target_start_artifact_dir")?;
    fs::create_dir_all(&args.artifact_dir)
        .with_context(|| format!("create {}", args.artifact_dir.display()))?;
    let git = git_provenance().unwrap_or_else(|err| json!({"error": err.to_string()}));
    let run_id = run_id("autogenesis-target", &git);
    let mut ownership = TargetStartOwnership::establish(&args.artifact_dir, &run_id)?;
    let snapshot_backend = SnapshotBackend::parse(&args.snapshot_backend)?;
    let start = start_persistent_target(
        args,
        profile,
        snapshot_backend,
        &run_id,
        &git,
        &mut ownership,
    );
    let (
        mut live_verified,
        mut session,
        mut baseline_receipt,
        lifecycle_reason,
        mut child_guard,
        mut failure_cleanup,
    ) = match start {
        Ok(start) => {
            let live_verified = target_start_fast_path_acceptance_eligible(&start.session);
            let lifecycle_reason = if live_verified {
                "not_applicable".to_string()
            } else {
                target_start_blocking_reason(&start.session)
            };
            (
                live_verified,
                start.session,
                start.baseline_receipt,
                lifecycle_reason,
                start.child_guard,
                None,
            )
        }
        Err(err) => {
            let reason = persistent_target_typed_start_failure(&err)
                .unwrap_or_else(|| classify_persistent_target_failure(&err.to_string()));
            let diagnostic = ownership.failure_diagnostic();
            let cleanup = ownership.cleanup_failure(reason);
            let session = json!({
                "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
                "run_id": run_id,
                "parent_cycle_id": ownership.parent_cycle_id,
                "build_source_generation": ownership.build_source_generation,
                "pid": ownership.pid,
                "process_start_identity": ownership.process_start_identity(),
                "run_process_identity": ownership.run_process_identity(),
                "resource_ownership": ownership.session_binding(),
                "git": git,
                "profile": profile.as_str(),
                "arch": profile.arch_label(),
                "snapshot_backend": snapshot_backend.as_str(),
                "mode": AutogenesisMode::FastInteractive.as_str(),
                "persistent_process_live": false,
                "qmp_connected": false,
                "release_proof": false,
                "closeout_convertible": false,
                "acceptance_eligible": false,
                "role": DIAGNOSTIC_ROLE,
                "blocking_reason": reason,
                "error": format!("{err:#}"),
                "error_chain": persistent_target_error_chain(&err),
                "raw_kernel_image_step": persistent_target_raw_kernel_image_step_failure_record(&err),
                "start_failure_diagnostic": diagnostic,
                "start_failure_cleanup": cleanup,
            });
            let baseline_receipt = json!({
                "schema": "kagiroi.autogenesis.target_snapshot_receipt.v1",
                "kind": "snapshot:baseline",
                "target": session,
                "release_proof": false,
                "acceptance_eligible": false,
                "role": DIAGNOSTIC_ROLE,
                "blocking_reason": "BASELINE_SNAPSHOT_JOB_NOT_EXECUTED",
            });
            (
                false,
                session,
                baseline_receipt,
                reason.to_string(),
                None,
                Some(cleanup),
            )
        }
    };
    let strict_rejected = args.strict && !live_verified;
    let local_readiness_rejected =
        target_start_requires_unready_cleanup(live_verified, child_guard.is_some());
    if local_readiness_rejected && failure_cleanup.is_none() {
        drop(child_guard.take());
        let diagnostic = ownership.failure_diagnostic();
        let cleanup = ownership.cleanup_failure(&lifecycle_reason);
        live_verified = false;
        if let Some(object) = session.as_object_mut() {
            object.insert("persistent_process_live".to_string(), json!(false));
            object.insert("qmp_connected".to_string(), json!(false));
            object.insert("acceptance_eligible".to_string(), json!(false));
            object.insert("fast_path_acceptance_eligible".to_string(), json!(false));
            object.insert("start_failure_diagnostic".to_string(), diagnostic);
            object.insert("start_failure_cleanup".to_string(), cleanup.clone());
        }
        if let Some(object) = baseline_receipt.as_object_mut() {
            object.insert("target".to_string(), session.clone());
            object.insert("acceptance_eligible".to_string(), json!(false));
        }
        failure_cleanup = Some(cleanup);
    }
    if failure_cleanup.is_some() {
        // The guard stopped any spawned QEMU; its LiveTarget root ends only on
        // the observed exit of the exact process (outcome kept beside it).
        let _ = kagiroi_broker::host_admission::live_target::release_after_exit(&args.artifact_dir);
    }
    let target_session_path = args.artifact_dir.join("target-session.json");
    write_json_create_new(&target_session_path, &session)?;
    ownership.record_session(&target_session_path)?;
    write_json(
        &args.artifact_dir.join("baseline-snapshot-receipt.json"),
        &baseline_receipt,
    )?;
    let owner_receipt =
        ownership.owner_receipt(Some(&session), failure_cleanup.as_ref(), live_verified);
    ownership.replace_intent(&owner_receipt)?;
    ownership.disarm_cleanup();
    if let Some(guard) = child_guard.take() {
        guard.disarm();
    }
    if strict_rejected {
        bail!("target start strict failed: {lifecycle_reason}");
    }
    Ok(())
}

#[cfg(unix)]
fn persistent_target_typed_start_failure(error: &anyhow::Error) -> Option<&'static str> {
    crate::cmd::build::aarch64_raw_kernel_image_step_failure(error)
        .map(|failure| failure.reason)
        .or_else(|| {
            super::target_artifact_stream_receipt::persistent_target_exact_load_failure_reason(
                error,
            )
        })
}

#[cfg(not(unix))]
fn persistent_target_typed_start_failure(error: &anyhow::Error) -> Option<&'static str> {
    crate::cmd::build::aarch64_raw_kernel_image_step_failure(error).map(|failure| failure.reason)
}

/// Every cause of a target build/start failure, outermost context first, so
/// the artifacts keep what failed below the top context.
pub(super) fn persistent_target_error_chain(error: &anyhow::Error) -> Value {
    json!(error.chain().map(ToString::to_string).collect::<Vec<_>>())
}

/// The raw projection step record (resolved tool, argv, exit status, cause
/// chain) when `error` failed in that step; `null` otherwise.
pub(super) fn persistent_target_raw_kernel_image_step_failure_record(
    error: &anyhow::Error,
) -> Value {
    crate::cmd::build::aarch64_raw_kernel_image_step_failure(error)
        .map(|failure| failure.record.clone())
        .unwrap_or(Value::Null)
}

fn target_start_requires_unready_cleanup(live_verified: bool, local_child_owned: bool) -> bool {
    !live_verified && local_child_owned
}

#[cfg(test)]
pub(super) fn target_resource_owner_manifest_value(
    target_descriptor: &Path,
    session: &Value,
) -> Value {
    let run_id = session
        .get("run_id")
        .and_then(Value::as_str)
        .filter(|run_id| !run_id.is_empty());
    let pid = session.get("pid").and_then(Value::as_u64);
    let process_start_identity = pid
        .and_then(|pid| u32::try_from(pid).ok())
        .and_then(|pid| super::target_runtime::process_start_identity(pid).ok())
        .or_else(|| {
            run_id
                .zip(pid)
                .map(|(run_id, pid)| format!("dead_or_unavailable:{run_id}:{pid}"))
        });
    let owner_root = target_descriptor.parent().unwrap_or_else(|| Path::new("."));
    let owner_root_identity =
        super::target_runtime::target_owned_directory_identity(owner_root).ok();
    let target_session_identity =
        super::target_runtime::target_owned_file_identity(target_descriptor).ok();
    let declared_resources = [
        (
            "host_mappable_ram",
            session
                .pointer("/host_mappable_ram/backend_path")
                .and_then(Value::as_str),
        ),
        (
            "vmstate_snapshot",
            session
                .pointer("/vmstate_snapshot/path")
                .and_then(Value::as_str),
        ),
    ];
    let declared_resource_count = declared_resources
        .iter()
        .filter(|(_, path)| path.is_some())
        .count();
    let resources = declared_resources
        .into_iter()
        .filter_map(|(kind, path)| {
            let path = PathBuf::from(path?);
            let metadata = fs::symlink_metadata(&path).ok()?;
            if !metadata.file_type().is_file() {
                return None;
            }
            let creation_identity =
                super::target_runtime::target_owned_file_identity(&path).ok()?;
            let creation_identity_digest = sha256_json(&creation_identity);
            Some(json!({
                "kind": kind,
                "path": path_str(&path),
                "creation_identity": creation_identity,
                "creation_identity_digest": creation_identity_digest,
                "size_bytes": metadata.len(),
                "content_digest_policy": "mutable_resource_not_full_scanned",
            }))
        })
        .collect::<Vec<_>>();
    let accepted = run_id.is_some()
        && pid.is_some()
        && process_start_identity.is_some()
        && owner_root_identity.is_some()
        && target_session_identity.is_some()
        && resources.len() == declared_resource_count
        && resources.iter().all(|resource| {
            resource
                .get("creation_identity")
                .is_some_and(|identity| !identity.is_null())
                && resource
                    .get("creation_identity_digest")
                    .and_then(Value::as_str)
                    .is_some()
        });
    json!({
        "schema": "kagiroi.autogenesis.target_resource_owner.v1",
        "run_id": run_id,
        "parent_cycle_id": session.get("parent_cycle_id").cloned().unwrap_or(Value::Null),
        "owner_root": path_str(owner_root),
        "owner_root_identity": owner_root_identity,
        "pid": pid,
        "process_start_identity": process_start_identity,
        "run_process_identity": run_id.zip(pid).map(|(run_id, pid)| format!("{run_id}:{pid}")),
        "target_session": path_str(target_descriptor),
        "target_session_digest": sha256_json(session),
        "target_session_identity": target_session_identity,
        "resources": resources,
        "cleanup_requires_explicit_authorization": true,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else { "TARGET_RESOURCE_OWNER_IDENTITY_INCOMPLETE" },
    })
}

struct PersistentTargetStart {
    session: Value,
    baseline_receipt: Value,
    child_guard: Option<SpawnedTargetGuard>,
}

/// Kill-on-drop guard for a target QEMU this run spawned. The `Child` itself
/// lives in the process-local custody registry from spawn on, so exit and
/// liveness are read through it (never as a zombie) for the whole run.
struct SpawnedTargetGuard {
    pid: u32,
    armed: bool,
    /// Its private directory goes with the QEMU: dropped after the kill, or
    /// handed to the session that stays.
    qmp_endpoint: QmpEndpoint,
}

impl SpawnedTargetGuard {
    fn new(
        run_id: &str,
        process_start_identity: &str,
        child: std::process::Child,
        serial: Option<std::sync::Arc<dyn super::target_owned_process::OwnedTargetSerialInput>>,
        qmp_endpoint: QmpEndpoint,
    ) -> Result<Self> {
        let pid = child.id();
        super::target_owned_process::register_owned_target_process(
            run_id,
            process_start_identity,
            child,
            serial,
        )?;
        Ok(Self {
            pid,
            armed: true,
            qmp_endpoint,
        })
    }

    fn pid(&self) -> u32 {
        self.pid
    }

    /// Keep the target running for the rest of this run; custody stays registered.
    fn disarm(mut self) {
        self.armed = false;
        self.qmp_endpoint.hand_over();
    }
}

impl Drop for SpawnedTargetGuard {
    fn drop(&mut self) {
        if self.armed {
            super::target_owned_process::kill_and_reap_owned_target(self.pid);
        }
    }
}

#[derive(Clone)]
struct TargetStartOwnedResource {
    kind: String,
    path: PathBuf,
    creation_identity: Value,
}

struct TargetStartOwnership {
    run_id: String,
    parent_cycle_id: Option<String>,
    owner_root: PathBuf,
    owner_root_identity: Value,
    intent_path: PathBuf,
    intent_digest: String,
    intent_identity: Value,
    session_identity: Option<Value>,
    resources: Vec<TargetStartOwnedResource>,
    #[cfg(unix)]
    serial_log: Option<fs::File>,
    publication_failure: Value,
    cpu_snapshot: Option<Result<Value>>,
    build_source_generation: Option<String>,
    pid: Option<u32>,
    os_process_start_identity: Option<String>,
    cleanup_armed: bool,
}

impl TargetStartOwnership {
    fn establish(artifact_dir: &Path, run_id: &str) -> Result<Self> {
        let parent_cycle_id = std::env::var("KAGIROI_DEVELOPMENT_CYCLE_ID")
            .ok()
            .filter(|value| !value.trim().is_empty());
        Self::establish_with_parent_cycle(artifact_dir, run_id, parent_cycle_id)
    }

    fn establish_with_parent_cycle(
        artifact_dir: &Path,
        run_id: &str,
        parent_cycle_id: Option<String>,
    ) -> Result<Self> {
        let owner_root = artifact_dir.to_path_buf();
        let owner_root_identity =
            super::target_runtime::target_owned_directory_identity(&owner_root)?;
        let intent_path = TargetResourceFile::OwnerManifest.admit_for_creation(artifact_dir)?;
        let planned_resources = target_start_planned_paths(artifact_dir)?
            .into_iter()
            .map(|(kind, path)| {
                json!({
                    "kind": kind,
                    "path": path_str(&path),
                    "creation_policy": "create_new_o_nofollow",
                })
            })
            .collect::<Vec<_>>();
        let intent = json!({
            "schema": "kagiroi.autogenesis.target_resource_owner_intent.v1",
            "run_id": run_id,
            "parent_cycle_id": parent_cycle_id,
            "owner_root": path_str(&owner_root),
            "owner_root_identity": owner_root_identity,
            "pid": Value::Null,
            "process_start_identity": format!("not_spawned:{run_id}"),
            "owner_state": "intent_established",
            "planned_resources": planned_resources,
            "target_session": path_str(&artifact_dir.join("target-session.json")),
            "cleanup_policy": "exact_current_run_dev_inode_only",
            "release_proof": false,
            "acceptance_eligible": true,
            "blocking_reason": "not_applicable",
        });
        if let Err(err) = write_json_create_new(&intent_path, &intent) {
            let refusal_path = artifact_dir.join(format!(
                "target-resource-owner-refusal-{}.json",
                &sha256_text(run_id)[..16]
            ));
            let refusal = json!({
                "schema": "kagiroi.autogenesis.target_resource_owner_refusal.v1",
                "run_id": run_id,
                "parent_cycle_id": parent_cycle_id,
                "owner_root": path_str(&owner_root),
                "owner_root_identity": owner_root_identity,
                "pid": Value::Null,
                "process_start_identity": format!("not_spawned:{run_id}"),
                "owner_state": "intent_refused_preexisting_owner_record",
                "conflicting_path": path_str(&intent_path),
                "error": err.to_string(),
                "release_proof": false,
                "acceptance_eligible": true,
                "target_start_acceptance_eligible": false,
                "blocking_reason": "TARGET_OWNER_INTENT_PREEXISTING_REFUSED",
            });
            let _ = write_json_create_new(&refusal_path, &refusal);
            bail!(
                "TARGET_OWNER_INTENT_PREEXISTING_REFUSED:{}; receipt={}",
                intent_path.display(),
                refusal_path.display()
            );
        }
        let intent_digest = sha256_json(&intent);
        let intent_identity = super::target_runtime::target_owned_file_identity(&intent_path)?;
        let mut ownership = Self {
            run_id: run_id.to_string(),
            parent_cycle_id,
            owner_root,
            owner_root_identity,
            intent_path,
            intent_digest,
            intent_identity,
            session_identity: None,
            resources: Vec::new(),
            #[cfg(unix)]
            serial_log: None,
            publication_failure: Value::Null,
            cpu_snapshot: None,
            build_source_generation: None,
            pid: None,
            os_process_start_identity: None,
            cleanup_armed: true,
        };
        let conflicts = target_start_preexisting_conflicts(artifact_dir)?;
        if !conflicts.is_empty() {
            let receipt = ownership.owner_receipt(
                None,
                Some(&json!({
                    "schema": "kagiroi.autogenesis.target_start_failure_cleanup.v1",
                    "run_id": run_id,
                    "parent_cycle_id": ownership.parent_cycle_id,
                    "pid": Value::Null,
                    "process_start_identity": format!("not_spawned:{run_id}"),
                    "preexisting_conflicts": conflicts,
                    "resources": [],
                    "release_proof": false,
                    "acceptance_eligible": true,
                    "blocking_reason": "TARGET_START_PREEXISTING_PATH_REFUSED",
                })),
                false,
            );
            ownership.replace_intent(&receipt)?;
            ownership.disarm_cleanup();
            bail!("TARGET_START_PREEXISTING_PATH_REFUSED");
        }
        Ok(ownership)
    }

    fn record_identity(&mut self, kind: &str, path: &Path, creation_identity: &Value) {
        self.resources.push(TargetStartOwnedResource {
            kind: kind.to_string(),
            path: path.to_path_buf(),
            creation_identity: creation_identity.clone(),
        });
    }

    fn record_session(&mut self, path: &Path) -> Result<()> {
        self.session_identity = Some(super::target_runtime::target_owned_file_identity(path)?);
        Ok(())
    }

    fn set_pid(&mut self, pid: u32) -> Result<()> {
        self.pid = Some(pid);
        let identity = super::target_runtime::process_start_identity(pid)?;
        self.os_process_start_identity = Some(identity);
        Ok(())
    }

    fn process_start_identity(&self) -> String {
        self.os_process_start_identity.clone().unwrap_or_else(|| {
            self.pid.map_or_else(
                || format!("not_spawned:{}", self.run_id),
                |pid| format!("unavailable:{}:{pid}", self.run_id),
            )
        })
    }

    fn run_process_identity(&self) -> String {
        self.pid.map_or_else(
            || format!("not_spawned:{}", self.run_id),
            |pid| format!("{}:{pid}", self.run_id),
        )
    }

    fn session_binding(&self) -> Value {
        json!({
            "owner_intent": path_str(&self.intent_path),
            "owner_intent_digest": self.intent_digest,
            "owner_record_identity": self.intent_identity,
            "owner_root": path_str(&self.owner_root),
            "owner_root_identity": self.owner_root_identity,
            "parent_cycle_id": self.parent_cycle_id,
            "pid": self.pid,
            "process_start_identity": self.process_start_identity(),
            "run_process_identity": self.run_process_identity(),
            "created_resources": self.current_resource_evidence(),
            "cleanup_policy": "exact_current_run_dev_inode_only",
        })
    }

    fn current_resource_evidence(&self) -> Vec<Value> {
        self.resources
            .iter()
            .map(|resource| {
                let identity_matches = super::target_runtime::target_owned_file_identity_matches(
                    &resource.path,
                    &resource.creation_identity,
                );
                json!({
                    "kind": resource.kind.clone(),
                    "path": path_str(&resource.path),
                    "creation_identity": resource.creation_identity.clone(),
                    "creation_identity_digest": sha256_json(&resource.creation_identity),
                    "identity_matches": identity_matches,
                    "size_bytes": fs::symlink_metadata(&resource.path).ok().map(|metadata| metadata.len()),
                    "content_digest_policy": "mutable_resource_not_full_scanned",
                })
            })
            .collect()
    }

    /// Collected only on a failed start, before exact cleanup removes the
    /// log. Neither a missing diagnostic nor a successful pause is a verdict.
    fn failure_diagnostic(&self) -> Value {
        #[cfg(unix)]
        let serial = self.serial_log.as_ref().and_then(|file| {
            let log = self.resources.iter().find(|r| r.kind == "serial_log")?;
            super::target_runtime::target_serial_tail(file, &log.path, &log.creation_identity)
        });
        #[cfg(not(unix))]
        let serial: Option<(u64, String)> = None;
        let (serial_bytes, serial_tail) = serial.unzip();
        let (cpu_snapshot, cpu_snapshot_error) = match &self.cpu_snapshot {
            Some(Ok(snapshot)) => (Some(snapshot), None),
            Some(Err(_)) => (None, Some("QMP_REGISTER_SNAPSHOT_FAILED")),
            None => (None, None),
        };
        json!({
            "schema": "kagiroi.autogenesis.target_start_failure_diagnostic.v1",
            "run_id": self.run_id,
            "role": DIAGNOSTIC_ROLE,
            "acceptance_eligible": false,
            "release_proof": false,
            "serial_bytes": serial_bytes,
            "serial_tail": serial_tail,
            "export_publication": self.publication_failure,
            "cpu_snapshot": cpu_snapshot,
            "cpu_snapshot_error": cpu_snapshot_error,
        })
    }

    fn cleanup_failure(&mut self, reason: &str) -> Value {
        let mut resources = Vec::new();
        let mut accepted = true;
        for resource in self.resources.iter().rev() {
            let existed_before = fs::symlink_metadata(&resource.path).is_ok();
            let identity_matches = super::target_runtime::target_owned_file_identity_matches(
                &resource.path,
                &resource.creation_identity,
            );
            let removed = if !existed_before {
                super::target_runtime::target_owned_parent_identity_matches(
                    &resource.path,
                    &resource.creation_identity,
                )
            } else if identity_matches {
                super::target_runtime::remove_target_owned_file_exact(
                    &resource.path,
                    &resource.creation_identity,
                )
                .unwrap_or(false)
            } else {
                false
            };
            let exists_after = fs::symlink_metadata(&resource.path).is_ok();
            accepted &= removed && !exists_after;
            resources.push(json!({
                "kind": resource.kind.clone(),
                "path": path_str(&resource.path),
                "creation_identity": resource.creation_identity.clone(),
                "identity_matches": identity_matches,
                "existed_before": existed_before,
                "removed": removed,
                "exists_after": exists_after,
            }));
        }
        let process_stopped = self.pid.is_none_or(|pid| !process_is_live(pid));
        accepted &= process_stopped;
        json!({
            "schema": "kagiroi.autogenesis.target_start_failure_cleanup.v1",
            "run_id": self.run_id,
            "parent_cycle_id": self.parent_cycle_id,
            "pid": self.pid,
            "process_start_identity": self.process_start_identity(),
            "run_process_identity": self.run_process_identity(),
            "owner_intent": path_str(&self.intent_path),
            "owner_intent_digest": self.intent_digest,
            "owner_record_identity": self.intent_identity,
            "owner_root": path_str(&self.owner_root),
            "owner_root_identity": self.owner_root_identity,
            "process_stopped": process_stopped,
            "resources": resources,
            "cleanup_policy": "exact_current_run_dev_inode_only",
            "release_proof": false,
            "acceptance_eligible": accepted,
            "blocking_reason": if accepted { reason } else { "TARGET_START_FAILURE_CLEANUP_INCOMPLETE" },
        })
    }

    fn owner_receipt(
        &self,
        session: Option<&Value>,
        failure_cleanup: Option<&Value>,
        live: bool,
    ) -> Value {
        let resources = self.current_resource_evidence();
        let cleanup_accepted = failure_cleanup
            .and_then(|cleanup| cleanup.get("acceptance_eligible"))
            .and_then(Value::as_bool);
        let resource_identity_valid = resources.iter().all(|resource| {
            resource.get("identity_matches").and_then(Value::as_bool) == Some(true)
                && resource
                    .get("creation_identity_digest")
                    .and_then(Value::as_str)
                    .is_some()
        });
        let resource_set_complete = self.pid.is_none() || !resources.is_empty();
        let accepted = session.is_some()
            && self.session_identity.is_some()
            && cleanup_accepted.unwrap_or(resource_identity_valid && resource_set_complete);
        json!({
            "schema": "kagiroi.autogenesis.target_resource_owner.v1",
            "run_id": self.run_id,
            "parent_cycle_id": self.parent_cycle_id,
            "pid": self.pid,
            "process_start_identity": self.process_start_identity(),
            "run_process_identity": self.run_process_identity(),
            "owner_intent": path_str(&self.intent_path),
            "owner_intent_digest": self.intent_digest,
            "owner_record_identity": self.intent_identity,
            "owner_root": path_str(&self.owner_root),
            "owner_root_identity": self.owner_root_identity,
            "owner_state": if failure_cleanup.is_some() { "failed_start_cleaned" } else if live { "live_owner" } else { "external_or_diagnostic_owner" },
            "target_session": session.map(|_| path_str(&self.intent_path.parent().unwrap_or_else(|| Path::new(".")).join("target-session.json"))),
            "target_session_digest": session.map(sha256_json),
            "target_session_identity": self.session_identity,
            "resources": resources,
            "failure_cleanup": failure_cleanup,
            "cleanup_requires_explicit_authorization": true,
            "release_proof": false,
            "acceptance_eligible": accepted,
            "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
            "blocking_reason": if accepted { "not_applicable" } else { "TARGET_RESOURCE_OWNER_IDENTITY_INCOMPLETE" },
        })
    }

    fn replace_intent(&self, value: &Value) -> Result<()> {
        if !super::target_runtime::target_owned_file_identity_matches(
            &self.intent_path,
            &self.intent_identity,
        ) {
            bail!("TARGET_OWNER_INTENT_IDENTITY_CHANGED_BEFORE_FINALIZE");
        }
        let current = read_json(&self.intent_path)
            .with_context(|| format!("read owner intent {}", self.intent_path.display()))?;
        let current_is_intent = sha256_json(&current) == self.intent_digest;
        let current_is_our_receipt = current.get("run_id").and_then(Value::as_str)
            == Some(self.run_id.as_str())
            && current.get("owner_intent_digest").and_then(Value::as_str)
                == Some(self.intent_digest.as_str());
        if !current_is_intent && !current_is_our_receipt {
            bail!("TARGET_OWNER_INTENT_CHANGED_BEFORE_FINALIZE");
        }
        replace_target_owned_json_exact(&self.intent_path, &self.intent_identity, value)
    }

    fn disarm_cleanup(&mut self) {
        self.cleanup_armed = false;
    }
}

impl Drop for TargetStartOwnership {
    fn drop(&mut self) {
        if !self.cleanup_armed {
            return;
        }
        let diagnostic = self.failure_diagnostic();
        let cleanup = self.cleanup_failure("TARGET_START_ABORTED_BEFORE_COMMIT");
        let session_path = self
            .intent_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("target-session.json");
        let mut session = read_json(&session_path).unwrap_or_else(|_| {
            json!({
                "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
                "run_id": self.run_id,
                "parent_cycle_id": self.parent_cycle_id,
                "build_source_generation": self.build_source_generation,
                "pid": self.pid,
                "process_start_identity": self.process_start_identity(),
                "run_process_identity": self.run_process_identity(),
                "persistent_process_live": false,
                "qmp_connected": false,
                "release_proof": false,
                "acceptance_eligible": false,
                "role": DIAGNOSTIC_ROLE,
                "blocking_reason": "TARGET_START_ABORTED_BEFORE_COMMIT",
            })
        });
        let session_owned =
            session.get("run_id").and_then(Value::as_str) == Some(self.run_id.as_str());
        if session_owned {
            if let Some(object) = session.as_object_mut() {
                object.insert("persistent_process_live".to_string(), json!(false));
                object.insert("qmp_connected".to_string(), json!(false));
                object.insert("acceptance_eligible".to_string(), json!(false));
                object.insert("fast_path_acceptance_eligible".to_string(), json!(false));
                object
                    .entry("start_failure_diagnostic")
                    .or_insert(diagnostic);
                object.insert("start_failure_cleanup".to_string(), cleanup.clone());
            }
            if let Some(identity) = self.session_identity.as_ref() {
                let _ = replace_target_owned_json_exact(&session_path, identity, &session);
            } else if fs::symlink_metadata(&session_path).is_err()
                && write_json_create_new(&session_path, &session).is_ok()
            {
                self.session_identity =
                    super::target_runtime::target_owned_file_identity(&session_path).ok();
            }
        }
        let receipt = self.owner_receipt(session_owned.then_some(&session), Some(&cleanup), false);
        let _ = self.replace_intent(&receipt);
    }
}

fn target_start_planned_paths(artifact_dir: &Path) -> Result<Vec<(&'static str, PathBuf)>> {
    Ok(vec![
        ("target_session", artifact_dir.join("target-session.json")),
        (
            "vmstate_snapshot",
            TargetResourceFile::VmstateSnapshot.admit_for_creation(artifact_dir)?,
        ),
        (
            "host_mappable_ram",
            TargetResourceFile::HostMappableRam
                .admit_for_creation(&artifact_dir.join("hotload"))?,
        ),
        ("serial_log", artifact_dir.join("target-serial.log")),
        ("qemu_stdout", artifact_dir.join("target-qemu-stdout.log")),
        ("qemu_stderr", artifact_dir.join("target-qemu-stderr.log")),
    ])
}

fn target_start_preexisting_conflicts(artifact_dir: &Path) -> Result<Vec<Value>> {
    Ok(target_start_planned_paths(artifact_dir)?
        .into_iter()
        .filter_map(|(kind, path)| {
            fs::symlink_metadata(&path).ok().map(|metadata| {
                json!({
                    "kind": kind,
                    "path": path_str(&path),
                    "entry_type": if metadata.file_type().is_symlink() { "symlink" } else if metadata.file_type().is_file() { "regular_file" } else { "non_regular" },
                    "removed": false,
                })
            })
        })
        .collect())
}

fn write_json_create_new(path: &Path, value: &Value) -> Result<()> {
    let (mut file, identity) =
        super::target_runtime::create_target_owned_file_exclusive(path, "target_json_receipt")?;
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    let result = (|| -> Result<()> {
        file.write_all(&bytes)
            .with_context(|| format!("write {}", path.display()))?;
        file.sync_all()
            .with_context(|| format!("sync {}", path.display()))?;
        if !super::target_runtime::target_owned_file_identity_matches(path, &identity) {
            bail!(
                "TARGET_OWNED_JSON_CREATE_IDENTITY_CHANGED:{}",
                path.display()
            );
        }
        Ok(())
    })();
    if result.is_err() {
        drop(file);
        let _ = super::target_runtime::remove_target_owned_file_exact(path, &identity);
    }
    result
}

fn replace_target_owned_json_exact(path: &Path, expected: &Value, value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    super::target_runtime::replace_target_owned_file_bytes_exact(path, expected, &bytes)
}

/// Issue #195: a persistent target is its own LiveTarget RAM root in the
/// checkout's admission ledger (`kagiroi_broker::host_admission::live_target`),
/// taken once right before spawn and never waited for. An unconfigured
/// checkout stays unmanaged, as every other entry of it does.
fn acquire_persistent_target_root(
    artifact_dir: &Path,
    run_id: &str,
    qemu_args: &[String],
    source_generation: Option<&str>,
) -> Result<Option<kagiroi_broker::host_admission::live_target::TargetRoot>> {
    use kagiroi_broker::host_admission::live_target;
    let repo = crate::env::env_utils::try_workspace_root()?;
    // 0 (no plain `-m <MiB>`) is refused by a managed checkout only.
    let bytes = live_target::guest_mib_from_argv(qemu_args)
        .and_then(live_target::target_bytes)
        .unwrap_or(0);
    let acquired = live_target::acquire(
        &repo,
        artifact_dir,
        run_id,
        bytes,
        source_generation.unwrap_or_default(),
    )
    .context("PERSISTENT_TARGET_HOST_ADMISSION_REFUSED")?;
    let live_target::Acquired::Managed(root) = acquired else {
        return Ok(None);
    };
    if let Err(err) = root.begin() {
        let _ = root.not_started();
        return Err(err).context("PERSISTENT_TARGET_HOST_ADMISSION_BEGIN_REFUSED");
    }
    Ok(Some(root))
}

fn start_persistent_target(
    args: &TargetStartArgs,
    profile: AutogenesisProfile,
    snapshot_backend: SnapshotBackend,
    run_id: &str,
    git: &Value,
    ownership: &mut TargetStartOwnership,
) -> Result<PersistentTargetStart> {
    let serial_path = args.artifact_dir.join("target-serial.log");
    let stdout_path = args.artifact_dir.join("target-qemu-stdout.log");
    let stderr_path = args.artifact_dir.join("target-qemu-stderr.log");
    // Bind the target to the source it is built from; read before the build
    // so an edit during the build cannot be attributed to this image.
    ownership.build_source_generation = super::target_runtime::current_source_generation();
    let super::target_runtime::PreparedAutogenesisKernelImage {
        path: kernel_path,
        hello_inputs: hello_hotload_inputs,
        raw_kernel_image_step,
    } = super::target_runtime::prepare_autogenesis_kernel_image_with_hello_inputs(profile)?;
    if !kernel_path.is_file() {
        bail!(
            "PERSISTENT_TARGET_KERNEL_IMAGE_MISSING:{}",
            kernel_path.display()
        );
    }
    // Strict-check the raw Kernel before any target resource or QEMU exists.
    #[cfg(unix)]
    let mut exact_kernel =
        super::target_artifact_stream_receipt::prepare_persistent_target_exact_kernel(
            &kernel_path,
            &raw_kernel_image_step,
        )?;
    let qemu_binary = qemu_binary_for_profile(profile);
    let (vmstate_path, vmstate_prepare) =
        prepare_target_vmstate_image(&args.artifact_dir, |path, identity| {
            ownership.record_identity("vmstate_snapshot", path, identity);
        })?;
    let host_ram_backend_path =
        prepare_autogenesis_host_ram_backend(&args.artifact_dir, |path, identity| {
            ownership.record_identity("host_mappable_ram", path, identity);
        })?;
    let (serial_log, _) = super::target_runtime::prepare_target_log_file(
        &serial_path,
        "serial_log",
        |path, identity| ownership.record_identity("serial_log", path, identity),
    )?;
    let (stdout, _) = super::target_runtime::prepare_target_log_file(
        &stdout_path,
        "qemu_stdout",
        |path, identity| ownership.record_identity("qemu_stdout", path, identity),
    )?;
    let (stderr, _) = super::target_runtime::prepare_target_log_file(
        &stderr_path,
        "qemu_stderr",
        |path, identity| ownership.record_identity("qemu_stderr", path, identity),
    )?;
    let mut qemu_args = persistent_target_qemu_args(
        profile,
        &kernel_path,
        &vmstate_path,
        Some(&host_ram_backend_path),
    );
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let serial_plan = crate::qemu::run::persistent_target_serial::persistent_target_serial_plan_v1(
        &mut qemu_args,
    )?;
    let qmp_endpoint = QmpEndpoint::create()?;
    qemu_args.push("-qmp".to_string());
    qemu_args.push(qmp_endpoint.arg());
    // Start paused: the owner verifies the loaded Kernel bytes in its own RAM
    // backend before `cont`, so the reader's ELF anchor binds the running image.
    #[cfg(unix)]
    qemu_args.push("-S".to_string());

    let mut command = Command::new(&qemu_binary);
    command
        .args(&qemu_args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    #[cfg(unix)]
    {
        command.process_group(0);
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let serial = serial_plan.bind(&mut command)?;
    let target_root = acquire_persistent_target_root(
        &args.artifact_dir,
        run_id,
        &qemu_args,
        ownership.build_source_generation.as_deref(),
    )?;
    let child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            if let Some(root) = target_root {
                let _ = root.not_started();
            }
            return Err(err)
                .with_context(|| format!("spawn persistent QEMU target with {qemu_binary}"));
        }
    };
    let spawned_pid = child.id();
    // Bound before any fallible step; a failure is raised once the guard
    // owns the child, so its drop stops QEMU and a later release observes it.
    let target_root_binding = target_root.map(|mut root| root.bind_process(spawned_pid));
    let spawned_start_identity = super::target_runtime::process_start_identity(spawned_pid)
        .unwrap_or_else(|_| format!("unavailable:{run_id}:{spawned_pid}"));
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let child_guard = SpawnedTargetGuard::new(
        run_id,
        &spawned_start_identity,
        child,
        Some(std::sync::Arc::new(serial.clone())),
        qmp_endpoint,
    )?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let child_guard =
        SpawnedTargetGuard::new(run_id, &spawned_start_identity, child, None, qmp_endpoint)?;
    let qmp_endpoint = &child_guard.qmp_endpoint;
    if let Some(Err(err)) = target_root_binding {
        return Err(err).context("PERSISTENT_TARGET_HOST_ADMISSION_BIND_FAILED");
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        // Keep the created file without changing QEMU's inherited descriptors.
        // Lost diagnostics cannot block an otherwise valid start.
        ownership.serial_log = serial_log.try_clone().ok();
        serial.start_diagnostic_drain(serial_log)?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    drop(serial_log);
    let pid = child_guard.pid();
    ownership.set_pid(pid)?;
    if ownership.process_start_identity() != spawned_start_identity {
        bail!("PERSISTENT_TARGET_PROCESS_START_IDENTITY_CHANGED_AFTER_SPAWN:{pid}");
    }
    if ownership
        .current_resource_evidence()
        .iter()
        .any(|resource| resource.get("identity_matches").and_then(Value::as_bool) != Some(true))
    {
        bail!("TARGET_RESOURCE_IDENTITY_CHANGED_AFTER_SPAWN");
    }
    let mut conn = QmpConnection::establish(qmp_endpoint, Duration::from_secs(10))
        .context("connect spawned persistent QEMU target QMP")?;
    let baseline_tag = target_start_baseline_tag(args);
    // The baseline is the verified Kernel load before any guest instruction ran.
    let pre_boot_target = json!({
        "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
        "run_id": run_id,
        "pid": spawned_pid,
        "process_start_identity": spawned_start_identity,
        "snapshot_backend": snapshot_backend.as_str(),
        "baseline_phase": args.baseline_phase,
        "baseline_tag": baseline_tag,
        "baseline_point": super::target_artifact_stream_receipt::PERSISTENT_TARGET_BASELINE_POINT,
    });
    let mut take_pre_boot_baseline = |conn: &mut QmpConnection| {
        execute_target_snapshot(conn, &pre_boot_target, &baseline_tag).unwrap_or_else(|err| {
            json!({
                "schema": "kagiroi.autogenesis.target_snapshot_receipt.v1",
                "kind": format!("snapshot:{baseline_tag}"),
                "tag": baseline_tag,
                "target": pre_boot_target.clone(),
                "release_proof": false,
                "acceptance_eligible": false,
                "role": DIAGNOSTIC_ROLE,
                "blocking_reason": "BASELINE_SNAPSHOT_JOB_NOT_EXECUTED",
                "failure_detail": err.to_string(),
            })
        })
    };
    #[cfg(unix)]
    let (artifact_stream, mut baseline_receipt) = {
        let process_start_identity = ownership.process_start_identity();
        super::target_artifact_stream_receipt::run_persistent_target_artifact_stream_window(
            &mut conn,
            &mut exact_kernel,
            &mut take_pre_boot_baseline,
            &super::target_artifact_stream_receipt::PersistentTargetWindowInput {
                run_id,
                pid,
                process_start_identity: &process_start_identity,
                qmp_endpoint: &qmp_endpoint.describe(),
                serial_log: &serial_path,
                artifact_dir: &args.artifact_dir,
                backend_path: &host_ram_backend_path,
                backend_len: autogenesis_host_ram_backend_size_bytes(),
            },
            &mut ownership.publication_failure,
        )?
    };
    #[cfg(not(unix))]
    let mut baseline_receipt = take_pre_boot_baseline(&mut conn);
    #[cfg(not(unix))]
    let artifact_stream = json!({
        "schema": "kagiroi.xchan2.artifact_stream.endpoint.v2",
        "control_schema": "kagiroi.xchan2.artifact_stream.control.v1",
        "transport": "xchan2_host_mappable_ram",
        "backend_path": path_str(&host_ram_backend_path),
        "guest_receipt_verified": false,
        "release_proof": false,
        "acceptance_eligible": false,
        "blocking_reason": "PERSISTENT_TARGET_ARTIFACT_STREAM_READER_UNSUPPORTED_HOST",
    });
    let capability_probe = qmp_capability_probe(&mut conn);
    let status = conn.query_status();
    let pid_live = process_is_live(pid);
    if !pid_live {
        bail!("PERSISTENT_TARGET_PROCESS_EXITED_BEFORE_VERIFICATION:{pid}");
    }
    let artifact_stream_guest_receipt_verified = artifact_stream
        .get("guest_receipt_verified")
        .and_then(Value::as_bool)
        == Some(true);
    let target_start_fast_path_accepted = artifact_stream_guest_receipt_verified;
    let target_start_blocking_reason = artifact_stream
        .get("blocking_reason")
        .and_then(Value::as_str)
        .filter(|reason| *reason != "not_applicable")
        .unwrap_or("PERSISTENT_TARGET_ARTIFACT_STREAM_GUEST_RECEIPT_MISSING")
        .to_string();
    let session = json!({
        "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
        "run_id": run_id,
        "parent_cycle_id": ownership.parent_cycle_id,
        "process_start_identity": ownership.process_start_identity(),
        "run_process_identity": ownership.run_process_identity(),
        "resource_ownership": ownership.session_binding(),
        "git": git,
        "profile": profile.as_str(),
        "arch": profile.arch_label(),
        "snapshot_backend": snapshot_backend.as_str(),
        "baseline_phase": args.baseline_phase,
        "baseline_tag": baseline_tag,
        "baseline_point": super::target_artifact_stream_receipt::PERSISTENT_TARGET_BASELINE_POINT,
        "baseline_snapshot_accepted": baseline_receipt.get("acceptance_eligible").and_then(Value::as_bool) == Some(true),
        "mode": AutogenesisMode::FastInteractive.as_str(),
        "pid": pid,
        "qmp_endpoint": qmp_endpoint.describe(),
        "qmp": {
            "endpoint": qmp_endpoint.describe(),
            "transport": qmp_endpoint.transport(),
            "arg": qmp_endpoint.arg(),
        },
        "qemu_binary": qemu_binary,
        "qemu_args": qemu_args,
        "kernel_image": path_str(&kernel_path),
        "raw_kernel_image_step": raw_kernel_image_step,
        "hello_hotload_inputs": hello_hotload_inputs,
        "build_source_generation": ownership.build_source_generation,
        "serial_log": path_str(&serial_path),
        "serial_input": {
            "contract": "exact_primary_serial_socketpair",
            "owner": "target_start_run_process",
            "owned_by_run_id": run_id,
            "bounded_writes_only": true,
            "serial_log_role": "diagnostic_only",
            "endpoint_binding_digest": super::target_owned_process::owned_target_serial_endpoint_digest(pid).map(hex::encode),
        },
        "stdout_log": path_str(&stdout_path),
        "stderr_log": path_str(&stderr_path),
        "vmstate_snapshot": {
            "path": path_str(&vmstate_path),
            "prepare": vmstate_prepare,
            "digest": sha256_file(&vmstate_path).ok().map(|digest| format!("sha256:{digest}")),
        },
        "host_mappable_ram": {
            "schema": "kagiroi.autogenesis.host_mappable_ram_backend.v1",
            "backend_id": DEV_LOOP_HOTLOAD_HOST_RAM_BACKEND_ID,
            "backend_path": path_str(&host_ram_backend_path),
            "backend_size_bytes": autogenesis_host_ram_backend_size_bytes(),
            "backend_size_mib": DEV_LOOP_HOTLOAD_HOST_RAM_BACKEND_SIZE_MIB,
            "guest_ram_base": format!("0x{QEMU_AARCH64_GUEST_RAM_BASE:x}"),
            "qemu_memory_backend_file": true,
            "qemu_numa_memdev": true,
            "share": true,
            "acceptance_eligible": true,
            "blocking_reason": "not_applicable"
        },
        "artifact_stream": artifact_stream,
        "persistent_process_live": true,
        "qmp_connected": true,
        "qmp_capability_probe": capability_probe,
        "query_status": result_value(&status),
        "release_proof": false,
        "closeout_convertible": target_start_fast_path_accepted,
        "acceptance_eligible": false,
        "fast_path_acceptance_eligible": target_start_fast_path_accepted,
        "role": if target_start_fast_path_accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if target_start_fast_path_accepted { "not_applicable" } else { target_start_blocking_reason.as_str() },
    });
    // The snapshot ran before `cont`; the receipt names the finished session.
    if let Some(object) = baseline_receipt.as_object_mut() {
        object.insert("target".to_string(), session.clone());
        object.insert(
            "baseline_point".to_string(),
            json!(super::target_artifact_stream_receipt::PERSISTENT_TARGET_BASELINE_POINT),
        );
        object.insert("snapshot_taken_before_cont".to_string(), json!(true));
    }
    if !process_is_live(pid) {
        bail!("PERSISTENT_TARGET_PROCESS_EXITED_AFTER_BASELINE_ATTEMPT:{pid}");
    }
    // The receipt has already failed and the guard will reap this QEMU.
    // Do not stop the guest or issue any extra QMP requests on success.
    #[cfg(unix)]
    if !target_start_fast_path_accepted {
        ownership.cpu_snapshot = Some(conn.capture_target_failure_cpus());
    }
    Ok(PersistentTargetStart {
        session,
        baseline_receipt,
        child_guard: Some(child_guard),
    })
}

pub(super) fn target_start_baseline_tag(args: &TargetStartArgs) -> String {
    let phase = args.baseline_phase.trim();
    if phase.is_empty() {
        "baseline-dawn-ready".to_string()
    } else if phase == "baseline" || phase.starts_with("baseline-") {
        phase.to_string()
    } else {
        format!("baseline-{phase}")
    }
}

pub(super) fn target_start_fast_path_acceptance_eligible(session: &Value) -> bool {
    session
        .get("fast_path_acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true)
        && session
            .get("persistent_process_live")
            .and_then(Value::as_bool)
            == Some(true)
        && session.get("qmp_connected").and_then(Value::as_bool) == Some(true)
        && session
            .pointer("/artifact_stream/guest_receipt_verified")
            .and_then(Value::as_bool)
            == Some(true)
        && target_session_receipt_reverifies(session)
}

#[cfg(unix)]
pub(super) fn target_session_receipt_reverifies(session: &Value) -> bool {
    super::target_artifact_stream_receipt::target_session_guest_receipt_verified(session)
}

#[cfg(not(unix))]
pub(super) fn target_session_receipt_reverifies(_session: &Value) -> bool {
    false
}

fn target_start_blocking_reason(session: &Value) -> String {
    session
        .get("blocking_reason")
        .and_then(Value::as_str)
        .filter(|reason| *reason != "not_applicable")
        .or_else(|| {
            session
                .pointer("/artifact_stream/blocking_reason")
                .and_then(Value::as_str)
                .filter(|reason| *reason != "not_applicable")
        })
        .unwrap_or("TARGET_START_FAST_PATH_NOT_ACCEPTANCE_ELIGIBLE")
        .to_string()
}

pub(super) fn run_target_stop(args: &TargetStopArgs) -> Result<()> {
    fs::create_dir_all(&args.artifact_dir)
        .with_context(|| format!("create {}", args.artifact_dir.display()))?;
    let target = read_target_session(&args.target);
    let destructive_authorization = target_owner_manifest_evidence(&args.target, &target, true);
    let destructive_authorized = destructive_authorization
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let mut receipt = if !destructive_authorized {
        json!({
            "schema": "kagiroi.autogenesis.target_shutdown_receipt.v1",
            "kind": "target-stop",
            "target": target,
            "destructive_authorization": destructive_authorization,
            "qmp_connect_attempted": false,
            "qmp_quit_attempted": false,
            "cleanup_attempted": false,
            "process_stopped": false,
            "release_proof": false,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": "TARGET_DESTRUCTIVE_AUTHORIZATION_INVALID",
        })
    } else {
        match connect_target_qmp(&target) {
            Ok(mut conn) => {
                let pre_quit_authorization =
                    target_owner_manifest_evidence(&args.target, &target, true);
                let pre_quit_authorized = pre_quit_authorization
                    .get("acceptance_eligible")
                    .and_then(Value::as_bool)
                    == Some(true);
                if !pre_quit_authorized {
                    json!({
                        "schema": "kagiroi.autogenesis.target_shutdown_receipt.v1",
                        "kind": "target-stop",
                        "target": target,
                        "destructive_authorization": destructive_authorization,
                        "pre_quit_authorization": pre_quit_authorization,
                        "qmp_connect_attempted": true,
                        "qmp_quit_attempted": false,
                        "cleanup_attempted": false,
                        "process_stopped": false,
                        "release_proof": false,
                        "acceptance_eligible": false,
                        "role": DIAGNOSTIC_ROLE,
                        "blocking_reason": "TARGET_PRE_QUIT_AUTHORIZATION_INVALID",
                    })
                } else {
                    let response = conn.send_execute_with_response_allow_error(
                        "quit",
                        None,
                        "target-stop",
                        Duration::from_secs(2),
                    );
                    let pid = target
                        .get("pid")
                        .and_then(Value::as_u64)
                        .map(|pid| pid as u32);
                    let process_exit = wait_for_process_exit(pid, Duration::from_secs(2));
                    let process_stopped =
                        process_exit.get("process_stopped").and_then(Value::as_bool) == Some(true);
                    let accepted = response
                        .as_ref()
                        .is_ok_and(|value| qmp_response_success("quit", value))
                        && process_stopped;
                    json!({
                        "schema": "kagiroi.autogenesis.target_shutdown_receipt.v1",
                        "kind": "target-stop",
                        "target": target,
                        "destructive_authorization": destructive_authorization,
                        "pre_quit_authorization": pre_quit_authorization,
                        "qmp_connect_attempted": true,
                        "qmp_quit_attempted": true,
                        "qmp_response": result_value(&response),
                        "process_exit": process_exit,
                        "process_stopped": process_stopped,
                        "release_proof": false,
                        "acceptance_eligible": accepted,
                        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
                        "blocking_reason": if accepted { "not_applicable".to_string() } else { "PERSISTENT_TARGET_SHUTDOWN_RECEIPT_MISSING".to_string() },
                    })
                }
            }
            Err(err) => json!({
                "schema": "kagiroi.autogenesis.target_shutdown_receipt.v1",
                "kind": "target-stop",
                "target": target,
                "destructive_authorization": destructive_authorization,
                "qmp_connect_attempted": true,
                "qmp_quit_attempted": false,
                "release_proof": false,
                "acceptance_eligible": false,
                "role": DIAGNOSTIC_ROLE,
                "blocking_reason": format!("TARGET_QMP_CONNECT_FAILED:{err}"),
            }),
        }
    };
    let process_stopped = receipt
        .get("process_stopped")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            target
                .get("pid")
                .and_then(Value::as_u64)
                .is_some_and(|pid| !process_is_live(pid as u32))
        });
    let cleanup = if destructive_authorized {
        target_owned_resource_cleanup_value(&args.target, &target, process_stopped)?
    } else {
        json!({
            "schema": "kagiroi.autogenesis.artifact_lifecycle_closeout.v1",
            "owner": path_str(&args.target),
            "owner_generation": target.get("run_id").cloned().unwrap_or(Value::Null),
            "destructive_authorization": destructive_authorization,
            "process_stopped": false,
            "cleanup_attempted": false,
            "owned_resources_declared": false,
            "resources_removed": 0,
            "release_proof": false,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": "TARGET_DESTRUCTIVE_AUTHORIZATION_INVALID",
        })
    };
    if destructive_authorized {
        // Issue #195: the target's LiveTarget root ends only on the observed
        // exit of the exact QEMU process; otherwise it is kept or Held.
        let _ = kagiroi_broker::host_admission::live_target::release_after_exit(
            args.target.parent().unwrap_or_else(|| Path::new(".")),
        );
    }
    let cleanup_accepted =
        cleanup.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    let shutdown_accepted =
        receipt.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    let accepted = shutdown_accepted && cleanup_accepted;
    if let Some(object) = receipt.as_object_mut() {
        object.insert("artifact_lifecycle".to_string(), cleanup.clone());
        object.insert("acceptance_eligible".to_string(), json!(accepted));
        object.insert(
            "role".to_string(),
            json!(if accepted {
                "fast_path_structured_receipt"
            } else {
                DIAGNOSTIC_ROLE
            }),
        );
        if !cleanup_accepted {
            object.insert(
                "blocking_reason".to_string(),
                cleanup
                    .get("blocking_reason")
                    .cloned()
                    .unwrap_or_else(|| json!("TARGET_OWNED_RESOURCE_CLEANUP_INCOMPLETE")),
            );
        }
    }
    write_json(
        &args.artifact_dir.join("target-closeout.json"),
        &json!({
            "schema": "kagiroi.autogenesis.target_closeout.v1",
            "target": target.clone(),
            "shutdown_receipt": receipt.clone(),
            "artifact_lifecycle": cleanup,
            "release_proof": false,
            "closeout_convertible": accepted,
            "acceptance_eligible": accepted,
            "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
            "blocking_reason": if accepted { "not_applicable" } else { "TARGET_CLOSEOUT_INCOMPLETE" },
        }),
    )?;
    if args.strict && !accepted {
        let reason = receipt
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("PERSISTENT_TARGET_SHUTDOWN_RECEIPT_MISSING");
        bail!("target stop strict failed: {reason}");
    }
    Ok(())
}

pub(super) fn wait_for_process_exit(pid: Option<u32>, timeout: Duration) -> Value {
    let started = Instant::now();
    let mut attempts = 0u64;
    let mut reaped_own_child = false;
    let process_stopped = match pid {
        None => true,
        Some(pid) => loop {
            attempts = attempts.saturating_add(1);
            // Owned children are reaped through their retained `Child` handle.
            if let Some(super::target_owned_process::OwnedTargetExit::Exited(_)) =
                super::target_owned_process::owned_target_exit(pid)
            {
                reaped_own_child = true;
                break true;
            }
            if !process_is_live(pid) {
                break true;
            }
            if started.elapsed() >= timeout {
                break false;
            }
            thread::sleep(Duration::from_millis(20));
        },
    };
    json!({
        "schema": "kagiroi.autogenesis.process_exit_wait.v1",
        "pid": pid,
        "wait_mode": "condition_driven_bounded_poll",
        "attempts": attempts,
        "reaped_own_child": reaped_own_child,
        "timeout_ms": timeout.as_millis() as u64,
        "elapsed_ms": started.elapsed().as_millis() as u64,
        "process_stopped": process_stopped,
        "acceptance_eligible": process_stopped,
        "release_proof": false,
        "role": if process_stopped { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if process_stopped { "not_applicable" } else { "TARGET_PROCESS_EXIT_TIMEOUT" },
    })
}

pub(super) fn target_owned_resource_cleanup_value(
    target_descriptor: &Path,
    target: &Value,
    process_stopped: bool,
) -> Result<Value> {
    let owner_root = target_descriptor.parent().unwrap_or_else(|| Path::new("."));
    let owner_manifest = target_owner_manifest_evidence(target_descriptor, target, false);
    let ram = cleanup_target_owned_file(
        "host_mappable_ram",
        target
            .pointer("/host_mappable_ram/backend_path")
            .and_then(Value::as_str),
        &owner_root
            .join("hotload")
            .join(TargetResourceFile::HostMappableRam.file_name_for_observation()),
        process_stopped,
        &owner_manifest,
    )?;
    let vmstate = cleanup_target_owned_file(
        "vmstate_snapshot",
        target
            .pointer("/vmstate_snapshot/path")
            .and_then(Value::as_str),
        &owner_root.join(TargetResourceFile::VmstateSnapshot.file_name_for_observation()),
        process_stopped,
        &owner_manifest,
    )?;
    // The socket's directory lies outside the owner root and holds nothing else.
    let qmp_socket = match super::target_runtime::target_qmp_endpoint(target) {
        Ok(endpoint)
            if process_stopped
                && owner_manifest
                    .get("acceptance_eligible")
                    .and_then(Value::as_bool)
                    == Some(true) =>
        {
            let removed = endpoint.remove();
            json!({
                "endpoint": endpoint.describe(),
                "removed": removed.is_ok(),
                "error": removed.err().map(|error| format!("{error:#}")),
            })
        }
        _ => Value::Null,
    };
    let owns_local_resources = ram.get("declared").and_then(Value::as_bool) == Some(true)
        || vmstate.get("declared").and_then(Value::as_bool) == Some(true);
    let file_cleanup_accepted = [&ram, &vmstate]
        .iter()
        .all(|entry| entry.get("acceptance_eligible").and_then(Value::as_bool) == Some(true));
    let accepted = file_cleanup_accepted;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !process_stopped && owns_local_resources {
        "TARGET_PROCESS_STILL_LIVE_RESOURCE_CLEANUP_REFUSED"
    } else if !file_cleanup_accepted {
        "TARGET_OWNED_FILE_CLEANUP_INCOMPLETE"
    } else {
        "TARGET_OWNED_RESOURCE_CLEANUP_INCOMPLETE"
    };
    Ok(json!({
        "schema": "kagiroi.autogenesis.artifact_lifecycle_closeout.v1",
        "owner": path_str(target_descriptor),
        "owner_generation": target.get("run_id").cloned().unwrap_or(Value::Null),
        "parent_cycle_id": target.get("parent_cycle_id").cloned().unwrap_or(Value::Null),
        "owner_manifest": owner_manifest,
        "process_stopped": process_stopped,
        "owned_resources_declared": owns_local_resources,
        "ram_backing": ram,
        "vmstate": vmstate,
        "qmp_socket": qmp_socket,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": blocking_reason,
    }))
}

pub(super) const TARGET_RECLAIM_RECEIPT_SCHEMA: &str =
    "kagiroi.autogenesis.target_reclaim_receipt.v1";
pub(super) const TARGET_OWNER_STATE_RECLAIMED: &str = "reclaimed";
const TARGET_OWNER_STATE_FAILED_START_CLEANED: &str = "failed_start_cleaned";

/// How an orphan scan should treat one owner manifest found under `out/`.
///
/// * `terminal_reclaimed` / `terminal_failed_start_cleaned`: the owner already
///   reached a normal end state; its resources are expected to be absent.
/// * `relocated_copy_without_authority`: the manifest names an owner root other
///   than the directory it sits in (a failed-cycle archive or a manual copy).
///   It grants no authority over the resources it names.
/// * `owner_record`: an ordinary owner record, live or dead.
pub(super) fn target_owner_manifest_classification(
    manifest_path: &Path,
    manifest: &Value,
) -> &'static str {
    let Some(actual_root) = manifest_path.parent() else {
        return "relocated_copy_without_authority";
    };
    let root_path_matches = manifest
        .get("owner_root")
        .and_then(Value::as_str)
        .is_some_and(|reported| {
            target_owned_directory_path_matches(Path::new(reported), actual_root)
        });
    let root_identity_matches = manifest.get("owner_root_identity")
        == super::target_runtime::target_owned_directory_identity(actual_root)
            .ok()
            .as_ref();
    if !root_path_matches || !root_identity_matches {
        return "relocated_copy_without_authority";
    }
    match manifest.get("owner_state").and_then(Value::as_str) {
        Some(TARGET_OWNER_STATE_RECLAIMED) => "terminal_reclaimed",
        Some(TARGET_OWNER_STATE_FAILED_START_CLEANED) => "terminal_failed_start_cleaned",
        _ => "owner_record",
    }
}

/// Reclaim the owned RAM backing and vmstate of a target whose process is gone.
///
/// `target stop` needs the live OS identity of the target, so a target that a
/// failed run left behind (for example one the broker terminated at flight end)
/// can only be reclaimed here. The owner manifest must still prove ownership
/// exactly (run, pid, session digest and identity, owner root identity, each
/// resource's creation identity); nothing is relaxed. On success the manifest
/// moves to the terminal `reclaimed` state. A second call on a reclaimed owner
/// re-checks that the resources are absent and changes nothing.
pub(super) fn reclaim_dead_target_owned_resources(target_descriptor: &Path) -> Result<Value> {
    let target = read_target_session(target_descriptor);
    let pid = target
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok());
    let process_live = pid.is_some_and(process_is_live);
    let owner = target_owner_manifest_evidence(target_descriptor, &target, false);
    let owner_ok = owner.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    let manifest_path = owner
        .get("path")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_default();
    let manifest = owner.get("manifest").cloned().unwrap_or(Value::Null);
    let classification = if manifest.is_object() {
        target_owner_manifest_classification(&manifest_path, &manifest)
    } else {
        "owner_manifest_missing"
    };
    let previous_owner_state = manifest
        .get("owner_state")
        .and_then(Value::as_str)
        .map(str::to_string);
    let already_terminal = matches!(
        classification,
        "terminal_reclaimed" | "terminal_failed_start_cleaned"
    );
    let refusal = if pid.is_none() {
        Some("TARGET_RECLAIM_PID_MISSING")
    } else if process_live {
        Some("TARGET_RECLAIM_OWNER_PROCESS_LIVE")
    } else if !owner_ok {
        Some("TARGET_RESOURCE_OWNER_MANIFEST_INVALID")
    } else if classification == "relocated_copy_without_authority" {
        Some("TARGET_RECLAIM_RELOCATED_OWNER_RECORD")
    } else {
        None
    };
    let cleanup = if refusal.is_none() {
        Some(target_owned_resource_cleanup_value(
            target_descriptor,
            &target,
            true,
        )?)
    } else {
        None
    };
    if refusal.is_none() {
        // Issue #195: same exact-process release as `target stop`.
        let _ = kagiroi_broker::host_admission::live_target::release_after_exit(
            target_descriptor.parent().unwrap_or_else(|| Path::new(".")),
        );
    }
    let cleanup_accepted = cleanup
        .as_ref()
        .and_then(|cleanup| cleanup.get("acceptance_eligible"))
        .and_then(Value::as_bool)
        == Some(true);
    let mut manifest_transition = Value::Null;
    let mut transition_error = None;
    if refusal.is_none() && cleanup_accepted && !already_terminal {
        match transition_owner_manifest_to_reclaimed(
            &manifest_path,
            &manifest,
            cleanup.as_ref().unwrap_or(&Value::Null),
        ) {
            Ok(transition) => manifest_transition = transition,
            Err(err) => {
                transition_error = Some(format!("TARGET_RECLAIM_MANIFEST_TRANSITION_FAILED:{err}"))
            }
        }
    }
    let accepted = refusal.is_none() && cleanup_accepted && transition_error.is_none();
    let blocking_reason = if accepted {
        "not_applicable".to_string()
    } else if let Some(reason) = refusal {
        reason.to_string()
    } else if let Some(error) = transition_error.as_ref() {
        error.clone()
    } else {
        cleanup
            .as_ref()
            .and_then(|cleanup| cleanup.get("blocking_reason"))
            .and_then(Value::as_str)
            .unwrap_or("TARGET_OWNED_RESOURCE_CLEANUP_INCOMPLETE")
            .to_string()
    };
    Ok(json!({
        "schema": TARGET_RECLAIM_RECEIPT_SCHEMA,
        "target": path_str(target_descriptor),
        "run_id": target.get("run_id").cloned().unwrap_or(Value::Null),
        "parent_cycle_id": target.get("parent_cycle_id").cloned().unwrap_or(Value::Null),
        "pid": pid,
        "process_observed_live": process_live,
        "owner_manifest": owner,
        "owner_manifest_classification": classification,
        "previous_owner_state": previous_owner_state,
        "already_terminal": already_terminal,
        "artifact_lifecycle": cleanup,
        "manifest_transition": manifest_transition,
        "ownership_policy": "exact_owner_manifest_run_pid_session_digest_root_identity_resource_identity_and_dead_pid",
        "size_limits_relaxed": false,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": blocking_reason,
    }))
}

fn transition_owner_manifest_to_reclaimed(
    manifest_path: &Path,
    evaluated: &Value,
    cleanup: &Value,
) -> Result<Value> {
    let identity = evaluated
        .get("owner_record_identity")
        .filter(|identity| !identity.is_null())
        .context("TARGET_RECLAIM_OWNER_RECORD_IDENTITY_MISSING")?;
    // The manifest must still be the exact record the ownership check read.
    let current = read_json(manifest_path)?;
    if sha256_json(&current) != sha256_json(evaluated) {
        bail!("TARGET_RECLAIM_OWNER_MANIFEST_CHANGED");
    }
    let mut reclaimed = current.clone();
    let object = reclaimed
        .as_object_mut()
        .context("TARGET_RECLAIM_OWNER_MANIFEST_NOT_OBJECT")?;
    let previous_state = object.get("owner_state").cloned().unwrap_or(Value::Null);
    object.insert(
        "owner_state".to_string(),
        json!(TARGET_OWNER_STATE_RECLAIMED),
    );
    object.insert(
        "reclaim".to_string(),
        json!({
            "schema": TARGET_RECLAIM_RECEIPT_SCHEMA,
            "previous_owner_state": previous_state,
            "previous_manifest_digest": sha256_json(&current),
            "artifact_lifecycle_digest": sha256_json(cleanup),
            "process_observed_live": false,
        }),
    );
    replace_target_owned_json_exact(manifest_path, identity, &reclaimed)?;
    Ok(json!({
        "from": previous_state,
        "to": TARGET_OWNER_STATE_RECLAIMED,
        "manifest_digest": sha256_json(&reclaimed),
    }))
}

pub(super) fn run_target_reclaim(args: &TargetReclaimArgs) -> Result<()> {
    fs::create_dir_all(&args.artifact_dir)
        .with_context(|| format!("create {}", args.artifact_dir.display()))?;
    let receipt = reclaim_dead_target_owned_resources(&args.target)?;
    write_json(
        &args.artifact_dir.join("target-reclaim-receipt.json"),
        &receipt,
    )?;
    write_artifact_hashes(&args.artifact_dir, &["target-reclaim-receipt.json"])?;
    if args.strict && receipt.get("acceptance_eligible").and_then(Value::as_bool) != Some(true) {
        bail!(
            "{}",
            receipt
                .get("blocking_reason")
                .and_then(Value::as_str)
                .unwrap_or("TARGET_RECLAIM_INCOMPLETE")
        );
    }
    Ok(())
}

fn cleanup_target_owned_file(
    kind: &str,
    reported_path: Option<&str>,
    expected_path: &Path,
    process_stopped: bool,
    owner_manifest: &Value,
) -> Result<Value> {
    let Some(reported_path) = reported_path else {
        return Ok(json!({
            "declared": false,
            "expected_path": path_str(expected_path),
            "status": "not_declared",
            "acceptance_eligible": true,
        }));
    };
    let reported_path = PathBuf::from(reported_path);
    let owner_matches = target_owned_path_matches(&reported_path, expected_path);
    let metadata = fs::symlink_metadata(&reported_path).ok();
    let regular_file = metadata
        .as_ref()
        .is_some_and(|metadata| metadata.file_type().is_file());
    let existed_before = metadata.is_some();
    let size_before = metadata.as_ref().map(|metadata| metadata.len());
    let current_identity = regular_file
        .then(|| super::target_runtime::target_owned_file_identity(&reported_path).ok())
        .flatten();
    let current_identity_digest = current_identity.as_ref().map(sha256_json);
    let manifest_resource = owner_manifest
        .pointer("/manifest/resources")
        .and_then(Value::as_array)
        .and_then(|resources| {
            resources.iter().find(|resource| {
                resource.get("kind").and_then(Value::as_str) == Some(kind)
                    && resource
                        .get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|path| {
                            target_owned_path_matches(Path::new(path), &reported_path)
                        })
            })
        });
    let manifest_identity = manifest_resource.and_then(|resource| {
        resource
            .get("creation_identity")
            .or_else(|| resource.get("identity"))
    });
    let manifest_identity_digest = manifest_resource
        .and_then(|resource| resource.get("creation_identity_digest"))
        .and_then(Value::as_str);
    let missing_file_parent_identity_matches = !existed_before
        && manifest_identity.is_some_and(|identity| {
            super::target_runtime::target_owned_parent_identity_matches(&reported_path, identity)
        });
    let manifest_resource_matches = manifest_resource.is_some_and(|resource| {
        manifest_identity.is_some_and(|identity| !identity.is_null())
            && manifest_identity_digest.is_some()
            && (if !existed_before {
                missing_file_parent_identity_matches
            } else {
                regular_file
                    && resource.get("size_bytes").and_then(Value::as_u64) == size_before
                    && manifest_identity_digest == current_identity_digest.as_deref()
                    && manifest_identity == current_identity.as_ref()
            })
    });
    let owner_manifest_verified = owner_manifest
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true)
        && manifest_resource_matches;
    let (removed, error) = if !owner_matches {
        (
            false,
            Some("TARGET_RESOURCE_PATH_OWNERSHIP_MISMATCH".to_string()),
        )
    } else if !owner_manifest_verified {
        (
            false,
            Some("TARGET_RESOURCE_OWNER_MANIFEST_INVALID".to_string()),
        )
    } else if !process_stopped {
        (false, Some("TARGET_PROCESS_STILL_LIVE".to_string()))
    } else if existed_before {
        match manifest_identity {
            Some(identity) => match super::target_runtime::remove_target_owned_file_exact(
                &reported_path,
                identity,
            ) {
                Ok(removed) if removed => (true, None),
                Ok(_) => (false, Some("TARGET_RESOURCE_IDENTITY_CHANGED".to_string())),
                Err(err) => (false, Some(err.to_string())),
            },
            None => (
                false,
                Some("TARGET_RESOURCE_OWNER_IDENTITY_MISSING".to_string()),
            ),
        }
    } else {
        (false, None)
    };
    let exists_after = fs::symlink_metadata(&reported_path).is_ok();
    let accepted = owner_matches
        && owner_manifest_verified
        && process_stopped
        && !exists_after
        && error.is_none();
    Ok(json!({
        "declared": true,
        "reported_path": path_str(&reported_path),
        "expected_path": path_str(expected_path),
        "owner_matches": owner_matches,
        "owner_manifest_verified": owner_manifest_verified,
        "manifest_resource_matches": manifest_resource_matches,
        "missing_file_parent_identity_matches": missing_file_parent_identity_matches,
        "process_stopped": process_stopped,
        "existed_before": existed_before,
        "size_before_bytes": size_before,
        "current_identity": current_identity,
        "current_identity_digest": current_identity_digest,
        "removed": removed,
        "exists_after": exists_after,
        "error": error,
        "acceptance_eligible": accepted,
    }))
}

fn target_owner_manifest_evidence(
    target_descriptor: &Path,
    target: &Value,
    require_live_os_identity: bool,
) -> Value {
    let manifest_path = target_descriptor
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(TargetResourceFile::OwnerManifest.file_name_for_observation());
    let owner_root = target_descriptor.parent().unwrap_or_else(|| Path::new("."));
    let loaded = read_json(&manifest_path);
    let manifest = loaded.as_ref().ok();
    let run_id = target
        .get("run_id")
        .and_then(Value::as_str)
        .filter(|run_id| !run_id.is_empty());
    let pid = target.get("pid").and_then(Value::as_u64);
    let pid_u32 = pid.and_then(|pid| u32::try_from(pid).ok());
    let pid_live = pid_u32.is_some_and(process_is_live);
    let schema_matches = manifest
        .and_then(|manifest| manifest.get("schema"))
        .and_then(Value::as_str)
        == Some("kagiroi.autogenesis.target_resource_owner.v1");
    let run_id_matches = manifest
        .and_then(|manifest| manifest.get("run_id"))
        .and_then(Value::as_str)
        == run_id;
    let pid_matches = manifest
        .and_then(|manifest| manifest.get("pid"))
        .and_then(Value::as_u64)
        == pid;
    let parent_cycle_id_matches = manifest
        .and_then(|manifest| manifest.get("parent_cycle_id"))
        .and_then(Value::as_str)
        == target.get("parent_cycle_id").and_then(Value::as_str);
    let manifest_process_start_identity = manifest
        .and_then(|manifest| manifest.get("process_start_identity"))
        .and_then(Value::as_str);
    let session_process_start_identity =
        target.get("process_start_identity").and_then(Value::as_str);
    let process_start_identity_session_matches = session_process_start_identity
        .map(|identity| Some(identity) == manifest_process_start_identity)
        .unwrap_or(!require_live_os_identity);
    let observed_process_start_identity =
        pid_u32.and_then(|pid| super::target_runtime::process_start_identity(pid).ok());
    let os_process_start_identity_matches = if require_live_os_identity || pid_live {
        observed_process_start_identity.as_deref() == manifest_process_start_identity
    } else {
        true
    };
    let expected_run_process_identity = run_id
        .zip(pid)
        .map(|(run_id, pid)| format!("{run_id}:{pid}"));
    let run_process_identity_matches = manifest
        .and_then(|manifest| manifest.get("run_process_identity"))
        .and_then(Value::as_str)
        .map(|identity| Some(identity) == expected_run_process_identity.as_deref())
        .unwrap_or(!require_live_os_identity)
        && target
            .get("run_process_identity")
            .and_then(Value::as_str)
            .map(|identity| Some(identity) == expected_run_process_identity.as_deref())
            .unwrap_or(!require_live_os_identity);
    let target_session_matches = manifest
        .and_then(|manifest| manifest.get("target_session"))
        .and_then(Value::as_str)
        .is_some_and(|path| target_owned_path_matches(Path::new(path), target_descriptor));
    let session_digest_matches = manifest
        .and_then(|manifest| manifest.get("target_session_digest"))
        .and_then(Value::as_str)
        == Some(sha256_json(target).as_str());
    let target_session_identity_matches = manifest
        .and_then(|manifest| manifest.get("target_session_identity"))
        == super::target_runtime::target_owned_file_identity(target_descriptor)
            .ok()
            .as_ref();
    let owner_record_identity_matches = manifest
        .and_then(|manifest| manifest.get("owner_record_identity"))
        .map(|identity| {
            super::target_runtime::target_owned_file_identity(&manifest_path)
                .ok()
                .as_ref()
                == Some(identity)
        })
        .unwrap_or(!require_live_os_identity);
    let owner_record_session_matches = manifest
        .and_then(|manifest| manifest.get("owner_record_identity"))
        == target.pointer("/resource_ownership/owner_record_identity")
        || (!require_live_os_identity
            && target
                .pointer("/resource_ownership/owner_record_identity")
                .is_none());
    let owner_intent_digest_matches = manifest
        .and_then(|manifest| manifest.get("owner_intent_digest"))
        == target.pointer("/resource_ownership/owner_intent_digest")
        || (!require_live_os_identity
            && target
                .pointer("/resource_ownership/owner_intent_digest")
                .is_none());
    let owner_root_path_matches = manifest
        .and_then(|manifest| manifest.get("owner_root"))
        .and_then(Value::as_str)
        .is_some_and(|reported| {
            target_owned_directory_path_matches(Path::new(reported), owner_root)
        });
    let owner_root_identity_matches = manifest
        .and_then(|manifest| manifest.get("owner_root_identity"))
        == super::target_runtime::target_owned_directory_identity(owner_root)
            .ok()
            .as_ref();
    let owner_root_session_matches = manifest
        .and_then(|manifest| manifest.get("owner_root_identity"))
        == target.pointer("/resource_ownership/owner_root_identity")
        || (!require_live_os_identity
            && target
                .pointer("/resource_ownership/owner_root_identity")
                .is_none());
    let manifest_accepted = manifest
        .and_then(|manifest| manifest.get("acceptance_eligible"))
        .and_then(Value::as_bool)
        == Some(true);
    let accepted = schema_matches
        && run_id_matches
        && pid_matches
        && parent_cycle_id_matches
        && process_start_identity_session_matches
        && os_process_start_identity_matches
        && run_process_identity_matches
        && target_session_matches
        && session_digest_matches
        && target_session_identity_matches
        && owner_record_identity_matches
        && owner_record_session_matches
        && owner_intent_digest_matches
        && owner_root_path_matches
        && owner_root_identity_matches
        && owner_root_session_matches
        && manifest_accepted;
    json!({
        "path": path_str(&manifest_path),
        "loaded": loaded.is_ok(),
        "manifest": manifest,
        "schema_matches": schema_matches,
        "run_id_matches": run_id_matches,
        "pid_matches": pid_matches,
        "pid_live": pid_live,
        "parent_cycle_id_matches": parent_cycle_id_matches,
        "process_start_identity_session_matches": process_start_identity_session_matches,
        "observed_process_start_identity": observed_process_start_identity,
        "os_process_start_identity_matches": os_process_start_identity_matches,
        "run_process_identity_matches": run_process_identity_matches,
        "target_session_matches": target_session_matches,
        "session_digest_matches": session_digest_matches,
        "target_session_identity_matches": target_session_identity_matches,
        "owner_record_identity_matches": owner_record_identity_matches,
        "owner_record_session_matches": owner_record_session_matches,
        "owner_intent_digest_matches": owner_intent_digest_matches,
        "owner_root_path_matches": owner_root_path_matches,
        "owner_root_identity_matches": owner_root_identity_matches,
        "owner_root_session_matches": owner_root_session_matches,
        "require_live_os_identity": require_live_os_identity,
        "acceptance_eligible": accepted,
        "blocking_reason": if accepted { "not_applicable" } else { "TARGET_RESOURCE_OWNER_MANIFEST_INVALID" },
    })
}

fn target_owned_path_matches(reported: &Path, expected: &Path) -> bool {
    if reported == expected {
        return true;
    }
    let Some(reported_name) = reported.file_name() else {
        return false;
    };
    let Some(expected_name) = expected.file_name() else {
        return false;
    };
    if reported_name != expected_name {
        return false;
    }
    reported
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .zip(
            expected
                .parent()
                .and_then(|parent| parent.canonicalize().ok()),
        )
        .is_some_and(|(reported_parent, expected_parent)| reported_parent == expected_parent)
}

fn target_owned_directory_path_matches(reported: &Path, expected: &Path) -> bool {
    reported == expected
        || reported
            .canonicalize()
            .ok()
            .zip(expected.canonicalize().ok())
            .is_some_and(|(reported, expected)| reported == expected)
}

#[cfg(test)]
mod target_start_ownership_tests {
    use super::*;
    use std::net::UdpSocket;

    fn live_owned_target_fixture(root: &Path, qmp_endpoint: &str) -> (PathBuf, Value, PathBuf) {
        let mut ownership = TargetStartOwnership::establish_with_parent_cycle(
            root,
            "target-stop-auth-run",
            Some("development-cycle-stop-auth".to_string()),
        )
        .expect("owner intent");
        let log_path = root.join("target-qemu-stdout.log");
        let (log, _) = super::super::target_runtime::prepare_target_log_file(
            &log_path,
            "qemu_stdout",
            |path, identity| ownership.record_identity("qemu_stdout", path, identity),
        )
        .expect("owned log");
        drop(log);
        ownership
            .set_pid(std::process::id())
            .expect("OS process identity");
        let session = json!({
            "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
            "run_id": ownership.run_id,
            "parent_cycle_id": ownership.parent_cycle_id,
            "pid": ownership.pid,
            "process_start_identity": ownership.process_start_identity(),
            "run_process_identity": ownership.run_process_identity(),
            "resource_ownership": ownership.session_binding(),
            "qmp": {
                "endpoint": qmp_endpoint,
                "transport": "unix",
            },
            "persistent_process_live": true,
            "acceptance_eligible": true,
        });
        let session_path = root.join("target-session.json");
        write_json_create_new(&session_path, &session).expect("target session");
        ownership
            .record_session(&session_path)
            .expect("session identity");
        let owner = ownership.owner_receipt(Some(&session), None, true);
        assert_eq!(owner["acceptance_eligible"], true);
        ownership.replace_intent(&owner).expect("owner receipt");
        ownership.disarm_cleanup();
        (session_path, session, log_path)
    }

    #[test]
    fn target_stop_cleanup_removes_only_owned_ram_and_vmstate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target_path = dir.path().join("target-session.json");
        let ram_path = dir.path().join("hotload/host-mappable-ram.mem");
        let vmstate_path = dir.path().join("target-vmstate.qcow2");
        fs::create_dir_all(ram_path.parent().expect("ram parent")).expect("ram parent");
        fs::write(&ram_path, b"ram").expect("ram backing");
        fs::write(&vmstate_path, b"vmstate").expect("vmstate");
        let port = UdpSocket::bind(("127.0.0.1", 0))
            .expect("ephemeral port")
            .local_addr()
            .expect("local addr")
            .port();
        let mut qmp = QmpEndpoint::create().expect("private QMP socket");
        qmp.hand_over();
        let qmp_directory = Path::new(&qmp.describe())
            .parent()
            .expect("QMP directory")
            .to_path_buf();
        let target = json!({
            "run_id": "target-cleanup-test",
            "pid": u32::MAX as u64,
            "qmp": {"endpoint": qmp.describe(), "transport": "unix"},
            "host_mappable_ram": {"backend_path": path_str(&ram_path)},
            "vmstate_snapshot": {"path": path_str(&vmstate_path)},
            "quic": {"endpoint": {"port": port}},
        });
        write_json(&target_path, &target).expect("target descriptor");
        write_json(
            &dir.path().join("target-resource-owner.json"),
            &target_resource_owner_manifest_value(&target_path, &target),
        )
        .expect("owner manifest");

        let refused =
            target_owned_resource_cleanup_value(&target_path, &target, false).expect("live target");
        assert_eq!(refused["qmp_socket"], Value::Null);
        assert!(qmp_directory.is_dir());

        let cleanup = target_owned_resource_cleanup_value(&target_path, &target, true)
            .expect("owned cleanup");

        assert_eq!(cleanup["acceptance_eligible"], true);
        assert_eq!(cleanup["qmp_socket"]["removed"], true);
        assert!(!qmp_directory.exists());
        assert_eq!(cleanup["ram_backing"]["removed"], true);
        assert_eq!(cleanup["vmstate"]["removed"], true);
        assert!(!ram_path.exists());
        assert!(!vmstate_path.exists());
    }

    fn dead_owned_target_fixture(root: &Path, pid: u64) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let target_path = root.join("target-session.json");
        let ram_path = root.join("hotload/host-mappable-ram.mem");
        let vmstate_path = root.join("target-vmstate.qcow2");
        fs::create_dir_all(ram_path.parent().expect("ram parent")).expect("ram parent");
        fs::write(&ram_path, b"ram").expect("ram backing");
        fs::write(&vmstate_path, b"vmstate").expect("vmstate");
        let target = json!({
            "run_id": "target-reclaim-test",
            "pid": pid,
            "host_mappable_ram": {"backend_path": path_str(&ram_path)},
            "vmstate_snapshot": {"path": path_str(&vmstate_path)},
        });
        write_json(&target_path, &target).expect("target descriptor");
        let manifest_path = root.join("target-resource-owner.json");
        let mut manifest = target_resource_owner_manifest_value(&target_path, &target);
        manifest["owner_state"] = json!("live_owner");
        write_json(&manifest_path, &manifest).expect("owner manifest");
        let record_identity =
            super::super::target_runtime::target_owned_file_identity(&manifest_path)
                .expect("manifest identity");
        manifest["owner_record_identity"] = record_identity.clone();
        replace_target_owned_json_exact(&manifest_path, &record_identity, &manifest)
            .expect("bind owner record identity");
        (target_path, manifest_path, ram_path, vmstate_path)
    }

    #[test]
    fn target_reclaim_moves_dead_owner_to_terminal_state_and_is_idempotent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (target_path, manifest_path, ram_path, vmstate_path) =
            dead_owned_target_fixture(dir.path(), u32::MAX as u64);
        let before = read_json(&manifest_path).expect("manifest");
        let record_identity = before["owner_record_identity"].clone();
        assert_eq!(
            target_owner_manifest_classification(&manifest_path, &before),
            "owner_record"
        );

        let first = reclaim_dead_target_owned_resources(&target_path).expect("reclaim");
        assert_eq!(first["acceptance_eligible"], true, "{first:#}");
        assert_eq!(first["already_terminal"], false);
        assert_eq!(first["size_limits_relaxed"], false);
        assert!(!ram_path.exists());
        assert!(!vmstate_path.exists());
        let reclaimed = read_json(&manifest_path).expect("reclaimed manifest");
        assert_eq!(reclaimed["owner_state"], TARGET_OWNER_STATE_RECLAIMED);
        assert_eq!(reclaimed["reclaim"]["previous_owner_state"], "live_owner");
        assert_eq!(
            reclaimed["acceptance_eligible"],
            before["acceptance_eligible"]
        );
        // The manifest is rewritten in place: the orphan scan keeps its identity.
        assert_eq!(
            super::super::target_runtime::target_owned_file_identity(&manifest_path)
                .expect("identity"),
            record_identity
        );
        assert_eq!(
            target_owner_manifest_classification(&manifest_path, &reclaimed),
            "terminal_reclaimed"
        );

        let second = reclaim_dead_target_owned_resources(&target_path).expect("reclaim again");
        assert_eq!(second["acceptance_eligible"], true, "{second:#}");
        assert_eq!(second["already_terminal"], true);
        assert_eq!(second["manifest_transition"], Value::Null);
        assert_eq!(read_json(&manifest_path).expect("manifest"), reclaimed);
    }

    #[test]
    fn target_reclaim_of_an_unowned_never_spawned_session_reports_no_owner_record() {
        // Without a PID there is no process whose resources reclaim may touch.
        let dir = tempfile::tempdir().expect("tempdir");
        let session_path = dir.path().join("target-session.json");
        write_json(
            &session_path,
            &json!({"run_id": "target-never-spawned", "pid": Value::Null, "persistent_process_live": false}),
        )
        .expect("session");
        let reclaim = reclaim_dead_target_owned_resources(&session_path).expect("reclaim");
        assert_eq!(reclaim["acceptance_eligible"], false);
        assert_eq!(reclaim["blocking_reason"], "TARGET_RECLAIM_PID_MISSING");
        assert_eq!(
            reclaim.pointer("/owner_manifest/loaded"),
            Some(&json!(false))
        );
    }

    #[test]
    fn target_reclaim_refuses_live_owner_and_grants_no_authority_to_a_copy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let live_root = dir.path().join("live");
        fs::create_dir_all(&live_root).expect("live root");
        let (target_path, _, ram_path, _) =
            dead_owned_target_fixture(&live_root, u64::from(std::process::id()));
        let live = reclaim_dead_target_owned_resources(&target_path).expect("reclaim live");
        assert_eq!(live["acceptance_eligible"], false);
        assert_eq!(live["blocking_reason"], "TARGET_RECLAIM_OWNER_PROCESS_LIVE");
        assert!(ram_path.exists(), "a live owner's RAM must survive");

        let dead_root = dir.path().join("dead");
        fs::create_dir_all(&dead_root).expect("dead root");
        let (_, manifest_path, _, _) = dead_owned_target_fixture(&dead_root, u32::MAX as u64);
        let manifest = read_json(&manifest_path).expect("manifest");
        let archive = dir.path().join("failed-cycles/copy");
        fs::create_dir_all(&archive).expect("archive");
        let copied = archive.join("target-resource-owner.json");
        fs::copy(&manifest_path, &copied).expect("copy manifest");
        assert_eq!(
            target_owner_manifest_classification(&copied, &manifest),
            "relocated_copy_without_authority"
        );
    }

    #[test]
    fn target_stop_cleanup_rejects_foreign_or_live_resource_deletion() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target_root = dir.path().join("target");
        let foreign_root = dir.path().join("foreign/hotload");
        fs::create_dir_all(&target_root).expect("target root");
        fs::create_dir_all(&foreign_root).expect("foreign root");
        let target_path = target_root.join("target-session.json");
        let foreign_ram = foreign_root.join("host-mappable-ram.mem");
        fs::write(&foreign_ram, b"foreign").expect("foreign ram");
        let foreign_target = json!({
            "run_id": "foreign-cleanup-test",
            "pid": u32::MAX as u64,
            "host_mappable_ram": {"backend_path": path_str(&foreign_ram)},
        });
        write_json(&target_path, &foreign_target).expect("foreign descriptor");
        write_json(
            &target_root.join("target-resource-owner.json"),
            &target_resource_owner_manifest_value(&target_path, &foreign_target),
        )
        .expect("foreign owner manifest");
        let foreign = target_owned_resource_cleanup_value(&target_path, &foreign_target, true)
            .expect("foreign cleanup receipt");
        assert_eq!(foreign["acceptance_eligible"], false);
        assert_eq!(foreign["ram_backing"]["owner_matches"], false);
        assert!(foreign_ram.is_file());

        let owned_ram = target_root.join("hotload/host-mappable-ram.mem");
        fs::create_dir_all(owned_ram.parent().expect("owned parent")).expect("owned parent");
        fs::write(&owned_ram, b"live").expect("live ram");
        let live_target = json!({
            "run_id": "live-cleanup-test",
            "pid": std::process::id(),
            "host_mappable_ram": {"backend_path": path_str(&owned_ram)},
        });
        write_json(&target_path, &live_target).expect("live descriptor");
        write_json(
            &target_root.join("target-resource-owner.json"),
            &target_resource_owner_manifest_value(&target_path, &live_target),
        )
        .expect("live owner manifest");
        let live = target_owned_resource_cleanup_value(&target_path, &live_target, false)
            .expect("live cleanup receipt");
        assert_eq!(live["acceptance_eligible"], false);
        assert_eq!(
            live["blocking_reason"],
            "TARGET_PROCESS_STILL_LIVE_RESOURCE_CLEANUP_REFUSED"
        );
        assert!(owned_ram.is_file());
    }

    #[test]
    fn target_process_exit_wait_is_condition_driven_and_bounded() {
        let absent = wait_for_process_exit(None, Duration::from_secs(1));
        assert_eq!(absent["process_stopped"], true);
        assert_eq!(absent["attempts"], 0);
        assert_eq!(absent["wait_mode"], "condition_driven_bounded_poll");

        let live = wait_for_process_exit(Some(std::process::id()), Duration::from_millis(1));
        assert_eq!(live["process_stopped"], false);
        assert_eq!(live["blocking_reason"], "TARGET_PROCESS_EXIT_TIMEOUT");
        // A live PID that is not our child is never reaped or reported stopped.
        assert_eq!(live["reaped_own_child"], false);
        assert!(live["elapsed_ms"].as_u64().unwrap_or(0) < 250);
    }

    #[cfg(unix)]
    #[test]
    fn target_process_exit_wait_reaps_an_exited_child_of_this_process() {
        // An in-process `--ensure-target` QEMU is our child. Its exit is read
        // through the retained `Child`, never as a zombie that `kill -0` sees.
        let child = Command::new("true").spawn().expect("spawn child");
        let pid = child.id();
        super::super::target_owned_process::register_owned_target_process(
            "exit-wait-test",
            "exit-wait-identity",
            child,
            None,
        )
        .expect("register owned child");
        thread::sleep(Duration::from_millis(200));
        let exit = wait_for_process_exit(Some(pid), Duration::from_secs(2));
        assert_eq!(exit["process_stopped"], true);
        assert_eq!(exit["reaped_own_child"], true);
        assert!(!process_is_live(pid));
    }

    #[test]
    fn target_start_ownership_intent_precedes_resources_and_binds_parent_cycle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut ownership = TargetStartOwnership::establish_with_parent_cycle(
            dir.path(),
            "target-run-parent",
            Some("development-cycle-42".to_string()),
        )
        .expect("owner intent");

        let intent =
            read_json(&dir.path().join("target-resource-owner.json")).expect("read owner intent");
        assert_eq!(
            intent["schema"],
            "kagiroi.autogenesis.target_resource_owner_intent.v1"
        );
        assert_eq!(intent["parent_cycle_id"], "development-cycle-42");
        assert_eq!(intent["owner_state"], "intent_established");
        assert!(
            intent["planned_resources"]
                .as_array()
                .is_some_and(|resources| !resources.is_empty())
        );
        assert!(!dir.path().join("target-vmstate.qcow2").exists());
        assert!(!dir.path().join("target-qemu-stdout.log").exists());
        ownership.disarm_cleanup();
    }

    #[test]
    fn target_start_non_strict_local_readiness_failure_requires_cleanup() {
        assert!(target_start_requires_unready_cleanup(false, true));
        assert!(!target_start_requires_unready_cleanup(true, true));
        assert!(!target_start_requires_unready_cleanup(false, false));
    }

    #[cfg(unix)]
    #[test]
    fn target_start_failure_keeps_bounded_serial_after_cleanup_without_authority() -> Result<()> {
        use std::io::{Seek as _, Write as _};

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("target-serial.log");
        let mut owner = TargetStartOwnership::establish(dir.path(), "failed-start")?;
        assert!(owner.failure_diagnostic()["serial_bytes"].is_null());
        let (mut log, _) = super::super::target_runtime::prepare_target_log_file(
            &path,
            "serial_log",
            |path, identity| owner.record_identity("serial_log", path, identity),
        )?;
        owner.serial_log = Some(log.try_clone()?);
        let empty = owner.failure_diagnostic();
        assert_eq!(empty["serial_bytes"], 0);
        assert_eq!(empty["serial_tail"], "");
        assert!(empty["export_publication"].is_null());
        log.write_all(&[b'a'; 9000])?;
        assert_eq!(owner.failure_diagnostic()["serial_tail"], "a".repeat(8192));
        assert_eq!(log.stream_position()?, 9000);
        log.write_all(b"\xffdone")?;
        drop(log);
        owner.build_source_generation = Some("generation-before-start".into());
        owner.publication_failure = json!("unpublished");
        owner.cpu_snapshot = Some(Err(anyhow::anyhow!("unavailable")));
        drop(owner);

        assert!(!path.exists());
        let session = read_json(&dir.path().join("target-session.json"))?;
        assert_eq!(
            session["build_source_generation"],
            "generation-before-start"
        );
        let diagnostic = &session["start_failure_diagnostic"];
        assert_eq!(diagnostic["run_id"], session["run_id"]);
        assert_eq!(diagnostic["role"], "diagnostic_fallback");
        assert_eq!(diagnostic["acceptance_eligible"], false);
        assert_eq!(diagnostic["release_proof"], false);
        assert_eq!(diagnostic["serial_bytes"], 9005);
        let text = diagnostic["serial_tail"].as_str().unwrap();
        assert_eq!(text.len(), 8192);
        assert!(text.ends_with("\u{fffd}done"));
        assert_eq!(diagnostic["export_publication"], "unpublished");
        assert!(diagnostic["cpu_snapshot"].is_null());
        assert_eq!(
            diagnostic["cpu_snapshot_error"],
            "QMP_REGISTER_SNAPSHOT_FAILED"
        );
        assert_eq!(
            session["blocking_reason"],
            "TARGET_START_ABORTED_BEFORE_COMMIT"
        );
        assert_eq!(
            session["start_failure_cleanup"]["acceptance_eligible"],
            true
        );
        assert!(!target_start_fast_path_acceptance_eligible(&session));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn target_start_failure_does_not_read_or_remove_replaced_serial() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("target-serial.log");
        let mut owner = TargetStartOwnership::establish(dir.path(), "replaced-serial")?;
        let (log, _) = super::super::target_runtime::prepare_target_log_file(
            &path,
            "serial_log",
            |path, identity| owner.record_identity("serial_log", path, identity),
        )?;
        owner.serial_log = Some(log);
        fs::rename(&path, dir.path().join("original.log"))?;
        fs::write(&path, b"replacement")?;
        drop(owner);
        let session = read_json(&dir.path().join("target-session.json"))?;
        let diagnostic = &session["start_failure_diagnostic"];
        assert!(diagnostic["serial_bytes"].is_null());
        assert!(diagnostic["serial_tail"].is_null());
        assert_eq!(
            session["start_failure_cleanup"]["acceptance_eligible"],
            false
        );
        assert_eq!(fs::read(path)?, b"replacement");
        Ok(())
    }

    #[test]
    fn target_start_ownership_preexisting_path_is_refused_and_preserved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let foreign = dir.path().join("target-serial.log");
        fs::write(&foreign, b"foreign serial").expect("foreign serial");

        let error = match TargetStartOwnership::establish_with_parent_cycle(
            dir.path(),
            "target-run-conflict",
            None,
        ) {
            Ok(mut ownership) => {
                ownership.disarm_cleanup();
                panic!("preexisting resource must be refused");
            }
            Err(error) => error,
        };

        assert!(
            error
                .to_string()
                .contains("TARGET_START_PREEXISTING_PATH_REFUSED")
        );
        assert_eq!(
            fs::read(&foreign).expect("foreign preserved"),
            b"foreign serial"
        );
        let owner = read_json(&dir.path().join("target-resource-owner.json"))
            .expect("typed refusal owner receipt");
        assert_eq!(
            owner.pointer("/failure_cleanup/blocking_reason"),
            Some(&json!("TARGET_START_PREEXISTING_PATH_REFUSED"))
        );
    }

    #[test]
    fn target_start_ownership_drop_writes_failure_session_and_exact_cleanup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log_path = dir.path().join("target-qemu-stdout.log");
        {
            let mut ownership = TargetStartOwnership::establish_with_parent_cycle(
                dir.path(),
                "target-run-drop",
                Some("development-cycle-drop".to_string()),
            )
            .expect("owner intent");
            let (file, _) = super::super::target_runtime::prepare_target_log_file(
                &log_path,
                "qemu_stdout",
                |path, identity| ownership.record_identity("qemu_stdout", path, identity),
            )
            .expect("owned log");
            drop(file);
        }

        assert!(!log_path.exists());
        let session =
            read_json(&dir.path().join("target-session.json")).expect("failure session receipt");
        let owner = read_json(&dir.path().join("target-resource-owner.json"))
            .expect("failure owner receipt");
        assert_eq!(session["run_id"], "target-run-drop");
        assert_eq!(session["parent_cycle_id"], "development-cycle-drop");
        assert_eq!(
            session.pointer("/start_failure_cleanup/resources/0/removed"),
            Some(&json!(true))
        );
        assert_eq!(owner["owner_state"], "failed_start_cleaned");
        assert_eq!(owner["acceptance_eligible"], true);
        assert_eq!(
            owner.pointer("/failure_cleanup/process_start_identity"),
            Some(&json!("not_spawned:target-run-drop"))
        );
        // Reclaim never acts without a PID; a start that failed before any
        // spawn is closed by its own exact failure cleanup instead.
        let reclaim = reclaim_dead_target_owned_resources(&dir.path().join("target-session.json"))
            .expect("reclaim");
        assert_eq!(reclaim["acceptance_eligible"], false);
        assert_eq!(reclaim["blocking_reason"], "TARGET_RECLAIM_PID_MISSING");
        assert_eq!(
            session.pointer("/start_failure_cleanup/acceptance_eligible"),
            Some(&json!(true))
        );
        // dev-loop binds the session's cleanup to the owner record by value and
        // requires the owner checks below; the real failed start satisfies them.
        assert_eq!(session["start_failure_cleanup"], owner["failure_cleanup"]);
        for check in [
            "loaded",
            "run_id_matches",
            "session_digest_matches",
            "target_session_identity_matches",
            "owner_root_identity_matches",
        ] {
            assert_eq!(reclaim["owner_manifest"][check], true, "{check}");
        }
        assert!(
            session["start_failure_cleanup"]["resources"]
                .as_array()
                .is_some_and(|resources| resources
                    .iter()
                    .all(|resource| resource.get("path").and_then(Value::as_str).is_some()))
        );
    }

    #[test]
    fn target_stop_missing_resource_rejects_replaced_parent_identity() {
        let dir = tempfile::tempdir().expect("tempdir");
        let parent = dir.path().join("hotload");
        let displaced_parent = dir.path().join("hotload-displaced");
        fs::create_dir(&parent).expect("owned parent");
        let path = parent.join("host-mappable-ram.mem");
        let (file, identity) = super::super::target_runtime::create_target_owned_file_exclusive(
            &path,
            "host_mappable_ram",
        )
        .expect("owned RAM resource");
        let size = file.metadata().expect("RAM metadata").len();
        drop(file);
        let identity_digest = sha256_json(&identity);
        let owner_manifest = json!({
            "acceptance_eligible": true,
            "manifest": {
                "resources": [{
                    "kind": "host_mappable_ram",
                    "path": path_str(&path),
                    "creation_identity": identity,
                    "creation_identity_digest": identity_digest,
                    "size_bytes": size,
                }],
            },
        });
        fs::remove_file(&path).expect("resource already removed");
        fs::rename(&parent, &displaced_parent).expect("displace resource parent");
        fs::create_dir(&parent).expect("replacement resource parent");

        let cleanup = cleanup_target_owned_file(
            "host_mappable_ram",
            Some(path_str(&path).as_str()),
            &path,
            true,
            &owner_manifest,
        )
        .expect("typed cleanup refusal");

        assert_eq!(cleanup["existed_before"], false);
        assert_eq!(cleanup["missing_file_parent_identity_matches"], false);
        assert_eq!(cleanup["owner_manifest_verified"], false);
        assert_eq!(cleanup["acceptance_eligible"], false);
    }

    #[test]
    fn target_stop_tampered_endpoint_performs_zero_destructive_actions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let qmp = QmpEndpoint::create().expect("private QMP socket");
        let endpoint = qmp.describe();
        let listener = std::os::unix::net::UnixListener::bind(&endpoint).expect("listener");
        listener.set_nonblocking(true).expect("nonblocking");
        let (session_path, mut session, log_path) =
            live_owned_target_fixture(dir.path(), "/nonexistent/qmp.sock");
        let session_identity =
            super::super::target_runtime::target_owned_file_identity(&session_path)
                .expect("session identity");
        session["qmp"]["endpoint"] = json!(endpoint);
        replace_target_owned_json_exact(&session_path, &session_identity, &session)
            .expect("tamper session in place");
        let artifact_dir = dir.path().join("stop-artifacts");

        run_target_stop(&TargetStopArgs {
            target: session_path,
            artifact_dir: artifact_dir.clone(),
            strict: false,
        })
        .expect("typed no-action closeout");

        let closeout = read_json(&artifact_dir.join("target-closeout.json")).expect("closeout");
        let receipt = &closeout["shutdown_receipt"];
        assert_eq!(receipt["qmp_connect_attempted"], false);
        assert_eq!(receipt["qmp_quit_attempted"], false);
        assert_eq!(receipt["cleanup_attempted"], false);
        assert_eq!(
            receipt["blocking_reason"],
            "TARGET_DESTRUCTIVE_AUTHORIZATION_INVALID"
        );
        assert!(log_path.is_file());
        assert!(matches!(
            listener.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn target_stop_replaced_owner_manifest_inode_performs_zero_destructive_actions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let qmp = QmpEndpoint::create().expect("private QMP socket");
        let endpoint = qmp.describe();
        let listener = std::os::unix::net::UnixListener::bind(&endpoint).expect("listener");
        listener.set_nonblocking(true).expect("nonblocking");
        let (session_path, _, log_path) = live_owned_target_fixture(dir.path(), &endpoint);
        let owner_path = dir.path().join("target-resource-owner.json");
        let owner = read_json(&owner_path).expect("owner receipt");
        // While it is open, its inode number cannot be used again.
        let original = fs::File::open(&owner_path).expect("original owner");
        fs::remove_file(&owner_path).expect("replace owner inode");
        write_json_create_new(&owner_path, &owner).expect("foreign owner replacement");
        drop(original);
        let artifact_dir = dir.path().join("stop-artifacts");

        run_target_stop(&TargetStopArgs {
            target: session_path,
            artifact_dir: artifact_dir.clone(),
            strict: false,
        })
        .expect("typed no-action closeout");

        let closeout = read_json(&artifact_dir.join("target-closeout.json")).expect("closeout");
        let receipt = &closeout["shutdown_receipt"];
        assert_eq!(receipt["qmp_connect_attempted"], false);
        assert_eq!(receipt["cleanup_attempted"], false);
        assert!(log_path.is_file());
        assert!(matches!(
            listener.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    }
}

#[cfg(test)]
mod target_start_failure_record_tests {
    use super::*;

    #[test]
    fn target_start_failure_keeps_the_raw_image_step_record_and_cause_chain() {
        let tool_dir = Path::new("/toolchain/lib/rustlib/aarch64-apple-darwin/bin");
        // The real build path: the step fails inside build_boot_image, which
        // the target build wraps in its profile context.
        let error = crate::cmd::build::aarch64_raw_kernel_image_step_unavailable_for_test(tool_dir)
            .context("build boot image for autogenesis profile qemu-aarch64-virt");

        assert_eq!(
            persistent_target_typed_start_failure(&error),
            Some(crate::cmd::build::AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE)
        );
        let chain = persistent_target_error_chain(&error);
        assert_eq!(
            chain[0],
            "build boot image for autogenesis profile qemu-aarch64-virt"
        );
        assert_eq!(
            chain[1],
            crate::cmd::build::AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE
        );
        assert!(chain[2].as_str().is_some_and(|cause| {
            cause.starts_with("objcopy_missing: ") && cause.contains(&path_str(tool_dir))
        }));
        // The rendered error keeps every cause, not only the top context.
        let rendered = format!("{error:#}");
        assert!(rendered.contains("AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE"));
        assert!(rendered.contains("objcopy_missing"));

        let record = persistent_target_raw_kernel_image_step_failure_record(&error);
        assert_eq!(
            record["schema"],
            crate::cmd::build::AARCH64_RAW_KERNEL_IMAGE_STEP_SCHEMA
        );
        assert_eq!(
            record["blocking_reason"],
            crate::cmd::build::AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE
        );
        assert_eq!(record["tool_resolution"]["failure"], "objcopy_missing");
        assert_eq!(record["tool_resolution"]["path_lookup"], false);
        assert_eq!(record["tool_execution"], Value::Null);
        assert_eq!(record["error_chain"][0], chain[2]);

        // Another start failure keeps the generic classification and no step record.
        let other = anyhow::anyhow!("spawn failed").context("spawn persistent QEMU target");
        assert_eq!(persistent_target_typed_start_failure(&other), None);
        assert_eq!(
            persistent_target_raw_kernel_image_step_failure_record(&other),
            Value::Null
        );
        assert_eq!(
            persistent_target_error_chain(&other),
            json!(["spawn persistent QEMU target", "spawn failed"])
        );
    }
}
