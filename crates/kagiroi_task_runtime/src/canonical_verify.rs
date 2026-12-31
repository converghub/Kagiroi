//! The development-cycle profile's verification steps (see
//! [`crate::canonical`]).
//!
//! Order: a Task-owned lane at the base commit (parallel workspace helper);
//! the lane's own broker; the base commit's xtask built and sealed there by
//! that broker (`cargo build --package xtask --bin xtask`); the recorded diff
//! applied to the lane as data; the lane's tree checked against the verified
//! tree and its source generation read; the canonical DevelopmentCycleV1 run
//! by the sealed xtask with isolated candidate execution; its record checked;
//! the lane's tree checked again; the lane's lease released; the released
//! lane retired by the source's storage lifecycle (#148 stage 1b).
use super::{Run, git_oid, recorded_step, save, write_raw_attributes};
use crate::canonical::{self as c, Cycle};
use crate::canonical_reuse as reuse;
use crate::cargo_domain::{TREE_DOMAIN, tree_supervised_command};
use crate::domain::{CommandReceipt, regular, rejected};
use crate::maintenance_budget::MaintenanceBudget;
use crate::{ArtifactRefV1, TaskError, TaskEventV1};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[path = "canonical_admission.rs"]
mod admission;
#[path = "canonical_failure.rs"]
mod failure;

/// Broker scope of the cycle flight and of the build (the lane is its own
/// checkout).
const SCOPE: &str = "task-lane";
const MAX_RECORD_BYTES: u64 = 8 << 20;
/// A Task event lists at most 64 artifacts: the review lists the patch, the
/// diff, the summary, the cycle record and its timing report with one
/// verdict per gate, so a cycle with more gates is refused before any is
/// saved.
const MAX_GATES: usize = 48;

pub(super) struct Subject<'a> {
    pub source: &'a Path,
    pub lanes_root: &'a Path,
    pub commit: &'a str,
    pub format: &'a str,
    /// The recorded `proposal.diff`.
    pub patch: &'a str,
    pub verified_tree: &'a str,
    /// The digest of the dependency area this Task prepared from the base
    /// commit's Cargo.lock (and resolved before the agent).
    pub dependencies: &'a str,
}

/// Where the cycle's isolated gate lane records what it prepared (tree,
/// toolchain, dependency receipt), relative to the lane.
const GATE_LANE_RECORD: &str =
    "out/reactor/task-development-cycle/gate-plan/gate-executions/isolated-candidate-lane.json";
const GATE_LANE_SCHEMA: &str = "kagiroi.isolated_candidate_lane.v1";

pub(super) struct Outcome {
    pub record: Value,
    pub passed: bool,
    /// Not passed, and what runs outside the isolation (the boot check, the
    /// gates the lane cannot run) is all that is missing.
    pub boot_check_remaining: bool,
    /// The run the owner allowed: its gates used the host's own Cargo home,
    /// not the area this Task prepared.
    pub outside_isolation: bool,
}

/// Runs a lane command under the process-tree supervisor: its descendants
/// (cargo, rustc, the broker's children) are stopped and reaped with it on
/// cancellation, deadline or exit; `scan_roots` widens the escaped-descendant
/// scan beyond its cwd.
fn lane_step(
    run: &mut Run<'_>,
    step: &str,
    command: c::LaneCommand,
    scan_roots: &[&Path],
) -> Result<CommandReceipt, TaskError> {
    lane_step_with_artifacts(run, step, command, scan_roots, |_| Ok(Vec::new()))
}

fn lane_step_with_artifacts(
    run: &mut Run<'_>,
    step: &str,
    command: c::LaneCommand,
    scan_roots: &[&Path],
    collect: impl FnOnce(&CommandReceipt) -> Result<Vec<ArtifactRefV1>, TaskError>,
) -> Result<CommandReceipt, TaskError> {
    limited_lane_step(run, step, command, c::lane_limits(scan_roots), collect)
}

fn limited_lane_step(
    run: &mut Run<'_>,
    step: &str,
    mut command: c::LaneCommand,
    limits: crate::cargo_domain::TreeLimits,
    collect: impl FnOnce(&CommandReceipt) -> Result<Vec<ArtifactRefV1>, TaskError>,
) -> Result<CommandReceipt, TaskError> {
    // Checked before the command exists as a process (`c::account_cargo_bin`),
    // for every lane command, the host-RAM stages' included.
    if let Some(cargo_bin) = &run.lane_cargo_bin {
        c::use_cargo_bin(&mut command, cargo_bin)?;
    }
    let supervised = tree_supervised_command(
        command.argv,
        &command.cwd,
        command.env,
        &run.dir.join(format!("{step}.supervisor.json")),
        run.deadline,
        limits,
    )?;
    run.step_with_artifacts(step, supervised, TREE_DOMAIN, collect)
}

/// #195: whether a failed apply step is only the apply's own stop at the
/// maintenance budget's deadline, which leaves the retirement for later
/// instead of failing the verified Task. All of: the step failed on its
/// child's `timed_out`; the child's evidence was saved (`saved`: the receipt
/// the step kept after saving it, so ToolCompleted followed) and its end is
/// confirmed (started, reaped, and its supervisor's record confirms the
/// termination); the maintenance deadline is the one that stopped it (the
/// Task's own deadline is later and not reached); the Task is not cancelled.
/// Any other failure, a Task deadline, a cancellation or an unknown end, is
/// the step's failure as before.
fn stopped_at_maintenance_deadline(
    error: &TaskError,
    maintenance_deadline: std::time::Instant,
    task_deadline: std::time::Instant,
    now: std::time::Instant,
    cancelled: bool,
    saved: Option<&CommandReceipt>,
) -> bool {
    matches!(error, TaskError::Rejected(reason) if reason == "timed_out")
        && maintenance_deadline < task_deadline
        && now < task_deadline
        && !cancelled
        && saved.is_some_and(|receipt| {
            receipt.child_started
                && receipt.child_reaped
                && receipt.outcome == "timed_out"
                && receipt.supervisor.as_ref().is_some_and(|raw| {
                    crate::domain::supervisor_termination_confirmed(
                        raw,
                        crate::cargo_domain::TREE_SUPERVISOR_SCHEMA,
                        &json!(receipt.argv),
                    )
                })
        })
}

/// A lifecycle child of the retirement, as its step ended.
struct Retirement {
    receipt: CommandReceipt,
    /// The supervisor stopped the apply at the maintenance budget's deadline
    /// after it had started removing; see [`retirement_step`].
    stopped_at_maintenance_deadline: bool,
    /// On [`crate::maintenance_budget::clock_ns`]: just before the step
    /// started, and when its child's end was confirmed (its receipt, with the
    /// child reaped, reached the runtime).
    step_started_ns: Option<u64>,
    exit_confirmed_ns: Option<u64>,
}

fn retirement_step(
    run: &mut Run<'_>,
    step: &str,
    mut command: c::LaneCommand,
    budget: &MaintenanceBudget,
    apply: bool,
) -> Result<Retirement, TaskError> {
    // #160 E11a review 9 (§20.6): a test that checks the stop at the
    // maintenance deadline gives the apply its deadline from its own start.
    #[cfg(test)]
    let apply_budget = apply.then(retire_tests::apply_budget).flatten();
    #[cfg(test)]
    let budget = apply_budget.as_ref().unwrap_or(budget);
    let (bytes, entries) = budget.reserve_child()?;
    let seconds = budget.child_seconds()?;
    for (flag, value) in [
        ("--max-hash-bytes", bytes),
        ("--max-directory-entries", entries),
        ("--max-seconds", seconds),
    ] {
        command.argv.push(flag.into());
        command.argv.push(value.to_string());
    }
    budget.check_effect()?;
    let original_deadline = run.deadline;
    run.deadline = run.deadline.min(budget.deadline());
    let task_dir = run.dir.clone();
    let step_started_ns = crate::maintenance_budget::clock_ns();
    // The receipt once its evidence is saved: ToolCompleted is appended
    // right after, so a step that still fails after this point failed on the
    // child's outcome, with its end and its evidence recorded.
    let mut saved: Option<(CommandReceipt, Option<u64>)> = None;
    let result = lane_step_with_artifacts(run, step, command, &[], |receipt| {
        let exit_confirmed_ns = crate::maintenance_budget::clock_ns();
        let refs =
            collect_retirement_artifacts(&task_dir, receipt, apply, &budget.evidence_reserve())?;
        saved = Some((receipt.clone(), exit_confirmed_ns));
        Ok(refs)
    });
    run.deadline = original_deadline;
    let receipt = match result {
        Ok(receipt) => receipt,
        Err(error)
            if apply
                && stopped_at_maintenance_deadline(
                    &error,
                    budget.deadline(),
                    original_deadline,
                    std::time::Instant::now(),
                    run.cancelled(),
                    saved.as_ref().map(|(receipt, _)| receipt),
                ) =>
        {
            let (receipt, exit_confirmed_ns) = saved.take().unwrap();
            return Ok(Retirement {
                receipt,
                stopped_at_maintenance_deadline: true,
                step_started_ns,
                exit_confirmed_ns,
            });
        }
        Err(error) => return Err(error),
    };
    Ok(Retirement {
        receipt,
        stopped_at_maintenance_deadline: false,
        step_started_ns,
        exit_confirmed_ns: saved.and_then(|(_, at)| at),
    })
}

pub(super) fn verify(run: &mut Run<'_>, subject: &Subject<'_>) -> Result<Outcome, TaskError> {
    // #452: each run of a resident's verification has its own lane, and its
    // home in the Task's directory before the lane exists.
    let resident = run.local.as_ref().and_then(|local| local.lane.clone());
    let name = match &resident {
        Some(lane_run) => lane_run.name(run.id),
        None => c::lane_name(run.id),
    };
    let owner = format!("kagiroi-task:{}", run.id);
    // Every lane command is scanned only in what this Task owns: its own
    // directory while the lane does not exist yet, then its lane. The shared
    // source repository and lanes root hold other Tasks' and lanes' processes,
    // which a cwd scan there would claim (and stop) as escaped descendants.
    let task_dir =
        std::fs::canonicalize(&run.dir).map_err(|_| rejected("task_directory_unresolved"))?;
    let Some(lane_run) = resident else {
        let LaneEnd {
            lane,
            result,
            release,
            placement,
            entry_placement,
        } = lane_work(run, subject, &name, &owner, &task_dir)?;
        let mut outcome = result?;
        let release = release?;
        outcome.record["lane"]["name"] = json!(name);
        outcome.record["lane"]["workspace"] = json!(lane);
        outcome.record["lane"]["lease_owner"] = json!(owner);
        outcome.record["lane"]["lease"] = json!(release);
        outcome.record["lane"]["placement_retire"] = placement?;
        outcome.record["lane"]["broker_entry_retire"] = entry_placement;
        // A verified lane is not kept: once its lease is released the source's
        // storage lifecycle retires it (#148 stage 1b). A lane that stopped the
        // cycle stays for diagnosis.
        outcome.record["lane"]["retire"] = if release == "released" {
            retire(run, subject, &lane, &owner, &task_dir, &outcome.record)?
        } else {
            json!({"status": "kept", "reason": "lease_not_released"})
        };
        return Ok(outcome);
    };
    // #452: a resident's lane is never kept for diagnosis (its run's files
    // are published). Whatever the lane did, the run freezes in the lane's
    // home what its retirement needs and, once the lease is released,
    // retires it there by the Task-lane maintenance: an intent before every
    // child, its records durable, a stop at any point continued by the next
    // pass. The journal of the run is in memory, so the lane is never
    // removed on its strength alone.
    let lane = subject.lanes_root.join(&name);
    let home = resident_lane::prepare(&lane_run, run.id, &lane, subject.lanes_root, &owner)?;
    let _home_owner = crate::domain::run_lock(&home)?;
    resident_lane::checkpoint(run, &home, &lane_run)?;
    run.resident_lane_home = Some(home.clone());
    let ended = lane_work(run, subject, &name, &owner, &task_dir);
    run.resident_lane_home = None;
    let released =
        matches!(&ended, Ok(end) if matches!(&end.release, Ok(lease) if lease == "released"));
    let lane_end =
        resident_lane::freeze_and_retire(run, &home, &lane_run, subject.lanes_root, released);
    if let Some(local) = &run.local {
        *local.lane_end.borrow_mut() = Some(lane_end.clone());
    }
    let LaneEnd {
        lane,
        result,
        release,
        placement,
        entry_placement,
    } = ended?;
    let mut outcome = result?;
    let release = release?;
    outcome.record["lane"]["name"] = json!(name);
    outcome.record["lane"]["workspace"] = json!(lane);
    outcome.record["lane"]["lease_owner"] = json!(owner);
    outcome.record["lane"]["lease"] = json!(release);
    outcome.record["lane"]["placement_retire"] = placement?;
    outcome.record["lane"]["broker_entry_retire"] = entry_placement;
    outcome.record["lane"]["home"] = lane_end["home"].clone();
    outcome.record["lane"]["record"] = lane_end["record"].clone();
    outcome.record["lane"]["retire"] = lane_end["retire"].clone();
    Ok(outcome)
}

/// What the lane did: the cycle's result, the release of its lease, and the
/// retirement of what was placed in it.
struct LaneEnd {
    lane: PathBuf,
    result: Result<Outcome, TaskError>,
    release: Result<String, TaskError>,
    placement: Result<Value, TaskError>,
    entry_placement: Value,
}

/// The Task-owned lane at the base commit, the cycle in it, then the release
/// of its lease and the retirement of what was placed in it.
fn lane_work(
    run: &mut Run<'_>,
    subject: &Subject<'_>,
    name: &str,
    owner: &str,
    task_dir: &Path,
) -> Result<LaneEnd, TaskError> {
    let created = lane_step(
        run,
        "lane-create",
        c::helper_create(
            subject.source,
            subject.lanes_root,
            name,
            subject.commit,
            owner,
            outside_isolation(run),
            task_dir,
        )?,
        &[],
    )?;
    if created.exit_code != Some(0) {
        return Err(rejected(format!(
            "lane_create_failed:{}",
            c::helper_refusal(&created.stdout)
        )));
    }
    let lane = c::created_lane(
        &created.stdout,
        subject.lanes_root,
        name,
        subject.commit,
        owner,
    )?;
    // The lane is this run's area from here on: the ledger registers it with
    // the run that owns it before anything is built in it (#160).
    let result = run
        .observe("lane_created", Some(&lane))
        .and_then(|()| in_lane(run, subject, &lane));
    // The lease is released whatever the result. A Task that can no longer
    // take a step (cancelled, out of time) leaves it to expire at its TTL,
    // after which the helper permits a reclaim plan.
    let release = if run.check_active().is_ok() {
        c::helper_release(subject.source, subject.lanes_root, name, owner, &lane)
            .and_then(|command| lane_step(run, "lane-release", command, &[]))
            .map(|receipt| {
                if receipt.exit_code == Some(0) {
                    "released".to_string()
                } else {
                    format!("refused:{}", c::helper_refusal(&receipt.stdout))
                }
            })
    } else {
        Ok("expires_at_ttl".to_string())
    };
    // #195 PR2c: a lane whose xtask was placed from the origin store gives its
    // pin back once its lease is released, whether the verification passed or
    // not and whether or not the lane itself can be retired below (a lane that
    // stopped the cycle stays for diagnosis, its pin does not); the origin is
    // then collectable by the lifecycle.
    // #195 A: the placed standard entry gives its pin back with the lease.
    let entry_placement = match &release {
        Ok(released)
            if released == "released"
                && std::fs::symlink_metadata(
                    lane.join(kagiroi_broker::prebuilt::broker_entry::RECORD),
                )
                .is_ok() =>
        {
            match kagiroi_broker::prebuilt::broker_entry::retire(&lane) {
                Ok(retired) => json!({"status": "retired", "entry_removed": retired.entry_removed,
                    "lock_removed": retired.lock_removed, "pin_released": retired.pin_released}),
                Err(error) => json!({"status": "kept", "reason": error.reason()}),
            }
        }
        _ => json!({"status": "not_placed"}),
    };
    let placement = match &release {
        Ok(released) if released == "released" => {
            if std::fs::symlink_metadata(lane.join(c::PLACEMENT_POINTER)).is_ok() {
                retire_placement(run, subject, &lane, owner, task_dir)
            } else {
                Ok(json!({"status": "not_placed"}))
            }
        }
        _ => Ok(json!({"status": "kept", "reason": "lease_not_released"})),
    };
    Ok(LaneEnd {
        lane,
        result,
        release,
        placement,
        entry_placement,
    })
}

/// Retires the placement in the Task's released lane (#195 PR2c) through the
/// source's storage lifecycle: a plan of this lane's placement alone, read
/// back and bound by its digest, then its apply, which removes the placed
/// executable (its own inode only) and the pointer and releases the pin when
/// it is still exactly this placement's. The plan and the apply journal are
/// saved as Task artifacts. A placement that is not retired is kept with the
/// reason (its pin then keeps the origin from being collected).
fn retire_placement(
    run: &mut Run<'_>,
    subject: &Subject<'_>,
    lane: &Path,
    owner: &str,
    task_dir: &Path,
) -> Result<Value, TaskError> {
    if !subject.source.join(c::LIFECYCLE).is_file() {
        return Ok(json!({"status": "kept", "reason": "storage_lifecycle_helper_missing"}));
    }
    let saved_dir = task_dir.to_path_buf();
    let planned = lane_step_with_artifacts(
        run,
        "lane-placement-retire-plan",
        c::placement_plan(
            subject.source,
            subject.lanes_root,
            lane,
            owner,
            task_dir,
            &task_dir.join(c::PLACEMENT_PLAN_DIR),
        )?,
        &[],
        |receipt| {
            saved_copy(
                &saved_dir,
                receipt,
                c::PLACEMENT_PLAN_DIR,
                "plan.json",
                "lane-placement-retire-plan.json",
            )
        },
    )?;
    if planned.exit_code != Some(0) {
        return Ok(
            json!({"status": "kept", "reason": format!("plan_refused:{}", c::helper_refusal(&planned.stdout))}),
        );
    }
    let plan_path = task_dir.join(c::PLACEMENT_PLAN_DIR).join("plan.json");
    let bytes = regular(&plan_path, MAX_RECORD_BYTES)?;
    let digest = crate::sha256(&bytes);
    if c::printed_plan_sha256(&planned.stdout).as_deref() != Some(digest.as_str()) {
        return Ok(json!({"status": "kept", "reason": "plan_digest_mismatch"}));
    }
    let plan: Value = serde_json::from_slice(&bytes).map_err(|_| rejected("plan_unreadable"))?;
    let actions = plan["actions"].as_array().cloned().unwrap_or_default();
    if !(actions.len() == 1
        && actions[0]["kind"] == "xtask_placement_retire"
        && actions[0]["path"].as_str() == lane.to_str())
    {
        let reason = plan["keeps"][0]["reason"]
            .as_str()
            .unwrap_or("plan_retires_nothing")
            .chars()
            .take(256)
            .collect::<String>();
        return Ok(json!({"status": "kept", "reason": reason, "plan_sha256": digest}));
    }
    let applied = lane_step_with_artifacts(
        run,
        "lane-placement-retire",
        c::placement_apply(
            subject.source,
            &plan_path,
            &digest,
            task_dir,
            &task_dir.join(c::PLACEMENT_APPLY_DIR),
        )?,
        &[],
        |receipt| {
            saved_copy(
                &saved_dir,
                receipt,
                c::PLACEMENT_APPLY_DIR,
                "journal.jsonl",
                "lane-placement-retire-journal.jsonl",
            )
        },
    )?;
    if applied.exit_code != Some(0) {
        return Ok(
            json!({"status": "kept", "reason": format!("apply_refused:{}", c::helper_refusal(&applied.stdout)), "plan_sha256": digest}),
        );
    }
    let journal = regular(
        &task_dir.join(c::PLACEMENT_APPLY_DIR).join("journal.jsonl"),
        MAX_RECORD_BYTES,
    )?;
    let entries: Vec<Value> = String::from_utf8_lossy(&journal)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    Ok(
        match entries.iter().find(|entry| entry["phase"] == "done") {
            Some(done) => json!({
                "status": "retired", "plan_sha256": digest, "key": done["key"],
                "binary_removed": done["binary_removed"], "pointer_removed": done["pointer_removed"],
                "pin_released": done["pin_released"],
            }),
            None => json!({
                "status": "kept", "plan_sha256": digest,
                "reason": kept_reason(&journal).unwrap_or_else(|| "apply_kept".into()),
            }),
        },
    )
}

/// Saves one file a lifecycle step wrote under the Task's directory as a
/// Task artifact while the step is still active; absent when the child did
/// not start or wrote none.
fn saved_copy(
    task_dir: &Path,
    receipt: &CommandReceipt,
    directory: &str,
    file: &str,
    name: &str,
) -> Result<Vec<ArtifactRefV1>, TaskError> {
    let path = task_dir.join(directory).join(file);
    if !receipt.child_started || std::fs::symlink_metadata(&path).is_err() {
        return Ok(Vec::new());
    }
    let bytes = regular(&path, MAX_RECORD_BYTES)?;
    Ok(vec![save(task_dir, name, &bytes)?])
}

/// Retires the Task's released lane. The source's storage lifecycle plans
/// this lane alone from the Task's own copies of the cycle evidence (every
/// lane path they name is recorded with its digest, so no reference dangles
/// silently), then applies the plan bound by the digest of the file read back
/// here. The plan, result and journal are saved as Task artifacts. A lane that
/// is not retired is kept with the reason; the verification does not depend
/// on it.
fn retire(
    run: &mut Run<'_>,
    subject: &Subject<'_>,
    lane: &Path,
    owner: &str,
    task_dir: &Path,
    record: &Value,
) -> Result<Value, TaskError> {
    let budget = run.maintenance_budget();
    #[cfg(test)]
    retire_tests::arm_apply_budget();
    if !subject.source.join(c::LIFECYCLE).is_file() {
        return Ok(json!({"status": "kept", "reason": "storage_lifecycle_helper_missing"}));
    }
    // §32.4 (P1-1): a gate seed's claim holds the lane here too, before the
    // plan and again right before the apply child starts, by the same
    // judgement as the bounded passes (`lane_sweep::seed_claim_held`).
    if lane_sweep::seed_claim_held(lane) {
        return Ok(json!({"status": "kept", "reason": lane_sweep::GATE_SEED_CLAIM_PINNED}));
    }
    // run_task_with holds the run lock throughout verification. Reload before
    // each child intent, while no step is active: neither a later success nor
    // releasing the lease resolves an earlier unknown command termination.
    let required = match retirement_evidence(run, record, &budget) {
        Ok(required) => required,
        Err(reason) => return Ok(json!({"status": "kept", "reason": reason})),
    };
    let evidence: Vec<PathBuf> = required
        .iter()
        .map(|item| task_dir.join(&item.name))
        .collect();
    let planned = retirement_step(
        run,
        "lane-retire-plan",
        c::lifecycle_plan(
            subject.source,
            subject.lanes_root,
            lane,
            owner,
            &evidence,
            None,
            None,
            task_dir,
            &task_dir.join(c::RETIRE_PLAN_DIR),
        )?,
        &budget,
        false,
    )?;
    // This copy is already fsynced and referenced by lane-retire-plan's
    // ToolCompleted before the first destructive child can be started.
    let plan_path = task_dir.join("lane-retire-plan.json");
    let mut plan = if planned.receipt.exit_code == Some(0) {
        read_plan_bounded(
            &plan_path,
            &planned.receipt.stdout,
            lane,
            task_dir,
            &required,
            true,
            &budget,
        )
    } else {
        Err(format!(
            "plan_refused:{}",
            c::helper_refusal(&planned.receipt.stdout)
        ))
    };
    // The planner is an effect too. Its completion must be recorded and all
    // Task artifacts must still match their original references before apply.
    // Keep a valid plan as an artifact even when this second check holds it.
    if let Ok((_, _, kept @ None)) = &mut plan {
        if let Err(reason) = retirement_evidence(run, record, &budget) {
            *kept = Some(reason);
        }
    }
    #[cfg(test)]
    retire_tests::before_apply(run);
    // §32.4 (P1-1): the last check before the apply child; a claim made
    // since the plan keeps the lane (the plan stays saved as an artifact).
    if let Ok((_, _, kept @ None)) = &mut plan
        && lane_sweep::seed_claim_held(lane)
    {
        *kept = Some(lane_sweep::GATE_SEED_CLAIM_PINNED.into());
    }
    let applied: Option<Retirement> = match &plan {
        Ok((_, digest, None)) => Some(retirement_step(
            run,
            "lane-retire",
            c::lifecycle_apply(
                subject.source,
                &plan_path,
                digest,
                task_dir,
                &task_dir.join(c::RETIRE_APPLY_DIR),
            )?,
            &budget,
            true,
        )?),
        _ => None,
    };
    recorded_step(run, "lane-retire-record", || {
        retire_record(
            run,
            lane,
            plan,
            &planned,
            applied.as_ref(),
            &budget.evidence_reserve(),
        )
    })
}

/// Capture originals while the command's StepStarted is still active. Do
/// not confuse a missing result after interruption with a present but unreadable
/// result. Any mandatory read/save failure leaves that intent pending, holding
/// all originals even with zero failure retention or after reopening the store.
fn collect_retirement_artifacts(
    task_dir: &Path,
    receipt: &CommandReceipt,
    apply: bool,
    budget: &MaintenanceBudget,
) -> Result<Vec<ArtifactRefV1>, TaskError> {
    if !receipt.child_started {
        return Ok(Vec::new());
    }
    let successful = receipt.outcome == "exited" && receipt.exit_code == Some(0);
    let files: &[(&str, &str, bool)] = if apply {
        &[
            ("journal.jsonl", "lane-retire-journal.jsonl", true),
            ("result.json", "lane-retire-result.json", successful),
        ]
    } else {
        &[("plan.json", "lane-retire-plan.json", successful)]
    };
    let original_dir = task_dir.join(if apply {
        c::RETIRE_APPLY_DIR
    } else {
        c::RETIRE_PLAN_DIR
    });
    let mut refs = Vec::new();
    for (file, name, mandatory) in files {
        let path = original_dir.join(file);
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !*mandatory => continue,
            Err(error) => {
                return Err(rejected(format!(
                    "retirement_artifact_unavailable:{file}:{error}"
                )));
            }
            Ok(_) => {}
        }
        let bytes = budget
            .read(&path, MAX_RECORD_BYTES)
            .map_err(|error| rejected(format!("retirement_artifact_unreadable:{file}:{error}")))?;
        budget.hash_bytes(bytes.len() as u64)?;
        refs.push(save(task_dir, name, &bytes).map_err(|error| {
            rejected(format!("retirement_artifact_save_failed:{file}:{error}"))
        })?);
    }
    Ok(refs)
}

/// The cycle references must be the ones already persisted by cycle-record,
/// not new hashes of whatever files currently occupy those names. Check all
/// Task artifacts as well, including earlier command stdout/stderr. This is a
/// normal running Task; TaskCompleted is deliberately not an eligibility gate.
fn retirement_evidence(
    run: &Run<'_>,
    record: &Value,
    budget: &MaintenanceBudget,
) -> Result<Vec<ArtifactRefV1>, String> {
    let snapshot = run.load_own(budget).map_err(|error| error.to_string())?;
    if let Some(reason) = crate::closeout::retirement_hold(&snapshot) {
        return Err(reason);
    }
    let stored = super::artifact_refs(&snapshot).map_err(|error| error.to_string())?;
    for item in &stored {
        budget
            .verify_ref(&run.dir, item)
            .map_err(|error| format!("{}:{}", error, item.name))?;
    }
    let saved = snapshot
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ToolCompleted { step, receipt }
                if step == "cycle-record"
                    && receipt["schema"] == c::RECORD_SCHEMA
                    && receipt["outcome"] == "passed" =>
            {
                Some(&event.evidence_refs)
            }
            _ => None,
        })
        .ok_or_else(|| "cycle_evidence_not_recorded".to_string())?;
    let gates = record["gates"]
        .as_array()
        .filter(|gates| !gates.is_empty())
        .ok_or_else(|| "cycle_evidence_reference_missing".to_string())?;
    let required = [
        &record["cycle"]["artifact"],
        &record["cycle"]["gate_timing_report"],
    ]
    .into_iter()
    .chain(gates.iter().map(|gate| &gate["verdict"]))
    .map(|item| {
        serde_json::from_value::<ArtifactRefV1>(item.clone())
            .map_err(|_| "cycle_evidence_reference_unreadable".to_string())
    })
    .collect::<Result<Vec<_>, _>>()?;
    let names: std::collections::BTreeSet<_> = required.iter().map(|item| &item.name).collect();
    if record["schema"] != c::RECORD_SCHEMA
        || names.len() != required.len()
        || required.len() != saved.len()
        || required
            .iter()
            .any(|item| !saved.contains(item) || !stored.contains(item))
    {
        return Err("cycle_evidence_reference_mismatch".into());
    }
    Ok(required)
}

/// The plan read back: its bytes and digest (which must be the one the
/// lifecycle printed) and, when it does not retire exactly this lane, why.
///
/// With `require_contract`, a plan whose action does not name the helper
/// contract this runtime applies keeps the lane
/// (`task_lane_helper_contract_unsupported`, #160 E11a review 5): an older
/// helper in the Task's source checkout is never applied. Only the
/// validation of attempts recorded before that contract passes false.
fn read_plan_bounded(
    path: &Path,
    stdout: &[u8],
    lane: &Path,
    task_dir: &Path,
    required: &[ArtifactRefV1],
    require_contract: bool,
    budget: &crate::maintenance_budget::MaintenanceBudget,
) -> Result<(Vec<u8>, String, Option<String>), String> {
    read_plan_bounded_kind(
        path,
        stdout,
        lane,
        task_dir,
        required,
        require_contract,
        budget,
        c::LaneRetirementKind::WholeLane,
    )
}

/// [`read_plan_bounded`] for a plan of the given kind of retirement.
#[allow(clippy::too_many_arguments)]
fn read_plan_bounded_kind(
    path: &Path,
    stdout: &[u8],
    lane: &Path,
    task_dir: &Path,
    required: &[ArtifactRefV1],
    require_contract: bool,
    budget: &crate::maintenance_budget::MaintenanceBudget,
    kind: c::LaneRetirementKind,
) -> Result<(Vec<u8>, String, Option<String>), String> {
    let bytes = budget
        .read(path, MAX_RECORD_BYTES)
        .map_err(|error| error.to_string())?;
    let digest = budget.digest(&bytes).map_err(|error| error.to_string())?;
    if c::printed_plan_sha256(stdout).as_deref() != Some(digest.as_str()) {
        return Err("plan_digest_mismatch".into());
    }
    let plan: Value = serde_json::from_slice(&bytes).map_err(|_| "plan_unreadable".to_string())?;
    if plan["schema"] != "kagiroi.storage_lifecycle_plan.v1" {
        return Err("plan_schema_mismatch".into());
    }
    let actions = plan["actions"].as_array().cloned().unwrap_or_default();
    let ours = actions.len() == 1
        && actions[0]["kind"] == kind.as_str()
        && actions[0]["path"].as_str() == lane.to_str();
    if ours {
        let expected: Vec<Value> = required
            .iter()
            .map(|item| {
                json!({
                    "path": task_dir.join(&item.name), "sha256": item.sha256, "bytes": item.bytes,
                })
            })
            .collect();
        if actions[0]["evidence"] != json!(expected) {
            return Err("plan_evidence_mismatch".into());
        }
    }
    if ours
        && require_contract
        && actions[0]["task_lane_retire_contract"] != lane_sweep::TASK_LANE_CONTRACT
    {
        return Ok((
            bytes,
            digest,
            Some("task_lane_helper_contract_unsupported".into()),
        ));
    }
    let kept = (!ours).then(|| {
        plan["keeps"][0]["reason"]
            .as_str()
            .unwrap_or("plan_retires_nothing")
            .chars()
            .take(256)
            .collect::<String>()
    });
    Ok((bytes, digest, kept))
}

/// What the lane's own directory entry says. Only "no such entry" is absence:
/// a parent that cannot be searched, or any other failed lookup, leaves the
/// lane unknown. A dangling symlink is an entry, so the lane is present.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaneState {
    Present,
    Absent,
    Unknown,
}

fn lane_state(lane: &Path) -> (LaneState, Option<String>) {
    match std::fs::symlink_metadata(lane) {
        Ok(_) => (LaneState::Present, None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (LaneState::Absent, None),
        Err(error) => (LaneState::Unknown, Some(format!("{:?}", error.kind()))),
    }
}

/// What the apply's saved result established for this summary.
enum SavedResult<'a> {
    /// The saved copies could not be read back (the Task record was busy).
    NotRead,
    Read {
        applied_one: bool,
        journal: &'a [u8],
    },
}

/// The retirement outcome from what was established, in this order: a plan
/// that keeps the lane, an apply that did not run or did not exit 0, then the
/// lane itself. `retired` needs every one of: the plan retires the lane, the
/// apply exited 0, its saved result says one lane was applied, and the lane is
/// observed absent. A gap in that chain is `unconfirmed`, never `retired`; the
/// plan, journal and result stay registered for a later check.
fn retirement_outcome(
    kept: Option<String>,
    applied: Option<&CommandReceipt>,
    saved: SavedResult<'_>,
    lane: LaneState,
    lane_error: Option<&str>,
) -> (&'static str, Option<String>) {
    if let Some(reason) = kept {
        return ("kept", Some(reason));
    }
    let Some(receipt) = applied else {
        return ("kept", Some("apply_not_run".into()));
    };
    if receipt.exit_code != Some(0) {
        return (
            "kept",
            Some(format!(
                "apply_refused:{}",
                c::helper_refusal(&receipt.stdout)
            )),
        );
    }
    match (saved, lane) {
        (_, LaneState::Unknown) => (
            "unconfirmed",
            Some(format!(
                "lane_state_unknown:{}",
                lane_error.unwrap_or("unspecified")
            )),
        ),
        (SavedResult::NotRead, LaneState::Present) => {
            ("kept", Some("lane_present_after_apply".into()))
        }
        (SavedResult::NotRead, LaneState::Absent) => (
            "unconfirmed",
            Some("retirement_result_not_read:task_record_busy".into()),
        ),
        (SavedResult::Read { journal, .. }, LaneState::Present) => (
            "kept",
            Some(kept_reason(journal).unwrap_or_else(|| "lane_present_after_apply".into())),
        ),
        (
            SavedResult::Read {
                applied_one: true, ..
            },
            LaneState::Absent,
        ) => ("retired", None),
        (
            SavedResult::Read {
                applied_one: false, ..
            },
            LaneState::Absent,
        ) => (
            "unconfirmed",
            Some("retirement_result_not_applied_but_lane_absent".into()),
        ),
    }
}

/// Summarizes already registered command artifacts. This step is not needed
/// for their custody: cancellation may prevent its new StepStarted entirely.
fn retire_record(
    run: &Run<'_>,
    lane: &Path,
    plan: Result<(Vec<u8>, String, Option<String>), String>,
    planned: &Retirement,
    applied: Option<&Retirement>,
    budget: &MaintenanceBudget,
) -> (Value, Result<Value, TaskError>) {
    let mut artifacts: Vec<ArtifactRefV1> = Vec::new();
    let mut summary = json!({"acceptance_eligible": false, "release_proof": false});
    summary["timing"] = retirement_timing(planned, applied, plan.as_ref().ok().map(|p| &p.0));
    let stopped = applied.is_some_and(|step| step.stopped_at_maintenance_deadline);
    let applied_step = applied;
    let applied = applied.map(|step| &step.receipt);
    // One observation, after the apply, used for both the outcome and the
    // recorded lane fields.
    let (lane_now, lane_error) = lane_state(lane);
    // The lane's directory identity while it is there: a later reclamation
    // of a lane left pending removes only this directory (#195).
    if lane_now == LaneState::Present
        && let Ok(meta) = std::fs::symlink_metadata(lane)
    {
        use std::os::unix::fs::MetadataExt;
        summary["lane_identity"] = json!({"dev": meta.dev(), "ino": meta.ino()});
    }
    let result = (|| {
        let (bytes, digest, kept) = match plan {
            Ok(plan) => plan,
            Err(reason) => {
                summary["status"] = json!("kept");
                summary["reason"] = json!(reason);
                return Ok(());
            }
        };
        #[cfg(test)]
        retire_tests::before_record_read(run);
        let snapshot = match run.load_own(budget) {
            Ok(snapshot) => snapshot,
            // A reader projecting this Task for display still holds its record
            // after the run's bounded wait. The saved copies cannot be checked
            // now; that is a statement about this summary, not about the
            // verification, which is complete. Report what is established: a
            // plan that keeps the lane or an apply that did not succeed is
            // `kept` whatever the lane looks like; a lane that is gone after a
            // successful apply is `unconfirmed`, because the saved result that
            // makes it `retired` was not read back. The artifacts stay
            // registered by the plan and apply steps for a later check.
            Err(TaskError::Busy) => {
                summary["plan_sha256"] = json!(digest);
                summary["record_read"] = json!("task_record_busy");
                let (status, reason) = match bound_pending(stopped, None, applied, lane_now) {
                    Some(pending) if kept.is_none() => pending,
                    _ => retirement_outcome(
                        kept,
                        applied,
                        SavedResult::NotRead,
                        lane_now,
                        lane_error.as_deref(),
                    ),
                };
                summary["status"] = json!(status);
                if let Some(reason) = reason {
                    summary["reason"] = json!(reason);
                }
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let saved = super::artifact_refs(&snapshot)?;
        let mut read_saved = |name: &str| -> Result<Vec<u8>, TaskError> {
            let item = saved
                .iter()
                .find(|item| item.name == name)
                .ok_or_else(|| rejected(format!("retirement_artifact_not_recorded:{name}")))?;
            let bytes = budget.verify_ref(&run.dir, item)?;
            artifacts.push(item.clone());
            Ok(bytes)
        };
        if read_saved("lane-retire-plan.json")? != bytes {
            return Err(rejected("retirement_plan_saved_copy_mismatch"));
        }
        summary["plan_sha256"] = json!(digest);
        let item =
            serde_json::from_slice::<Value>(&bytes).unwrap_or_default()["actions"][0].clone();
        summary["evidence"] = json!(item["evidence"].as_array().map_or(0, Vec::len));
        summary["lane_references"] = json!(item["references"].as_array().map_or(0, Vec::len));
        summary["planned_allocated_bytes"] = item["bytes"].clone();
        if let Some(reason) = kept {
            summary["status"] = json!("kept");
            summary["reason"] = json!(reason);
            return Ok(());
        }
        // These copies were captured by the apply step before its completion
        // and before Run::step could propagate cancellation or timeout.
        let journal = read_saved("lane-retire-journal.jsonl")?;
        // An apply its supervisor stopped may have left no result.
        let outcome: Option<Value> = if stopped
            && !saved
                .iter()
                .any(|item| item.name == "lane-retire-result.json")
        {
            None
        } else {
            Some(
                serde_json::from_slice(&read_saved("lane-retire-result.json")?)
                    .map_err(|error| rejected(format!("retirement_result_unreadable:{error}")))?,
            )
        };
        if let Some(timing) = outcome
            .as_ref()
            .map(|outcome| &outcome["maintenance_budget"]["timing"])
            .filter(|timing| timing.is_object())
            && let Some(step) = applied_step
        {
            summary["timing"]["apply"]["child"] = child_timing(timing);
            step_spans(&mut summary["timing"]["apply"], step);
        }
        let (status, reason) = match bound_pending(stopped, outcome.as_ref(), applied, lane_now) {
            Some(pending) => pending,
            None => retirement_outcome(
                None,
                applied,
                SavedResult::Read {
                    // #160 E11a review 6: retired as the sweep decides it:
                    // the lane's identity skeleton went too (`tail_done`).
                    // §32.5 (P1-B): and on the one completion every path
                    // takes, the root's confirmed removal included.
                    applied_one: outcome.as_ref().is_some_and(|outcome| {
                        outcome["applied"] == 1
                            && outcome["lane_remaining"] == false
                            && outcome["tail"] == "done"
                            && outcome["task_lane_retire_contract"]
                                == lane_sweep::TASK_LANE_CONTRACT
                    }) && tail_done(&journal)
                        && lane_sweep::whole_lane_closed(&[&journal]).unwrap_or(false),
                    journal: &journal,
                },
                lane_now,
                lane_error.as_deref(),
            ),
        };
        // #160 E11a: what this apply removed, as its result records it.
        let removed = outcome
            .as_ref()
            .and_then(|outcome| outcome["removed_entries"].as_u64());
        if let Some(outcome) = &outcome {
            for key in [
                "removed_entries",
                "removed_allocated_bytes",
                "deferred_directories",
                "lane_remaining",
            ] {
                if let Some(value) = outcome.get(key) {
                    summary[key] = value.clone();
                }
            }
        }
        // An apply that started removing the lane's identity skeleton and
        // did not finish is continued from this journal by a maintenance
        // pass, whatever this record says (#160 E11a review 9).
        if tail_started(&journal) {
            summary["tail_journal"] = json!(
                saved
                    .iter()
                    .find(|item| item.name == "lane-retire-journal.jsonl")
                    .ok_or_else(|| rejected("retirement_artifact_not_recorded:journal"))?
            );
        }
        if status == "pending" {
            // What is left is reclaimed by a maintenance pass from a fresh
            // plan of this same directory (`lane_identity`), or by the tail.
            summary["partial_effect_possible"] = json!(true);
            summary["reclaim"] = json!(if tail_started(&journal) {
                "maintenance_pass_tail"
            } else {
                "maintenance_pass_fresh_plan"
            });
        } else if status == "kept" {
            // #160 E11a (E): a kept lane can still have lost entries.
            summary["partial_effect_possible"] = json!(
                removed.is_some_and(|removed| removed > 0)
                    || outcome
                        .as_ref()
                        .is_some_and(|outcome| outcome["partial_effect_possible"] == true)
            );
        }
        summary["status"] = json!(status);
        if let Some(reason) = reason {
            summary["reason"] = json!(reason);
        }
        Ok(())
    })();
    // `lane_present` is null when the lookup failed: unknown is not absent.
    summary["lane_state"] = json!(match lane_now {
        LaneState::Present => "present",
        LaneState::Absent => "absent",
        LaneState::Unknown => "unknown",
    });
    summary["lane_present"] = match lane_now {
        LaneState::Present => json!(true),
        LaneState::Absent => json!(false),
        LaneState::Unknown => Value::Null,
    };
    if let Some(error) = &lane_error {
        summary["presence_observation_error"] = json!(error);
    }
    let mut receipt = summary.clone();
    receipt["schema"] = json!(c::RETIRE_RECORD_SCHEMA);
    receipt["outcome"] = summary["status"].clone();
    receipt["artifacts"] = json!(artifacts);
    (receipt, result.map(|()| summary))
}

/// Whether an apply's journal records the end of the removal of the lane's
/// identity skeleton (#160 E11a).
fn tail_done(journal: &[u8]) -> bool {
    String::from_utf8_lossy(journal)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|entry| entry["phase"] == "tail_done")
}

/// Whether an apply started removing the lane's identity skeleton and did
/// not finish it (#160 E11a): its journal holds `tail_intent` without
/// `tail_done`.
fn tail_started(journal: &[u8]) -> bool {
    let phases: Vec<String> = String::from_utf8_lossy(journal)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|entry| entry["phase"].as_str().map(str::to_owned))
        .collect();
    phases
        .iter()
        .any(|phase| phase == "tail_intent" || phase == "tail_resume_intent")
        && !phases.iter().any(|p| p == "tail_done")
}

/// #195, #160 E11a: a verified Task whose lane retirement stopped at a bound
/// of its maintenance budget is not failed for it: the lane is left
/// `pending`, with its evidence saved, for a maintenance pass. Either the
/// supervisor stopped the apply at the deadline after its end was confirmed
/// ([`Retirement::stopped_at_maintenance_deadline`]), or the apply stopped
/// itself and exited 0 with a result that says so: at its deadline or its
/// entry or byte budget, or after removing what its plan listed of a lane
/// larger than one plan (`lane_remaining`), or part way through the removal
/// of the lane's identity skeleton (`tail: pending`). Only while the lane is
/// there: a lane that is gone, or cannot be looked up, is decided as before
/// (`unconfirmed`, never `retired` without a result that applied it).
fn bound_pending(
    stopped: bool,
    outcome: Option<&Value>,
    applied: Option<&CommandReceipt>,
    lane: LaneState,
) -> Option<(&'static str, Option<String>)> {
    if stopped {
        return Some(match lane {
            LaneState::Present => (
                "pending",
                Some("maintenance_deadline_reached:apply_stopped_by_supervisor".into()),
            ),
            LaneState::Absent => (
                "unconfirmed",
                Some("apply_stopped_at_maintenance_deadline_without_result".into()),
            ),
            LaneState::Unknown => (
                "unconfirmed",
                Some("apply_stopped_at_maintenance_deadline_lane_state_unknown".into()),
            ),
        });
    }
    let outcome = outcome?;
    if lane != LaneState::Present
        || !applied
            .is_some_and(|receipt| receipt.outcome == "exited" && receipt.exit_code == Some(0))
    {
        return None;
    }
    if outcome["deadline_reached"] == true && outcome["applied"] == 0 {
        return Some(("pending", Some("maintenance_deadline_reached".into())));
    }
    if outcome["budget_exhausted"] == true {
        return Some(("pending", Some("maintenance_budget_exhausted".into())));
    }
    let progressed = outcome["removed_entries"]
        .as_u64()
        .is_some_and(|removed| removed > 0);
    (outcome["lane_remaining"] == true && (progressed || outcome["tail"] == "pending")).then(|| {
        (
            "pending",
            Some(if outcome["tail"] == "pending" {
                "maintenance_lane_tail_pending".into()
            } else {
                "maintenance_lane_remaining".into()
            }),
        )
    })
}

/// When the retirement's children ran, on
/// [`crate::maintenance_budget::clock_ns`] (#195): each step's start and its
/// child's confirmed end, and the child's own sections from its plan or
/// result (`maintenance_budget.timing` of the lifecycle helper), with the
/// spans between them: spawn to the helper's start, and from the start of the
/// result's save to the confirmed exit.
fn retirement_timing(
    planned: &Retirement,
    applied: Option<&Retirement>,
    plan: Option<&Vec<u8>>,
) -> Value {
    let step = |step: &Retirement| {
        json!({"step_started_ns": step.step_started_ns, "exit_confirmed_ns": step.exit_confirmed_ns,
            "outcome": step.receipt.outcome, "stopped_at_maintenance_deadline": step.stopped_at_maintenance_deadline})
    };
    let mut timing = json!({"clock_ns": if cfg!(target_os = "macos") { "CLOCK_UPTIME_RAW" } else { "CLOCK_MONOTONIC" },
        "plan": step(planned), "apply": applied.map(step)});
    if let Some(child) = plan
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .map(|plan| plan["maintenance_budget"]["timing"].clone())
        .filter(Value::is_object)
    {
        timing["plan"]["child"] = child_timing(&child);
    }
    step_spans(&mut timing["plan"], planned);
    if let Some(step) = applied {
        step_spans(&mut timing["apply"], step);
    }
    timing
}

/// The spans of one step: from its start to its child's (the helper's own
/// `process_started_ns`), from the start of the helper's result save
/// (`snapshot_ns`) to the confirmed exit, and the whole step, in ms.
fn step_spans(entry: &mut Value, step: &Retirement) {
    let span = |from: Option<u64>, to: Option<u64>| {
        from.zip(to)
            .and_then(|(from, to)| to.checked_sub(from))
            .map(|ns| ns / 1_000_000)
    };
    let started = entry["child"]["process_started_ns"].as_u64();
    let snapshot = entry["child"]["snapshot_ns"].as_u64();
    entry["spawn_to_helper_start_ms"] = json!(span(step.step_started_ns, started));
    entry["result_save_to_exit_confirmed_ms"] = json!(span(snapshot, step.exit_confirmed_ns));
    entry["step_ms"] = json!(span(step.step_started_ns, step.exit_confirmed_ns));
}

/// The parts of a lifecycle child's `timing` a summary keeps: its stamps
/// and per-section totals (the full time line stays in the saved artifact).
fn child_timing(timing: &Value) -> Value {
    json!({
        "clock": timing["clock"], "process_started_ns": timing["process_started_ns"],
        "scope_started_ns": timing["scope_started_ns"], "snapshot_ns": timing["snapshot_ns"],
        "deadline_ns": timing["deadline_ns"], "wall_ms": timing["wall_ms"],
        "wall_ms_by_section": timing["wall_ms_by_section"],
    })
}

/// Why the apply kept the lane, from its journal.
fn kept_reason(bytes: &[u8]) -> Option<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|entry| matches!(entry["phase"].as_str(), Some("kept" | "partial")))
        .and_then(|entry| {
            entry["reason"]
                .as_str()
                .map(|reason| reason.chars().take(256).collect())
        })
}

/// The lane's index tree, which must be the verified tree, with a working
/// tree equal to it and nothing unignored untracked.
fn lane_tree(
    run: &mut Run<'_>,
    lane: &Path,
    subject: &Subject<'_>,
    prefix: &str,
) -> Result<String, TaskError> {
    let tree = git_oid(
        &run.git(&format!("{prefix}-tree"), lane, &["write-tree"])?,
        subject.format,
    )?;
    let status = run.git(
        &format!("{prefix}-status"),
        lane,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
    )?;
    if tree != subject.verified_tree {
        return Err(rejected(format!(
            "{prefix}_tree_differs_from_verified_tree"
        )));
    }
    if !c::only_staged_changes(&status) {
        return Err(rejected(format!(
            "{prefix}_working_tree_differs_from_index"
        )));
    }
    Ok(tree)
}

fn in_lane(run: &mut Run<'_>, subject: &Subject<'_>, lane: &Path) -> Result<Outcome, TaskError> {
    admission::configure(run, lane)?;
    // #195 A: a verified BrokerEntry origin of this lane's inputs is placed
    // as its standard entry (no compile); a miss installs as before and,
    // once the lane is opted in below, publishes the installed bytes.
    // #195 R1: lanes that miss at the same time join one install (the
    // claim); the claim's end is recorded whatever the install does.
    let source = match c::origin_store(subject.lanes_root) {
        Ok(store) => admission::place_broker_entry(run, lane, &store)?,
        Err(_) => admission::EntrySource::Install(None),
    };
    let (placed_entry, claim) = match source {
        admission::EntrySource::Placed(value) => (Some(value), None),
        admission::EntrySource::Install(claim) => (None, claim),
    };
    let mut opted_in = Err(rejected("origin_opt_in_not_attempted"));
    let entry = (|| -> Result<&'static str, TaskError> {
        if placed_entry.is_none() {
            let installed = admission::install_broker(run, lane)?;
            if installed.exit_code != Some(0) {
                return Err(rejected("lane_broker_install_failed"));
            }
        }
        admission::check_entry(run, lane)?;
        // #195 PR2c: the lane opts into the lanes root's origin store, so
        // that its producer flight places the origin of its key when another
        // lane already published it, and publishes it otherwise. Without the
        // opt-in (the store cannot be made or the file written) the flight
        // is exactly the v1 producer, as before.
        opted_in = c::origin_store(subject.lanes_root)
            .and_then(|store| c::write_origin_opt_in(lane, &store).map(|()| store));
        if placed_entry.is_some() {
            return Ok("placed");
        }
        if opted_in.is_err() {
            return Ok("origin_opt_in_failed");
        }
        // Base code before the candidate; a failed producer leaves the
        // installed entry as it is and publishes nothing.
        let (_, produced) = admission::broker_step(
            run,
            "broker-entry-producer",
            lane,
            c::broker_entry_producer_flight(lane, SCOPE)?,
        );
        Ok(if produced?.exit_code == Some(0) {
            "published"
        } else {
            "broker_entry_producer_failed"
        })
    })();
    if let Some((store, claim)) = &claim {
        let (published, reason) = match &entry {
            Ok(outcome) => (*outcome == "published", outcome.to_string()),
            Err(error) => (false, format!("claimant_failed:{}", error.code())),
        };
        admission::finish_entry_install(run, store, claim, published, &reason)?;
    }
    entry?;
    if outside_isolation(run) {
        return own_cycle(run, subject, lane);
    }
    // The exact producer command the broker seals (PrebuiltXtaskProducerV1):
    // base code, before the candidate exists in the lane. Only the flight
    // that will build takes the host RAM stage (#195 PR2c on #211).
    let (build_ram, built) = admission::broker_step(
        run,
        "controller-build",
        lane,
        c::controller_build_flight(lane, SCOPE)?,
    );
    let built = built?;
    if built.exit_code != Some(0) {
        return Err(rejected("xtask_build_failed"));
    }
    let xtask = lane.join(c::CONTROLLER);
    let xtask_sha256 = c::controller_digest(&xtask)?;
    let mut origin = xtask_origin(run, lane, &built, opted_in)?;
    origin.record["reservations"] = build_ram["requests"].clone();
    // The origin this Task published and the clone it placed join its
    // reservation now, while they exist (the placement is retired after the
    // cycle, before the next observation).
    if !run.storage.areas.is_empty() {
        run.observe("xtask_built", Some(lane))?;
    }

    // #239 P4 (review F4): a gate target seed changes a lane's shared gate
    // target, so a Task never runs one with result reuse; a runner configured
    // for both is refused before either reaches the lane.
    if run.gate_reuse.is_some() && run.gate_target_seed.is_some() {
        return Err(rejected("gate_seed_and_gate_reuse_exclusive"));
    }
    if let Some(config) = &run.gate_reuse {
        run.check_active()?;
        recorded_step(run, "gate-reuse-request", || {
            let result = (|| -> Result<Value, TaskError> {
                let lease = run
                    .storage
                    .lease
                    .as_ref()
                    .ok_or_else(|| rejected("gate_reuse_request_owner_missing"))?;
                let built = crate::verification_reuse_request::build_request(
                    run.store,
                    lease,
                    lane,
                    config,
                    &xtask_sha256,
                    &run.storage.budget,
                )?;
                let bytes =
                    serde_json::to_vec(&built.request).map_err(|e| rejected(e.to_string()))?;
                let artifact = save(
                    &run.dir,
                    crate::verification_reuse_request::REQUEST_NAME,
                    &bytes,
                )?;
                Ok(
                    json!({"schema":"kagiroi.task.gate_reuse_request_publication.v1",
                    "mode":"isolated_diagnostic","artifacts":[artifact],"pins":built.pin_receipts,
                    "child_started":false,"child_reaped":true,"acceptance_eligible":false,"release_proof":false}),
                )
            })();
            match result {
                Ok(record) => (record, Ok(())),
                Err(error) => (
                    json!({"outcome":"stopped","reason":error.to_string(),
                    "child_started":false,"child_reaped":true}),
                    Err(error),
                ),
            }
        })?;
    }

    // #239 P4: an explicitly configured isolated evaluation opts the lane's
    // one gate into the gate target seed store beside the lanes, before the
    // candidate exists in the lane. A store that cannot be used (its volume
    // is full, read-only or over quota) leaves the lane without a seed (a
    // typed miss in the step); any other refusal (a store that is not
    // private, canonical or of this policy, a lock or identity anomaly, a
    // setting) stops the Task (a typed block). `Some`: the policy the lane's
    // opt-in bound.
    let seed_opted: Option<String> = match &run.gate_target_seed {
        Some(config) => {
            run.check_active()?;
            recorded_step(
                run,
                "gate-seed-opt-in",
                || match crate::gate_seed::opt_in_lane(subject.lanes_root, lane, config) {
                    Ok(mut record) => {
                        record["child_started"] = json!(false);
                        record["child_reaped"] = json!(true);
                        let policy = record["opt_in"]["policy_sha256"].as_str().map(String::from);
                        (record, Ok(policy))
                    }
                    Err(refusal) => {
                        let outcome = refusal.outcome();
                        let record = json!({"outcome":"stopped","reason":outcome,
                            "child_started":false,"child_reaped":true,
                            "acceptance_eligible":false,"release_proof":false});
                        match refusal {
                            crate::gate_seed::OptInRefusal::Unusable(_) => (record, Ok(None)),
                            crate::gate_seed::OptInRefusal::Anomaly(_) => {
                                (record, Err(rejected(outcome)))
                            }
                        }
                    }
                },
            )?
        }
        None => None,
    };

    let (tree, generation) = apply_candidate(run, subject, lane)?;
    let reuse_capture = if run.gate_reuse.is_some() {
        let lease = run
            .storage
            .lease
            .as_ref()
            .ok_or_else(|| rejected("gate_reuse_request_owner_missing"))?;
        reuse::begin(run.store, lease, lane)?
    } else {
        None
    };

    // The canonical DevelopmentCycleV1, by the sealed base xtask, which the
    // lane's broker admits as cycle owner only as base code; its gates that
    // execute candidate code run only in the isolated Seatbelt lane.
    let (cycle_ram, cycled) = admission::broker_step(
        run,
        "cycle",
        lane,
        c::broker_flight(lane, SCOPE, &c::cycle_argv(&xtask, subject.commit)?)?,
    );
    // #239 P4 (supplement 1): whatever the cycle did, the lane's seed claims
    // whose producer's original supervisor receipt confirms its end are
    // closed; the cycle's own end only releases stale pins. A close that
    // keeps nothing releases the lane's retention pin; one that keeps
    // anything holds the lane (its pin stays, review R259-2) and, like a
    // close that fails, stops the Task (typed) only after the cycle's files
    // are saved (below).
    let mut seed_close: Result<(), TaskError> = Ok(());
    if let Some(policy_sha256) = &seed_opted {
        let cycle_confirmed = cycled.as_ref().is_ok_and(|receipt| {
            receipt.child_reaped
                && receipt.supervisor.as_ref().is_some_and(|raw| {
                    crate::domain::supervisor_termination_confirmed(
                        raw,
                        crate::cargo_domain::TREE_SUPERVISOR_SCHEMA,
                        &json!(receipt.argv),
                    )
                })
        });
        seed_close = recorded_step(run, "gate-seed-claim-close", || {
            let result = (|| {
                let path = std::fs::canonicalize(lane)?;
                let meta = std::fs::symlink_metadata(&path)?;
                crate::gate_seed::close_and_settle_lane(
                    &subject.lanes_root.join(crate::sealed_store::STORE_DIR),
                    policy_sha256,
                    None,
                    run.id,
                    &path,
                    crate::sealed_store::dir_identity(&meta)?,
                    cycle_confirmed,
                )
            })();
            match result {
                Ok(mut record) => {
                    record["child_started"] = json!(false);
                    record["child_reaped"] = json!(true);
                    let held = (record["outcome"] != "closed").then(|| {
                        rejected(format!(
                            "blocked:{}:kept={}",
                            crate::gate_seed::RETENTION_REASON,
                            record["kept"].as_array().map_or(0, Vec::len)
                        ))
                    });
                    (record, Ok(held.map_or(Ok(()), Err)))
                }
                Err(error) => (
                    json!({"outcome":"stopped","reason":format!("blocked:gate_seed_claim_close:{error}"),
                        "child_started":false,"child_reaped":true}),
                    Ok(Err(error)),
                ),
            }
        })?;
    }
    let cycled = cycled?;
    // Every file the cycle left for review is saved and registered as a Task
    // artifact before anything is judged, so a refused cycle can still be
    // examined; then the record is checked, and the broker's own exit code
    // must be zero (it can refuse a cycle after the xtask wrote a passing
    // record, for instance when publishing its snapshot fails).
    let collected = recorded_step(run, "cycle-record", || {
        collect_and_check(
            &run.dir,
            lane,
            subject,
            &generation,
            &cycled,
            run.store,
            reuse_capture.as_ref(),
            c::Gates::Isolated,
        )
    })?;
    // The cycle's files are saved: a seed claim close that failed stops the
    // Task now (typed in its step).
    seed_close?;
    let Collected {
        cycle,
        record_ref,
        timing_ref,
        gate_refs,
        pending_original,
        reuse_summary,
    } = collected;
    // The gates' dependencies are the gate lane's own area (#148 W2a: the Task
    // creates no verify Cargo area for this profile). Every gate the record
    // accepted left that area as it was prepared; its digest must be the one
    // this Task prepared and resolved.
    let dependencies = recorded_step(run, "verify-dependencies", || {
        let (mut receipt, result) =
            gate_lane_dependencies(&run.dir, lane, subject, seed_opted.is_some());
        // The gate lane's own refusals keep their `stopped` receipt; only a
        // failure to register the original reuse evidence is `blocked`.
        let matched = result.is_ok();
        let result = result.and_then(|mut dependencies| {
            if let Some(original) = &pending_original {
                run.check_active()?;
                let lease = run
                    .storage
                    .lease
                    .as_ref()
                    .ok_or_else(|| rejected("gate_reuse_request_owner_missing"))?;
                let registered = original.register(run.store, lease, &run.storage.budget)?;
                let bytes = serde_json::to_vec(&registered).map_err(|e| rejected(e.to_string()))?;
                let saved = save(&run.dir, "gate-reuse-original-retention.json", &bytes)?;
                receipt["artifacts"]
                    .as_array_mut()
                    .ok_or_else(|| rejected("gate_reuse_retention_artifact_list_missing"))?
                    .push(json!(saved));
                receipt["gate_reuse_retention"] = registered.clone();
                dependencies["gate_reuse_retention"] = registered;
            }
            Ok(dependencies)
        });
        if let (true, Err(error)) = (matched, &result) {
            receipt["outcome"] = json!("blocked");
            receipt["reason"] = json!(error.to_string());
        }
        (receipt, result)
    })?;
    // The cycle reads the candidate as data; it must leave the tree as it
    // found it (generated documents, for instance, would change it).
    lane_tree(run, lane, subject, "lane-after")?;

    let gates: Vec<Value> = cycle
        .gates
        .iter()
        .zip(gate_refs.iter())
        .map(|(gate, verdict)| {
            json!({
                "gate_id": gate.gate_id, "candidate_execution": gate.candidate_execution,
                "acceptance_eligible": gate.accepted, "verdict": verdict,
                "execution_kind": gate.execution_kind, "obligation_satisfied": gate.obligation_satisfied,
            })
        })
        .collect();
    let fresh_count = cycle
        .gates
        .iter()
        .filter(|g| g.execution_kind == "fresh_execution")
        .count();
    let left_count = cycle
        .gates
        .iter()
        .filter(|g| g.execution_kind == c::LEFT_OUTSIDE_ISOLATION)
        .count();
    let reused_count = cycle.gates.len() - fresh_count - left_count;
    let gate_execution = if reused_count == 0 {
        json!({"candidate_execution":"seatbelt_rust_cargo","workspace":"private copy of the lane's index tree without git, broker, lease or evidence"})
    } else {
        json!({"execution_contract":"nonempty_required_set_fresh_or_strict_reuse",
            "fresh_candidate_execution":(fresh_count>0).then_some("seatbelt_rust_cargo"),
            "fresh_count":fresh_count,"reused_count":reused_count,
            "reused_results_executed_this_cycle":false,"acceptance_eligible":false,"release_proof":false})
    };
    Ok(Outcome {
        record: json!({
            "schema": c::RECORD_SCHEMA, "profile": "kagiroi_development_cycle",
            "scope": "development_cycle_v1_isolated_candidate_execution",
            "development_cycle_v1": true,
            "xtask": {
                "tool_kind": "dev_controller", "binary_path": c::CONTROLLER,
                "built_from_commit": subject.commit, "binary_sha256": xtask_sha256,
                "built_by": origin.built_by, "producer": origin.producer,
                "cycle_owner_admission": origin.admission, "origin": origin.record,
                "execution_domain": TREE_DOMAIN, "candidate_code_executed": false,
            },
            "lane": {"helper": c::HELPER, "git_tree": tree, "source_generation": generation, "tree_after_cycle": tree},
            "cycle": {
                "artifact": record_ref, "gate_timing_report": timing_ref,
                "cycle_id": cycle.cycle_id, "verdict": cycle.verdict, "status": cycle.status,
                "blocking_reason": cycle.blocking_reason, "source_generation": cycle.source_generation,
                "phases": cycle.phases, "exit_code": cycled.exit_code,
                "boot_check_remaining": cycle.boot_check_remaining,
            },
            "gates": gates,
            "host_ram": {"xtask_producer_build": build_ram, "development_cycle": cycle_ram},
            "dependencies": dependencies,
            "gate_execution": gate_execution,
            "gate_reuse": reuse_summary,
            "reflected_tree": subject.verified_tree,
            "acceptance_eligible": false, "release_proof": false,
        }),
        passed: !cycle.boot_check_remaining,
        boot_check_remaining: cycle.boot_check_remaining,
        outside_isolation: false,
    })
}

/// Whether this run is the one the owner allowed after reading the change.
fn outside_isolation(run: &Run<'_>) -> bool {
    run.local
        .as_ref()
        .and_then(|local| local.lane.as_ref())
        .is_some_and(|lane| lane.outside_isolation)
}

/// The candidate enters the lane only as data: the recorded diff, applied to
/// the index and the working tree without attribute conversion. Returns the
/// lane's tree, checked against the verified one, and its generation.
fn apply_candidate(
    run: &mut Run<'_>,
    subject: &Subject<'_>,
    lane: &Path,
) -> Result<(String, String), TaskError> {
    write_raw_attributes(&lane.join(".git"))?;
    run.git(
        "lane-apply",
        lane,
        &["apply", "--index", "--", subject.patch],
    )?;
    let tree = lane_tree(run, lane, subject, "lane")?;
    let queried = lane_step(
        run,
        "lane-generation",
        c::broker_query(lane, &["--print-source-generation".into()])?,
        &[],
    )?;
    if queried.exit_code != Some(0) {
        return Err(rejected("lane_source_generation_unreadable"));
    }
    Ok((tree, c::broker_source_generation(&queried.stdout)?))
}

/// The run the owner allowed: the cycle a person runs on their own change, in
/// the lane, with the candidate built and run on this Mac and the OS booted.
/// Every gate has to pass here, those the isolated lane ran before included.
fn own_cycle(run: &mut Run<'_>, subject: &Subject<'_>, lane: &Path) -> Result<Outcome, TaskError> {
    let (tree, generation) = apply_candidate(run, subject, lane)?;
    let (cycle_ram, cycled) =
        admission::broker_step(run, "cycle", lane, c::own_cycle(lane, subject.commit)?);
    let cycled = cycled?;
    let collected = recorded_step(run, "cycle-record", || {
        collect_and_check(
            &run.dir,
            lane,
            subject,
            &generation,
            &cycled,
            run.store,
            None,
            c::Gates::Host,
        )
    })?;
    let cycle = collected.cycle;
    lane_tree(run, lane, subject, "lane-after")?;
    let gates: Vec<Value> = cycle
        .gates
        .iter()
        .zip(collected.gate_refs.iter())
        .map(|(gate, verdict)| {
            json!({
                "gate_id": gate.gate_id, "candidate_execution": gate.candidate_execution,
                "acceptance_eligible": gate.accepted, "verdict": verdict,
                "execution_kind": gate.execution_kind, "obligation_satisfied": gate.obligation_satisfied,
            })
        })
        .collect();
    Ok(Outcome {
        record: json!({
            "schema": c::RECORD_SCHEMA, "profile": "kagiroi_development_cycle",
            "scope": "development_cycle_v1_owner_allowed_host_execution",
            "development_cycle_v1": true,
            "lane": {"helper": c::HELPER, "git_tree": tree, "source_generation": generation, "tree_after_cycle": tree},
            "cycle": {
                "artifact": collected.record_ref, "gate_timing_report": collected.timing_ref,
                "cycle_id": cycle.cycle_id, "verdict": cycle.verdict, "status": cycle.status,
                "blocking_reason": cycle.blocking_reason, "source_generation": cycle.source_generation,
                "phases": cycle.phases, "exit_code": cycled.exit_code,
                "boot_check_remaining": false,
            },
            "gates": gates,
            "host_ram": {"development_cycle": cycle_ram},
            "gate_execution": {"candidate_execution": "host", "workspace": "the lane"},
            "reflected_tree": subject.verified_tree,
            "acceptance_eligible": false, "release_proof": false,
        }),
        passed: true,
        boot_check_remaining: false,
        outside_isolation: true,
    })
}

/// Where the lane's xtask came from (#195 PR2c).
struct XtaskOrigin {
    /// `origin_placement` (another lane's verified producer, placed by this
    /// lane's broker) or `local_producer_flight` (built by this lane's
    /// broker, as before PR2c).
    built_by: &'static str,
    producer: Value,
    admission: &'static str,
    record: Value,
}

/// Reads what the producer flight did with the origin of its key and checks
/// it against the lane: a placement has the placement pointer and no v1
/// stamp, a local build the stamp and no pointer. The bytes this Task put
/// in the store or the lane on behalf of the origin join its reservation:
/// the origin it published and the placed clone, both at their logical size
/// (their blocks are shared with a clone whose removal makes them theirs).
fn xtask_origin(
    run: &mut Run<'_>,
    lane: &Path,
    built: &CommandReceipt,
    opted_in: Result<PathBuf, TaskError>,
) -> Result<XtaskOrigin, TaskError> {
    let local = "lane broker: cargo build --package kagiroi_dev_controller --bin kagiroi-dev-controller --profile controller (sealed PrebuiltDevControllerProducer)";
    let store = match opted_in {
        Ok(store) => store,
        Err(error) => {
            return Ok(XtaskOrigin {
                built_by: "local_producer_flight",
                producer: json!(local),
                admission: "PrebuiltIsolatedCycleOwnerV1",
                record: json!({"route": "not_opted_in", "reason": error.to_string()}),
            });
        }
    };
    let routed = c::xtask_route(lane, &built.stdout)?;
    let route = routed.as_ref().map(|(value, _)| value);
    let name = route
        .and_then(|route| route["route"].as_str())
        .unwrap_or("no_route_record")
        .to_string();
    let placed = name == "placed";
    let pointer = std::fs::symlink_metadata(lane.join(c::PLACEMENT_POINTER)).is_ok();
    let stamp = std::fs::symlink_metadata(lane.join(c::V1_STAMP)).is_ok();
    // A placement has the pointer and no v1 stamp; a broker that recorded a
    // local build has the stamp; no producer leaves a pointer it did not
    // record (a stand-in broker or one without the route records neither).
    if placed != pointer || (route.is_some() && placed == stamp) {
        return Err(rejected(format!(
            "xtask_origin_route_inconsistent:{name}:pointer={pointer}:stamp={stamp}"
        )));
    }
    let detail = route.map_or(Value::Null, |r| r["detail"].clone());
    let key = route.and_then(|r| r["key"].as_str().map(str::to_string));
    let mut record = json!({
        "route": name, "store_root": store, "key": key,
        "origin_digest": detail["origin"]["origin_digest"],
        "input_identity": detail["input_identity"],
        "reason": detail["reason"],
        "route_record_sha256": routed.as_ref().map(|(_, digest)| digest),
        // PrebuiltXtaskOriginPrejoinV1: whether the producer joined another
        // lane's build of the same inputs (joined / in_flight_producer /
        // takeover / join_timeout / unjoined) and how long it waited.
        "join": route.map_or(Value::Null, |r| r["join"].clone()),
        "reservation": route.map_or(Value::Null, |r| r["reservation"].clone()),
    });
    // The store's bytes this Task holds join its reservation (#179): the
    // origin it published, the staging a failed publication left, and the
    // origin it pins while its placement exists.
    if name == "published"
        && let Some(key) = &key
    {
        let origin_dir = store.join(key);
        record["published_dir"] = json!(origin_dir);
        run.storage.areas.push(("xtask_origin", origin_dir));
    }
    if let Some(staging) = detail["staging"].as_str().map(PathBuf::from)
        && staging.parent() == Some(store.as_path())
        && std::fs::symlink_metadata(&staging).is_ok()
    {
        record["staging_left"] = json!(staging);
        run.storage.areas.push(("xtask_origin_staging", staging));
    }
    if placed {
        if let Some(key) = &key {
            run.storage
                .areas
                .push(("xtask_origin_pinned", store.join(key)));
        }
        run.storage
            .areas
            .push(("xtask_placement", lane.join(c::CONTROLLER)));
        record["placement"] = detail["placement"].clone();
        return Ok(XtaskOrigin {
            built_by: "origin_placement",
            producer: detail["origin"]["producer"].clone(),
            admission: "PrebuiltIsolatedCycleOwnerV2",
            record,
        });
    }
    Ok(XtaskOrigin {
        built_by: "local_producer_flight",
        producer: json!(local),
        admission: "PrebuiltIsolatedCycleOwnerV1",
        record,
    })
}

/// What the cycle left, saved as Task artifacts, and its checked record.
struct Collected {
    cycle: Cycle,
    record_ref: ArtifactRefV1,
    timing_ref: Option<ArtifactRefV1>,
    gate_refs: Vec<ArtifactRefV1>,
    pending_original: Option<reuse::PendingOriginal>,
    reuse_summary: Value,
}

/// Saves the cycle's record, timing report and gate verdicts as artifacts
/// (listed in the receipt's `artifacts` whatever the outcome), then checks
/// the record against this Task and the broker's exit code.
fn collect_and_check(
    dir: &Path,
    lane: &Path,
    subject: &Subject<'_>,
    generation: &str,
    cycled: &CommandReceipt,
    store: &crate::FileTaskStore,
    capture: Option<&reuse::CandidateCapture>,
    ran: c::Gates,
) -> (Value, Result<Collected, TaskError>) {
    let mut receipt = json!({
        "schema": c::RECORD_SCHEMA, "lane_source_generation": generation,
        "cycle_exit_code": cycled.exit_code, "acceptance_eligible": false, "release_proof": false,
    });
    let mut artifacts: Vec<ArtifactRefV1> = Vec::new();
    let result = (|| {
        let cycle_dir = lane.join(ran.cycle_dir());
        let record_path = cycle_dir.join(c::CYCLE_RECORD);
        if !record_path.is_file() {
            return Err(rejected(format!(
                "development_cycle_record_missing:{}",
                c::owner_refusal(&cycled.stderr)
            )));
        }
        let record = regular(&record_path, MAX_RECORD_BYTES)?;
        let record_ref = save(dir, "development-cycle.json", &record)?;
        artifacts.push(record_ref.clone());
        // What the boot check asked for and what each part of it answered.
        let live_path = cycle_dir.join("live/development-cycle-live-requirements.json");
        let live = if ran == c::Gates::Host && live_path.is_file() {
            let live = regular(&live_path, MAX_RECORD_BYTES)?;
            artifacts.push(save(dir, "boot-check.json", &live)?);
            Some(live)
        } else {
            None
        };
        let timing_path = cycle_dir.join(c::CYCLE_TIMING);
        let timing = if timing_path.is_file() {
            Some(regular(&timing_path, MAX_RECORD_BYTES)?)
        } else {
            None
        };
        let timing_ref = match &timing {
            Some(bytes) => {
                let saved = save(dir, "gate-timing-report.json", bytes)?;
                artifacts.push(saved.clone());
                Some(saved)
            }
            None => None,
        };
        let mut gates: Vec<(String, Vec<u8>)> = Vec::new();
        let mut gate_refs = Vec::new();
        if let Some(bytes) = &timing {
            let receipts = c::gate_receipts(bytes, ran)?;
            if receipts.len() > MAX_GATES {
                return Err(rejected("development_cycle_gate_count_exceeded"));
            }
            for reference in receipts {
                let gate_id = reference.gate_id.clone();
                let verdict = regular(&lane.join(&reference.path), MAX_RECORD_BYTES)?;
                let suffix = if reference.kind == c::GateResultKind::Reuse {
                    "reuse"
                } else {
                    "verdict"
                };
                let saved = save(dir, &format!("gate-{gate_id}.{suffix}.json"), &verdict)?;
                artifacts.push(saved.clone());
                gate_refs.push(saved);
                reference.check_digest(&verdict)?;
                gates.push((gate_id, verdict));
            }
        }
        let validated_reuse = match &timing {
            Some(timing) if ran == c::Gates::Isolated => {
                reuse::validate_results(capture, lane, &record, timing, &gates, generation)?
            }
            // `gate_receipts` refused any reused result of the owner's run.
            _ => None,
        };
        let cycle = match c::read_cycle(
            &record,
            &gates,
            subject.commit,
            generation,
            validated_reuse.as_ref(),
            ran,
        ) {
            Err(TaskError::Rejected(reason))
                if reason.split(':').next() == Some("development_cycle_blocked") =>
            {
                let value = kagiroi_broker::protected_data::unique_json(&record)
                    .map_err(|_| rejected("development_cycle_unreadable"))?;
                let target = live
                    .as_deref()
                    .and_then(|bytes| failure::start_refused(lane, &value, bytes, &gates));
                let report = failure::report(&value, &gates, &cycled.stderr, target.as_ref());
                // Extra diagnostics cannot overrule the actual cycle verdict,
                // including if storage for them was unavailable.
                let mut keep = |name: &str, data: Value| match save(
                    dir,
                    name,
                    &serde_json::to_vec(&data).unwrap(),
                ) {
                    Ok(item) => artifacts.push(item),
                    Err(_) => receipt["diagnostic_save_failed"] = json!(true),
                };
                keep("cycle-failure.json", report);
                if ran == c::Gates::Host {
                    keep(
                        "owner-output.json",
                        failure::owner_output(&cycled.stderr, target.as_ref()),
                    );
                }
                return Err(if target.is_some() {
                    rejected("boot_target_unavailable")
                } else {
                    rejected(reason)
                });
            }
            result => result?,
        };
        // The broker accepts no flight whose cycle did not pass. One that left
        // only what the isolation cannot run is told apart by its record.
        let end_path = cycle_dir.join(c::FLIGHT_END);
        let left = cycle.boot_check_remaining
            && cycled.exit_code == Some(c::FLIGHT_NOT_ACCEPTED)
            && end_path.is_file()
            && {
                let end = regular(&end_path, MAX_RECORD_BYTES)?;
                artifacts.push(save(dir, "flight-end.json", &end)?);
                c::refused_for_its_verdict_alone(&end, &cycle)
            };
        if cycled.exit_code != Some(0) && !left {
            return Err(rejected(format!(
                "development_cycle_broker_refused:{}",
                cycled
                    .exit_code
                    .map_or_else(|| "none".to_string(), |code| code.to_string())
            )));
        }
        let (original_summary, pending_original) = match &timing {
            // Only a cycle that passed is an original to reuse from.
            _ if cycle.boot_check_remaining => (
                json!({"requested":capture.is_some(),"original_recorded":false,"reason":"boot_check_remaining"}),
                None,
            ),
            Some(timing) => reuse::prepare_original(
                capture,
                store,
                lane,
                &record,
                timing,
                subject.verified_tree,
                subject.format,
                generation,
                &mut |name, bytes| {
                    let reference = save(dir, name, bytes)?;
                    artifacts.push(reference.clone());
                    Ok(reference)
                },
            )?,
            None => (
                json!({"requested":capture.is_some(),"original_recorded":false,"reason":"timing_missing"}),
                None,
            ),
        };
        let reuse_summary = json!({"current":validated_reuse.as_ref().map(reuse::ValidatedReuse::summary),
            "original":original_summary,"acceptance_eligible":false,"release_proof":false});
        receipt["gate_reuse"] = reuse_summary.clone();
        Ok(Collected {
            cycle,
            record_ref,
            timing_ref,
            gate_refs,
            pending_original,
            reuse_summary,
        })
    })();
    receipt["artifacts"] = json!(artifacts);
    match &result {
        Ok(collected) => {
            receipt["outcome"] = json!(if collected.cycle.boot_check_remaining {
                "boot_check_remaining"
            } else {
                "passed"
            });
            receipt["cycle_id"] = json!(collected.cycle.cycle_id);
            receipt["gates"] = json!(collected.cycle.gates.len());
        }
        Err(error) => {
            receipt["outcome"] = json!("blocked");
            receipt["reason"] = json!(error.to_string());
        }
    }
    (receipt, result)
}

/// Binds the dependency area the cycle's gates used to this Task's
/// preparation. The sealed base xtask records what its isolated gate lane
/// prepared ([`crate::isolated::GateLane`]'s record, written before the first
/// gate); the record is saved as a Task artifact, then its tree must be the
/// verified tree and its dependency receipt a prepared area whose digest is
/// the one this Task prepared from the base Cargo.lock. A lane that prepared
/// anything else (a candidate that changed the locked crates, say) is
/// refused, as `cargo test --locked` over the Task's own area would refuse it.
fn gate_lane_dependencies(
    dir: &Path,
    lane: &Path,
    subject: &Subject<'_>,
    seed_opted: bool,
) -> (Value, Result<Value, TaskError>) {
    let mut receipt = json!({
        "schema": crate::deps::SCHEMA, "consumer": "canonical_gate_lane",
        "expected_vendor_sha256": subject.dependencies,
        "acceptance_eligible": false, "release_proof": false,
    });
    let result = (|| {
        let path = lane.join(GATE_LANE_RECORD);
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(rejected("canonical_gate_lane_record_missing"));
            }
            _ => {}
        }
        let bytes = regular(&path, MAX_RECORD_BYTES)?;
        let saved = save(dir, "isolated-candidate-lane.json", &bytes)?;
        receipt["artifacts"] = json!([saved]);
        let record: Value = serde_json::from_slice(&bytes)
            .map_err(|_| rejected("canonical_gate_lane_record_unreadable"))?;
        if record["schema"] != GATE_LANE_SCHEMA
            || record["candidate_execution"] != crate::isolated::SEATBELT_RUST_CARGO
        {
            return Err(rejected("canonical_gate_lane_record_unreadable"));
        }
        let prepared = &record["dependencies"];
        receipt["tree"] = record["tree"].clone();
        receipt["vendor_sha256"] = prepared["vendor_sha256"].clone();
        receipt["lock_sha256"] = prepared["lock_sha256"].clone();
        if record["tree"].as_str() != Some(subject.verified_tree) {
            return Err(rejected(
                "canonical_gate_lane_tree_differs_from_verified_tree",
            ));
        }
        if prepared["schema"] != crate::deps::SCHEMA
            || prepared["outcome"] != "prepared"
            || prepared["vendor_sha256"].as_str() != Some(subject.dependencies)
        {
            return Err(rejected("canonical_gate_lane_dependency_area_differs"));
        }
        // #239 P4: a gate target seed changes the gate's initial target, so
        // what the lane did with it is bound here; a lane this Task did not
        // opt in must not have one.
        let seeds: Vec<Value> = record["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|run| run.get("target_seed").cloned())
            .collect();
        let placements: Vec<Value> = record["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|run| run.get("target_seed_placement").cloned())
            .collect();
        if !seed_opted
            && (!record["target_seed"].is_null() || !seeds.is_empty() || !placements.is_empty())
        {
            return Err(rejected("canonical_gate_lane_seed_unrequested"));
        }
        // What the isolated lane removed of its own directory after the
        // gates (#195), as it recorded it; the binding above does not depend
        // on it.
        receipt["isolated_lane_cleanup"] = record["cleanup"].clone();
        let mut bound = json!({
            "consumer": "canonical_gate_lane", "vendor_sha256": subject.dependencies,
            "lock_sha256": prepared["lock_sha256"], "lane_record": saved,
            "isolated_lane_cleanup": record["cleanup"],
        });
        if seed_opted {
            bound["target_seed"] = json!({"lane": record["target_seed"], "runs": seeds,
                "placements": placements,
                "acceptance_eligible": false, "release_proof": false});
            receipt["target_seed"] = bound["target_seed"].clone();
        }
        Ok(bound)
    })();
    receipt["outcome"] = json!(if result.is_ok() { "matched" } else { "stopped" });
    if let Err(error) = &result {
        receipt["reason"] = json!(error.to_string());
    }
    (receipt, result)
}

#[cfg(test)]
#[path = "canonical_retire_tests.rs"]
mod retire_tests;

#[path = "lane_sweep.rs"]
mod lane_sweep;
#[path = "resident_lane.rs"]
pub(super) mod resident_lane;
pub(crate) use lane_sweep::SWEEP_SIDECAR;
pub(super) use lane_sweep::{
    WORK_CHILD_UNCONFIRMED, invalidate_unadoptable_bounded, leftover_lane_bounded,
    maintenance_hold_bounded, release_pending_bounded, republish_unfinished_bounded,
    retire_leftover_bounded, retire_payload_bounded, settle_absent_lane_bounded, sweep_work_hold,
    tidy_pending_bounded, unresolved_reason,
};
#[cfg(test)]
pub(super) use lane_sweep::{leftover_lane, maintenance_hold};

#[cfg(test)]
#[path = "canonical_reuse_collect_tests.rs"]
mod reuse_collect_tests;
