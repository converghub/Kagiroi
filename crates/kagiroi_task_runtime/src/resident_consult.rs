//! One read-only build-identity consultation in a resident Task. The evidence
//! sent outside the Task has a closed vocabulary and contains no paths or logs.
use super::*;

pub const MAX_WALL_MS: u64 = 120_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConsultInput {
    pub boot_id: String,
    pub attempt_id: String,
    pub expected_build_sha256: String,
    pub observed_build_sha256: Option<String>,
    pub input_sha256: String,
}

fn attempt_valid(boot: &str, attempt: &str) -> bool {
    [boot, attempt]
        .iter()
        .all(|id| matches!(id.len(), 32 | 64) && lower_hex(id))
}

impl ConsultInput {
    pub(super) fn valid(&self) -> bool {
        attempt_valid(&self.boot_id, &self.attempt_id)
            && sha256_hex(&self.expected_build_sha256)
            && sha256_hex(&self.input_sha256)
            && self
                .observed_build_sha256
                .as_deref()
                .is_none_or(|seen| sha256_hex(seen) && seen != self.expected_build_sha256)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Measurement {
    ReadBootImageId,
    ReadInstalledBuildId,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Advice {
    pub session_id: String,
    pub hypothesis: String,
    pub measurement: Measurement,
    pub expected_result: String,
    pub uncertainty: String,
}

impl Advice {
    pub(super) fn valid(&self) -> bool {
        self.session_id.len() == 36
            && self.session_id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
            && [&self.hypothesis, &self.expected_result, &self.uncertainty]
                .iter()
                .all(|s| prose_valid(s, 512))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MeasurementReport {
    pub consult_operation_id: String,
    pub consult_input_sha256: String,
    pub input_sha256: String,
    pub boot_id: String,
    pub attempt_id: String,
    pub reason: String,
    pub measurement: Measurement,
    pub observed_sha256: String,
}

impl MeasurementReport {
    pub(super) fn valid(&self) -> bool {
        operation_id_valid(&self.consult_operation_id)
            && [
                &self.consult_input_sha256,
                &self.input_sha256,
                &self.observed_sha256,
            ]
            .iter()
            .all(|hash| sha256_hex(hash))
            && attempt_valid(&self.boot_id, &self.attempt_id)
            && prose_valid(&self.reason, 512)
    }
}

/// Used both at admission and on strict replay. Concurrent requests share
/// the existing Task ledger CAS. Retries with the same key precede this check.
pub(super) fn admits(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    input: &OperationInputV1,
) -> bool {
    let kind = input.kind();
    if !matches!(
        kind,
        OperationKindV1::Consult
            | OperationKindV1::ConsultCodex
            | OperationKindV1::ReportMeasurement
    ) {
        return true;
    }
    let is_ask = |k| matches!(k, OperationKindV1::Consult | OperationKindV1::ConsultCodex);
    if state
        .operations
        .iter()
        .any(|entry| entry.operation == kind || is_ask(entry.operation) && is_ask(kind))
    {
        return false;
    }
    let OperationInputV1::ReportMeasurement(report) = input else {
        return true;
    };
    let Some(entry) = state.operation(&report.consult_operation_id) else {
        return false;
    };
    let Some(accepted) = accepted_event(task, entry) else {
        return false;
    };
    let Ok(OperationInputV1::Consult(request) | OperationInputV1::ConsultCodex(request)) =
        accepted_input(task, entry)
    else {
        return false;
    };
    entry.input_sha256 == report.consult_input_sha256
        && request.input_sha256 == report.input_sha256
        && accepted.workspace_revision == Some(state.workspace_revision)
        && entry.state == OperationStateV1::Succeeded
        && matches!(operation_view(task, entry).result, Some(OperationResultV1::Advice { advice, .. })
            if advice.measurement == report.measurement)
}

/// A verified, mounted work image is mandatory before starting the SDK.
/// Its ordinary credentials remain owned by Claude. Seatbelt confines the
/// binary's new files, including its temporary files and logs, to this run.
fn persist_checkpoint(
    root: &Path,
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    op: &str,
    request: &ConsultInput,
    last: &str,
    next: &str,
    pending: bool,
) -> Result<(), TaskError> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let state = task
        .external
        .as_ref()
        .ok_or_else(|| refused("consult_task_missing"))?;
    let bundle = candidate::checkpoint_bundle(store, task, state)
        .map_err(|_| refused("consult_candidate_unreadable"))?;
    if bundle.len() > 180 * 1024 {
        return Err(refused("consult_checkpoint_capacity_wait"));
    }
    let mut update = json!({"task_id":task.task_id,"source_commit":task.request.source.commit,
        "input_sha256":request.input_sha256,"purpose":"identify_booted_build",
        "boot_id":request.boot_id,"attempt_id":request.attempt_id,"grant_epoch":state.grant_epoch,
        "ledger_sequence":task.sequence,"last_result":last,"next_action":next,"pending_operation":pending.then_some(op),
        "settled_operation":(!pending).then_some(op),
        "bundle_base64url":crate::presence::base64url_encode(&bundle)});
    let entry = state
        .operation(op)
        .ok_or_else(|| refused("consult_request_missing"))?;
    let view = operation_view(task, entry);
    let (OperationInputV1::Consult(original) | OperationInputV1::ConsultCodex(original)) =
        accepted_input(task, entry)?
    else {
        return Err(refused("consult_request_invalid"));
    };
    let mut consultation = json!({
        "operation_id":op, "request_id":view.request_id, "input_sha256":entry.input_sha256,
        "request_boot_id":original.boot_id, "request_attempt_id":original.attempt_id,
        "provider":entry.operation.as_str(),"local_fixture":null,"advice":null,
        "question":{"expected_build_sha256":original.expected_build_sha256,
            "observed_build_sha256":original.observed_build_sha256},
    });
    if let Some(OperationResultV1::Advice {
        advice,
        local_fixture,
        ..
    }) = view.result
    {
        consultation["local_fixture"] = json!(local_fixture);
        consultation["advice"] = json!(advice);
    }
    update["consultation"] = consultation;
    let bridge = concat!(
        include_str!("../../../scripts/kagiroi_task_checkpoint.py"),
        "\n",
        include_str!("../../../scripts/kagiroi_fixed_task_storage.py"),
        "\n",
        "\nsync_from_ledger(Path(sys.argv[1]), Path(sys.argv[2]), json.load(sys.stdin), access)\n"
    );
    let mut child = Command::new("/usr/bin/python3")
        .args(["-IB", "-S", "-c", bridge])
        .arg(root)
        .arg(store.root())
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let body = serde_json::to_vec(&update).map_err(|_| refused("consult_checkpoint_invalid"))?;
    let sent = child
        .stdin
        .take()
        .ok_or_else(|| refused("consult_checkpoint_pipe"))?
        .write_all(&body);
    let status = child.wait()?;
    if sent.is_err() || !status.success() {
        return Err(refused("consult_checkpoint_unavailable"));
    }
    Ok(())
}

/// Repair an interrupted publication from the committed ledger on redelivery.
/// A measurement, once recorded, always takes precedence over its advice.
pub fn checkpoint_answer(
    root: &Path,
    store: &FileTaskStore,
    task_id: &str,
    consult_id: &str,
) -> Result<(), TaskError> {
    let task = store.load(task_id)?;
    let state = task
        .external
        .as_ref()
        .ok_or_else(|| refused("consult_task_missing"))?;
    let entry = state
        .operation(consult_id)
        .ok_or_else(|| refused("consult_request_missing"))?;
    if entry.state != OperationStateV1::Succeeded
        || accepted_event(&task, entry).and_then(|event| event.workspace_revision)
            != Some(state.workspace_revision)
    {
        return Err(refused("consult_answer_stale"));
    }
    if let Some(report) = state.operations.iter().find(|op| {
        op.operation == OperationKindV1::ReportMeasurement
            && op.state == OperationStateV1::Succeeded
    }) {
        return checkpoint_measurement(root, store, task_id, &report.operation_id);
    }
    let (OperationInputV1::Consult(request) | OperationInputV1::ConsultCodex(request)) =
        accepted_input(&task, entry)?
    else {
        return Err(refused("consult_request_invalid"));
    };
    let Some(OperationResultV1::Advice { advice, .. }) = operation_view(&task, entry).result else {
        return Err(refused("consult_answer_missing"));
    };
    let next = match advice.measurement {
        Measurement::ReadBootImageId => "read_boot_image_id",
        Measurement::ReadInstalledBuildId => "read_installed_build_id",
    };
    persist_checkpoint(
        root,
        store,
        &task,
        consult_id,
        &request,
        "consultation_answer_saved",
        next,
        false,
    )
}

/// Publish the completed measurement before the HTTP acknowledgement. A
/// lost acknowledgement can be retried without recording or executing it twice.
pub fn checkpoint_measurement(
    root: &Path,
    store: &FileTaskStore,
    task_id: &str,
    report_id: &str,
) -> Result<(), TaskError> {
    let task = store.load(task_id)?;
    let state = task
        .external
        .as_ref()
        .ok_or_else(|| refused("consult_task_missing"))?;
    let report_entry = state
        .operation(report_id)
        .ok_or_else(|| refused("measurement_missing"))?;
    let OperationInputV1::ReportMeasurement(report) = accepted_input(&task, report_entry)? else {
        return Err(refused("measurement_missing"));
    };
    let consult_entry = state
        .operation(&report.consult_operation_id)
        .ok_or_else(|| refused("consult_request_missing"))?;
    let (OperationInputV1::Consult(mut request) | OperationInputV1::ConsultCodex(mut request)) =
        accepted_input(&task, consult_entry)?
    else {
        return Err(refused("consult_request_invalid"));
    };
    if report_entry.state != OperationStateV1::Succeeded
        || accepted_event(&task, report_entry).and_then(|a| a.workspace_revision)
            != Some(state.workspace_revision)
    {
        return Err(refused("measurement_revision_changed"));
    }
    request.boot_id = report.boot_id;
    request.attempt_id = report.attempt_id;
    persist_checkpoint(
        root,
        store,
        &task,
        &consult_entry.operation_id,
        &request,
        &format!("reported_build_id {}", report.observed_sha256),
        "review_reported_measurement",
        false,
    )
}

/// When a consultation that starts at `now` ends at the latest: its own
/// bound within its deadline, the Task's expiry and wall budget and its
/// subject's grant.
pub(super) fn ends_at(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
    accepted: &ResidentOperationAcceptedV1,
    now: u64,
) -> u64 {
    let TaskWorkV1::ExternalResident {
        expires_at_unix_ms, ..
    } = task.request.work
    else {
        return now;
    };
    let wall = state
        .usage
        .remaining_ms(task.request.budget.max_wall_time_ms)
        .min(MAX_WALL_MS);
    state
        .residents
        .iter()
        .find(|r| r.subject_id == entry.subject_id)
        .map_or(0, |r| r.expires_at_unix_ms)
        .min(expires_at_unix_ms)
        .min(accepted.deadline_unix_ms)
        .min(now.saturating_add(wall))
}

pub(super) fn dispatch(
    store: &FileTaskStore,
    dir: &Path,
    task: &TaskSnapshotV1,
    entry: &OperationEntryV1,
    config: &crate::runner::RunnerConfig,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<crate::runner::DispatchOutcome, TaskError> {
    use crate::runner::{DispatchOutcome, NotStarted};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    let id = &task.task_id;
    let op = &entry.operation_id;
    let close = |why: &str| run::close_unstarted(store, id, op, why).map(DispatchOutcome::Finished);
    let accepted = accepted_event(task, entry).ok_or_else(|| refused("consult_request_missing"))?;
    let (OperationInputV1::Consult(request) | OperationInputV1::ConsultCodex(request)) =
        accepted_input(task, entry)?
    else {
        return Err(refused("consult_request_invalid"));
    };
    let state = task
        .external
        .as_ref()
        .ok_or_else(|| refused("consult_task_missing"))?;
    let now = now_unix_ms();
    if let Some(reason) = start_hold(task, state, entry, accepted)
        .or_else(|| run::clock_hold(task, state, entry, accepted, now))
    {
        return close(reason);
    }
    let expires = ends_at(task, state, entry, accepted, now);
    let allowance = expires.saturating_sub(now).min(MAX_WALL_MS);
    if allowance == 0 {
        return close("consult_deadline_passed");
    }
    if run::generation_hold(config, allowance, now) {
        return Ok(DispatchOutcome::NotStarted(NotStarted::GenerationLifetime));
    }
    if stop.load(Ordering::SeqCst) {
        return Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown));
    }
    let Some(root) = config.consult_storage_root.as_deref() else {
        return close("consult_fixed_storage_unavailable");
    };
    let probe = concat!(
        include_str!("../../../scripts/kagiroi_fixed_task_storage.py"),
        "\nimages = inspect(Path(sys.argv[1]))['images']",
        "\nrequire_area(Path(images['work']['mount_point']), Path(sys.argv[2]))",
        "\nprint(json.dumps(images['recovery']['mount_point']))\n"
    );
    let mounted = std::process::Command::new("/usr/bin/python3")
        .args(["-IB", "-S", "-c", probe])
        .arg(root)
        .arg(store.root())
        .env_clear()
        .output()?;
    let Ok(recovery) = serde_json::from_slice::<PathBuf>(&mounted.stdout) else {
        return close("consult_fixed_storage_unavailable");
    };
    if !mounted.status.success() {
        return close("consult_fixed_storage_unavailable");
    }
    // The images enforce capacity. The existing ledger arbitrates competing
    // Tasks and holds a reservation when the provider outcome is unknown.
    let budget = crate::storage::StorageBudget {
        min_free_bytes: 1 << 20,
        slot_scratch_bytes: 2 << 20,
    };
    let restore = recovery.join("checkpoints").join(id);
    let (_, lease) = crate::reservation::reserve(
        store,
        &crate::reservation::Request {
            task_id: id,
            roots: &[("task_state", store.root()), ("task_recovery", &recovery)],
            resources: &[("task_state", dir), ("task_checkpoint", &restore)],
            budget: &budget,
            lifetime_ms: allowance + 60_000,
        },
    )?;
    let Some(lease) = lease else {
        return Ok(DispatchOutcome::NotStarted(NotStarted::StorageNotAdmitted(
            task.clone(),
        )));
    };
    let outcome = (|| {
        if persist_checkpoint(
            root,
            store,
            task,
            op,
            &request,
            "consultation_accepted",
            "dispatch_read_only_consultation",
            false,
        )
        .is_err()
        {
            return close("consult_checkpoint_unavailable");
        }

        // A per-attempt directory is never shared with candidates or guest files.
        let run_id = run::run_id(op);
        let work = dir.join(&run_id);
        use std::os::unix::fs::DirBuilderExt;
        if std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&work)
            .is_err()
        {
            return close("consult_work_directory_unavailable");
        }
        let deadline = Instant::now()
            + Duration::from_millis(expires.saturating_sub(now_unix_ms()).min(allowance));
        let request_path = work.join("request.json");
        let cwd = work
            .to_str()
            .ok_or_else(|| refused("consult_path_invalid"))?;
        let mut packet = json!({"expected":request.expected_build_sha256,
        "observed":request.observed_build_sha256,"deadline_ms":expires});
        let codex = entry.operation == OperationKindV1::ConsultCodex;
        let (argv, env) = if codex {
            let Ok(install) = crate::codex::installation() else {
                return close("consult_codex_unavailable");
            };
            let driver = work.join("codex-consult.py");
            crate::domain::write_new(&driver, include_bytes!("codex_consult.py"))?;
            packet["codex_executable"] = json!(install.executable);
            (
                vec![
                    "/usr/bin/python3".into(),
                    "-IB".into(),
                    "-S".into(),
                    driver.display().to_string(),
                    request_path.display().to_string(),
                ],
                vec![
                    ("HOME".into(), install.home.display().to_string()),
                    ("PATH".into(), "/usr/bin:/bin".into()),
                    ("TMPDIR".into(), cwd.into()),
                ],
            )
        } else {
            let Ok(install) = config.claude.resolve() else {
                return close("consult_pinned_provider_unavailable");
            };
            packet["schema"] = json!("kagiroi.claude_consult.v1");
            packet["claude_executable"] = json!(install.claude);
            packet["api_key_file"] = json!(install.api_key_file);
            let profile = r#"(version 1)(allow default)(deny file-write*)(allow file-write* (subpath (param "WORK")))(allow file-write-data (literal "/dev/null"))"#;
            (
                vec![
                    "/usr/bin/sandbox-exec".into(),
                    "-D".into(),
                    format!("WORK={cwd}"),
                    "-p".into(),
                    profile.into(),
                    install.node.display().to_string(),
                    install.sidecar.display().to_string(),
                    "consult".into(),
                    request_path.display().to_string(),
                ],
                crate::claude::environment(&install, cwd)?,
            )
        };
        crate::domain::write_new(
            &request_path,
            &serde_json::to_vec(&packet).map_err(|_| refused("consult_input_invalid"))?,
        )?;
        let command = crate::cargo_domain::tree_supervised_command(
            argv,
            &work,
            env,
            &work.join("supervisor.json"),
            deadline,
            crate::cargo_domain::TreeLimits::default(),
        )?;
        // An interrupted host never re-dispatches Started. No marker is issued
        // until the authenticated SDK is ready and both owners are current.
        let started = start_operation(store, id, op, &run_id)
            .map_err(|_| refused("consult_start_conflict"))?;
        persist_checkpoint(
            root,
            store,
            &started,
            op,
            &request,
            "consultation_started",
            "reconcile_before_resending",
            true,
        )?;
        let permitted = std::cell::Cell::new(false);
        let check = || {
            if stop.load(Ordering::SeqCst) || now_unix_ms() >= expires {
                return true;
            }
            let Ok(current) = store.load(id) else {
                return true;
            };
            let Some(state) = current.external.as_ref() else {
                return true;
            };
            let Some(current_entry) = state.operation(op) else {
                return true;
            };
            if current_entry.state != OperationStateV1::Started
                || run::cancel_requested_for(&current, state, op)
                || start_hold(&current, state, current_entry, accepted).is_some()
            {
                return true;
            }
            if !permitted.get() && work.join("ready").is_file() {
                if crate::domain::write_new(&work.join("permit"), b"").is_err() {
                    return true;
                }
                permitted.set(true);
            }
            false
        };
        let receipt = crate::domain::execute_with_live(
            command,
            deadline,
            task.request.budget.max_output_bytes.min(8192),
            check,
            crate::cargo_domain::TREE_DOMAIN,
            None,
        );
        let response = receipt
            .as_ref()
            .ok()
            .filter(|r| r.child_reaped && r.outcome == "exited" && r.exit_code == Some(0))
            .and_then(|r| serde_json::from_slice::<Value>(&r.stdout).ok());
        let advice = response
            .as_ref()
            .and_then(|v| serde_json::from_value::<Advice>(v.get("advice")?.clone()).ok())
            .filter(Advice::valid);
        let (outcome, effect, reclaim, result) = if permitted.get()
            && !check()
            && let Some(advice) = advice
        {
            (
                OperationOutcomeV1::Succeeded,
                OperationEffectV1::None,
                ReclaimV1::Done,
                OperationResultV1::Advice {
                    local_fixture: !codex
                        && matches!(config.claude, crate::claude::InstallSource::Fixed(_)),
                    request_sha256: entry.input_sha256.clone(),
                    advice,
                },
            )
        } else if permitted.get() {
            (
                OperationOutcomeV1::Unknown,
                OperationEffectV1::Unknown,
                ReclaimV1::Pending,
                closed("consult_provider_outcome_unknown"),
            )
        } else {
            let reason = response
                .as_ref()
                .and_then(|v| v.get("not_sent")?.as_str())
                .filter(|s| event_kind_name(s))
                .unwrap_or("consult_not_sent");
            (
                OperationOutcomeV1::Failed,
                OperationEffectV1::None,
                ReclaimV1::Done,
                closed(reason),
            )
        };
        let reclaim = if reclaim == ReclaimV1::Done && std::fs::remove_dir_all(&work).is_err() {
            ReclaimV1::Failed
        } else {
            reclaim
        };
        let done = finish_operation(store, id, op, outcome, effect, reclaim, result, vec![])
            .map_err(|_| refused("consult_finish_conflict"))?;
        if outcome == OperationOutcomeV1::Succeeded {
            checkpoint_answer(root, store, id, op)?;
        } else if outcome != OperationOutcomeV1::Unknown {
            persist_checkpoint(
                root,
                store,
                &done,
                op,
                &request,
                "consultation_not_sent",
                "inspect_task_operation",
                false,
            )?;
        }
        Ok(DispatchOutcome::Finished(done))
    })();
    if let Ok(current) = store.load(id) {
        crate::reservation::finish(store, &lease, &current)?;
    }
    outcome
}
