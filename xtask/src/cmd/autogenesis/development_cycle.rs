use super::gate_plan::{GateReuseMode, run_gate_plan_for_development_cycle};
use super::goal_current::{goal_current_value, goal_frontier_value};
use super::*;
#[cfg(unix)]
use anyhow::ensure;
use autogenesis_core::cycle_json_contract::{
    count_diagnostic_acceptance, first_impacted_semantic_measurement,
    parent_observation_matches_cycle,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io::Read as _;
#[cfg(unix)]
use std::os::fd::AsRawFd as _;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt as _};

#[path = "development_cycle_failed_archive.rs"]
mod failed_archive;
use self::failed_archive::{
    GenerationPreparationSnapshot, reset_mutable_cycle_artifacts_with_generation_snapshot,
};
#[path = "development_cycle_generated_docs.rs"]
mod generated_docs;
use self::generated_docs::prepare_generated_docs_if_needed;
#[path = "development_cycle_slo.rs"]
mod slo;
use crate::paths::target_resource_paths::{
    TOOL_OWNED_OUT_ROOTS, TargetResourceFile, ToolOwnedOutRoot, tool_owned_out_root_named,
};

pub const DEVELOPMENT_CYCLE_V1_SCHEMA: &str = "kagiroi.autogenesis.development_cycle.v1";
pub(super) const DEVELOPMENT_CYCLE_PHASES: [&str; 8] = [
    "generation_preparation",
    "goal_current",
    "impact",
    "preflight",
    "gate_plan",
    "live",
    "cleanup",
    "review_decision",
];
const DEVELOPMENT_CYCLE_HASH_ARTIFACTS: &[&str] = &[
    "development-cycle.json",
    "generation-preparation.json",
    "goal-current.json",
    "goal-frontier.json",
    "artifact-lifecycle-closeout.json",
    "review-decision.json",
    "development-cycle-slo.json",
    "current-cycle-reset.json",
];

// Diagnostic counters for this module and its children. The broker terminal
// owns the end-to-end clock; these counters only explain cycle-local work.
struct CyclePerfCounters {
    entry_started: Instant,
    entry_monotonic_ms: Option<u64>,
    reset_wall_us: u64,
    source_probe_count: u64,
    source_probe_failed_count: u64,
    source_probe_stdout_bytes: u64,
    source_probe_wall_us: u64,
    json_read_count: u64,
    json_read_failed_count: u64,
    json_read_bytes: u64,
    json_read_wall_us: u64,
    json_write_count: u64,
    json_write_failed_count: u64,
    json_published_bytes: u64,
    json_write_wall_us: u64,
    file_hash_count: u64,
    file_hash_failed_count: u64,
    file_hash_bytes: u64,
    file_hash_wall_us: u64,
    observer_metadata_wall_us: u64,
}

thread_local! {
    static CYCLE_PERF: RefCell<Option<CyclePerfCounters>> = const { RefCell::new(None) };
}

struct CyclePerfScope;

impl CyclePerfScope {
    fn begin() -> Self {
        CYCLE_PERF.with(|slot| {
            *slot.borrow_mut() = Some(CyclePerfCounters {
                entry_started: Instant::now(),
                entry_monotonic_ms: cycle_host_monotonic_ms(),
                reset_wall_us: 0,
                source_probe_count: 0,
                source_probe_failed_count: 0,
                source_probe_stdout_bytes: 0,
                source_probe_wall_us: 0,
                json_read_count: 0,
                json_read_failed_count: 0,
                json_read_bytes: 0,
                json_read_wall_us: 0,
                json_write_count: 0,
                json_write_failed_count: 0,
                json_published_bytes: 0,
                json_write_wall_us: 0,
                file_hash_count: 0,
                file_hash_failed_count: 0,
                file_hash_bytes: 0,
                file_hash_wall_us: 0,
                observer_metadata_wall_us: 0,
            });
        });
        Self
    }
}

impl Drop for CyclePerfScope {
    fn drop(&mut self) {
        CYCLE_PERF.with(|slot| *slot.borrow_mut() = None);
    }
}

fn cycle_perf_active() -> bool {
    CYCLE_PERF.with(|slot| slot.borrow().is_some())
}

fn cycle_perf_record(update: impl FnOnce(&mut CyclePerfCounters)) {
    CYCLE_PERF.with(|slot| {
        if let Some(counters) = slot.borrow_mut().as_mut() {
            update(counters);
        }
    });
}

fn elapsed_us(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

#[cfg(unix)]
fn cycle_host_monotonic_ms() -> Option<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    (unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } == 0
        && time.tv_sec >= 0
        && time.tv_nsec >= 0)
        .then(|| (time.tv_sec as u64).saturating_mul(1_000) + (time.tv_nsec as u64) / 1_000_000)
}

#[cfg(not(unix))]
fn cycle_host_monotonic_ms() -> Option<u64> {
    None
}

fn cycle_perf_snapshot(phases: &[Value]) -> Value {
    CYCLE_PERF.with(|slot| {
        let counters = slot.borrow();
        let Some(counters) = counters.as_ref() else {
            return Value::Null;
        };
        let broker_start = env::var("KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok());
        let observed_at = cycle_host_monotonic_ms();
        let phase_inclusive_wall_us = phases
            .iter()
            .filter_map(|phase| phase.get("inclusive_wall_us").and_then(Value::as_u64))
            .sum::<u64>();
        json!({
            "schema": "kagiroi.autogenesis.development_cycle_performance_observation.v1",
            "scope": "development_cycle_current_thread_direct_calls_before_final_publication",
            "spawned_worker_calls_included": false,
            "broker_parent_wall_included": false,
            "clock": "host_monotonic",
            "broker_request_started_monotonic_ms": broker_start,
            "cycle_entry_monotonic_ms": counters.entry_monotonic_ms,
            "cycle_prepublication_monotonic_ms": observed_at,
            "broker_request_to_cycle_entry_ms": broker_start
                .zip(counters.entry_monotonic_ms)
                .and_then(|(start, entry)| entry.checked_sub(start)),
            "cycle_entry_to_prepublication_wall_us": elapsed_us(counters.entry_started),
            "reset_wall_us": counters.reset_wall_us,
            "phase_inclusive_wall_us": phase_inclusive_wall_us,
            "source_probes": {
                "count": counters.source_probe_count,
                "failed_count": counters.source_probe_failed_count,
                "child_stdout_bytes": counters.source_probe_stdout_bytes,
                "wall_us": counters.source_probe_wall_us,
            },
            "json_io": {
                "read_count": counters.json_read_count,
                "read_failed_count": counters.json_read_failed_count,
                "read_post_operation_path_size_bytes": counters.json_read_bytes,
                "read_wall_us": counters.json_read_wall_us,
                "write_count": counters.json_write_count,
                "write_failed_count": counters.json_write_failed_count,
                "write_post_operation_path_size_bytes": counters.json_published_bytes,
                "write_wall_us": counters.json_write_wall_us,
                "byte_count_source": "post_operation_path_metadata",
                "exact_bytes_claim": false,
            },
            "file_hash": {
                "count": counters.file_hash_count,
                "failed_count": counters.file_hash_failed_count,
                "post_operation_path_size_bytes": counters.file_hash_bytes,
                "wall_us": counters.file_hash_wall_us,
                "byte_count_source": "post_operation_path_metadata",
                "exact_bytes_claim": false,
            },
            "observer_metadata_wall_us": counters.observer_metadata_wall_us,
            "observer_overhead_scope": "post_operation_path_metadata_only",
            "observer_final_publication_included": false,
            "acceptance_eligible": false,
            "release_proof": false,
        })
    })
}

// Keep the artifact helpers' durable publication and failure semantics intact.
// These wrappers only count calls made by DevelopmentCycle and its child modules.
fn read_json(path: &Path) -> Result<Value> {
    if !cycle_perf_active() {
        return super::artifact::read_json(path);
    }
    let started = Instant::now();
    let result = super::artifact::read_json(path);
    let operation_wall_us = elapsed_us(started);
    let (bytes, metadata_wall_us) = post_operation_path_size(path, result.is_ok());
    cycle_perf_record(|c| {
        c.json_read_count = c.json_read_count.saturating_add(1);
        c.json_read_failed_count = c
            .json_read_failed_count
            .saturating_add(u64::from(result.is_err()));
        c.json_read_bytes = c.json_read_bytes.saturating_add(bytes);
        c.json_read_wall_us = c.json_read_wall_us.saturating_add(operation_wall_us);
        c.observer_metadata_wall_us = c.observer_metadata_wall_us.saturating_add(metadata_wall_us);
    });
    result
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if !cycle_perf_active() {
        return super::artifact::write_json(path, value);
    }
    let started = Instant::now();
    let result = super::artifact::write_json(path, value);
    let operation_wall_us = elapsed_us(started);
    let (bytes, metadata_wall_us) = post_operation_path_size(path, result.is_ok());
    cycle_perf_record(|c| {
        c.json_write_count = c.json_write_count.saturating_add(1);
        c.json_write_failed_count = c
            .json_write_failed_count
            .saturating_add(u64::from(result.is_err()));
        c.json_published_bytes = c.json_published_bytes.saturating_add(bytes);
        c.json_write_wall_us = c.json_write_wall_us.saturating_add(operation_wall_us);
        c.observer_metadata_wall_us = c.observer_metadata_wall_us.saturating_add(metadata_wall_us);
    });
    result
}

fn sha256_file(path: &Path) -> Result<String> {
    if !cycle_perf_active() {
        return super::artifact::sha256_file(path);
    }
    let started = Instant::now();
    let result = super::artifact::sha256_file(path);
    let operation_wall_us = elapsed_us(started);
    let (bytes, metadata_wall_us) = post_operation_path_size(path, result.is_ok());
    cycle_perf_record(|c| {
        c.file_hash_count = c.file_hash_count.saturating_add(1);
        c.file_hash_failed_count = c
            .file_hash_failed_count
            .saturating_add(u64::from(result.is_err()));
        c.file_hash_bytes = c.file_hash_bytes.saturating_add(bytes);
        c.file_hash_wall_us = c.file_hash_wall_us.saturating_add(operation_wall_us);
        c.observer_metadata_wall_us = c.observer_metadata_wall_us.saturating_add(metadata_wall_us);
    });
    result
}

fn file_digest_evidence(path: &Path) -> Value {
    if !cycle_perf_active() {
        return super::artifact::file_digest_evidence(path);
    }
    let started = Instant::now();
    let evidence = super::artifact::file_digest_evidence(path);
    let valid = evidence.get("digest").and_then(Value::as_str).is_some();
    let operation_wall_us = elapsed_us(started);
    let (bytes, metadata_wall_us) = post_operation_path_size(path, valid);
    cycle_perf_record(|c| {
        c.file_hash_count = c.file_hash_count.saturating_add(1);
        c.file_hash_failed_count = c.file_hash_failed_count.saturating_add(u64::from(!valid));
        c.file_hash_bytes = c.file_hash_bytes.saturating_add(bytes);
        c.file_hash_wall_us = c.file_hash_wall_us.saturating_add(operation_wall_us);
        c.observer_metadata_wall_us = c.observer_metadata_wall_us.saturating_add(metadata_wall_us);
    });
    evidence
}

fn post_operation_path_size(path: &Path, applicable: bool) -> (u64, u64) {
    if !applicable {
        return (0, 0);
    }
    let started = Instant::now();
    let size = fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    (size, elapsed_us(started))
}

#[derive(Clone, Debug)]
struct LiveRequirement {
    scenario: String,
    evidence_contract: String,
    changed_paths: Vec<String>,
}

pub fn run_development_cycle(args: &DevelopmentCycleArgs) -> Result<()> {
    validate_development_cycle_args(args)?;
    let broker_context = development_cycle_broker_context(|name| std::env::var(name).ok())?;
    run_development_cycle_with_context(args, &broker_context)
}

pub(super) fn development_cycle_broker_context(
    mut read: impl FnMut(&str) -> Option<String>,
) -> Result<Value> {
    let mut context = serde_json::Map::new();
    for (field, variable) in [
        ("action_id", "KAGIROI_BUILD_BROKER_ACTION_ID"),
        (
            "owner_episode_digest",
            "KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST",
        ),
        (
            "semantic_env_digest",
            "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
        ),
        (
            "source_generation",
            "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
        ),
    ] {
        let value = read(variable)
            .with_context(|| format!("development cycle broker context missing: {field}"))?;
        if !cycle_sha256_identity(&value) {
            bail!("development cycle broker context invalid: {field}");
        }
        context.insert(field.to_string(), json!(value));
    }
    Ok(Value::Object(context))
}

fn run_development_cycle_with_context(
    args: &DevelopmentCycleArgs,
    broker_context: &Value,
) -> Result<()> {
    let _perf_scope = CyclePerfScope::begin();
    let cleanup_path = args.artifact_dir.join("artifact-lifecycle-closeout.json");
    let preexisting_cleanup_digest = sha256_file(&cleanup_path).ok();
    let reset_path = args.artifact_dir.join("current-cycle-reset.json");
    let preexisting_reset_version = regular_file_version_marker(&reset_path);
    let result = run_development_cycle_inner(args, broker_context);
    let cleanup_was_refreshed = sha256_file(&cleanup_path)
        .ok()
        .is_some_and(|digest| Some(digest) != preexisting_cleanup_digest);
    let reset_was_refreshed = regular_file_version_marker(&reset_path) != preexisting_reset_version;
    if !cleanup_was_refreshed && reset_was_refreshed {
        let emergency_error = result.as_ref().err().map(ToString::to_string);
        if let Err(closeout_error) =
            write_emergency_cycle_closeout(args, broker_context, emergency_error.as_deref())
        {
            return match result {
                Ok(()) => Err(closeout_error.context("write emergency development-cycle closeout")),
                Err(primary) => Err(primary.context(format!(
                    "emergency development-cycle closeout also failed: {closeout_error:#}"
                ))),
            };
        }
    }
    result
}

fn validate_development_cycle_args(args: &DevelopmentCycleArgs) -> Result<()> {
    ensure!(
        !args.local_merge_warnings
            || (args.changed
                && args.merge_gates
                && args.ensure_target
                && !args.strict
                && !args.plan_only
                && !args.no_live
                && !args.allow_blocked_exit_zero
                && args.target.is_none()
                && args.isolated_candidate_execution.is_none()),
        "local merge warnings require a full local merge cycle"
    );
    reject_retired_artifact_root(&args.artifact_dir)
}

fn reject_retired_artifact_root(path: &Path) -> Result<()> {
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::CurDir | std::path::Component::ParentDir
        )
    }) {
        bail!("canonical development cycle artifact root rejects traversal components");
    }
    let cwd = std::env::current_dir()?;
    let quarantine = cwd.join("out/reactor/development-feedback-v1");
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let lexical_overlap = absolute.starts_with(&quarantine) || quarantine.starts_with(&absolute);
    let physical_path = resolve_path_from_existing_ancestor(&absolute)?;
    let physical_quarantine = resolve_path_from_existing_ancestor(&quarantine)?;
    let physical_overlap = physical_path.starts_with(&physical_quarantine)
        || physical_quarantine.starts_with(&physical_path);
    if lexical_overlap || physical_overlap {
        bail!("canonical development cycle rejects retired artifact root");
    }
    Ok(())
}

fn resolve_path_from_existing_ancestor(path: &Path) -> Result<PathBuf> {
    let mut ancestor = path;
    let mut suffix = Vec::new();
    while !ancestor.exists() {
        suffix.push(
            ancestor
                .file_name()
                .context("artifact path has no existing ancestor")?
                .to_os_string(),
        );
        ancestor = ancestor
            .parent()
            .context("artifact path has no existing parent")?;
    }
    let mut resolved = fs::canonicalize(ancestor)?;
    for component in suffix.into_iter().rev() {
        resolved.push(component);
    }
    Ok(resolved)
}

fn cycle_sha256_identity(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn regular_file_version_marker(path: &Path) -> Option<String> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        Some(format!(
            "{}:{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec()
        ))
    }
    #[cfg(not(unix))]
    {
        Some(format!("{}:{:?}", metadata.len(), metadata.modified().ok()))
    }
}

/// Owned resources of the targets the prior cycle ensured, reclaimed before
/// the reset archives and removes its `live/` directory. Each
/// `live/<requirement>/target/target-session.json` goes through the target's
/// exact owner-manifest reclaim (`reclaim_dead_target_owned_resources`): a dead
/// owner's RAM backing and vmstate are removed and its manifest moves to the
/// terminal `reclaimed` state; an owner already terminal is checked again and
/// left as it is. Ownership checks and size limits stay the target's. A target
/// that never spawned was closed by its own start-failure cleanup. Any other
/// target (still running, owner unproven, cleanup incomplete) blocks: the
/// reset would remove the only record that owns its resources.
fn reclaim_prior_cycle_targets(artifact_dir: &Path) -> Result<Value> {
    let live_root = artifact_dir.join("live");
    let mut sessions = Vec::new();
    match fs::symlink_metadata(&live_root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("inspect {}", live_root.display()));
        }
        Ok(metadata) if !metadata.file_type().is_dir() => {
            bail!(
                "PRIOR_CYCLE_LIVE_ROOT_NOT_DIRECTORY:{}",
                live_root.display()
            );
        }
        Ok(_) => {
            for entry in
                fs::read_dir(&live_root).with_context(|| format!("read {}", live_root.display()))?
            {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let session = entry.path().join("target").join("target-session.json");
                if fs::symlink_metadata(&session).is_ok_and(|meta| meta.file_type().is_file()) {
                    sessions.push(session);
                }
            }
        }
    }
    sessions.sort();
    let mut targets = Vec::new();
    let mut blocking_reason = None;
    for session in &sessions {
        let receipt = super::target_run::reclaim_dead_target_owned_resources(session)
            .unwrap_or_else(|error| {
                json!({
                    "target": path_str(session),
                    "acceptance_eligible": false,
                    "blocking_reason": "TARGET_RECLAIM_FAILED",
                    "failure_detail": format!("{error:#}"),
                })
            });
        let accepted = receipt.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
        let start_cleaned = receipt.get("pid").is_none_or(Value::is_null)
            && receipt
                .get("owner_manifest_classification")
                .and_then(Value::as_str)
                == Some("terminal_failed_start_cleaned");
        let outcome =
            if accepted && receipt.get("already_terminal").and_then(Value::as_bool) == Some(true) {
                "already_terminal"
            } else if accepted {
                "reclaimed"
            } else if start_cleaned {
                "never_spawned_start_cleaned"
            } else {
                "blocked"
            };
        if outcome == "blocked" && blocking_reason.is_none() {
            blocking_reason = Some(format!(
                "{}:{}",
                receipt
                    .get("blocking_reason")
                    .and_then(Value::as_str)
                    .unwrap_or("TARGET_RECLAIM_FAILED"),
                path_str(session)
            ));
        }
        targets.push(json!({"target": path_str(session), "outcome": outcome, "receipt": receipt}));
    }
    let accepted = blocking_reason.is_none();
    Ok(json!({
        "schema": "kagiroi.autogenesis.prior_cycle_target_reclaim.v1",
        "live_root": path_str(&live_root),
        "target_count": targets.len(),
        "targets": targets,
        "ownership_policy": "target reclaim_dead_target_owned_resources (exact owner manifest, dead pid, size limits unchanged)",
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": "artifact_lifecycle_receipt",
        "blocking_reason": blocking_reason.unwrap_or_else(|| "not_applicable".to_string()),
    }))
}

/// The cycle-start reset, after the prior cycle's targets are reclaimed. A
/// target that blocks stops the cycle here, before anything is archived or
/// removed.
fn reset_cycle_artifacts_after_target_reclaim(
    artifact_dir: &Path,
) -> Result<(Value, Option<GenerationPreparationSnapshot>)> {
    let reclaim = reclaim_prior_cycle_targets(artifact_dir)?;
    if reclaim.get("acceptance_eligible").and_then(Value::as_bool) != Some(true) {
        bail!(
            "PRIOR_CYCLE_TARGET_RECLAIM_BLOCKED:{}",
            reclaim
                .get("blocking_reason")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        );
    }
    let (mut reset_report, previous_generation_preparation) =
        reset_mutable_cycle_artifacts_with_generation_snapshot(artifact_dir)?;
    reset_report["prior_cycle_target_reclaim"] = reclaim;
    Ok((reset_report, previous_generation_preparation))
}

fn run_development_cycle_inner(args: &DevelopmentCycleArgs, broker_context: &Value) -> Result<()> {
    fs::create_dir_all(&args.artifact_dir)
        .with_context(|| format!("create {}", args.artifact_dir.display()))?;
    let reset_started = Instant::now();
    let (reset_report, previous_generation_preparation) =
        reset_cycle_artifacts_after_target_reclaim(&args.artifact_dir)?;
    write_json(
        &args.artifact_dir.join("current-cycle-reset.json"),
        &reset_report,
    )?;
    cycle_perf_record(|c| c.reset_wall_us = elapsed_us(reset_started));
    let cycle_started_at = now_ms();
    let cycle_started = Instant::now();
    let git = git_provenance().unwrap_or_else(|err| json!({"error": err.to_string()}));
    let cycle_id = run_id("development-cycle", &git);
    let orphan_baseline_path = args.artifact_dir.join("artifact-lifecycle-baseline.json");
    let orphan_baseline = scan_or_cleanup_orphan_target_resources(Path::new("out"), false)?;
    write_json(&orphan_baseline_path, &orphan_baseline)?;
    let baseline_unclassified_resources = unclassified_resource_identity_set(&orphan_baseline);
    let pre_prepare_generation = workspace_generation()?;
    let prepare_started = Instant::now();
    let preparation_path = args.artifact_dir.join("generation-preparation.json");
    let preparation = prepare_generated_docs_if_needed(
        &args.base,
        &pre_prepare_generation,
        previous_generation_preparation.as_ref(),
    )?;
    write_json(&preparation_path, &preparation)?;
    let initial_generation = workspace_generation()?;
    let preparation_accepted = preparation
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true)
        && preparation
            .get("post_source_generation")
            .and_then(Value::as_str)
            == Some(initial_generation.as_str());
    let mut phases = vec![phase_value_observed(
        "generation_preparation",
        prepare_started,
        if preparation_accepted {
            "passed"
        } else {
            "blocked"
        },
        &preparation_path,
        preparation
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("GENERATION_PREPARATION_INVALID")
            .to_string(),
        &initial_generation,
        Some(ReusedSourceObservation {
            generation: &initial_generation,
            observed_by: "initial_generation_probe",
        }),
    )?];
    if !preparation_accepted {
        return finish_development_cycle(
            args,
            broker_context,
            &cycle_id,
            cycle_started_at,
            cycle_started.elapsed(),
            &git,
            &initial_generation,
            phases,
            false,
            "GENERATION_PREPARATION_BLOCKED",
            None,
        );
    }

    let goal_current_path = args.artifact_dir.join("goal-current.json");
    let goal_started = Instant::now();
    let goal_result = goal_current_value(&args.goal).and_then(|current| {
        let frontier = goal_frontier_value(&current);
        write_json(&goal_current_path, &current)?;
        write_json(&args.artifact_dir.join("goal-frontier.json"), &frontier)?;
        Ok(current)
    });
    let goal_accepted = goal_result.as_ref().ok().is_some_and(|value| {
        schema::validate_goal_current_v1_for_source_generation(value, &initial_generation).is_ok()
            && value.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
    });
    phases.push(phase_value_with_probe(
        "goal_current",
        goal_started,
        if goal_accepted { "passed" } else { "blocked" },
        &goal_current_path,
        goal_result
            .as_ref()
            .err()
            .map(ToString::to_string)
            .or_else(|| artifact_blocking_reason(&goal_current_path))
            .unwrap_or_else(|| "not_applicable".to_string()),
        &initial_generation,
    )?);

    if !goal_accepted {
        return finish_development_cycle(
            args,
            broker_context,
            &cycle_id,
            cycle_started_at,
            cycle_started.elapsed(),
            &git,
            &initial_generation,
            phases,
            false,
            "GOAL_CURRENT_NOT_ACCEPTED",
            None,
        );
    }

    let impact_dir = args.artifact_dir.join("impact");
    let impact_path = impact_dir.join("autogenesis-impact-report.json");
    let impact_started = Instant::now();
    // The one changed-path scan of this cycle. GatePlan plans from the same
    // inventory; the scan is fenced by `initial_generation` before it and a
    // fresh probe after it, and the phase and post-gate probes still run.
    let impact_result = run_impact_for_development_cycle(
        &ImpactArgs {
            base: args.base.clone(),
            artifact_dir: impact_dir,
            strict: false,
        },
        &initial_generation,
    );
    let impact = read_json(&impact_path).unwrap_or_else(|err| json!({"error": err.to_string()}));
    let impact_accepted = impact_result.is_ok()
        && impact.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    let live_requirements = impact_live_requirements(&impact);
    let live_required = !live_requirements.is_empty();
    phases.push(phase_value_with_probe(
        "impact",
        impact_started,
        if impact_accepted { "passed" } else { "blocked" },
        &impact_path,
        impact_result
            .as_ref()
            .err()
            .map(|err| err.to_string())
            .or_else(|| artifact_blocking_reason(&impact_path))
            .unwrap_or_else(|| "not_applicable".to_string()),
        &initial_generation,
    )?);

    let preflight_dir = args.artifact_dir.join("preflight");
    let preflight_path = preflight_dir.join("autogenesis-preflight.json");
    let preflight_started = Instant::now();
    let preflight_required = development_cycle_preflight_required(live_required, args);
    let preflight_planned = args.plan_only && live_required;
    let (preflight_result, preflight) = if preflight_required {
        let result = run_preflight(&PreflightArgs {
            mode: "fast-interactive".to_string(),
            target: args.target.clone(),
            baseline: args.baseline.clone(),
            artifact_dir: preflight_dir,
            strict: false,
        });
        let artifact =
            read_json(&preflight_path).unwrap_or_else(|err| json!({"error": err.to_string()}));
        (result, artifact)
    } else {
        fs::create_dir_all(&preflight_dir)
            .with_context(|| format!("create {}", preflight_dir.display()))?;
        let artifact = json!({
            "schema": "kagiroi.autogenesis.development_cycle_preflight.v1",
            "cycle_id": cycle_id,
            "source_generation": initial_generation,
            "required": false,
            "reason": if preflight_planned { "DEVELOPMENT_CYCLE_PLAN_ONLY" } else if live_required { "LIVE_EXPLICITLY_DISABLED" } else { "IMPACT_DOES_NOT_REQUIRE_LIVE_TARGET" },
            "verdict": if preflight_planned { "planned" } else { "not_required" },
            "status": if preflight_planned { "planned" } else { "done" },
            "blocked": false,
            "release_proof": false,
            "acceptance_eligible": !preflight_planned,
            "role": if preflight_planned { DIAGNOSTIC_ROLE } else { "fast_path_structured_receipt" },
            "blocking_reason": if preflight_planned { "DEVELOPMENT_CYCLE_PLAN_ONLY" } else { "not_applicable" },
        });
        write_json(&preflight_path, &artifact)?;
        (Ok(()), artifact)
    };
    let preflight_ready = !preflight_required
        || (preflight_result.is_ok()
            && preflight.get("verdict").and_then(Value::as_str) == Some("ready")
            && preflight
                .get("acceptance_eligible")
                .and_then(Value::as_bool)
                == Some(true));
    // A preflight that did not run only wrote its not-required record.
    let preflight_observation = if preflight_required {
        None
    } else {
        last_phase_observation(&phases, "impact_phase_observation")
    };
    let preflight_phase = phase_value_observed(
        "preflight",
        preflight_started,
        if preflight_planned {
            "planned"
        } else if !preflight_required {
            "not_required"
        } else if preflight_ready {
            "passed"
        } else if live_required && !args.no_live && !args.ensure_target {
            "typed_blocked"
        } else {
            "not_required"
        },
        &preflight_path,
        if preflight_planned {
            "DEVELOPMENT_CYCLE_PLAN_ONLY".to_string()
        } else if preflight_ready || !preflight_required || args.ensure_target {
            "not_applicable".to_string()
        } else {
            preflight_result
                .err()
                .map(|err| err.to_string())
                .or_else(|| artifact_blocking_reason(&preflight_path))
                .unwrap_or_else(|| "FAST_PATH_PREFLIGHT_NOT_READY".to_string())
        },
        &initial_generation,
        preflight_observation,
    )?;
    phases.push(preflight_phase);

    let gate_dir = args.artifact_dir.join("gate-plan");
    let gate_path = gate_dir.join("autogenesis-gate-plan.json");
    let gate_started = Instant::now();
    let gate_result = match impact_result.as_ref() {
        Ok(inventory) if impact_accepted => run_gate_plan_for_development_cycle(
            &development_cycle_gate_plan_args(args, gate_dir),
            &initial_generation,
            inventory,
            &cycle_id,
            GateReuseMode::from_no_gate_reuse(args.no_gate_reuse),
        ),
        _ => Err(anyhow::anyhow!("IMPACT_NOT_ACCEPTED")),
    };
    let gate = read_json(&gate_path).unwrap_or_else(|err| json!({"error": err.to_string()}));
    let gate_accepted = gate_result.is_ok()
        && if args.plan_only {
            gate.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        } else {
            gate.get("completion_acceptance_eligible")
                .and_then(Value::as_bool)
                == Some(true)
                || (args.isolated_candidate_execution == Some(CandidateExecution::SeatbeltCargo)
                    && gate["gate_result_contract"]["schema"]
                        == "kagiroi.autogenesis.diagnostic_gate_results.v1"
                    && gate["gate_result_contract"]["mode"] == "isolated_diagnostic"
                    && gate["completion_diagnostic_eligible"] == true
                    && gate["diagnostic_obligations_satisfied"] == true
                    && gate["acceptance_eligible"] == false
                    && gate["completion_acceptance_eligible"] == false)
        };
    // When this cycle's GatePlan ran its gates it probed the source after the
    // last gate and only wrote its own reports after that probe.
    let gate_observation = gate
        .get("post_gate_source_generation")
        .and_then(Value::as_str)
        .filter(|_| {
            gate_result.is_ok()
                && gate.get("source_generation_fence").and_then(Value::as_str)
                    == Some("development_cycle_inventory_probes_plus_post_gate_probe")
        })
        .map(|generation| ReusedSourceObservation {
            generation,
            observed_by: "gate_plan_post_gate_probe",
        });
    let gate_phase = phase_value_observed(
        "gate_plan",
        gate_started,
        if gate_accepted {
            if gate
                .pointer("/verification_scope/accepted_noop")
                .and_then(Value::as_bool)
                == Some(true)
            {
                "not_required"
            } else if args.plan_only {
                "planned"
            } else {
                "passed"
            }
        } else {
            "blocked"
        },
        &gate_path,
        gate_result
            .err()
            .map(|err| err.to_string())
            .or_else(|| artifact_completion_blocking_reason(&gate_path))
            .unwrap_or_else(|| "not_applicable".to_string()),
        &initial_generation,
        gate_observation,
    )?;
    phases.push(gate_phase);

    let live_root = args.artifact_dir.join("live");
    let live_path = live_root.join("development-cycle-live-requirements.json");
    let live_started = Instant::now();
    fs::create_dir_all(&live_root).with_context(|| format!("create {}", live_root.display()))?;
    let mut live_results = Vec::new();
    let mut live_nonces = BTreeSet::new();
    let mut live_source_failure = None;
    let mut live_deferred =
        development_cycle_live_skip(args, live_required, gate_accepted, preflight_ready);
    let mut shared_guest_slot = None;
    if live_deferred.is_none()
        && let Some(ticket) = &args.guest_slot_ticket
    {
        match claim_shared_guest_slot(ticket) {
            Ok(Some(slot)) => shared_guest_slot = Some(slot),
            Ok(None) => {
                live_deferred = Some(("typed_blocked", "SHARED_GUEST_SLOT_BUSY".into(), false))
            }
            Err(error) => {
                live_deferred = Some((
                    "typed_blocked",
                    format!("SHARED_GUEST_SLOT_UNAVAILABLE: {error}"),
                    false,
                ))
            }
        }
    }
    let live_executed = live_deferred.is_none();
    // Every requirement is selected once before any target starts, so one that
    // never runs still carries its own path or reason (#262).
    let local_merge = args.local_merge_warnings
        && args.merge_gates
        && args.ensure_target
        && !args.strict
        && live_executed
        && git["dirty"] == false;
    let live_preselections = if live_required {
        let _cycle_context = ScopedEnvVar::set("KAGIROI_DEVELOPMENT_CYCLE_ID", &cycle_id);
        let _source_context = ScopedEnvVar::set("KAGIROI_SOURCE_GENERATION", &initial_generation);
        live_requirements
            .iter()
            .enumerate()
            .map(|(index, requirement)| {
                dev_loop_live_preselection(
                    &live_requirement_dev_loop_args(args, &live_root, index, requirement),
                    &git,
                    Some((&gate, &gate_path)),
                    local_merge.then_some(initial_generation.as_str()),
                )
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut live_not_started = Vec::new();
    let (live_status, live_blocking_reason, live_accepted) = if let Some(deferred) = live_deferred {
        deferred
    } else {
        let _cycle_context = ScopedEnvVar::set("KAGIROI_DEVELOPMENT_CYCLE_ID", &cycle_id);
        let _source_context = ScopedEnvVar::set("KAGIROI_SOURCE_GENERATION", &initial_generation);
        for (index, requirement) in live_requirements.iter().enumerate() {
            // Check the real source again before granting this requirement a
            // target. A previous operation's successful closeout cannot bind
            // the next operation after the workspace changed.
            match workspace_generation() {
                Ok(observed) if observed == initial_generation => {}
                Ok(observed) => {
                    live_source_failure = Some(json!({
                        "blocking_reason": "STALE_SOURCE_GENERATION",
                        "scenario": requirement.scenario, "observed": observed,
                    }));
                    break;
                }
                Err(error) => {
                    live_source_failure = Some(json!({
                        "blocking_reason": "LIVE_SOURCE_GENERATION_UNAVAILABLE",
                        "scenario": requirement.scenario, "error": error.to_string(),
                    }));
                    break;
                }
            }
            let preselection = live_preselections
                .get(index)
                .cloned()
                .unwrap_or(Value::Null);
            if live_unstarted_reason(&preselection).is_some() {
                // No target was started. Continue with every runnable requirement.
                // An operation rejected after it starts still stops the cycle.
                live_not_started.push(index);
                continue;
            }
            let dev_loop_args =
                live_requirement_dev_loop_args(args, &live_root, index, requirement);
            let closeout_path = dev_loop_args.artifact_dir.join("dev-loop-closeout.json");
            let live_result =
                run_dev_loop_with_cycle_gates(&dev_loop_args, Some((&gate, &gate_path)));
            let closeout =
                read_json(&closeout_path).unwrap_or_else(|err| json!({"error": err.to_string()}));
            let validation = validate_live_requirement_closeout(
                requirement,
                &closeout,
                &initial_generation,
                &mut live_nonces,
            );
            let accepted = live_result.is_ok()
                && validation
                    .get("acceptance_eligible")
                    .and_then(Value::as_bool)
                    == Some(true);
            let blocking_reason = live_result
                .as_ref()
                .err()
                .map(ToString::to_string)
                .or_else(|| {
                    validation
                        .get("blocking_reason")
                        .and_then(Value::as_str)
                        .filter(|reason| *reason != "not_applicable")
                        .map(str::to_string)
                })
                .or_else(|| artifact_blocking_reason(&closeout_path))
                .unwrap_or_else(|| "not_applicable".to_string());
            live_results.push(json!({
                "scenario": requirement.scenario,
                "requirement_index": index,
                "preselection": live_preselection_summary(&preselection),
                "evidence_contract": requirement.evidence_contract,
                "changed_paths": requirement.changed_paths,
                "artifact": file_digest_evidence(&closeout_path),
                "validation": validation,
                "command_result_ok": live_result.is_ok(),
                "acceptance_eligible": accepted,
                "blocking_reason": blocking_reason,
            }));
            if !accepted {
                break;
            }
        }
        let accepted = live_results.len() == live_requirements.len()
            && live_results.iter().all(|result| {
                result.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
            });
        let not_started = live_not_started
            .iter()
            .filter_map(|index| live_preselections.get(*index))
            .collect::<Vec<_>>();
        let reason = live_results
            .iter()
            .chain(live_source_failure.iter())
            .chain(not_started)
            .find_map(|result| {
                result
                    .get("blocking_reason")
                    .and_then(Value::as_str)
                    .filter(|reason| *reason != "not_applicable")
            })
            .unwrap_or(if accepted {
                "not_applicable"
            } else {
                "LIVE_REQUIREMENTS_INCOMPLETE"
            })
            .to_string();
        (
            if accepted { "passed" } else { "typed_blocked" },
            reason,
            accepted,
        )
    };
    let live_report = json!({
        "schema": "kagiroi.autogenesis.development_cycle_live_requirements.v1",
        "cycle_id": cycle_id,
        "source_generation": initial_generation,
        "required": live_required,
        "not_required_reason": if live_required { Value::Null } else { json!("IMPACT_DOES_NOT_REQUIRE_LIVE_TARGET") },
        "requirements": live_requirements.iter().map(|requirement| json!({
            "scenario": requirement.scenario,
            "evidence_contract": requirement.evidence_contract,
            "changed_paths": requirement.changed_paths,
        })).collect::<Vec<_>>(),
        "shared_guest_slot_ticket": args.guest_slot_ticket,
        "shared_guest_slot_held": shared_guest_slot.is_some(),
        "source_probe_failure": live_source_failure,
        "unevaluated_requirements": unevaluated_live_requirements(
            &live_requirements,
            &live_results,
            &live_blocking_reason,
            &live_preselections,
            live_executed,
        ),
        "requirement_evaluations": live_requirement_evaluations(
            &live_requirements,
            &live_results,
            &live_blocking_reason,
            &live_preselections,
            live_executed,
        ),
        "results": live_results,
        "completed_requirement_count": live_results.len(),
        "required_requirement_count": live_requirements.len(),
        "release_proof": false,
        "acceptance_eligible": live_accepted,
        "role": if live_accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": live_blocking_reason,
    });
    let merge_warnings = local_merge
        && autogenesis_core::cycle_json_contract::local_merge_warnings_only(&live_report);
    write_json(&live_path, &live_report)?;
    // A live phase that did not run only wrote its deferred record.
    let live_observation = if live_executed {
        None
    } else {
        last_phase_observation(&phases, "gate_plan_phase_observation")
    };
    let live_phase = phase_value_observed(
        "live",
        live_started,
        if merge_warnings {
            "warning"
        } else {
            live_status
        },
        &live_path,
        live_report
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("LIVE_REQUIREMENTS_INVALID")
            .to_string(),
        &initial_generation,
        live_observation,
    )?;
    phases.push(live_phase);

    let cleanup_started = Instant::now();
    let removed_temp_files = cleanup_owned_temp_files(&args.artifact_dir, std::process::id())?;
    let cleanup_path = args.artifact_dir.join("artifact-lifecycle-closeout.json");
    let orphan_cleanup_first =
        scan_or_cleanup_orphan_target_resources(Path::new("out"), args.apply_owned_orphan_cleanup)?;
    thread::sleep(Duration::from_millis(500));
    let orphan_cleanup =
        scan_or_cleanup_orphan_target_resources(Path::new("out"), args.apply_owned_orphan_cleanup)?;
    let first_resource_state = orphan_resource_state_digest(&orphan_cleanup_first);
    let final_resource_state = orphan_resource_state_digest(&orphan_cleanup);
    let resource_state_stable = first_resource_state == final_resource_state;
    let final_unclassified_resources = unclassified_resource_identity_set(&orphan_cleanup);
    let newly_unclassified_resources = final_unclassified_resources
        .difference(&baseline_unclassified_resources)
        .cloned()
        .collect::<Vec<_>>();
    let cycle_owned_ram_backing_survivors = orphan_cleanup
        .get("resources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|resource| {
            resource.get("parent_cycle_id").and_then(Value::as_str) == Some(cycle_id.as_str())
                && resource.get("active_owner").and_then(Value::as_bool) != Some(true)
                && resource.get("retained_evidence").and_then(Value::as_bool) != Some(true)
                && resource.get("exists_after").and_then(Value::as_bool) == Some(true)
        })
        .count() as u64;
    let retained_primary_artifact_backing_count = orphan_cleanup
        .get("retained_primary_artifact_backing_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cleanup_observed_after_ms = cleanup_started.elapsed().as_millis() as u64;
    let orphan_postcondition_met_within_deadline = cycle_owned_ram_backing_survivors == 0
        && newly_unclassified_resources.is_empty()
        && resource_state_stable
        && cleanup_observed_after_ms <= 60_000;
    let global_cleanup_accepted = orphan_cleanup
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let cleanup_accepted = cycle_owned_ram_backing_survivors == 0
        && orphan_postcondition_met_within_deadline
        && (!args.apply_owned_orphan_cleanup || global_cleanup_accepted);
    let cleanup = json!({
        "schema": "kagiroi.autogenesis.artifact_lifecycle_closeout.v1",
        "cycle_id": cycle_id,
        "owned_temp_files_removed": removed_temp_files,
        "cycle_owned_ram_backing_survivors": cycle_owned_ram_backing_survivors,
        "artifact_lifecycle_baseline": file_digest_evidence(&orphan_baseline_path),
        "preexisting_unclassified_resource_count": baseline_unclassified_resources.len(),
        "final_unclassified_resource_count": final_unclassified_resources.len(),
        "newly_unclassified_resource_count": newly_unclassified_resources.len(),
        "newly_unclassified_resources": newly_unclassified_resources,
        "global_cleanup_acceptance_eligible": global_cleanup_accepted,
        "global_cleanup_residual_is_not_cycle_acceptance": !global_cleanup_accepted,
        "orphan_postcondition_deadline_ms": 60_000,
        "orphan_postcondition_observed_after_ms": cleanup_observed_after_ms,
        "orphan_postcondition_reference_event": "cleanup_phase_start_after_invalidated_gates_and_live",
        "orphan_zero_stability_window_ms": 500,
        "orphan_resource_state_first_digest": first_resource_state,
        "orphan_resource_state_final_digest": final_resource_state,
        "orphan_resource_state_stable": resource_state_stable,
        "orphan_cleanup_first_scan_observation": {
            "inventory_scan_duration_us": orphan_cleanup_first.get("inventory_scan_duration_us"),
            "scan_total_wall_us": orphan_cleanup_first.get("scan_total_wall_us"),
            "inventory_directory_count": orphan_cleanup_first.get("inventory_directory_count"),
            "inventory_file_count": orphan_cleanup_first.get("inventory_file_count"),
            "owner_manifest_path_count": orphan_cleanup_first.get("owner_manifest_path_count"),
            "resource_count": orphan_cleanup_first
                .get("resources")
                .and_then(Value::as_array)
                .map(Vec::len),
            "acceptance_eligible": false,
            "release_proof": false,
        },
        "orphan_postcondition_met_within_deadline": orphan_postcondition_met_within_deadline,
        "orphan_target_resource_cleanup": orphan_cleanup,
        "retained_primary_artifact_backing_count": retained_primary_artifact_backing_count,
        "retained_primary_artifacts_are_not_orphans": true,
        "ownership_fenced_orphan_cleanup_applied": args.apply_owned_orphan_cleanup,
        "orphan_cleanup_default_mode": "dry_run",
        "orphan_scan_only_does_not_block_preexisting_digest_bound_residual": !args.apply_owned_orphan_cleanup,
        "preexisting_global_residual_excluded_only_by_baseline_identity": !args.apply_owned_orphan_cleanup,
        "unknown_resource_gc_applied": false,
        "unknown_resource_gc_requires_explicit_authorization": true,
        "release_proof": false,
        "acceptance_eligible": cleanup_accepted,
        "role": if cleanup_accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if cleanup_accepted { "not_applicable" } else { "ORPHAN_TARGET_RESOURCE_CLEANUP_INCOMPLETE" },
    });
    write_json(&cleanup_path, &cleanup)?;
    phases.push(phase_value_with_probe(
        "cleanup",
        cleanup_started,
        if cleanup_accepted {
            "passed"
        } else {
            "blocked"
        },
        &cleanup_path,
        if cleanup_accepted {
            "not_applicable".to_string()
        } else {
            "ORPHAN_TARGET_RESOURCE_CLEANUP_INCOMPLETE".to_string()
        },
        &initial_generation,
    )?);

    let review_started = Instant::now();
    let review_path = args.artifact_dir.join("review-decision.json");
    let pre_review_accepted =
        impact_accepted && gate_accepted && live_accepted && cleanup_accepted && !args.plan_only;
    let merge_review = merge_warnings && impact_accepted && gate_accepted && cleanup_accepted;
    let plan_ready = args.plan_only && impact_accepted && gate_accepted && cleanup_accepted;
    let phase_ledger_digest = sha256_json(&Value::Array(phases.clone()));
    let review = json!({
        "schema": "kagiroi.autogenesis.development_cycle_review_decision.v1",
        "cycle_id": cycle_id,
        "source_generation": initial_generation,
        "phase_ledger_digest": phase_ledger_digest,
        "review_scope": "local_development_cycle",
        "review_authority": "deterministic_contract_validator",
        "publication_authority": false,
        "direct_merge": false,
        "human_review_required_for_publish": true,
        "release_proof": false,
        "decision": if plan_ready { "plan_ready" } else if pre_review_accepted { "accept_local_cycle" } else if merge_review { "local_merge_with_warnings" } else { "reject_or_block" },
        "acceptance_eligible": pre_review_accepted,
        "role": if pre_review_accepted { "review_lineage_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if plan_ready { "DEVELOPMENT_CYCLE_PLAN_ONLY" } else if pre_review_accepted { "not_applicable" } else if merge_review { "LOCAL_MERGE_WITH_WARNINGS" } else { "DEVELOPMENT_CYCLE_PHASES_NOT_ACCEPTED" },
    });
    write_json(&review_path, &review)?;
    phases.push(phase_value_with_probe(
        "review_decision",
        review_started,
        if plan_ready {
            "planned"
        } else if pre_review_accepted {
            "passed"
        } else if merge_review {
            "warning"
        } else {
            "blocked"
        },
        &review_path,
        review
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("DEVELOPMENT_CYCLE_REVIEW_INVALID")
            .to_string(),
        &initial_generation,
    )?);

    // The review phase probed the source after its last work; nothing reads
    // or writes source between that probe and the closeout below.
    let current_generation = match last_phase_observation(&phases, "review_decision_phase_probe") {
        Some(observation) => observation.generation.to_string(),
        None => workspace_generation()?,
    };
    let stale = current_generation != initial_generation;
    let accepted = impact_accepted
        && gate_accepted
        && live_accepted
        && cleanup_accepted
        && pre_review_accepted
        && !args.plan_only
        && !stale;
    let blocking_reason = if stale {
        "STALE_SOURCE_GENERATION"
    } else if !impact_accepted {
        "IMPACT_NOT_ACCEPTED"
    } else if !gate_accepted {
        "LOCAL_GATES_NOT_ACCEPTED"
    } else if args.plan_only && !cleanup_accepted {
        "ORPHAN_TARGET_RESOURCE_CLEANUP_INCOMPLETE"
    } else if plan_ready {
        "DEVELOPMENT_CYCLE_PLAN_ONLY"
    } else if merge_review {
        "LOCAL_MERGE_WITH_WARNINGS"
    } else if !live_accepted {
        "LIVE_REQUIRED_BUT_NOT_ACCEPTED"
    } else if !cleanup_accepted {
        "ORPHAN_TARGET_RESOURCE_CLEANUP_INCOMPLETE"
    } else if !pre_review_accepted {
        "DEVELOPMENT_CYCLE_REVIEW_REJECTED"
    } else {
        "not_applicable"
    };
    finish_development_cycle(
        args,
        broker_context,
        &cycle_id,
        cycle_started_at,
        cycle_started.elapsed(),
        &git,
        &initial_generation,
        phases,
        accepted,
        blocking_reason,
        Some(&current_generation),
    )
}

/// The gate-plan execution contract of a canonical cycle.
fn development_cycle_gate_plan_args(
    args: &DevelopmentCycleArgs,
    artifact_dir: PathBuf,
) -> GatePlanArgs {
    GatePlanArgs {
        verification_stage: args.merge_gates.then(|| "merge".to_string()),
        base: args.base.clone(),
        target: args.target.clone(),
        full: !args.changed,
        artifact_dir,
        run_invalidated: !args.plan_only,
        strict: false,
        isolated_candidate_execution: args.isolated_candidate_execution,
    }
}

/// Per gate, whether this cycle executed it or reused a pass recorded on the
/// same source generation in this lane (#239), with the counts and the gate
/// time saved. A record of the gate phase only: it carries no verdict and
/// never changes the cycle's verdict or acceptance posture.
fn development_cycle_gate_reuse_value(args: &DevelopmentCycleArgs) -> Value {
    let timing_path = args.artifact_dir.join("gate-plan/gate-timing-report.json");
    let timing = read_json(&timing_path).ok();
    let Some(summary) = timing
        .as_ref()
        .and_then(|timing| timing.get("gate_pass_reuse"))
        .filter(|value| value.is_object())
    else {
        return json!({
            "schema": "kagiroi.autogenesis.development_cycle_gate_reuse.v1",
            "mode": if args.no_gate_reuse { "disabled_by_argument" } else { "not_applicable" },
            "gates": [],
            "verdict_authority": false,
        });
    };
    let gates = timing
        .as_ref()
        .and_then(|timing| timing.get("measurements"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|measurement| {
            let record = measurement.get("gate_pass_reuse");
            json!({
                "gate_id": measurement.get("gate_id"),
                "disposition": record
                    .and_then(|record| record.get("disposition"))
                    .cloned()
                    .unwrap_or(json!("executed")),
                "elapsed_ms": measurement.get("elapsed_ms"),
                "original_cycle_id": record.and_then(|record| record.get("original_cycle_id")),
                "original_receipt_digest": record
                    .and_then(|record| record.get("original_receipt_digest")),
                "original_elapsed_ms": record.and_then(|record| record.get("original_elapsed_ms")),
                "reuse_miss_reason": record.and_then(|record| record.get("reuse_miss_reason")),
                "reuse_miss_detail": record.and_then(|record| record.get("reuse_miss_detail")),
                "reuse_exclusion": record.and_then(|record| record.get("reuse_exclusion")),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "schema": "kagiroi.autogenesis.development_cycle_gate_reuse.v1",
        "mode": summary.get("mode"),
        "summary": summary,
        "gates": gates,
        "verdict_authority": false,
    })
}

fn development_cycle_preflight_required(live_required: bool, args: &DevelopmentCycleArgs) -> bool {
    live_required && !args.no_live && !args.plan_only
}

/// The scheduler holds the guest file through the broker's terminal. The live
/// controller keeps an independent shared lock across guest work and cleanup,
/// so either process surviving the other still excludes an exclusive entrant.
/// The permit schedules hardware only. It has no acceptance authority.
#[cfg(unix)]
fn claim_shared_guest_slot(ticket: &str) -> Result<Option<fs::File>> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    ensure!(
        ticket.len() == 32
            && ticket
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid shared guest slot ticket"
    );
    let home = Path::new("out").join(format!("slot-{ticket}"));
    let dir = fs::symlink_metadata(&home)?;
    // SAFETY: geteuid has no arguments or caller-provided storage.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        dir.is_dir() && dir.uid() == uid && dir.mode() & 0o077 == 0,
        "invalid scheduler directory"
    );
    let mut socket = UnixStream::connect(home.join("ready"))?;
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    socket.set_write_timeout(Some(Duration::from_secs(10)))?;
    socket.write_all(b"L")?;
    let mut reply = [0; 1];
    socket.read_exact(&mut reply)?;
    if &reply == b"B" {
        return Ok(None);
    }
    ensure!(&reply == b"G", "invalid scheduler grant");
    let config = read_json(Path::new(".git/kagiroi/host-admission.json"))?;
    ensure!(config["mode"] == "shared", "shared admission required");
    let ledger = Path::new(
        config["ledger_dir"]
            .as_str()
            .context("missing guest ledger")?,
    );
    ensure!(ledger.is_absolute(), "invalid guest ledger path");
    let mut slot = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(ledger.join("guest.lock"))?;
    let metadata = slot.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == uid
            && metadata.nlink() == 1
            && metadata.mode() & 0o077 == 0,
        "invalid guest lock"
    );
    // SAFETY: the live File owns the descriptor for the duration of flock.
    ensure!(
        unsafe { libc::flock(slot.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0,
        "guest lock changed"
    );
    let mut note = Vec::new();
    Read::by_ref(&mut slot).take(2049).read_to_end(&mut note)?;
    ensure!(note.len() <= 2048, "invalid guest owner note");
    let owner: Value = serde_json::from_slice(&note)?;
    ensure!(
        owner["ticket"] == ticket && owner["scope"] == "dev-cycle",
        "another guest owner"
    );
    socket.write_all(b"R")?;
    socket.read_exact(&mut reply)?;
    ensure!(&reply == b"Y", "guest scheduler did not confirm the lock");
    Ok(Some(slot))
}

#[cfg(not(unix))]
fn claim_shared_guest_slot(_ticket: &str) -> Result<Option<fs::File>> {
    bail!("shared guest scheduling requires Unix")
}

fn development_cycle_live_skip(
    args: &DevelopmentCycleArgs,
    live_required: bool,
    gate_accepted: bool,
    preflight_ready: bool,
) -> Option<(&'static str, String, bool)> {
    if args.plan_only && live_required {
        Some(("planned", "DEVELOPMENT_CYCLE_PLAN_ONLY".to_string(), false))
    } else if args.no_live && live_required {
        Some((
            "typed_blocked",
            "LIVE_REQUIRED_BUT_EXPLICITLY_DISABLED".to_string(),
            false,
        ))
    } else if !live_required {
        Some(("not_required", "not_applicable".to_string(), true))
    } else if !gate_accepted {
        Some(("blocked", "LOCAL_GATES_NOT_ACCEPTED".to_string(), false))
    } else if !preflight_ready && !args.ensure_target {
        Some((
            "typed_blocked",
            "FAST_PATH_TARGET_UNAVAILABLE".to_string(),
            false,
        ))
    } else {
        None
    }
}

struct ScopedEnvVar {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl ScopedEnvVar {
    fn set(key: &'static str, value: &str) -> Self {
        let previous = env::var_os(key);
        crate::env::mutation::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for ScopedEnvVar {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.as_ref() {
            crate::env::mutation::set_var(self.key, previous);
        } else {
            crate::env::mutation::remove_var(self.key);
        }
    }
}

fn write_emergency_cycle_closeout(
    args: &DevelopmentCycleArgs,
    broker_context: &Value,
    error: Option<&str>,
) -> Result<()> {
    fs::create_dir_all(&args.artifact_dir)
        .with_context(|| format!("create {}", args.artifact_dir.display()))?;
    let cycle_path = args.artifact_dir.join("development-cycle.json");
    let existing_cycle = match fs::symlink_metadata(&cycle_path) {
        Ok(metadata) if metadata.file_type().is_file() => Some(read_json(&cycle_path)?),
        Ok(_) => bail!("DEVELOPMENT_CYCLE_EMERGENCY_PRIOR_FILE_UNSAFE"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    // Never relabel a prior owner's report as this invocation's closeout.
    if existing_cycle
        .as_ref()
        .is_some_and(|cycle| cycle.get("broker_context") != Some(broker_context))
    {
        bail!("DEVELOPMENT_CYCLE_EMERGENCY_PRIOR_OWNER_MISMATCH");
    }
    let existing_blocking_reason = existing_cycle
        .as_ref()
        .and_then(|cycle| cycle.get("blocking_reason"))
        .and_then(Value::as_str)
        .filter(|reason| !reason.is_empty() && *reason != "not_applicable")
        .map(str::to_string);
    let cycle_id = existing_cycle
        .as_ref()
        .and_then(|cycle| cycle.get("cycle_id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!(
                "development-cycle-emergency-{}-{}",
                std::process::id(),
                now_ms()
            )
        });
    let removed_temp_files = cleanup_owned_temp_files(&args.artifact_dir, std::process::id())?;
    let orphan_scan = scan_or_cleanup_orphan_target_resources(Path::new("out"), false)
        .unwrap_or_else(|scan_error| {
            json!({
                "schema": "kagiroi.autogenesis.orphan_target_resource_cleanup.v1",
                "mode": "dry_run",
                "error_digest": format!("sha256:{}", sha256_text(&scan_error.to_string())),
                "release_proof": false,
                "acceptance_eligible": false,
                "role": DIAGNOSTIC_ROLE,
                "blocking_reason": "ORPHAN_SCAN_FAILED_DURING_EMERGENCY_CLOSEOUT",
            })
        });
    let cleanup = json!({
        "schema": "kagiroi.autogenesis.artifact_lifecycle_closeout.v1",
        "cycle_id": cycle_id,
        "closeout_mode": "emergency_fail_closed",
        "owned_temp_files_removed": removed_temp_files,
        "cycle_owned_ram_backing_survivors": Value::Null,
        "cycle_owned_measurement_complete": false,
        "orphan_target_resource_cleanup": orphan_scan,
        "release_proof": false,
        "acceptance_eligible": false,
        "role": DIAGNOSTIC_ROLE,
        "blocking_reason": "DEVELOPMENT_CYCLE_ABORTED_BEFORE_NORMAL_CLEANUP",
    });
    write_json(
        &args.artifact_dir.join("artifact-lifecycle-closeout.json"),
        &cleanup,
    )?;
    let review = json!({
        "schema": "kagiroi.autogenesis.development_cycle_review_decision.v1",
        "cycle_id": cycle_id,
        "decision": "reject_or_block",
        "review_scope": "local_development_cycle",
        "publication_authority": false,
        "direct_merge": false,
        "release_proof": false,
        "acceptance_eligible": false,
        "role": DIAGNOSTIC_ROLE,
        "blocking_reason": "DEVELOPMENT_CYCLE_ABORTED_BEFORE_REVIEW",
    });
    write_json(&args.artifact_dir.join("review-decision.json"), &review)?;
    let source_generation = workspace_generation().ok();
    let mut cycle = existing_cycle.unwrap_or_else(|| {
        json!({
            "schema": DEVELOPMENT_CYCLE_V1_SCHEMA,
            "cycle_id": cycle_id,
            "goal": path_str(&args.goal),
            "base": args.base,
            "changed": args.changed,
            "started_at_unix_ms": Value::Null,
            "phases": [],
        })
    });
    cycle["final_source_generation"] = source_generation.map_or(Value::Null, Value::String);
    cycle["broker_context"] = broker_context.clone();
    cycle["finished_at_unix_ms"] = json!(now_ms());
    cycle["status"] = json!("blocked");
    cycle["verdict"] = json!("blocked");
    cycle["blocked"] = json!(true);
    cycle["blocking_reason"] = json!(
        existing_blocking_reason
            .as_deref()
            .unwrap_or("DEVELOPMENT_CYCLE_ABORTED_BEFORE_CLOSEOUT")
    );
    cycle["emergency_closeout"] = json!({
        "applied": true,
        "preserved_primary_blocking_reason": existing_blocking_reason.is_some(),
        "fallback_blocking_reason": "DEVELOPMENT_CYCLE_ABORTED_BEFORE_CLOSEOUT",
        "release_proof": false,
        "acceptance_eligible": false,
    });
    cycle["error_digest"] = error
        .map(|message| Value::String(format!("sha256:{}", sha256_text(message))))
        .unwrap_or(Value::Null);
    cycle["release_proof"] = json!(false);
    cycle["acceptance_eligible"] = json!(false);
    cycle["role"] = json!(DIAGNOSTIC_ROLE);
    write_json(&cycle_path, &cycle)?;
    write_artifact_hashes(&args.artifact_dir, DEVELOPMENT_CYCLE_HASH_ARTIFACTS)
}

fn development_cycle_plan_ready(plan_only: bool, reason: &str, phases: &[Value]) -> bool {
    const EXPECTED: &[(&str, &[&str])] = &[
        ("generation_preparation", &["passed"]),
        ("goal_current", &["passed"]),
        ("impact", &["passed"]),
        ("preflight", &["planned", "not_required"]),
        ("gate_plan", &["planned", "not_required"]),
        ("live", &["planned", "not_required"]),
        ("cleanup", &["passed"]),
        ("review_decision", &["planned"]),
    ];
    plan_only
        && reason == "DEVELOPMENT_CYCLE_PLAN_ONLY"
        && phases.len() == EXPECTED.len()
        && phases
            .iter()
            .zip(EXPECTED)
            .all(|(phase, (name, statuses))| {
                phase.get("phase").and_then(Value::as_str) == Some(*name)
                    && phase
                        .get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|status| statuses.contains(&status))
                    && phase
                        .get("source_generation_matches")
                        .and_then(Value::as_bool)
                        == Some(true)
                    && phase.get("release_proof").and_then(Value::as_bool) == Some(false)
                    && phase.get("acceptance_eligible").and_then(Value::as_bool)
                        == Some(matches!(
                            phase.get("status").and_then(Value::as_str),
                            Some("passed" | "not_required")
                        ))
                    && phase.pointer("/artifact/exists").and_then(Value::as_bool) == Some(true)
                    && phase
                        .pointer("/artifact/digest")
                        .and_then(Value::as_str)
                        .is_some_and(is_exact_sha256_for_cycle)
            })
}

#[allow(clippy::too_many_arguments)]
fn finish_development_cycle(
    args: &DevelopmentCycleArgs,
    broker_context: &Value,
    cycle_id: &str,
    cycle_started_at: u128,
    elapsed: Duration,
    git: &Value,
    initial_generation: &str,
    phases: Vec<Value>,
    accepted: bool,
    blocking_reason: &str,
    observed_final_generation: Option<&str>,
) -> Result<()> {
    // Only the completed path passes the review phase's probe; every early
    // return probes here because work may have run since its last probe.
    let final_generation = match observed_final_generation {
        Some(generation) => generation.to_string(),
        None => workspace_generation()?,
    };
    let stale = initial_generation != final_generation;
    let accepted = accepted && !stale && !args.plan_only;
    let blocking_reason = if stale {
        "STALE_SOURCE_GENERATION"
    } else {
        blocking_reason
    };
    let planned = development_cycle_plan_ready(args.plan_only, blocking_reason, &phases);
    let github_actions_state_path = args.artifact_dir.join("github-actions-state.json");
    let github_actions_state = read_json(&github_actions_state_path).ok();
    let github_actions_remote_workflow_count = github_actions_state
        .as_ref()
        .and_then(|value| value.get("workflows"))
        .and_then(Value::as_array)
        .map(|workflows| workflows.len() as u64);
    let github_actions_observation_fresh = github_actions_state
        .as_ref()
        .and_then(|value| value.get("observed_at"))
        .and_then(Value::as_str)
        .and_then(|observed_at| humantime::parse_rfc3339(observed_at).ok())
        .and_then(|observed_at| SystemTime::now().duration_since(observed_at).ok())
        .is_some_and(|age| age <= Duration::from_secs(24 * 60 * 60));
    let github_actions_remote_state_observed = github_actions_state
        .as_ref()
        .is_some_and(|value| github_actions_state_valid(value, github_actions_observation_fresh));
    let merge_review = args.local_merge_warnings
        && !accepted
        && !stale
        && blocking_reason == "LOCAL_MERGE_WITH_WARNINGS";
    let functional_accepted = accepted;
    let mut cycle = json!({
        "schema": DEVELOPMENT_CYCLE_V1_SCHEMA,
        "cycle_id": cycle_id,
        "broker_context": broker_context,
        "goal": path_str(&args.goal),
        "base": args.base,
        "changed": args.changed,
        "git": git,
        "source_generation": initial_generation,
        "final_source_generation": final_generation,
        "source_generation_stale": stale,
        "started_at_unix_ms": cycle_started_at,
        "finished_at_unix_ms": now_ms(),
        "structured_terminal_event": {
            "schema": "kagiroi.autogenesis.development_cycle_terminal.v1",
            "event": if planned { "DevelopmentCyclePlanned" } else if functional_accepted { "DevelopmentCycleAccepted" } else if merge_review { "DevelopmentCycleMergeWithWarnings" } else { "DevelopmentCycleBlocked" },
            "emitted_at_unix_ms": now_ms(),
            "measurement_owner": "BuildFlightBrokerV1",
            "release_proof": false
        },
        "duration_ms": elapsed.as_millis() as u64,
        "execution_lane": "local_interactive",
        "github_actions_dependency": "none",
        "github_actions_remote_state_observed": github_actions_remote_state_observed,
        "github_actions_observation_fresh_within_24h": github_actions_observation_fresh,
        "github_actions_remote_workflow_count": github_actions_remote_workflow_count,
        "github_actions_remote_state_artifact": file_digest_evidence(&github_actions_state_path),
        "github_actions_remote_state": github_actions_state,
        "workflow_definitions_retained": true,
        "plan_only": args.plan_only,
        "phases": phases,
        "functional_acceptance_eligible": functional_accepted,
        "status": if planned { "planned" } else if functional_accepted { "done" } else { "blocked" },
        "verdict": if planned { "diagnostic_planned" } else if functional_accepted { "pass" } else { "blocked" },
        "blocked": !(functional_accepted || planned),
        "blocking_reason": blocking_reason,
        "release_proof": false,
        "acceptance_eligible": functional_accepted,
        "role": if functional_accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
    });
    let slo = development_cycle_slo_value(args, &cycle)?;
    let local_slo_accepted = slo
        .get("local_cycle_acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let accepted = functional_accepted && local_slo_accepted;
    // A local integration warning never grants a functional pass or reuse.
    let merge_ready = merge_review && local_slo_accepted;
    let blocking_reason = if !functional_accepted && !merge_review {
        blocking_reason.to_string()
    } else if !local_slo_accepted {
        slo.get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("DEVELOPMENT_CYCLE_LOCAL_SLO_NOT_MET")
            .to_string()
    } else {
        blocking_reason.to_string()
    };
    cycle["slo_local_acceptance_eligible"] = json!(local_slo_accepted);
    if merge_ready {
        cycle["local_merge_with_warnings"] = json!(true);
    }
    cycle["status"] = json!(if planned {
        "planned"
    } else if accepted || merge_ready {
        "done"
    } else {
        "blocked"
    });
    cycle["verdict"] = json!(if planned {
        "diagnostic_planned"
    } else if accepted {
        "pass"
    } else if merge_ready {
        "local_merge_with_warnings"
    } else {
        "blocked"
    });
    cycle["blocked"] = json!(!(accepted || planned || merge_ready));
    cycle["blocking_reason"] = json!(blocking_reason);
    cycle["acceptance_eligible"] = json!(accepted);
    cycle["role"] = json!(if accepted {
        "fast_path_structured_receipt"
    } else {
        DIAGNOSTIC_ROLE
    });
    let performance_observation = cycle_perf_snapshot(
        cycle
            .get("phases")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
    );
    cycle["performance_observation"] = performance_observation;
    cycle["gate_reuse"] = development_cycle_gate_reuse_value(args);
    let cycle_path = args.artifact_dir.join("development-cycle.json");
    let slo_path = args.artifact_dir.join("development-cycle-slo.json");
    write_json(&slo_path, &slo)?;
    cycle["slo_artifact"] = file_digest_evidence(&slo_path);
    write_json(&cycle_path, &cycle)?;
    write_artifact_hashes(&args.artifact_dir, DEVELOPMENT_CYCLE_HASH_ARTIFACTS)?;
    let fail_closed = args.strict || !args.allow_blocked_exit_zero;
    if fail_closed && !accepted && !planned && !merge_ready {
        bail!("development cycle strict failed: {blocking_reason}");
    }
    Ok(())
}

fn github_actions_state_valid(value: &Value, observation_fresh: bool) -> bool {
    tracked_local_workflow_paths().is_ok_and(|tracked| {
        github_actions_state_valid_for_tracked(value, observation_fresh, &tracked)
    })
}

fn github_actions_state_valid_for_tracked(
    value: &Value,
    observation_fresh: bool,
    tracked_local_paths: &BTreeSet<String>,
) -> bool {
    let observed_at_valid = value
        .get("observed_at")
        .and_then(Value::as_str)
        .is_some_and(|observed_at| {
            observed_at.ends_with('Z') && humantime::parse_rfc3339(observed_at).is_ok()
        });
    value.get("schema").and_then(Value::as_str) == Some("kagiroi.github_actions_state.v1")
        && value.get("repository").and_then(Value::as_str) == Some("converghub/Kagiroi")
        && observation_fresh
        && observed_at_valid
        && value.get("all_disabled").and_then(Value::as_bool) == Some(true)
        && value.get("release_proof").and_then(Value::as_bool) == Some(false)
        && value.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        && value.get("role").and_then(Value::as_str) == Some("development_policy_receipt")
        && value.get("blocking_reason").and_then(Value::as_str) == Some("not_applicable")
        && value
            .get("workflows")
            .and_then(Value::as_array)
            .is_some_and(|workflows| {
                let mut ids = BTreeSet::new();
                let mut paths = BTreeSet::new();
                !workflows.is_empty()
                    && value.get("workflow_count").and_then(Value::as_u64)
                        == Some(workflows.len() as u64)
                    && workflows.iter().all(|workflow| {
                        let id = workflow.get("id").and_then(Value::as_u64);
                        let name = workflow.get("name").and_then(Value::as_str);
                        let path = workflow.get("path").and_then(Value::as_str);
                        id.is_some_and(|id| id > 0 && ids.insert(id))
                            && name.is_some_and(|name| !name.is_empty())
                            && path.is_some_and(|path| {
                                github_workflow_path_valid(path) && paths.insert(path)
                            })
                            && workflow.get("state").and_then(Value::as_str)
                                == Some("disabled_manually")
                    })
                    && tracked_local_paths.is_subset(
                        &paths
                            .into_iter()
                            .map(str::to_string)
                            .collect::<BTreeSet<_>>(),
                    )
            })
}

fn github_workflow_path_valid(path: &str) -> bool {
    let Some(file_name) = path.strip_prefix(".github/workflows/") else {
        return false;
    };
    !file_name.is_empty()
        && !file_name.contains(['/', '\\'])
        && !file_name.contains("..")
        && (file_name.ends_with(".yml") || file_name.ends_with(".yaml"))
}

fn tracked_local_workflow_paths() -> Result<BTreeSet<String>> {
    let output = Command::new("git")
        .args(["ls-files", "--", ".github/workflows"])
        .output()
        .context("list tracked local GitHub workflow paths")?;
    if !output.status.success() {
        bail!("TRACKED_GITHUB_WORKFLOW_LIST_FAILED");
    }
    let paths = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .map(str::to_string)
        .collect::<Vec<_>>();
    if paths
        .iter()
        .any(|path| !github_workflow_path_valid(path) && !github_disabled_workflow_path_valid(path))
    {
        bail!("TRACKED_GITHUB_WORKFLOW_PATH_INVALID");
    }
    Ok(paths
        .into_iter()
        .filter(|path| github_workflow_path_valid(path))
        .collect())
}

fn github_disabled_workflow_path_valid(path: &str) -> bool {
    let Some(file_name) = path.strip_prefix(".github/workflows/") else {
        return false;
    };
    !file_name.is_empty()
        && !file_name.contains(['/', '\\'])
        && !file_name.contains("..")
        && (file_name.ends_with(".yml.disabled") || file_name.ends_with(".yaml.disabled"))
}

fn development_cycle_slo_value(args: &DevelopmentCycleArgs, cycle: &Value) -> Result<Value> {
    if args.plan_only {
        // Planning has no execution samples. In particular, do not write a
        // pending history row that a later parent could bind as runtime data.
        return Ok(json!({
            "schema": "kagiroi.autogenesis.development_cycle_slo.v1",
            "cycle_id": cycle.get("cycle_id"),
            "source_generation": cycle.get("source_generation"),
            "execution_metrics_applicable": false,
            "local_cycle_acceptance_eligible": false,
            "parent_observation_required_for_goal_closeout": false,
            "terminal_to_process_exit": {
                "applicable": false,
                "measurement_owner": "BuildFlightBrokerV1",
                "observed_ms": Value::Null,
                "pending_parent_observation": false,
            },
            "release_proof": false,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": "DEVELOPMENT_CYCLE_PLAN_ONLY",
        }));
    }
    let impact = read_json(
        &args
            .artifact_dir
            .join("impact/autogenesis-impact-report.json"),
    )
    .ok();
    let live_required = impact.as_ref().is_some_and(impact_requires_live);
    let phases = cycle
        .get("phases")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let expected_phases = DEVELOPMENT_CYCLE_PHASES;
    let phase_names = phases
        .iter()
        .filter_map(|phase| phase.get("phase").and_then(Value::as_str))
        .collect::<BTreeSet<_>>();
    let phase_artifacts_complete = phases.iter().all(|phase| {
        phase.pointer("/artifact/exists").and_then(Value::as_bool) == Some(true)
            && phase
                .pointer("/artifact/digest")
                .and_then(Value::as_str)
                .is_some()
    });
    let receipt_phase_coverage_percent = if expected_phases.is_empty() {
        100u64
    } else {
        (expected_phases
            .iter()
            .filter(|phase| phase_names.contains(**phase))
            .count() as u64
            * 100)
            / expected_phases.len() as u64
    };
    let phase_coverage_met = receipt_phase_coverage_percent == 100 && phase_artifacts_complete;
    let stale_result_adoption_count = phases
        .iter()
        .filter(|phase| {
            phase
                .get("source_generation_matches")
                .and_then(Value::as_bool)
                == Some(false)
                && phase.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        })
        .count() as u64;

    let mut inspected_artifacts = Vec::new();
    for phase in &phases {
        if let Some(path) = phase.pointer("/artifact/path").and_then(Value::as_str) {
            if let Ok(value) = read_json(Path::new(path)) {
                inspected_artifacts.push(value);
            }
        }
    }
    let gate_timing_path = args.artifact_dir.join("gate-plan/gate-timing-report.json");
    let gate_timing = read_json(&gate_timing_path).ok();
    if let Some(value) = gate_timing.as_ref() {
        inspected_artifacts.push(value.clone());
    }
    let diagnostic_acceptance_count = inspected_artifacts
        .iter()
        .map(count_diagnostic_acceptance)
        .sum::<u64>();
    let deadline_or_suspend_pass_count = inspected_artifacts
        .iter()
        .map(count_deadline_or_suspend_pass)
        .sum::<u64>();

    let measurements = gate_timing
        .as_ref()
        .and_then(|timing| timing.get("measurements"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cycle_entry_monotonic_ms = CYCLE_PERF.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|counters| counters.entry_monotonic_ms)
    });
    let clocks = slo::observe_timing_clocks(cycle_entry_monotonic_ms);
    let broker_request_started_monotonic_ms = clocks.request_accepted_ms;
    let semantic_feedback_measurement = first_impacted_semantic_measurement(&measurements);
    let first_impacted_semantic_terminal_monotonic_ms = semantic_feedback_measurement
        .and_then(|measurement| measurement.get("terminal_at_monotonic_ms"))
        .and_then(Value::as_u64);
    let impacted_feedback_ms = broker_request_started_monotonic_ms
        .zip(first_impacted_semantic_terminal_monotonic_ms)
        .and_then(|(started, terminal)| terminal.checked_sub(started));
    let impacted_feedback_gate_id = semantic_feedback_measurement
        .and_then(|measurement| measurement.get("gate_id"))
        .and_then(Value::as_str);
    let active_impacted_semantic_gate_ms = semantic_feedback_measurement
        .and_then(|measurement| measurement.get("elapsed_ms"))
        .and_then(Value::as_u64);
    let first_host_test_terminal_monotonic_ms = measurements
        .iter()
        .find(|measurement| {
            measurement.get("failure_bucket").and_then(Value::as_str) == Some("host_tests")
                && measurement["process_executed"] == true
        })
        .and_then(|measurement| measurement.get("terminal_at_monotonic_ms"))
        .and_then(Value::as_u64);
    let first_host_test_feedback_ms = broker_request_started_monotonic_ms
        .zip(first_host_test_terminal_monotonic_ms)
        .and_then(|(started, terminal)| terminal.checked_sub(started));
    let impacted_feedback_applicable = semantic_feedback_measurement.is_some();
    let impacted_feedback_route_digest = feedback_route_digest(&measurements);

    let gate_plan = read_json(
        &args
            .artifact_dir
            .join("gate-plan/autogenesis-gate-plan.json"),
    )
    .ok();
    let runtime_no_rebuild_applicable = gate_plan.as_ref().is_some_and(|plan| {
        plan.get("gates")
            .and_then(Value::as_array)
            .is_some_and(|gates| {
                gates.iter().any(|gate| {
                    gate.get("command")
                        .and_then(Value::as_str)
                        .is_some_and(|command| command.contains("--gate-id runtime-env-no-rebuild"))
                })
            })
    });
    let runtime_no_rebuild_path = args
        .artifact_dir
        .join("gate-plan/host-gates/runtime-env-no-rebuild.json");
    let runtime_no_rebuild = read_json(&runtime_no_rebuild_path).ok();
    let runtime_no_rebuild_observed = runtime_no_rebuild.as_ref().is_some_and(|artifact| {
        artifact.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
            && artifact
                .get("diagnosticsos_rustc_invocations")
                .and_then(Value::as_u64)
                == Some(0)
            && artifact.get("inputs_distinct").and_then(Value::as_bool) == Some(true)
    });

    let live_report = read_json(
        &args
            .artifact_dir
            .join("live/development-cycle-live-requirements.json"),
    )
    .ok();
    let mut service_local_success_count = 0u64;
    let mut service_local_no_build_count = 0u64;
    for result in live_report
        .as_ref()
        .and_then(|report| report.get("results"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if result.get("acceptance_eligible").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(path) = result.pointer("/artifact/path").and_then(Value::as_str) else {
            continue;
        };
        let Ok(closeout) = read_json(Path::new(path)) else {
            continue;
        };
        if closeout
            .get("hotload_only_closeout")
            .and_then(Value::as_bool)
            == Some(true)
        {
            service_local_success_count = service_local_success_count.saturating_add(1);
            if closeout.get("no_build_live").and_then(Value::as_bool) == Some(true) {
                service_local_no_build_count = service_local_no_build_count.saturating_add(1);
            }
        }
    }

    let cleanup_path = args.artifact_dir.join("artifact-lifecycle-closeout.json");
    let cleanup = read_json(&cleanup_path).ok();
    let orphan_slo_met = cleanup.as_ref().is_some_and(|artifact| {
        artifact
            .get("cycle_owned_ram_backing_survivors")
            .and_then(Value::as_u64)
            == Some(0)
            && artifact
                .get("orphan_postcondition_met_within_deadline")
                .and_then(Value::as_bool)
                == Some(true)
    });

    let cycle_id = cycle
        .get("cycle_id")
        .and_then(Value::as_str)
        .unwrap_or("unknown-cycle");
    let history_dir = args.artifact_dir.join("history");
    fs::create_dir_all(&history_dir)
        .with_context(|| format!("create {}", history_dir.display()))?;
    let history_name = live_requirement_slug(cycle_id);
    let sample = json!({
        "schema": "kagiroi.autogenesis.development_cycle_sample.v5",
        "cycle_id": cycle_id,
        "source_generation": cycle.get("source_generation").cloned().unwrap_or(Value::Null),
        "duration_ms": cycle.get("duration_ms").cloned().unwrap_or(Value::Null),
        "impacted_feedback_applicable": impacted_feedback_applicable,
        "impacted_feedback_ms": impacted_feedback_ms,
        "impacted_feedback_clock": "broker_request_to_first_impacted_semantic_verification_terminal_monotonic",
        "impacted_feedback_gate_id": impacted_feedback_gate_id,
        "impacted_feedback_route_digest": impacted_feedback_route_digest,
        "first_host_test_feedback_ms": first_host_test_feedback_ms,
        "service_local_success_count": service_local_success_count,
        "service_local_no_build_count": service_local_no_build_count,
        "runtime_no_rebuild_applicable": runtime_no_rebuild_applicable,
        "runtime_no_rebuild_observed": runtime_no_rebuild_observed,
        "orphan_zero_within_60s": orphan_slo_met,
        "terminal_to_process_exit_ms": Value::Null,
        "terminal_observation_owner": "BuildFlightBrokerV1",
        "release_proof": false,
        "acceptance_eligible": false,
        "binding_pending": true,
        "final_broker_terminal": Value::Null,
        "snapshot_manifest": Value::Null,
    });
    write_json(&history_dir.join(format!("{history_name}.json")), &sample)?;
    let slo::BoundHistory {
        samples: history,
        first_feedback: first_feedback_history,
        observation: history_observation,
    } = slo::load_bound_history(&history_dir)?;
    // The first impacted feedback SLO is measured from the gate executor's
    // first gate start; preparation before it has its own budget. The
    // request-clock value stays recorded.
    let timing_split = slo::timing_split_value(&clocks, &measurements);
    let preparation = slo::preparation_slo_value(&timing_split);
    let preparation_slo_met = preparation.get("slo_met").and_then(Value::as_bool) == Some(true);
    let feedback_slo = slo::first_feedback_slo_value(
        &timing_split,
        &first_feedback_history,
        &impacted_feedback_route_digest,
        first_host_test_feedback_ms,
        active_impacted_semantic_gate_ms,
    );
    let feedback_slo_met = feedback_slo.get("slo_met").and_then(Value::as_bool) == Some(true);
    let historical_service_local_successes = history
        .iter()
        .filter_map(|sample| {
            sample
                .get("service_local_success_count")
                .and_then(Value::as_u64)
        })
        .sum::<u64>();
    let historical_service_local_no_builds = history
        .iter()
        .filter_map(|sample| {
            sample
                .get("service_local_no_build_count")
                .and_then(Value::as_u64)
        })
        .sum::<u64>();
    let no_build_rate_percent = (historical_service_local_successes != 0).then(|| {
        historical_service_local_no_builds.saturating_mul(100) / historical_service_local_successes
    });
    let service_local_no_build_applicable = service_local_success_count != 0;
    let service_local_current_cycle_no_build = !service_local_no_build_applicable
        || service_local_no_build_count == service_local_success_count;
    let service_local_baseline_established = historical_service_local_successes >= 20;
    let no_build_slo_met = !service_local_no_build_applicable
        || (service_local_current_cycle_no_build
            && (!service_local_baseline_established
                || no_build_rate_percent.is_some_and(|rate| rate >= 90)));
    let runtime_slo_met = !runtime_no_rebuild_applicable || runtime_no_rebuild_observed;
    let local_accepted = phase_coverage_met
        && deadline_or_suspend_pass_count == 0
        && diagnostic_acceptance_count == 0
        && stale_result_adoption_count == 0
        && runtime_slo_met
        && orphan_slo_met
        && feedback_slo_met
        && preparation_slo_met
        && no_build_slo_met;
    let local_blocking_reason = if !phase_coverage_met {
        "DEVELOPMENT_CYCLE_PHASE_COVERAGE_INCOMPLETE"
    } else if deadline_or_suspend_pass_count != 0 {
        "DEADLINE_OR_SUSPEND_FALSE_PASS_DETECTED"
    } else if diagnostic_acceptance_count != 0 {
        "DIAGNOSTIC_ACCEPTANCE_PROMOTION_DETECTED"
    } else if stale_result_adoption_count != 0 {
        "STALE_RESULT_ADOPTION_DETECTED"
    } else if !runtime_slo_met {
        "RUNTIME_ENV_NO_REBUILD_SLO_NOT_MET"
    } else if !orphan_slo_met {
        "ARTIFACT_LIFECYCLE_SLO_NOT_MET"
    } else if !feedback_slo_met {
        slo::IMPACTED_FEEDBACK_SLO_NOT_MET
    } else if !preparation_slo_met {
        slo::PREPARATION_BUDGET_NOT_MET
    } else if !no_build_slo_met {
        "SERVICE_LOCAL_NO_BUILD_RATE_SLO_NOT_MET"
    } else {
        "not_applicable"
    };
    let terminal_observation_path = args
        .artifact_dir
        .join("broker-process-exit-observation.json");
    let terminal_observation = read_json(&terminal_observation_path)
        .ok()
        .filter(|observation| parent_observation_matches_cycle(observation, cycle));
    let terminal_to_exit_ms = terminal_observation
        .as_ref()
        .and_then(|observation| observation.get("terminal_to_process_exit_ms"))
        .and_then(Value::as_u64);
    let terminal_observation_artifact = terminal_observation.as_ref().map_or_else(
        || {
            json!({
                "path": path_str(&terminal_observation_path),
                "exists": false,
                "physical_path_exists": terminal_observation_path.is_file(),
                "current_cycle_identity_matches": false,
                "digest": Value::Null,
            })
        },
        |_| {
            let mut artifact = file_digest_evidence(&terminal_observation_path);
            artifact["physical_path_exists"] = json!(true);
            artifact["current_cycle_identity_matches"] = json!(true);
            artifact
        },
    );
    let terminal_slo_met =
        !live_required || terminal_to_exit_ms.is_some_and(|value| value <= 5_000);
    let overall_accepted = local_accepted && terminal_slo_met;
    let mut value = json!({
        "schema": "kagiroi.autogenesis.development_cycle_slo.v1",
        "cycle_id": cycle_id,
        "source_generation": cycle.get("source_generation").cloned().unwrap_or(Value::Null),
        "receipt_phase_coverage": {
            "expected_percent": 100,
            "observed_percent": receipt_phase_coverage_percent,
            "phase_artifacts_complete": phase_artifacts_complete,
            "slo_met": phase_coverage_met,
        },
        "deadline_and_suspend": {
            "accepted_deadline_suspend_or_watchdog_loss_count": deadline_or_suspend_pass_count,
            "expected_count": 0,
            "slo_met": deadline_or_suspend_pass_count == 0,
        },
        "runtime_only_env_no_rebuild": {
            "applicable": runtime_no_rebuild_applicable,
            "artifact": file_digest_evidence(&runtime_no_rebuild_path),
            "inputs_distinct": runtime_no_rebuild.as_ref().and_then(|value| value.get("inputs_distinct")).cloned().unwrap_or(Value::Null),
            "rustc_invocations": runtime_no_rebuild.as_ref().and_then(|value| value.get("diagnosticsos_rustc_invocations")).cloned().unwrap_or(Value::Null),
            "expected_rustc_invocations": 0,
            "slo_met": runtime_slo_met,
        },
        "proof_boundary": {
            "diagnostic_role_and_acceptance_eligible_count": diagnostic_acceptance_count,
            "expected_count": 0,
            "slo_met": diagnostic_acceptance_count == 0,
        },
        "source_generation_integrity": {
            "stale_result_adoption_count": stale_result_adoption_count,
            "expected_count": 0,
            "slo_met": stale_result_adoption_count == 0,
        },
        "terminal_to_process_exit": {
            "applicable": live_required,
            "measurement_owner": "BuildFlightBrokerV1",
            "artifact": terminal_observation_artifact,
            "observed_ms": terminal_to_exit_ms,
            "threshold_ms_inclusive": 5_000,
            "pending_parent_observation": live_required && terminal_observation.is_none(),
            "slo_met": terminal_slo_met,
        },
        "service_local_no_build_rate": {
            "applicable": service_local_no_build_applicable,
            "sample_count": historical_service_local_successes,
            "no_build_count": historical_service_local_no_builds,
            "observed_percent": no_build_rate_percent,
            "threshold_percent_inclusive": 90,
            "baseline_min_samples": 20,
            "baseline_established": service_local_baseline_established,
            "provisional": !service_local_baseline_established,
            "current_cycle_success_count": service_local_success_count,
            "current_cycle_no_build_count": service_local_no_build_count,
            "current_cycle_no_build": service_local_current_cycle_no_build,
            "slo_met": no_build_slo_met,
        },
        "artifact_lifecycle": {
            "artifact": file_digest_evidence(&cleanup_path),
            "orphan_zero_within_60s": orphan_slo_met,
            "slo_met": orphan_slo_met,
        },
        "impacted_test_feedback": feedback_slo,
        "preparation": preparation,
        "timing_split": timing_split,
        "history_observation": history_observation,
        "cycle_duration_informational_ms": cycle.get("duration_ms").cloned().unwrap_or(Value::Null),
        "local_cycle_acceptance_eligible": local_accepted,
        "parent_observation_required_for_goal_closeout": live_required,
        "release_proof": false,
        "acceptance_eligible": overall_accepted,
        "role": if overall_accepted { "fast_path_speed_evidence" } else { DIAGNOSTIC_ROLE },
        "local_blocking_reason": local_blocking_reason,
        "blocking_reason": if !local_accepted { local_blocking_reason } else if !terminal_slo_met { "TERMINAL_PROCESS_EXIT_OBSERVATION_PENDING_OR_SLOW" } else { "not_applicable" },
    });
    value["timing_slo_met"] = json!(slo::timing_slo_met(&value));
    value["non_timing_slo_met"] = json!(slo::non_timing_slo_met(&value));
    Ok(value)
}

fn feedback_route_digest(measurements: &[Value]) -> String {
    let gates = measurements
        .iter()
        .filter(|measurement| {
            measurement
                .get("impacted_semantic_feedback_eligible")
                .and_then(Value::as_bool)
                == Some(true)
        })
        .map(|measurement| {
            json!({
                "gate_id": measurement.get("gate_id").cloned().unwrap_or(Value::Null),
                "command": measurement.get("command").cloned().unwrap_or(Value::Null),
                "failure_bucket": measurement.get("failure_bucket").cloned().unwrap_or(Value::Null),
                "impacted_semantic_feedback_eligible": true,
            })
        })
        .collect::<Vec<_>>();
    sha256_json(&json!({
        "schema": "kagiroi.autogenesis.impacted_feedback_route.v3",
        "gates": gates,
        "semantic_env_digest": std::env::var("KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST").ok(),
    }))
}

#[derive(Debug)]
struct BoundHistoryArtifact {
    value: Value,
    absolute_path: PathBuf,
    reference_path: String,
    digest: String,
}

fn exact_history_object_keys(value: &Value, expected: &[&str]) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
}

fn exact_history_sha256_uri(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    })
}

#[cfg(unix)]
fn stable_history_file(
    path: &Path,
    workspace_root: &Path,
    private_parent: bool,
) -> Option<Vec<u8>> {
    if !path.is_absolute() || !path.starts_with(workspace_root) {
        return None;
    }
    let ancestors = path
        .ancestors()
        .skip(1)
        .take_while(|ancestor| ancestor.starts_with(workspace_root))
        .enumerate()
        .map(|(index, ancestor)| {
            let metadata = fs::symlink_metadata(ancestor).ok()?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return None;
            }
            if private_parent
                && index == 0
                && (metadata.uid() != unsafe { libc::geteuid() }
                    || metadata.mode() & 0o7777 != 0o700)
            {
                return None;
            }
            Some((
                ancestor.to_path_buf(),
                (
                    metadata.dev(),
                    metadata.ino(),
                    metadata.mode(),
                    metadata.uid(),
                ),
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    let before = fs::symlink_metadata(path).ok()?;
    if before.file_type().is_symlink()
        || !before.is_file()
        || before.uid() != unsafe { libc::geteuid() }
        || before.nlink() != 1
        || before.mode() & 0o7777 != 0o600
    {
        return None;
    }
    let identity = |metadata: &fs::Metadata| {
        (
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mode(),
            metadata.uid(),
            metadata.nlink(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
    };
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options.open(path).ok()?;
    let opened = file.metadata().ok()?;
    if identity(&opened) != identity(&before) {
        return None;
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let closed = file.metadata().ok()?;
    let after = fs::symlink_metadata(path).ok()?;
    if identity(&closed) != identity(&opened) || identity(&after) != identity(&opened) {
        return None;
    }
    for (ancestor, expected) in ancestors {
        let metadata = fs::symlink_metadata(ancestor).ok()?;
        if metadata.file_type().is_symlink()
            || !metadata.is_dir()
            || (
                metadata.dev(),
                metadata.ino(),
                metadata.mode(),
                metadata.uid(),
            ) != expected
        {
            return None;
        }
    }
    Some(bytes)
}

#[cfg(not(unix))]
fn stable_history_file(
    _path: &Path,
    _workspace_root: &Path,
    _private_parent: bool,
) -> Option<Vec<u8>> {
    None
}

fn bound_history_artifact(
    workspace_root: &Path,
    reference: &Value,
    private_parent: bool,
) -> Option<BoundHistoryArtifact> {
    if !exact_history_object_keys(reference, &["path", "digest"]) {
        return None;
    }
    let path = reference.get("path").and_then(Value::as_str)?;
    let expected_digest = reference.get("digest").and_then(Value::as_str)?;
    if !exact_history_sha256_uri(expected_digest) {
        return None;
    }
    let path = Path::new(path);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return None;
    }
    let resolved = workspace_root.join(path);
    let bytes = stable_history_file(&resolved, workspace_root, private_parent)?;
    let actual_digest = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
    if actual_digest != expected_digest {
        return None;
    }
    Some(BoundHistoryArtifact {
        value: serde_json::from_slice(&bytes).ok()?,
        absolute_path: resolved,
        reference_path: path_str(path),
        digest: actual_digest,
    })
}

fn bound_history_sample_valid(sample: &Value) -> bool {
    crate::env::env_utils::workspace_root()
        .canonicalize()
        .is_ok_and(|root| bound_history_sample_valid_in(&root, sample))
}

/// `bound_history_sample_valid` against the canonical checkout `workspace_root`.
fn bound_history_sample_valid_in(workspace_root: &Path, sample: &Value) -> bool {
    if !exact_history_object_keys(
        sample,
        &[
            "schema",
            "cycle_id",
            "source_generation",
            "duration_ms",
            "impacted_feedback_applicable",
            "impacted_feedback_ms",
            "impacted_feedback_clock",
            "impacted_feedback_gate_id",
            "impacted_feedback_route_digest",
            "first_host_test_feedback_ms",
            "service_local_success_count",
            "service_local_no_build_count",
            "runtime_no_rebuild_applicable",
            "runtime_no_rebuild_observed",
            "orphan_zero_within_60s",
            "terminal_to_process_exit_ms",
            "terminal_observation_owner",
            "release_proof",
            "acceptance_eligible",
            "binding_pending",
            "final_broker_terminal",
            "snapshot_manifest",
        ],
    ) || sample.get("schema").and_then(Value::as_str)
        != Some("kagiroi.autogenesis.development_cycle_sample.v5")
        || sample
            .get("impacted_feedback_clock")
            .and_then(Value::as_str)
            != Some("broker_request_to_first_impacted_semantic_verification_terminal_monotonic")
        || (sample
            .get("impacted_feedback_applicable")
            .and_then(Value::as_bool)
            == Some(true)
            && (sample
                .get("impacted_feedback_gate_id")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
                || sample
                    .get("impacted_feedback_ms")
                    .and_then(Value::as_u64)
                    .is_none()))
        || sample
            .get("terminal_observation_owner")
            .and_then(Value::as_str)
            != Some("BuildFlightBrokerV1")
        || sample
            .get("terminal_to_process_exit_ms")
            .and_then(Value::as_u64)
            .is_none()
        || sample.get("acceptance_eligible").and_then(Value::as_bool) != Some(true)
        || sample.get("binding_pending").and_then(Value::as_bool) != Some(false)
        || sample.get("release_proof").and_then(Value::as_bool) != Some(false)
    {
        return false;
    }
    let Some(terminal) = sample
        .get("final_broker_terminal")
        .and_then(|reference| bound_history_artifact(workspace_root, reference, true))
    else {
        return false;
    };
    let Some(manifest) = sample
        .get("snapshot_manifest")
        .and_then(|reference| bound_history_artifact(workspace_root, reference, false))
    else {
        return false;
    };
    let Some((_process_custody_scope, local_acceptance_eligible)) =
        inspect_terminal_bound_history(workspace_root, sample, &terminal, &manifest)
    else {
        return false;
    };
    local_acceptance_eligible
}

fn inspect_terminal_bound_history(
    workspace_root: &Path,
    sample: &Value,
    terminal_artifact: &BoundHistoryArtifact,
    manifest_artifact: &BoundHistoryArtifact,
) -> Option<(
    crate::cmd::boundary_policy::ProcessCustodyContainmentScopeV1,
    bool,
)> {
    let terminal = &terminal_artifact.value;
    let manifest = &manifest_artifact.value;
    let cycle_id = sample.get("cycle_id").and_then(Value::as_str);
    let Some(source_generation) = sample
        .get("source_generation")
        .and_then(Value::as_str)
        .and_then(|value| value.strip_prefix("sha256:"))
    else {
        return None;
    };
    let null = Value::Null;
    if source_generation.len() != 64
        || !exact_history_object_keys(
            terminal,
            &[
                "schema",
                "contract",
                "role",
                "action_id",
                "source_generation",
                "lease_epoch",
                "owner_nonce",
                "owner_artifacts",
                "adopted_owner_terminal",
                "diagnostics",
                "snapshot_manifest",
                "captured_stdout_control_terminal",
                "wrapper_capsule_custody",
                "process_custody",
                "verdict",
                "complete",
                "acceptance_eligible",
                "release_proof",
            ],
        )
        || terminal.get("schema").and_then(Value::as_str)
            != Some("kagiroi.build_flight_broker.terminal.v2")
        || terminal.get("contract").and_then(Value::as_str) != Some("BuildFlightBrokerTerminalV2")
        || terminal.get("role").and_then(Value::as_str) != Some("owner")
        || terminal.get("source_generation").and_then(Value::as_str) != Some(source_generation)
        || terminal.get("complete").and_then(Value::as_bool) != Some(true)
        || terminal.get("acceptance_eligible").and_then(Value::as_bool) != Some(true)
        || terminal.get("release_proof").and_then(Value::as_bool) != Some(false)
        || !terminal
            .get("diagnostics")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    {
        return None;
    }
    let Some(action_id) = terminal.get("action_id").and_then(Value::as_str) else {
        return None;
    };
    let Some(lease_epoch) = terminal.get("lease_epoch").and_then(Value::as_u64) else {
        return None;
    };
    let Some(owner_nonce) = terminal.get("owner_nonce").and_then(Value::as_str) else {
        return None;
    };
    if action_id.len() != 64
        || lease_epoch == 0
        || owner_nonce.len() != 64
        || !action_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || !owner_nonce
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return None;
    }
    let expected_terminal = workspace_root
        .join("out/run/build-broker/owner-artifacts-v2")
        .join(action_id)
        .join(format!("{lease_epoch}.{owner_nonce}"))
        .join("terminal.json");
    if terminal_artifact.absolute_path != expected_terminal {
        return None;
    }
    let verdict = terminal.get("verdict").unwrap_or(&null);
    if !exact_history_object_keys(
        verdict,
        &[
            "status",
            "blocked",
            "blocking_reason",
            "exit_code",
            "acceptance_eligible",
        ],
    ) || verdict.get("status").and_then(Value::as_str) != Some("done")
        || verdict.get("blocked").and_then(Value::as_bool) != Some(false)
        || verdict.get("blocking_reason").and_then(Value::as_str) != Some("not_applicable")
        || verdict.get("exit_code").and_then(Value::as_i64) != Some(0)
        || verdict.get("acceptance_eligible").and_then(Value::as_bool) != Some(true)
    {
        return None;
    }
    let snapshot = terminal.get("snapshot_manifest").unwrap_or(&null);
    if !exact_history_object_keys(snapshot, &["required", "path", "digest"])
        || snapshot.get("required").and_then(Value::as_bool) != Some(true)
        || snapshot.get("path").and_then(Value::as_str)
            != Some(manifest_artifact.reference_path.as_str())
        || snapshot.get("digest").and_then(Value::as_str) != Some(manifest_artifact.digest.as_str())
        || manifest.get("schema").and_then(Value::as_str)
            != Some("kagiroi.autogenesis.development_cycle_snapshot.v2")
        || manifest.get("cycle_id").and_then(Value::as_str) != cycle_id
        || manifest.get("source_generation").and_then(Value::as_str)
            != sample.get("source_generation").and_then(Value::as_str)
        || manifest.get("acceptance_eligible").and_then(Value::as_bool) != Some(false)
        || manifest.get("binding_pending").and_then(Value::as_bool) != Some(true)
        || manifest.get("release_proof").and_then(Value::as_bool) != Some(false)
        || manifest.get("role").and_then(Value::as_str)
            != Some("provisional_local_development_cycle_snapshot")
    {
        return None;
    }
    let adopted = terminal.get("adopted_owner_terminal").unwrap_or(&null);
    if !exact_history_object_keys(adopted, &["required", "path", "digest"])
        || adopted.get("required").and_then(Value::as_bool) != Some(false)
        || adopted.get("path").and_then(Value::as_str) != Some("")
        || adopted.get("digest").and_then(Value::as_str) != Some("")
    {
        return None;
    }
    let capture = terminal
        .get("captured_stdout_control_terminal")
        .unwrap_or(&null);
    if !exact_history_object_keys(
        capture,
        &["required", "path", "digest", "transaction_identity"],
    ) || capture.get("required").and_then(Value::as_bool) != Some(false)
        || capture.get("path").and_then(Value::as_str) != Some("")
        || capture.get("digest").and_then(Value::as_str) != Some("")
        || capture.get("transaction_identity").and_then(Value::as_str) != Some("")
    {
        return None;
    }
    let wrapper = terminal.get("wrapper_capsule_custody").unwrap_or(&null);
    if !exact_history_object_keys(wrapper, &["required", "terminal_path", "terminal_digest"])
        || wrapper.get("required").and_then(Value::as_bool) != Some(false)
        || wrapper.get("terminal_path").and_then(Value::as_str) != Some("")
        || wrapper.get("terminal_digest").and_then(Value::as_str) != Some("")
    {
        return None;
    }
    let owner = terminal.get("owner_artifacts").unwrap_or(&null);
    if !exact_history_object_keys(
        owner,
        &[
            "required",
            "result_path",
            "result_digest",
            "publication_path",
            "publication_digest",
        ],
    ) || owner.get("required").and_then(Value::as_bool) != Some(true)
    {
        return None;
    }
    let owner_root = expected_terminal.parent().unwrap_or(Path::new(""));
    let process_custody_scope = match crate::cmd::boundary_policy::validate_process_custody_v1(
        terminal.get("process_custody").unwrap_or(&null),
        owner_root,
        action_id,
        lease_epoch,
        owner_nonce,
    ) {
        Ok(scope) => scope,
        Err(_) => return None,
    };
    let result_path = PathBuf::from(
        owner
            .get("result_path")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let publication_path = PathBuf::from(
        owner
            .get("publication_path")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    if result_path != owner_root.join("result.json")
        || publication_path != owner_root.join("publication.json")
    {
        return None;
    }
    let Some(result_bytes) = stable_history_file(&result_path, workspace_root, true) else {
        return None;
    };
    let Some(publication_bytes) = stable_history_file(&publication_path, workspace_root, true)
    else {
        return None;
    };
    let result_digest = format!("sha256:{}", hex::encode(Sha256::digest(&result_bytes)));
    let publication_digest = format!("sha256:{}", hex::encode(Sha256::digest(&publication_bytes)));
    if owner.get("result_digest").and_then(Value::as_str) != Some(result_digest.as_str())
        || owner.get("publication_digest").and_then(Value::as_str)
            != Some(publication_digest.as_str())
    {
        return None;
    }
    let Ok(result) = serde_json::from_slice::<Value>(&result_bytes) else {
        return None;
    };
    let Ok(publication) = serde_json::from_slice::<Value>(&publication_bytes) else {
        return None;
    };
    let result_keys = [
        "schema",
        "contract",
        "generatedAt",
        "status",
        "blocked",
        "blocking_reason",
        "verdict_scope",
        "acceptance_eligible",
        "release_proof",
        "action_identity",
        "docgen_cargo_tool_identity",
        "remote_ops_exact_consumer",
        "remote_ops_exact_consumer_grant",
        "secret_authority",
        "request_metadata",
        "source_generation",
        "authorized_source_transition",
        "docgen_stage_publish",
        "development_cycle_parent_observation",
        "lease",
        "execution",
        "artifact_writer",
        "command",
        "command_redaction_v1",
        "captured_stdout_v1",
        "captured_stdout_producer_v1",
        "captured_stdout_transaction_v2",
        "child_receipt",
        "owner_terminal",
        "stale_owner_recovered",
        "publication_complete",
    ];
    let publication_keys = [
        "schema",
        "contract",
        "role",
        "action_id",
        "source_generation",
        "authorized_transition_contract",
        "authorized_transition_digest",
        "lease_epoch",
        "owner_nonce",
        "result_path",
        "result_digest",
        "snapshot_required",
        "snapshot_manifest_path",
        "snapshot_manifest_digest",
        "terminal_path",
        "complete",
        "acceptance_eligible",
        "release_proof",
    ];
    let source = result.get("source_generation").unwrap_or(&null);
    let transition = result.get("authorized_source_transition").unwrap_or(&null);
    let result_lease = result.get("lease").unwrap_or(&null);
    let owner_terminal = result.get("owner_terminal").unwrap_or(&null);
    let source_before = source.get("before").and_then(Value::as_str);
    let source_after = source.get("after").and_then(Value::as_str);
    let transition_accepted = transition.get("accepted").and_then(Value::as_bool);
    let expected_terminal_generation = match transition_accepted {
        Some(true) => source_after,
        Some(false) => source_before,
        None => None,
    };
    let transition_consistent = match transition_accepted {
        Some(false) => {
            transition.get("contract").and_then(Value::as_str) == Some("not_applicable")
                && transition.get("receipt_path").and_then(Value::as_str) == Some("")
                && transition.get("receipt_digest").and_then(Value::as_str) == Some("")
        }
        Some(true) => {
            transition
                .get("contract")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.is_empty() && value != "not_applicable")
                && transition
                    .get("receipt_path")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty())
                && transition
                    .get("receipt_digest")
                    .and_then(Value::as_str)
                    .is_some_and(exact_history_sha256_uri)
        }
        None => false,
    };
    let structurally_valid = exact_history_object_keys(&result, &result_keys)
        && exact_history_object_keys(&publication, &publication_keys)
        && exact_history_object_keys(
            source,
            &[
                "algorithm",
                "before",
                "after",
                "unchanged",
                "stable",
                "continuity_accepted",
            ],
        )
        && source.get("algorithm").and_then(Value::as_str) == Some("sha256")
        && source_before.is_some_and(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
        && source_after.is_some_and(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
        && source.get("unchanged").and_then(Value::as_bool) == Some(source_before == source_after)
        && expected_terminal_generation == Some(source_generation)
        && exact_history_object_keys(
            transition,
            &["accepted", "contract", "receipt_path", "receipt_digest"],
        )
        && transition_consistent
        && exact_history_object_keys(
            result_lease,
            &["epoch", "owner_pid", "owner_nonce", "fenced"],
        )
        && result_lease.get("epoch").and_then(Value::as_u64) == Some(lease_epoch)
        && result_lease.get("owner_nonce").and_then(Value::as_str) == Some(owner_nonce)
        && result_lease.get("fenced").and_then(Value::as_bool) == Some(true)
        && exact_history_object_keys(
            owner_terminal,
            &["path", "digest", "adoption_snapshot_digest"],
        )
        && owner_terminal.get("path").and_then(Value::as_str) == Some("")
        && owner_terminal.get("digest").and_then(Value::as_str) == Some("")
        && owner_terminal
            .get("adoption_snapshot_digest")
            .and_then(Value::as_str)
            == Some("")
        && result.get("schema").and_then(Value::as_str) == Some("kagiroi.build_flight_broker.v1")
        && result.get("contract").and_then(Value::as_str) == Some("BuildFlightBrokerV1")
        && result.get("status") == verdict.get("status")
        && result.get("blocked") == verdict.get("blocked")
        && result.get("blocking_reason") == verdict.get("blocking_reason")
        && result.pointer("/execution/exit_code") == verdict.get("exit_code")
        && result.pointer("/execution/role").and_then(Value::as_str) == Some("owner")
        && result
            .pointer("/execution/wrapper_exit_code")
            .and_then(Value::as_i64)
            == Some(0)
        && result.get("acceptance_eligible").and_then(Value::as_bool) == Some(false)
        && result.get("publication_complete").and_then(Value::as_bool) == Some(false)
        && result.get("release_proof").and_then(Value::as_bool) == Some(false)
        && result
            .pointer("/action_identity/digest")
            .and_then(Value::as_str)
            == Some(action_id)
        && result
            .pointer("/source_generation/stable")
            .and_then(Value::as_bool)
            == Some(true)
        && result
            .pointer("/source_generation/continuity_accepted")
            .and_then(Value::as_bool)
            == Some(true)
        && publication.get("schema").and_then(Value::as_str)
            == Some("kagiroi.build_flight_broker.publication.v2")
        && publication.get("contract").and_then(Value::as_str)
            == Some("BuildFlightBrokerPublicationV2")
        && publication.get("role").and_then(Value::as_str) == Some("provisional")
        && publication.get("action_id").and_then(Value::as_str) == Some(action_id)
        && publication.get("source_generation").and_then(Value::as_str) == Some(source_generation)
        && publication
            .get("authorized_transition_contract")
            .and_then(Value::as_str)
            == transition.get("contract").and_then(Value::as_str)
        && publication
            .get("authorized_transition_digest")
            .and_then(Value::as_str)
            == transition.get("receipt_digest").and_then(Value::as_str)
        && publication.get("lease_epoch").and_then(Value::as_u64) == Some(lease_epoch)
        && publication.get("owner_nonce").and_then(Value::as_str) == Some(owner_nonce)
        && publication.get("result_path").and_then(Value::as_str)
            == Some(result_path.to_string_lossy().as_ref())
        && publication.get("result_digest").and_then(Value::as_str) == Some(result_digest.as_str())
        && publication
            .get("snapshot_required")
            .and_then(Value::as_bool)
            == Some(true)
        && publication
            .get("snapshot_manifest_path")
            .and_then(Value::as_str)
            == Some(manifest_artifact.reference_path.as_str())
        && publication
            .get("snapshot_manifest_digest")
            .and_then(Value::as_str)
            == Some(manifest_artifact.digest.as_str())
        && publication.get("terminal_path").and_then(Value::as_str)
            == Some(expected_terminal.to_string_lossy().as_ref())
        && publication.get("complete").and_then(Value::as_bool) == Some(false)
        && publication
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(false)
        && publication.get("release_proof").and_then(Value::as_bool) == Some(false);
    structurally_valid.then_some((
        process_custody_scope,
        process_custody_scope.local_acceptance_eligible(),
    ))
}

/// The first impacted feedback SLO over first feedback after gate start: the
/// current attempt's value and, once twenty bound samples of the same route
/// exist, their nearest-rank p95. `history` holds records
/// (`first_feedback_after_gate_start_ms`) read from bound snapshots; a
/// request-clock value is never mixed in.

fn count_deadline_or_suspend_pass(value: &Value) -> u64 {
    match value {
        Value::Object(object) => {
            let reason_matches = object
                .get("blocking_reason")
                .and_then(Value::as_str)
                .is_some_and(|reason| {
                    ["TIMEOUT", "DEADLINE", "SUSPEND", "WATCHDOG"]
                        .iter()
                        .any(|needle| reason.to_ascii_uppercase().contains(needle))
                });
            let self_count = u64::from(
                reason_matches
                    && object.get("acceptance_eligible").and_then(Value::as_bool) == Some(true),
            );
            self_count
                + object
                    .values()
                    .map(count_deadline_or_suspend_pass)
                    .sum::<u64>()
        }
        Value::Array(values) => values.iter().map(count_deadline_or_suspend_pass).sum(),
        _ => 0,
    }
}

/// A source generation that an earlier probe of this cycle observed, reused by
/// a phase that did no source-reading or source-writing work after that probe:
/// it only decided from values already in memory and wrote its own artifact
/// under `out/`. Every phase that reads or writes source keeps a fresh probe,
/// and the broker still fences the whole flight before publication.
#[derive(Clone, Copy)]
struct ReusedSourceObservation<'a> {
    generation: &'a str,
    observed_by: &'static str,
}

/// The generation the last recorded phase observed, for a phase that only
/// records a decision after it.
fn last_phase_observation<'a>(
    phases: &'a [Value],
    observed_by: &'static str,
) -> Option<ReusedSourceObservation<'a>> {
    phases
        .last()
        .and_then(|phase| phase.get("source_generation"))
        .and_then(Value::as_str)
        .map(|generation| ReusedSourceObservation {
            generation,
            observed_by,
        })
}

fn phase_value_with_probe(
    phase: &str,
    started: Instant,
    status: &str,
    artifact: &Path,
    blocking_reason: String,
    expected_generation: &str,
) -> Result<Value> {
    phase_value_observed(
        phase,
        started,
        status,
        artifact,
        blocking_reason,
        expected_generation,
        None,
    )
}

fn phase_value_observed(
    phase: &str,
    started: Instant,
    status: &str,
    artifact: &Path,
    blocking_reason: String,
    expected_generation: &str,
    reused: Option<ReusedSourceObservation<'_>>,
) -> Result<Value> {
    let work_duration = started.elapsed();
    let (observed_generation, source_probe_started_monotonic_ms, probe_wall_us) = match reused {
        Some(observation) => (observation.generation.to_string(), None, 0),
        None => {
            let probe_started_monotonic_ms = cycle_host_monotonic_ms();
            let probe_started = Instant::now();
            let generation = workspace_generation()?;
            (
                generation,
                probe_started_monotonic_ms,
                elapsed_us(probe_started),
            )
        }
    };
    let record_started = Instant::now();
    let mut value = phase_value(
        phase,
        work_duration,
        status,
        artifact,
        blocking_reason,
        expected_generation,
        &observed_generation,
    );
    value["source_generation_observation"] = json!(if reused.is_some() {
        "reused_earlier_probe"
    } else {
        "probe"
    });
    value["source_generation_observed_by"] =
        json!(reused.map(|observation| observation.observed_by));
    value["source_probe_wall_us"] = json!(probe_wall_us);
    value["source_probe_started_monotonic_ms"] = json!(source_probe_started_monotonic_ms);
    value["artifact_record_wall_us"] = json!(elapsed_us(record_started));
    value["inclusive_wall_us"] = json!(elapsed_us(started));
    value["phase_recorded_monotonic_ms"] = json!(cycle_host_monotonic_ms());
    Ok(value)
}

fn phase_value(
    phase: &str,
    elapsed: Duration,
    status: &str,
    artifact: &Path,
    blocking_reason: String,
    expected_generation: &str,
    observed_generation: &str,
) -> Value {
    let generation_matches = expected_generation == observed_generation;
    let duration_ms = elapsed.as_millis() as u64;
    let finished_at_unix_ms = now_ms();
    let started_at_unix_ms = finished_at_unix_ms.saturating_sub(u128::from(duration_ms));
    json!({
        "phase": phase,
        "started_at_unix_ms": started_at_unix_ms,
        "finished_at_unix_ms": finished_at_unix_ms,
        "duration_ms": duration_ms,
        "status": if generation_matches { status } else { "stale_cancelled" },
        "artifact": file_digest_evidence(artifact),
        "source_generation": observed_generation,
        "source_generation_matches": generation_matches,
        "blocking_reason": if generation_matches { blocking_reason.as_str() } else { "STALE_SOURCE_GENERATION" },
        "release_proof": false,
        "acceptance_eligible": generation_matches && matches!(status, "passed" | "not_required"),
    })
}

fn artifact_blocking_reason(path: &Path) -> Option<String> {
    read_json(path).ok().and_then(|value| {
        value
            .get("blocking_reason")
            .and_then(Value::as_str)
            .filter(|reason| *reason != "not_applicable")
            .map(str::to_string)
    })
}

fn artifact_completion_blocking_reason(path: &Path) -> Option<String> {
    read_json(path).ok().and_then(|value| {
        value
            .get("completion_blocking_reason")
            .or_else(|| value.get("blocking_reason"))
            .and_then(Value::as_str)
            .filter(|reason| *reason != "not_applicable")
            .map(str::to_string)
    })
}

fn impact_requires_live(impact: &Value) -> bool {
    !impact_live_requirements(impact).is_empty()
}

fn impact_live_requirements(impact: &Value) -> Vec<LiveRequirement> {
    let mut requirements = BTreeMap::<(String, String), BTreeSet<String>>::new();
    for classification in impact
        .get("classifications")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if classification
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            != Some(true)
            || classification.get("requires_live").and_then(Value::as_bool) != Some(true)
        {
            continue;
        }
        let scenario = classification
            .get("scenario")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("INVALID_LIVE_SCENARIO")
            .to_string();
        let evidence_contract = classification
            .get("live_evidence_contract")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("INVALID_LIVE_EVIDENCE_CONTRACT")
            .to_string();
        let path = classification
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        requirements
            .entry((scenario, evidence_contract))
            .or_default()
            .insert(path);
    }
    requirements
        .into_iter()
        .map(
            |((scenario, evidence_contract), changed_paths)| LiveRequirement {
                scenario,
                evidence_contract,
                changed_paths: changed_paths.into_iter().collect(),
            },
        )
        .collect()
}

/// The dev-loop arguments of one cycle requirement; its preselection and its
/// run use the same directory, scenario and gates.
fn live_requirement_dev_loop_args(
    args: &DevelopmentCycleArgs,
    live_root: &Path,
    index: usize,
    requirement: &LiveRequirement,
) -> DevLoopArgs {
    DevLoopArgs {
        base_commit: None,
        target: args.target.clone(),
        ensure_target: args.ensure_target,
        baseline: args.baseline.clone(),
        scenario: requirement.scenario.clone(),
        artifact_dir: live_root.join(format!(
            "{:02}-{}",
            index + 1,
            live_requirement_slug(&requirement.scenario)
        )),
        hotload: args.hotload.clone(),
        hotload_service: None,
        hotload_require_guest_receipt: true,
        strict: false,
    }
}

/// A preselection that no target could change: the requirement is recorded
/// without starting anything. Only the selector's own flag counts.
fn live_requirement_structurally_unsupported(preselection: &Value) -> bool {
    preselection["preselection"] == true
        && preselection["structurally_unsupported"] == true
        && preselection["target_started"] == false
        && preselection["acceptance_eligible"] == false
}

fn live_unstarted_reason(selection: &Value) -> Option<&'static str> {
    if live_requirement_structurally_unsupported(selection) {
        Some("not_started_no_live_path")
    } else if selection["preselection"] == true
        && selection["founder_unregistered"] == true
        && selection["blocking_reason"] == "SELF_HOST_DEV_FOUNDER_NOT_REGISTERED"
        && selection["target_started"] == false
        && selection["acceptance_eligible"] == false
        && selection["structurally_unsupported"] == false
    {
        Some("not_started_founder_unregistered")
    } else {
        None
    }
}

fn live_preselection_summary(preselection: &Value) -> Value {
    if preselection.is_null() {
        return Value::Null;
    }
    json!({
        "path": preselection["path"],
        "rules": preselection["rules"],
        "blocking_reason": preselection["blocking_reason"],
        "failure_detail": preselection["failure_detail"],
        "guarantee_scope": preselection["guarantee_scope"],
        "structurally_unsupported": preselection["structurally_unsupported"],
        "target_started": false,
    })
}

/// Requirements without an executed result. The loop deliberately stops on the
/// first rejected operation, a source change or an unknown effect; it skips
/// only requirements no path covers. Each keeps why it has no result and its
/// preselection, and an unexecuted requirement never gets a result.
fn unevaluated_live_requirements(
    requirements: &[LiveRequirement],
    results: &[Value],
    blocking_reason: &str,
    preselections: &[Value],
    live_executed: bool,
) -> Vec<Value> {
    let executed = results
        .iter()
        .filter_map(|result| result["requirement_index"].as_u64())
        .collect::<BTreeSet<_>>();
    let stopped_after = results.last().map(|result| result["scenario"].clone());
    requirements
        .iter()
        .enumerate()
        .filter(|(index, _)| !executed.contains(&(*index as u64)))
        .map(|(index, requirement)| {
            let preselection = preselections.get(index).cloned().unwrap_or(Value::Null);
            let (evaluation, reason, stopped) = if !live_executed {
                ("deferred", json!(blocking_reason), Value::Null)
            } else if let Some(evaluation) = live_unstarted_reason(&preselection) {
                (
                    evaluation,
                    preselection["blocking_reason"].clone(),
                    Value::Null,
                )
            } else {
                (
                    "not_evaluated_after_stop",
                    json!(blocking_reason),
                    stopped_after.clone().unwrap_or(Value::Null),
                )
            };
            json!({
                "scenario": requirement.scenario,
                "requirement_index": index,
                "evidence_contract": requirement.evidence_contract,
                "evaluation": evaluation,
                "blocking_reason": reason,
                "stopped_after_scenario": stopped,
                "preselection": live_preselection_summary(&preselection),
                "acceptance_eligible": false,
            })
        })
        .collect()
}

/// One line per requirement, in order: its executed result or why it has none.
fn live_requirement_evaluations(
    requirements: &[LiveRequirement],
    results: &[Value],
    blocking_reason: &str,
    preselections: &[Value],
    live_executed: bool,
) -> Vec<Value> {
    let unevaluated = unevaluated_live_requirements(
        requirements,
        results,
        blocking_reason,
        preselections,
        live_executed,
    );
    requirements
        .iter()
        .enumerate()
        .map(|(index, requirement)| {
            let at = |rows: &[Value]| {
                rows.iter()
                    .find(|row| row["requirement_index"].as_u64() == Some(index as u64))
                    .cloned()
            };
            match (at(results), at(&unevaluated)) {
                (Some(result), _) => json!({
                    "scenario": requirement.scenario,
                    "evaluation": "executed",
                    "preselection_path": result["preselection"]["path"],
                    "acceptance_eligible": result["acceptance_eligible"] == true,
                    "blocking_reason": result["blocking_reason"],
                }),
                (None, Some(row)) => json!({
                    "scenario": requirement.scenario,
                    "evaluation": row["evaluation"],
                    "preselection_path": row["preselection"]["path"],
                    "acceptance_eligible": false,
                    "blocking_reason": row["blocking_reason"],
                }),
                (None, None) => json!({
                    "scenario": requirement.scenario,
                    "evaluation": "unrecorded",
                    "acceptance_eligible": false,
                    "blocking_reason": "LIVE_REQUIREMENT_EVALUATION_MISSING",
                }),
            }
        })
        .collect()
}

fn live_requirement_slug(value: &str) -> String {
    let slug = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    if slug.is_empty() {
        "invalid-scenario".to_string()
    } else {
        slug
    }
}

fn validate_live_requirement_closeout(
    requirement: &LiveRequirement,
    closeout: &Value,
    expected_source_generation: &str,
    observed_nonces: &mut BTreeSet<String>,
) -> Value {
    let mut failures = Vec::new();
    if closeout.get("schema").and_then(Value::as_str)
        != Some(requirement.evidence_contract.as_str())
    {
        failures.push("LIVE_EVIDENCE_CONTRACT_MISMATCH");
    }
    if closeout.get("scenario").and_then(Value::as_str) != Some(requirement.scenario.as_str()) {
        failures.push("LIVE_SCENARIO_MISMATCH");
    }
    if closeout.get("release_proof").and_then(Value::as_bool) != Some(false) {
        failures.push("LIVE_RELEASE_PROOF_OVERCLAIM");
    }
    if closeout.get("acceptance_eligible").and_then(Value::as_bool) != Some(true) {
        failures.push("LIVE_CLOSEOUT_NOT_ACCEPTED");
    }
    if closeout.get("typed_schema_valid").and_then(Value::as_bool) != Some(true)
        || schema::validate_dev_loop_closeout_v1(closeout).is_err()
    {
        failures.push("LIVE_CLOSEOUT_TYPED_SCHEMA_INVALID");
    }
    let verdict = closeout.get("evidence_verdict");
    if verdict.is_none_or(|verdict| schema::validate_evidence_verdict_v1(verdict).is_err()) {
        failures.push("LIVE_EVIDENCE_VERDICT_INVALID");
    }
    let expected_subject_digest = dev_loop_closeout_subject_digest(closeout);
    let verdict_fields_match = verdict.is_some_and(|verdict| {
        verdict.get("producer_schema").and_then(Value::as_str)
            == Some(requirement.evidence_contract.as_str())
            && verdict.get("subject_digest").and_then(Value::as_str)
                == Some(expected_subject_digest.as_str())
            && verdict.get("verdict_scope").and_then(Value::as_str)
                == Some("development_verification")
            && verdict.get("evidence_class").and_then(Value::as_str)
                == Some("structured_verification")
            && verdict.get("lane").and_then(Value::as_str) == Some("local_interactive")
            && verdict.get("strictness").and_then(Value::as_str) == Some("non_strict")
            && verdict.get("source_generation").and_then(Value::as_str)
                == Some(expected_source_generation)
            && verdict.get("verdict").and_then(Value::as_str) == Some("pass")
            && verdict.get("blocked").and_then(Value::as_bool) == Some(false)
            && verdict.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
            && verdict.get("release_proof").and_then(Value::as_bool) == Some(false)
    });
    if !verdict_fields_match {
        failures.push("LIVE_EVIDENCE_VERDICT_BINDING_MISMATCH");
    }
    let nonce = verdict
        .and_then(|verdict| verdict.get("execution_nonce"))
        .and_then(Value::as_str);
    let nonce_valid_and_unique = nonce.is_some_and(|nonce| {
        is_exact_sha256_for_cycle(nonce) && observed_nonces.insert(nonce.to_string())
    });
    if !nonce_valid_and_unique {
        failures.push("LIVE_EVIDENCE_NONCE_INVALID_OR_REUSED");
    }
    let accepted = failures.is_empty();
    json!({
        "schema": "kagiroi.autogenesis.development_cycle_live_validation.v1",
        "scenario": requirement.scenario,
        "expected_evidence_contract": requirement.evidence_contract,
        "expected_source_generation": expected_source_generation,
        "expected_subject_digest": expected_subject_digest,
        "execution_nonce": nonce,
        "execution_nonce_unique": nonce_valid_and_unique,
        "failures": failures,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "structured_verification_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": failures.first().copied().unwrap_or("not_applicable"),
    })
}

fn dev_loop_closeout_subject_digest(closeout: &Value) -> String {
    let mut subject = closeout.clone();
    if let Some(object) = subject.as_object_mut() {
        object.remove("evidence_verdict");
        object.remove("typed_schema_valid");
        object.remove("typed_failure_reason");
    }
    sha256_json(&subject)
}

fn is_exact_sha256_for_cycle(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

pub(crate) fn workspace_generation() -> Result<String> {
    let started = Instant::now();
    let mut stdout_bytes = 0u64;
    let result = (|| -> Result<String> {
        let repo_root = crate::env::env_utils::try_workspace_root()?;
        let broker = repo_root.join("out/broker/bin/kagiroi-broker");
        let output = Command::new(&broker)
            .arg("--print-source-generation")
            .current_dir(&repo_root)
            .output()
            .with_context(|| {
                format!(
                    "run canonical build broker source-generation probe {}",
                    broker.display()
                )
            })?;
        stdout_bytes = output.stdout.len() as u64;
        if !output.status.success() {
            bail!(
                "canonical source-generation probe failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let value: Value = serde_json::from_slice(&output.stdout)
            .context("parse canonical build broker source-generation JSON")?;
        if value.get("schema").and_then(Value::as_str) != Some("kagiroi.build_source_generation.v1")
        {
            bail!("canonical source-generation schema mismatch");
        }
        let digest = value
            .get("digest")
            .and_then(Value::as_str)
            .context("canonical source-generation digest missing")?;
        if digest.len() != 71
            || !digest.starts_with("sha256:")
            || !digest[7..].bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            bail!("canonical source-generation digest invalid");
        }
        Ok(digest.to_string())
    })();
    cycle_perf_record(|c| {
        c.source_probe_count = c.source_probe_count.saturating_add(1);
        c.source_probe_failed_count = c
            .source_probe_failed_count
            .saturating_add(u64::from(result.is_err()));
        c.source_probe_stdout_bytes = c.source_probe_stdout_bytes.saturating_add(stdout_bytes);
        c.source_probe_wall_us = c.source_probe_wall_us.saturating_add(elapsed_us(started));
    });
    result
}

fn cleanup_owned_temp_files(root: &Path, owner_pid: u32) -> Result<u64> {
    let mut removed = 0u64;
    if !root.is_dir() {
        return Ok(removed);
    }
    for entry in fs::read_dir(root).with_context(|| format!("read {}", root.display()))? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            removed = removed.saturating_add(cleanup_owned_temp_files(&path, owner_pid)?);
        } else if file_type.is_file()
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(atomic_json_temp_owner_pid)
                == Some(owner_pid)
        {
            fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
            removed = removed.saturating_add(1);
        }
    }
    Ok(removed)
}

fn atomic_json_temp_owner_pid(name: &str) -> Option<u32> {
    let stem = name.strip_prefix('.')?.strip_suffix(".tmp")?;
    let mut suffixes = stem.rsplit('.');
    suffixes.next()?.parse::<u8>().ok()?;
    suffixes.next()?.parse::<u128>().ok()?;
    suffixes.next()?.parse::<u32>().ok()
}

fn unclassified_resource_identity_set(report: &Value) -> BTreeSet<String> {
    report
        .get("resources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|resource| {
            resource.get("classification").and_then(Value::as_str)
                == Some("unclassified_owner")
                || (resource.get("exists_after").and_then(Value::as_bool) == Some(true)
                    && resource.get("active_owner").and_then(Value::as_bool) != Some(true)
                    && resource
                        .get("owned_orphan_candidate")
                        .and_then(Value::as_bool)
                        != Some(true)
                    && resource.get("retained_evidence").and_then(Value::as_bool) != Some(true))
        })
        .map(|resource| {
            sha256_json(&json!({
                "path": resource.get("path").cloned().unwrap_or(Value::Null),
                "current_identity": resource.get("current_identity").cloned().unwrap_or(Value::Null),
                "error": resource.get("error").cloned().unwrap_or(Value::Null),
            }))
        })
        .collect()
}

/// The state a scan leaves, not what it did: which resources exist after it,
/// whose they are, and which owner records it set aside as copies. A resource
/// the first apply scan removed and the second finds absent is the same state,
/// so a cycle whose cleanup removed its own resources reads as stable.
fn orphan_resource_state_digest(report: &Value) -> String {
    let field = |resource: &Value, name: &str| resource.get(name).cloned().unwrap_or(Value::Null);
    let mut resources = report
        .get("resources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|resource| {
            let exists_after = resource.get("exists_after").and_then(Value::as_bool) == Some(true);
            json!({
                "path": field(resource, "path"),
                "kind": field(resource, "kind"),
                "owner_manifest": field(resource, "owner_manifest"),
                "owner_manifest_digest": field(resource, "owner_manifest_digest"),
                "owner_manifest_classification": field(resource, "owner_manifest_classification"),
                "active_owner": field(resource, "active_owner"),
                "retained_evidence": field(resource, "retained_evidence"),
                "classification": field(resource, "classification"),
                "exists_after": exists_after,
                "identity_after": if exists_after { field(resource, "current_identity") } else { Value::Null },
            })
        })
        .collect::<Vec<_>>();
    resources.sort_by_key(|resource| {
        resource
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    });
    sha256_json(&json!({
        "schema": "kagiroi.autogenesis.orphan_resource_state.v2",
        "resources": resources,
        "relocated_owner_copies": report.get("relocated_owner_copies").cloned().unwrap_or(Value::Null),
    }))
}

fn scan_or_cleanup_orphan_target_resources(root: &Path, apply_authorized: bool) -> Result<Value> {
    let scan_started = Instant::now();
    let mut inventory = TargetResourceInventory::default();
    let inventory_started = Instant::now();
    collect_target_resource_inventory(root, TOOL_OWNED_OUT_ROOTS, &mut inventory)?;
    let inventory_duration = inventory_started.elapsed();
    let inventory_scan_duration_ms = inventory_duration.as_millis() as u64;
    let inventory_scan_duration_us = inventory_duration.as_micros() as u64;
    inventory.owner_manifest_paths.sort();
    inventory.owned_resource_paths.sort();
    inventory.owned_resource_paths.dedup();
    let owner_manifest_path_count = inventory.owner_manifest_paths.len() as u64;
    let discovered_owned_resource_path_count = inventory.owned_resource_paths.len() as u64;
    let mut resources = Vec::new();
    let mut removed_count = 0u64;
    let mut orphan_survivor_count = 0u64;
    let mut active_owner_count = 0u64;
    let mut invalid_manifest_count = 0u64;
    let mut unclassified_resource_count = 0u64;
    let mut owned_orphan_candidate_count = 0u64;
    let mut terminal_owner_count = 0u64;
    let mut relocated_owner_copies = Vec::new();
    let mut owner_manifest_post_read_path_size_bytes = 0u64;
    let mut owner_manifest_digest_calculation_count = 0u64;
    let mut owner_manifest_digest_reuse_count = 0u64;
    let mut handled_paths = BTreeSet::new();
    for manifest_path in inventory.owner_manifest_paths {
        let Ok(manifest) = read_json(&manifest_path) else {
            invalid_manifest_count = invalid_manifest_count.saturating_add(1);
            continue;
        };
        // A record whose owner root is not where it lies (a failed-cycle
        // archive or a copy kept as review evidence) owns nothing: it is not
        // an invalid owner, and its resources are judged by their own record.
        let manifest_classification =
            super::target_run::target_owner_manifest_classification(&manifest_path, &manifest);
        if manifest_classification == "relocated_copy_without_authority" {
            relocated_owner_copies.push(path_str(&manifest_path));
            continue;
        }
        // A reclaimed owner, or one whose start failed and cleaned up, is a
        // normal end: its resources must be absent and none may be removed
        // under it.
        let terminal_owner = matches!(
            manifest_classification,
            "terminal_reclaimed" | "terminal_failed_start_cleaned"
        );
        if terminal_owner {
            terminal_owner_count = terminal_owner_count.saturating_add(1);
        }
        owner_manifest_post_read_path_size_bytes = owner_manifest_post_read_path_size_bytes
            .saturating_add(fs::metadata(&manifest_path).map(|m| m.len()).unwrap_or(0));
        let owner_root = manifest_path.parent().unwrap_or_else(|| Path::new("."));
        let session_path = owner_root.join("target-session.json");
        let session = read_json(&session_path).ok();
        let manifest_run_id = manifest
            .get("run_id")
            .and_then(Value::as_str)
            .filter(|run_id| !run_id.is_empty());
        let parent_cycle_id = manifest
            .get("parent_cycle_id")
            .and_then(Value::as_str)
            .filter(|cycle_id| !cycle_id.is_empty());
        let pid = manifest.get("pid").and_then(Value::as_u64);
        let expected_run_process_identity = manifest_run_id
            .zip(pid)
            .map(|(run_id, pid)| format!("{run_id}:{pid}"));
        let run_process_identity_matches =
            manifest.get("run_process_identity").and_then(Value::as_str)
                == expected_run_process_identity.as_deref();
        let manifest_process_start_identity = manifest
            .get("process_start_identity")
            .and_then(Value::as_str)
            .filter(|identity| !identity.is_empty());
        let session_path_matches = manifest
            .get("target_session")
            .and_then(Value::as_str)
            .is_some_and(|reported| {
                target_resource_path_matches(Path::new(reported), &session_path)
            });
        let session_digest_matches = session.as_ref().is_some_and(|session| {
            manifest
                .get("target_session_digest")
                .and_then(Value::as_str)
                == Some(sha256_json(session).as_str())
        });
        let session_identity_matches = session.as_ref().is_some_and(|session| {
            session.get("run_id").and_then(Value::as_str) == manifest_run_id
                && session.get("pid").and_then(Value::as_u64) == pid
                && session.get("run_process_identity").and_then(Value::as_str)
                    == expected_run_process_identity.as_deref()
                && session
                    .get("process_start_identity")
                    .and_then(Value::as_str)
                    == manifest_process_start_identity
        });
        let target_session_identity_matches =
            manifest
                .get("target_session_identity")
                .is_some_and(|identity| {
                    super::target_runtime::target_owned_file_identity(&session_path)
                        .ok()
                        .as_ref()
                        == Some(identity)
                });
        let manifest_schema_valid = manifest.get("schema").and_then(Value::as_str)
            == Some("kagiroi.autogenesis.target_resource_owner.v1")
            && manifest.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
        let owner_identity_valid = manifest_schema_valid
            && manifest_process_start_identity.is_some()
            && run_process_identity_matches
            && session_path_matches
            && session_digest_matches
            && session_identity_matches
            && target_session_identity_matches;
        if !owner_identity_valid && !terminal_owner {
            invalid_manifest_count = invalid_manifest_count.saturating_add(1);
        }
        let pid_live = pid
            .and_then(|pid| u32::try_from(pid).ok())
            .is_some_and(process_is_live);
        let observed_process_start_identity = pid
            .and_then(|pid| u32::try_from(pid).ok())
            .and_then(|pid| super::target_runtime::process_start_identity(pid).ok());
        let live_process_identity_matches = pid_live
            && observed_process_start_identity.as_deref() == manifest_process_start_identity;
        let active_owner = owner_identity_valid && live_process_identity_matches;
        if active_owner {
            active_owner_count = active_owner_count.saturating_add(1);
        }
        let mut owner_manifest_digest = None;
        for resource in manifest
            .get("resources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let kind = resource.get("kind").and_then(Value::as_str);
            let Some(reported_path) = resource.get("path").and_then(Value::as_str) else {
                unclassified_resource_count = unclassified_resource_count.saturating_add(1);
                continue;
            };
            if owner_manifest_digest.is_some() {
                owner_manifest_digest_reuse_count =
                    owner_manifest_digest_reuse_count.saturating_add(1);
            } else {
                owner_manifest_digest_calculation_count =
                    owner_manifest_digest_calculation_count.saturating_add(1);
            }
            let owner_manifest_digest =
                owner_manifest_digest.get_or_insert_with(|| sha256_json(&manifest));
            let path = PathBuf::from(reported_path);
            handled_paths.insert(path_str(&path));
            let retained_evidence =
                matches!(kind, Some("serial_log" | "qemu_stdout" | "qemu_stderr"));
            let expected_fixed_path = match kind {
                Some("host_mappable_ram") => owner_root
                    .join("hotload")
                    .join(TargetResourceFile::HostMappableRam.file_name_for_observation()),
                Some("vmstate_snapshot") => {
                    owner_root.join(TargetResourceFile::VmstateSnapshot.file_name_for_observation())
                }
                Some("serial_log") => owner_root.join("target-serial.log"),
                Some("qemu_stdout") => owner_root.join("target-qemu-stdout.log"),
                Some("qemu_stderr") => owner_root.join("target-qemu-stderr.log"),
                _ => PathBuf::new(),
            };
            let session_declared_path = session.as_ref().and_then(|session| match kind {
                Some("host_mappable_ram") => session
                    .pointer("/host_mappable_ram/backend_path")
                    .and_then(Value::as_str),
                Some("vmstate_snapshot") => session
                    .pointer("/vmstate_snapshot/path")
                    .and_then(Value::as_str),
                _ => None,
            });
            let path_owner_matches = !expected_fixed_path.as_os_str().is_empty()
                && target_resource_path_matches(&path, &expected_fixed_path)
                && target_resource_is_confined(&path, owner_root)
                && (retained_evidence
                    || session_declared_path.is_some_and(|session_path| {
                        target_resource_path_matches(&path, Path::new(session_path))
                    }));
            let metadata = fs::symlink_metadata(&path).ok();
            let regular_file = metadata
                .as_ref()
                .is_some_and(|metadata| metadata.file_type().is_file());
            let exists_before = metadata.is_some();
            let size_bytes = metadata.as_ref().map(|metadata| metadata.len());
            let creation_identity = resource.get("creation_identity");
            let creation_identity_digest_matches = creation_identity.is_some_and(|identity| {
                resource
                    .get("creation_identity_digest")
                    .and_then(Value::as_str)
                    .is_some_and(|actual| actual == sha256_json(identity))
            });
            let current_identity = regular_file
                .then(|| super::target_runtime::target_owned_file_identity(&path).ok())
                .flatten();
            let identity_matches = !exists_before
                || creation_identity
                    .is_some_and(|identity| current_identity.as_ref() == Some(identity));
            let owned_orphan_candidate = owner_identity_valid
                && !terminal_owner
                && !active_owner
                && regular_file
                && path_owner_matches
                && !retained_evidence
                && creation_identity_digest_matches
                && identity_matches;
            if owned_orphan_candidate {
                owned_orphan_candidate_count = owned_orphan_candidate_count.saturating_add(1);
            }
            let (removed, error) = if active_owner || !exists_before || !apply_authorized {
                (false, None)
            } else if !owned_orphan_candidate {
                (
                    false,
                    Some("TARGET_RESOURCE_OWNER_PROOF_INVALID".to_string()),
                )
            } else {
                match creation_identity.and_then(|identity| {
                    super::target_runtime::remove_target_owned_file_exact(&path, identity).ok()
                }) {
                    Some(true) => {
                        removed_count = removed_count.saturating_add(1);
                        (true, None)
                    }
                    _ => (false, Some("TARGET_RESOURCE_IDENTITY_CHANGED".to_string())),
                }
            };
            let exists_after = fs::symlink_metadata(&path).is_ok();
            if owned_orphan_candidate && exists_after {
                orphan_survivor_count = orphan_survivor_count.saturating_add(1);
            } else if exists_after && !active_owner && !owned_orphan_candidate && !retained_evidence
            {
                unclassified_resource_count = unclassified_resource_count.saturating_add(1);
            }
            resources.push(json!({
                "path": path_str(&path),
                "kind": kind,
                "owner_manifest": path_str(&manifest_path),
                "owner_manifest_digest": owner_manifest_digest.as_str(),
                "owner_manifest_classification": manifest_classification,
                "parent_cycle_id": parent_cycle_id,
                "owner_session": path_str(&session_path),
                "owner_identity_valid": owner_identity_valid,
                "run_process_identity_matches": run_process_identity_matches,
                "manifest_process_start_identity": manifest_process_start_identity,
                "observed_process_start_identity": observed_process_start_identity,
                "live_process_identity_matches": live_process_identity_matches,
                "session_path_matches": session_path_matches,
                "session_digest_matches": session_digest_matches,
                "session_identity_matches": session_identity_matches,
                "pid": pid,
                "pid_live": pid_live,
                "active_owner": active_owner,
                "path_owner_matches": path_owner_matches,
                "retained_evidence": retained_evidence,
                "size_bytes": size_bytes,
                "creation_identity": creation_identity,
                "creation_identity_digest_matches": creation_identity_digest_matches,
                "current_identity": current_identity,
                "identity_matches": identity_matches,
                "owned_orphan_candidate": owned_orphan_candidate,
                "apply_authorized": apply_authorized,
                "removed": removed,
                "exists_after": exists_after,
                "error": error,
            }));
        }
    }
    for path in inventory.owned_resource_paths {
        if handled_paths.contains(&path_str(&path)) {
            continue;
        }
        unclassified_resource_count = unclassified_resource_count.saturating_add(1);
        let current_identity = super::target_runtime::target_owned_file_identity(&path).ok();
        resources.push(json!({
            "path": path_str(&path),
            "owner_session": Value::Null,
            "active_owner": false,
            "removed": false,
            "exists_after": path.exists(),
            "current_identity": current_identity,
            "classification": "unclassified_owner",
            "error": "TARGET_RESOURCE_OWNER_SESSION_MISSING_OR_INVALID",
        }));
    }
    let accepted = invalid_manifest_count == 0
        && unclassified_resource_count == 0
        && (!apply_authorized || orphan_survivor_count == 0);
    Ok(json!({
        "schema": "kagiroi.autogenesis.orphan_target_resource_cleanup.v1",
        "root": path_str(root),
        "mode": if apply_authorized { "explicit_authorized_apply" } else { "dry_run" },
        "inventory_strategy": "single_recursive_traversal_for_owner_manifests_resources_and_primary_backings_excluding_admission_fenced_tool_owned_out_roots",
        "tool_owned_out_root_policy": {
            "roots": TOOL_OWNED_OUT_ROOTS.iter().map(|root| root.name).collect::<Vec<_>>(),
            "skip_scope": "directory_entries_directly_under_scan_root_by_exact_name",
            "producer_admission": "paths::target_resource_paths::TargetResourceFile::admit_for_creation",
            "producer_admission_rejects_before_create_or_spawn": true,
            "producer_inventory_test": "paths::target_resource_paths::tests::target_resource_file_names_reach_producers_only_through_admission",
        },
        "skipped_tool_owned_roots": inventory.skipped_tool_owned_roots,
        "inventory_scan_duration_ms": inventory_scan_duration_ms,
        "inventory_scan_duration_us": inventory_scan_duration_us,
        "scan_total_wall_us": elapsed_us(scan_started),
        "inventory_directory_count": inventory.directory_count,
        "inventory_file_count": inventory.file_count,
        "inventory_other_entry_count": inventory.other_entry_count,
        "owner_manifest_path_count": owner_manifest_path_count,
        "owner_manifest_post_read_path_size_bytes": owner_manifest_post_read_path_size_bytes,
        "owner_manifest_size_byte_count_source": "post_read_path_metadata",
        "owner_manifest_exact_bytes_claim": false,
        "discovered_owned_resource_path_count": discovered_owned_resource_path_count,
        "owner_manifest_digest_calculation_count": owner_manifest_digest_calculation_count,
        "owner_manifest_digest_reuse_count": owner_manifest_digest_reuse_count,
        "ownership_policy": "exact_owner_manifest_run_pid_session_digest_resource_digest_and_dead_pid",
        "apply_authorized": apply_authorized,
        "removed_count": removed_count,
        "owned_orphan_candidate_count": owned_orphan_candidate_count,
        "terminal_owner_count": terminal_owner_count,
        "relocated_owner_copy_count": relocated_owner_copies.len(),
        "relocated_owner_copies": relocated_owner_copies,
        "relocated_owner_copy_policy": "owner_root path and identity differ from the record's location: no ownership, not counted invalid, resources judged by their own record",
        "orphan_survivor_count": orphan_survivor_count,
        "active_owner_count": active_owner_count,
        "invalid_manifest_count": invalid_manifest_count,
        "unclassified_resource_count": unclassified_resource_count,
        "retained_primary_artifact_backing_count": inventory.retained_primary_artifact_backing_count,
        "resources": resources,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else if invalid_manifest_count != 0 { "TARGET_RESOURCE_OWNER_MANIFEST_INVALID" } else { "ORPHAN_TARGET_RESOURCE_CLEANUP_INCOMPLETE" },
    }))
}

fn target_resource_path_matches(reported: &Path, expected: &Path) -> bool {
    reported == expected
        && !reported.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir | std::path::Component::Prefix(_)
            )
        })
}

fn target_resource_is_confined(path: &Path, owner_root: &Path) -> bool {
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    parent
        .canonicalize()
        .ok()
        .zip(owner_root.canonicalize().ok())
        .is_some_and(|(parent, owner)| parent.starts_with(owner))
}

#[derive(Default)]
struct TargetResourceInventory {
    owner_manifest_paths: Vec<PathBuf>,
    owned_resource_paths: Vec<PathBuf>,
    retained_primary_artifact_backing_count: u64,
    directory_count: u64,
    file_count: u64,
    other_entry_count: u64,
    skipped_tool_owned_roots: Vec<Value>,
}

/// Walks `root` for target resources. Directories directly under `root` whose
/// exact name is in `skipped_roots` are recorded and not walked: producers are
/// admitted only outside them (`TargetResourceFile::admit_for_creation`).
fn collect_target_resource_inventory(
    root: &Path,
    skipped_roots: &[ToolOwnedOutRoot],
    inventory: &mut TargetResourceInventory,
) -> Result<()> {
    collect_target_resource_inventory_level(root, Some(skipped_roots), inventory)
}

fn collect_target_resource_inventory_level(
    root: &Path,
    skipped_roots: Option<&[ToolOwnedOutRoot]>,
    inventory: &mut TargetResourceInventory,
) -> Result<()> {
    if !root.is_dir() {
        return Ok(());
    }
    inventory.directory_count = inventory.directory_count.saturating_add(1);
    for entry in fs::read_dir(root).with_context(|| format!("read {}", root.display()))? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            let skipped = skipped_roots.and_then(|roots| {
                tool_owned_out_root_named(&entry.file_name())
                    .filter(|root| roots.iter().any(|skipped| skipped == *root))
            });
            if let Some(tool_root) = skipped {
                inventory.skipped_tool_owned_roots.push(json!({
                    "name": tool_root.name,
                    "path": path_str(&path),
                    "reason": tool_root.reason,
                    "entry_type": "directory",
                    "walked": false,
                }));
                continue;
            }
            collect_target_resource_inventory_level(&path, None, inventory)?;
        } else if file_type.is_file() {
            inventory.file_count = inventory.file_count.saturating_add(1);
            match path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(TargetResourceFile::from_observed_file_name)
            {
                Some(TargetResourceFile::OwnerManifest) => {
                    inventory.owner_manifest_paths.push(path);
                }
                Some(TargetResourceFile::VmstateSnapshot | TargetResourceFile::HostMappableRam) => {
                    inventory.owned_resource_paths.push(path);
                }
                Some(TargetResourceFile::ArtifactStreamPrimaryRam) => {
                    inventory.retained_primary_artifact_backing_count = inventory
                        .retained_primary_artifact_backing_count
                        .saturating_add(1);
                }
                None => {}
            }
        } else {
            inventory.other_entry_count = inventory.other_entry_count.saturating_add(1);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn unresolved_symlink_parent_resolves_before_retired_root_comparison() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("tempdir");
        let quarantine = directory.path().join("feedback");
        fs::create_dir_all(&quarantine).expect("quarantine");
        let alias = directory.path().join("alias");
        symlink(&quarantine, &alias).expect("alias");
        let unresolved = alias.join("generations/new-action");
        let resolved = resolve_path_from_existing_ancestor(&unresolved).expect("resolved");
        assert!(resolved.starts_with(fs::canonicalize(&quarantine).expect("canonical")));
    }

    /// A phase that reuses an earlier probe records where the observation came
    /// from, runs no probe of its own, and is still stale when that observation
    /// differs from the cycle's generation.
    #[test]
    fn reused_phase_observation_is_labelled_and_still_fenced() {
        let directory = tempfile::tempdir().expect("tempdir");
        let artifact = directory.path().join("phase.json");
        fs::write(&artifact, b"{}").expect("phase artifact");
        let cycle = format!("sha256:{}", "a".repeat(64));
        let drifted = format!("sha256:{}", "b".repeat(64));
        let reused = phase_value_observed(
            "preflight",
            Instant::now(),
            "not_required",
            &artifact,
            "not_applicable".to_string(),
            &cycle,
            Some(ReusedSourceObservation {
                generation: &cycle,
                observed_by: "impact_phase_observation",
            }),
        )
        .expect("reused observation needs no probe");
        assert_eq!(reused["source_generation"], cycle.as_str());
        assert_eq!(reused["source_generation_matches"], true);
        assert_eq!(reused["status"], "not_required");
        assert_eq!(reused["acceptance_eligible"], true);
        assert_eq!(
            reused["source_generation_observation"],
            "reused_earlier_probe"
        );
        assert_eq!(
            reused["source_generation_observed_by"],
            "impact_phase_observation"
        );
        assert_eq!(reused["source_probe_wall_us"], 0);
        assert_eq!(reused["source_probe_started_monotonic_ms"], Value::Null);

        let stale = phase_value_observed(
            "live",
            Instant::now(),
            "not_required",
            &artifact,
            "not_applicable".to_string(),
            &cycle,
            Some(ReusedSourceObservation {
                generation: &drifted,
                observed_by: "gate_plan_phase_observation",
            }),
        )
        .expect("reused observation needs no probe");
        assert_eq!(stale["status"], "stale_cancelled");
        assert_eq!(stale["blocking_reason"], "STALE_SOURCE_GENERATION");
        assert_eq!(stale["acceptance_eligible"], false);

        let phases = vec![reused, stale];
        let last = last_phase_observation(&phases, "review_decision_phase_probe")
            .expect("last phase observation");
        assert_eq!(last.generation, drifted.as_str());
        assert!(last_phase_observation(&[], "review_decision_phase_probe").is_none());
    }

    #[test]
    fn cycle_broker_context_requires_four_exact_invocation_identities() {
        let valid = format!("sha256:{}", "a".repeat(64));
        let expected = development_cycle_broker_context(|_| Some(valid.clone()))
            .expect("complete broker context");
        assert_eq!(expected.as_object().expect("object").len(), 4);
        for missing in [
            "KAGIROI_BUILD_BROKER_ACTION_ID",
            "KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST",
            "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
            "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
        ] {
            for replacement in [None, Some("sha256:short".to_string()), Some("A".repeat(71))] {
                assert!(
                    development_cycle_broker_context(|name| {
                        if name == missing {
                            replacement.clone()
                        } else {
                            Some(valid.clone())
                        }
                    })
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn emergency_closeout_preserves_primary_blocker_and_complete_core_hashes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let artifact_dir = dir.path().join("development-cycle");
        fs::create_dir_all(&artifact_dir).expect("artifact dir");
        let broker_context =
            development_cycle_broker_context(|_| Some(format!("sha256:{}", "a".repeat(64))))
                .expect("test broker context");
        let cycle_id = "development-cycle-emergency-test";
        write_json(
            &artifact_dir.join("development-cycle.json"),
            &json!({
                "schema": DEVELOPMENT_CYCLE_V1_SCHEMA,
                "cycle_id": cycle_id,
                "broker_context": broker_context,
                "source_generation": "sha256:test-source",
                "status": "blocked",
                "blocked": true,
                "blocking_reason": "GENERATION_PREPARATION_BLOCKED",
                "release_proof": false,
                "acceptance_eligible": false,
            }),
        )
        .expect("cycle");
        for (name, value) in [
            (
                "development-cycle-slo.json",
                json!({
                    "schema": "kagiroi.autogenesis.development_cycle_slo.v1",
                    "cycle_id": cycle_id,
                    "source_generation": "sha256:test-source",
                    "release_proof": false,
                    "acceptance_eligible": false,
                }),
            ),
            (
                "generation-preparation.json",
                json!({
                    "schema": "kagiroi.autogenesis.generation_preparation.v1",
                    "blocking_reason": "GENERATED_DOC_USER_OWNED_CHANGES_PRESENT",
                    "release_proof": false,
                    "acceptance_eligible": false,
                }),
            ),
            (
                "current-cycle-reset.json",
                json!({
                    "schema": "kagiroi.autogenesis.development_cycle_reset.v1",
                    "release_proof": false,
                    "acceptance_eligible": true,
                }),
            ),
        ] {
            write_json(&artifact_dir.join(name), &value).expect("fixture artifact");
        }
        let args = DevelopmentCycleArgs {
            changed: true,
            base: "HEAD".to_string(),
            goal: PathBuf::from("docs/goal.md"),
            artifact_dir: artifact_dir.clone(),
            target: None,
            ensure_target: false,
            baseline: "dawn-ready".to_string(),
            hotload: "changed".to_string(),
            plan_only: false,
            no_live: true,
            apply_owned_orphan_cleanup: false,
            strict: true,
            allow_blocked_exit_zero: false,
            isolated_candidate_execution: None,
            no_gate_reuse: false,
            guest_slot_ticket: None,
            merge_gates: false,
            local_merge_warnings: false,
        };

        write_emergency_cycle_closeout(
            &args,
            &broker_context,
            Some("generation preparation blocked"),
        )
        .expect("emergency closeout");

        let cycle = read_json(&artifact_dir.join("development-cycle.json")).expect("cycle");
        assert_eq!(cycle["blocking_reason"], "GENERATION_PREPARATION_BLOCKED");
        assert_eq!(
            cycle.pointer("/emergency_closeout/preserved_primary_blocking_reason"),
            Some(&json!(true))
        );
        assert_eq!(cycle["broker_context"], broker_context);
        let before = DEVELOPMENT_CYCLE_HASH_ARTIFACTS
            .iter()
            .map(|name| (name, fs::read(artifact_dir.join(name)).ok()))
            .collect::<Vec<_>>();
        let wrong_owner = json!({"owner_episode_digest": "another invocation"});
        assert!(write_emergency_cycle_closeout(&args, &wrong_owner, None).is_err());
        for (name, bytes) in before {
            assert_eq!(fs::read(artifact_dir.join(name)).ok(), bytes);
        }
        let hashes = read_json(&artifact_dir.join("artifact-hashes.json")).expect("hashes");
        assert_eq!(hashes["acceptance_eligible"], false);
        let entries = hashes["artifacts"].as_array().expect("hash entries");
        for name in [
            "development-cycle.json",
            "development-cycle-slo.json",
            "generation-preparation.json",
            "artifact-lifecycle-closeout.json",
            "review-decision.json",
            "current-cycle-reset.json",
        ] {
            let entry = entries
                .iter()
                .find(|entry| entry["name"] == name)
                .unwrap_or_else(|| panic!("missing hash entry: {name}"));
            assert_eq!(entry["exists"], true);
            assert_eq!(
                entry["sha256"],
                sha256_file(&artifact_dir.join(name)).expect("artifact digest")
            );
        }
        let missing_goal_current = entries
            .iter()
            .find(|entry| entry["name"] == "goal-current.json")
            .expect("goal-current hash entry");
        assert_eq!(missing_goal_current["exists"], false);
        assert_eq!(missing_goal_current["sha256"], Value::Null);
    }

    fn live_routing_test_args() -> DevelopmentCycleArgs {
        DevelopmentCycleArgs {
            changed: true,
            base: "HEAD".to_string(),
            goal: PathBuf::from("docs/goal.md"),
            artifact_dir: PathBuf::from("out/reactor/development-cycle-v1"),
            target: None,
            ensure_target: false,
            baseline: "dawn-ready".to_string(),
            hotload: "changed".to_string(),
            plan_only: false,
            no_live: false,
            apply_owned_orphan_cleanup: false,
            strict: false,
            allow_blocked_exit_zero: false,
            isolated_candidate_execution: None,
            no_gate_reuse: false,
            guest_slot_ticket: None,
            merge_gates: false,
            local_merge_warnings: false,
        }
    }

    #[test]
    fn warnings_are_limited_to_local_merge_before_target_start() {
        let mut args = live_routing_test_args();
        args.local_merge_warnings = true;
        assert!(validate_development_cycle_args(&args).is_err());
        args.merge_gates = true;
        args.ensure_target = true;
        validate_development_cycle_args(&args).unwrap();
        args.strict = true;
        assert!(validate_development_cycle_args(&args).is_err());
        args.strict = false;
        args.no_live = true;
        assert!(validate_development_cycle_args(&args).is_err());

        let mut sel = json!({"preselection":true,"target_started":false,
            "acceptance_eligible":false,"structurally_unsupported":false,
            "blocking_reason":"SELF_HOST_DEV_FOUNDER_NOT_REGISTERED"});
        assert!(live_unstarted_reason(&sel).is_none());
        sel["founder_unregistered"] = json!(true);
        assert_eq!(
            live_unstarted_reason(&sel),
            Some("not_started_founder_unregistered")
        );
        sel["target_started"] = json!(true);
        assert!(live_unstarted_reason(&sel).is_none());
    }

    #[test]
    fn preflight_runs_only_for_an_enabled_live_requirement() {
        let mut args = live_routing_test_args();
        assert!(!development_cycle_preflight_required(false, &args));
        assert!(development_cycle_preflight_required(true, &args));
        args.no_live = true;
        assert!(!development_cycle_preflight_required(false, &args));
        assert!(!development_cycle_preflight_required(true, &args));
    }

    #[test]
    fn isolated_candidate_execution_accepts_an_isolated_cycle() {
        let mut args = live_routing_test_args();
        args.isolated_candidate_execution = Some(CandidateExecution::SeatbeltCargo);
        validate_development_cycle_args(&args).expect("canonical isolated cycle");
    }

    #[test]
    fn development_cycle_plan_closeout_rejects_failed_or_executed_phases() {
        let phases = [
            ("generation_preparation", "passed"), ("goal_current", "passed"),
            ("impact", "passed"), ("preflight", "planned"), ("gate_plan", "planned"),
            ("live", "planned"), ("cleanup", "passed"), ("review_decision", "planned"),
        ].into_iter().map(|(phase, status)| json!({
            "phase": phase, "status": status,
            "acceptance_eligible": status == "passed", "release_proof": false,
            "source_generation_matches": true, "artifact": {"exists": true, "digest": format!("sha256:{}", "a".repeat(64))},
        })).collect::<Vec<_>>();
        assert!(development_cycle_plan_ready(
            true,
            "DEVELOPMENT_CYCLE_PLAN_ONLY",
            &phases
        ));
        for index in 0..phases.len() {
            let mut failed = phases.clone();
            failed[index]["status"] = json!("blocked");
            assert!(!development_cycle_plan_ready(
                true,
                "DEVELOPMENT_CYCLE_PLAN_ONLY",
                &failed
            ));
        }
        for index in [3, 4, 5] {
            let mut executed = phases.clone();
            executed[index]["status"] = json!("passed");
            executed[index]["acceptance_eligible"] = json!(true);
            assert!(!development_cycle_plan_ready(
                true,
                "DEVELOPMENT_CYCLE_PLAN_ONLY",
                &executed
            ));
        }
        for reason in [
            "IMPACT_NOT_ACCEPTED",
            "GENERATION_PREPARATION_BLOCKED",
            "STALE_SOURCE_GENERATION",
        ] {
            assert!(!development_cycle_plan_ready(true, reason, &phases));
        }
        let mut stale = phases.clone();
        stale[0]["source_generation_matches"] = json!(false);
        assert!(!development_cycle_plan_ready(
            true,
            "DEVELOPMENT_CYCLE_PLAN_ONLY",
            &stale
        ));
        assert!(!development_cycle_plan_ready(
            false,
            "DEVELOPMENT_CYCLE_PLAN_ONLY",
            &phases
        ));
        assert!(!development_cycle_plan_ready(
            true,
            "DEVELOPMENT_CYCLE_PLAN_ONLY",
            &phases[..7]
        ));
    }

    #[test]
    fn development_cycle_plan_slo_preserves_execution_history_without_sampling() {
        let directory = tempfile::tempdir().expect("plan artifact directory");
        let history = directory.path().join("history");
        fs::create_dir(&history).expect("prior history directory");
        fs::write(history.join("prior.json"), b"prior execution history").expect("prior history");
        fs::write(
            directory.path().join("broker-process-exit-current.json"),
            b"prior execution pointer",
        )
        .expect("prior pointer");
        let mut args = live_routing_test_args();
        args.plan_only = true;
        args.artifact_dir = directory.path().to_path_buf();
        let report = development_cycle_slo_value(
            &args,
            &json!({
                "cycle_id": "planned-current", "source_generation": "sha256:plan-source",
            }),
        )
        .expect("planning SLO is not an execution measurement");
        assert_eq!(report["execution_metrics_applicable"], false);
        assert_eq!(report["local_cycle_acceptance_eligible"], false);
        assert_eq!(report["terminal_to_process_exit"]["applicable"], false);
        assert_eq!(report["acceptance_eligible"], false);
        assert_eq!(report["release_proof"], false);
        assert_eq!(fs::read_dir(&history).unwrap().count(), 1);
        assert_eq!(
            fs::read(history.join("prior.json")).unwrap(),
            b"prior execution history"
        );
        assert_eq!(
            fs::read(directory.path().join("broker-process-exit-current.json")).unwrap(),
            b"prior execution pointer"
        );
        assert!(
            !directory
                .path()
                .join("broker-process-exit-history")
                .exists()
        );
    }

    #[test]
    fn development_cycle_plan_only_defers_live_before_target_start_or_hotload() {
        let mut args = live_routing_test_args();
        args.plan_only = true;
        for no_live in [false, true] {
            for ensure_target in [false, true] {
                for target in [None, Some(PathBuf::from("existing-target.json"))] {
                    for preflight_ready in [false, true] {
                        for gate_accepted in [false, true] {
                            args.no_live = no_live;
                            args.ensure_target = ensure_target;
                            args.target = target.clone();
                            assert_eq!(
                                development_cycle_live_skip(
                                    &args,
                                    true,
                                    gate_accepted,
                                    preflight_ready,
                                ),
                                Some(
                                    ("planned", "DEVELOPMENT_CYCLE_PLAN_ONLY".to_string(), false,)
                                ),
                                "planning must defer live work before target start, baseline restore, hotload, or scenario execution: {args:?}"
                            );
                        }
                    }
                }
            }
        }
        assert_eq!(
            development_cycle_live_skip(&args, false, true, true),
            Some(("not_required", "not_applicable".to_string(), true))
        );
        let phase = phase_value(
            "live",
            Duration::ZERO,
            "planned",
            Path::new("missing-live-plan.json"),
            "DEVELOPMENT_CYCLE_PLAN_ONLY".to_string(),
            "sha256:unchanged",
            "sha256:unchanged",
        );
        assert_eq!(phase["acceptance_eligible"], false);
        assert_eq!(phase["release_proof"], false);
    }

    #[test]
    fn development_cycle_live_execution_keeps_existing_target_gates() {
        let mut args = live_routing_test_args();
        assert_eq!(development_cycle_live_skip(&args, true, true, true), None);
        assert_eq!(
            development_cycle_live_skip(&args, true, true, false),
            Some((
                "typed_blocked",
                "FAST_PATH_TARGET_UNAVAILABLE".to_string(),
                false
            ))
        );
        args.ensure_target = true;
        assert_eq!(development_cycle_live_skip(&args, true, true, false), None);
        assert_eq!(
            development_cycle_live_skip(&args, true, false, true),
            Some(("blocked", "LOCAL_GATES_NOT_ACCEPTED".to_string(), false))
        );
        args.no_live = true;
        assert_eq!(
            development_cycle_live_skip(&args, true, true, true),
            Some((
                "typed_blocked",
                "LIVE_REQUIRED_BUT_EXPLICITLY_DISABLED".to_string(),
                false,
            ))
        );
    }

    #[test]
    fn phase_rejects_stale_source_generation() {
        let phase = phase_value(
            "test",
            Duration::from_millis(4),
            "passed",
            Path::new("missing.json"),
            "not_applicable".to_string(),
            "sha256:before",
            "sha256:after",
        );
        assert_eq!(phase["status"], "stale_cancelled");
        assert_eq!(phase["acceptance_eligible"], false);
        assert_eq!(phase["blocking_reason"], "STALE_SOURCE_GENERATION");
    }

    #[test]
    fn live_requirement_comes_from_typed_impact_contract() {
        assert!(impact_requires_live(&json!({
            "classifications": [{
                "path": "libraryOS/networkos/src/lib.rs",
                "acceptance_eligible": true,
                "requires_live": true,
                "live_evidence_contract": "kagiroi.autogenesis.dev_loop_closeout.v1"
            }]
        })));
        assert!(!impact_requires_live(&json!({
            "classifications": [{
                "path": "xtask/src/cmd/autogenesis/development_cycle.rs",
                "acceptance_eligible": true,
                "requires_live": false,
                "live_evidence_contract": null
            }]
        })));
        assert!(!impact_requires_live(&json!({
            "classifications": [{
                "path": "unknown/runtime.rs",
                "acceptance_eligible": false,
                "requires_live": true,
                "live_evidence_contract": "kagiroi.autogenesis.dev_loop_closeout.v1"
            }]
        })));
    }

    #[test]
    fn unexecuted_live_requirements_retain_the_reason_and_stopping_scenario() {
        let requirements: Vec<_> = ["kernel", "storage", "qmp"]
            .into_iter()
            .map(|scenario| LiveRequirement {
                scenario: scenario.to_string(),
                evidence_contract: "test".to_string(),
                changed_paths: vec![],
            })
            .collect();
        let none = [Value::Null, Value::Null, Value::Null];
        let deferred = unevaluated_live_requirements(
            &requirements,
            &[],
            "LOCAL_GATES_NOT_ACCEPTED",
            &none,
            false,
        );
        assert_eq!(deferred.len(), 3);
        assert_eq!(deferred[1]["blocking_reason"], "LOCAL_GATES_NOT_ACCEPTED");
        assert_eq!(deferred[1]["evaluation"], "deferred");
        assert_eq!(deferred[0]["stopped_after_scenario"], Value::Null);

        // `qmp` has no live path at all; `storage` would need its own target.
        let unsupported = json!({
            "preselection": true, "structurally_unsupported": true,
            "target_started": false, "acceptance_eligible": false, "path": "missing",
            "blocking_reason": "LIVE_VERIFICATION_PATH_MISSING",
            "failure_detail": "dawn-tools-dawn-provider:scripts/kagiroi_dawn_provider.py",
        });
        let runnable = json!({
            "preselection": true, "structurally_unsupported": false,
            "target_started": false, "acceptance_eligible": false, "path": "missing",
            "blocking_reason": "LIVE_TARGET_SESSION_MISSING",
        });
        let preselections = [runnable.clone(), runnable.clone(), unsupported.clone()];
        let attempted = [json!({
            "scenario": "kernel", "requirement_index": 0, "acceptance_eligible": false,
            "blocking_reason": "LIVE_CLOSEOUT_NOT_ACCEPTED",
            "preselection": live_preselection_summary(&runnable),
        })];
        let remaining = unevaluated_live_requirements(
            &requirements,
            &attempted,
            "LIVE_CLOSEOUT_NOT_ACCEPTED",
            &preselections,
            true,
        );
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0]["scenario"], "storage");
        assert_eq!(remaining[0]["evaluation"], "not_evaluated_after_stop");
        assert_eq!(remaining[0]["stopped_after_scenario"], "kernel");
        assert_eq!(
            remaining[0]["blocking_reason"],
            "LIVE_CLOSEOUT_NOT_ACCEPTED"
        );
        assert_eq!(remaining[0]["acceptance_eligible"], false);
        assert_eq!(remaining[1]["scenario"], "qmp");
        assert_eq!(remaining[1]["evaluation"], "not_started_no_live_path");
        assert_eq!(
            remaining[1]["blocking_reason"],
            "LIVE_VERIFICATION_PATH_MISSING"
        );
        assert_eq!(remaining[1]["stopped_after_scenario"], Value::Null);
        assert_eq!(
            remaining[1]["preselection"]["failure_detail"],
            "dawn-tools-dawn-provider:scripts/kagiroi_dawn_provider.py"
        );
        let rows = live_requirement_evaluations(
            &requirements,
            &attempted,
            "LIVE_CLOSEOUT_NOT_ACCEPTED",
            &preselections,
            true,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["evaluation"], "executed");
        assert_eq!(rows[1]["evaluation"], "not_evaluated_after_stop");
        assert_eq!(rows[2]["evaluation"], "not_started_no_live_path");
        assert!(rows.iter().all(|row| row["acceptance_eligible"] == false));

        // A requirement skipped before a later accepted one keeps its reason,
        // and the accepted one is not listed as unevaluated.
        let preselections = [unsupported.clone(), runnable.clone(), runnable];
        let later = [json!({
            "scenario": "storage", "requirement_index": 1, "acceptance_eligible": true,
            "blocking_reason": "not_applicable",
        })];
        let remaining = unevaluated_live_requirements(
            &requirements,
            &later,
            "LIVE_VERIFICATION_PATH_MISSING",
            &preselections,
            true,
        );
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0]["scenario"], "kernel");
        assert_eq!(remaining[0]["evaluation"], "not_started_no_live_path");
        assert_eq!(remaining[1]["scenario"], "qmp");
        assert_eq!(remaining[1]["evaluation"], "not_evaluated_after_stop");
        assert!(unevaluated_live_requirements(&[], &[], "not_applicable", &[], true).is_empty());

        // Only the selector's own complete record skips a requirement.
        assert!(live_requirement_structurally_unsupported(&unsupported));
        for key in ["preselection", "target_started", "acceptance_eligible"] {
            let mut forged = unsupported.clone();
            forged[key] = json!(!forged[key].as_bool().unwrap());
            assert!(!live_requirement_structurally_unsupported(&forged), "{key}");
        }
        assert!(!live_requirement_structurally_unsupported(&Value::Null));
    }

    #[test]
    fn live_requirements_preserve_scenario_contract_and_deduplicate_paths() {
        let requirements = impact_live_requirements(&json!({
            "classifications": [
                {
                    "path": "libraryOS/displayos/src/lib.rs",
                    "acceptance_eligible": true,
                    "requires_live": true,
                    "scenario": "hotload-displayos-dawn",
                    "live_evidence_contract": "kagiroi.autogenesis.dev_loop_closeout.v1"
                },
                {
                    "path": "libraryOS/displayos/src/runtime.rs",
                    "acceptance_eligible": true,
                    "requires_live": true,
                    "scenario": "hotload-displayos-dawn",
                    "live_evidence_contract": "kagiroi.autogenesis.dev_loop_closeout.v1"
                },
                {
                    "path": "libraryOS/storageos/src/lib.rs",
                    "acceptance_eligible": true,
                    "requires_live": true,
                    "scenario": "storage-write-check",
                    "live_evidence_contract": "kagiroi.autogenesis.dev_loop_closeout.v1"
                }
            ]
        }));
        assert_eq!(requirements.len(), 2);
        let display = requirements
            .iter()
            .find(|requirement| requirement.scenario == "hotload-displayos-dawn")
            .expect("display requirement");
        assert_eq!(display.changed_paths.len(), 2);
        assert_eq!(
            display.evidence_contract,
            "kagiroi.autogenesis.dev_loop_closeout.v1"
        );
    }

    #[test]
    fn live_closeout_validation_rejects_top_level_boolean_without_typed_verdict() {
        let requirement = LiveRequirement {
            scenario: "storage-write-check".to_string(),
            evidence_contract: "kagiroi.autogenesis.dev_loop_closeout.v1".to_string(),
            changed_paths: vec!["libraryOS/storageos/src/lib.rs".to_string()],
        };
        let mut nonces = BTreeSet::new();
        let validation = validate_live_requirement_closeout(
            &requirement,
            &json!({
                "schema": "kagiroi.autogenesis.dev_loop_closeout.v1",
                "scenario": "storage-write-check",
                "release_proof": false,
                "acceptance_eligible": true,
            }),
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &mut nonces,
        );
        assert_eq!(validation["acceptance_eligible"], false);
        assert!(
            validation["failures"]
                .as_array()
                .is_some_and(|failures| !failures.is_empty())
        );
    }

    #[test]
    fn semantic_feedback_selector_cannot_be_satisfied_by_fmt_docs_or_missing_flags() {
        let semantic = json!({
            "gate_id": "kernel-source-inventory",
            "command": "cargo run --package xtask -- autogenesis host-gate --gate-id kernel-source-inventory",
            "failure_bucket": "exokernel_boundary",
            "impacted_semantic_feedback_eligible": true,
            "terminal_at_monotonic_ms": 61_000,
        });
        let measurements = vec![
            json!({
                "gate_id": "cargo-fmt",
                "command": "cargo fmt --check",
                "failure_bucket": "mapped_verification",
                "impacted_semantic_feedback_eligible": false,
                "terminal_at_monotonic_ms": 5_000,
            }),
            json!({
                "gate_id": "docs-doc-index",
                "command": "cargo run --package xtask -- autogenesis host-gate --gate-id doc-index",
                "failure_bucket": "docs_governance",
                "terminal_at_monotonic_ms": 7_000,
            }),
            semantic.clone(),
        ];
        let selected = first_impacted_semantic_measurement(&measurements)
            .expect("semantic feedback measurement");
        assert_eq!(selected["gate_id"], "kernel-source-inventory");
        assert_eq!(
            feedback_route_digest(&measurements),
            feedback_route_digest(&[semantic])
        );
    }

    #[test]
    fn github_actions_observation_requires_exact_workflow_count_and_disabled_states() {
        let tracked = BTreeSet::from([
            ".github/workflows/a.yml".to_string(),
            ".github/workflows/b.yaml".to_string(),
        ]);
        let mut value = json!({
            "schema": "kagiroi.github_actions_state.v1",
            "repository": "converghub/Kagiroi",
            "observed_at": "2026-07-10T20:13:37Z",
            "workflow_count": 2,
            "workflows": [
                {"id": 1, "name": "a", "path": ".github/workflows/a.yml", "state": "disabled_manually"},
                {"id": 2, "name": "b", "path": ".github/workflows/b.yaml", "state": "disabled_manually"}
            ],
            "all_disabled": true,
            "release_proof": false,
            "acceptance_eligible": true,
            "role": "development_policy_receipt",
            "blocking_reason": "not_applicable",
        });
        assert!(github_actions_state_valid_for_tracked(
            &value, true, &tracked
        ));
        assert!(!github_actions_state_valid_for_tracked(
            &value, false, &tracked
        ));

        let mutations = [
            ("role", json!("diagnostic_fallback")),
            ("release_proof", json!(true)),
            ("acceptance_eligible", json!(false)),
            ("workflow_count", json!(1)),
            ("blocking_reason", json!("REMOTE_STATE_INVALID")),
            ("observed_at", json!("not-rfc3339")),
        ];
        for (field, replacement) in mutations {
            let mut invalid = value.clone();
            invalid[field] = replacement;
            assert!(
                !github_actions_state_valid_for_tracked(&invalid, true, &tracked),
                "accepted invalid GitHub state field {field}"
            );
        }
        let workflow_mutations = [
            ("id", json!(0)),
            ("name", json!("")),
            ("path", json!("../escape.yml")),
            ("path", json!(".github/workflows/not-a-workflow.txt")),
            ("state", json!("active")),
        ];
        for (field, replacement) in workflow_mutations {
            let mut invalid = value.clone();
            invalid["workflows"][1][field] = replacement;
            assert!(
                !github_actions_state_valid_for_tracked(&invalid, true, &tracked),
                "accepted invalid workflow field {field}"
            );
        }
        for field in ["id", "path"] {
            let mut duplicate = value.clone();
            duplicate["workflows"][1][field] = duplicate["workflows"][0][field].clone();
            assert!(
                !github_actions_state_valid_for_tracked(&duplicate, true, &tracked),
                "accepted duplicate workflow {field}"
            );
        }
        let mut duplicate_name = value.clone();
        duplicate_name["workflows"][1]["name"] = duplicate_name["workflows"][0]["name"].clone();
        assert!(github_actions_state_valid_for_tracked(
            &duplicate_name,
            true,
            &tracked
        ));
        value["workflows"].as_array_mut().unwrap().pop();
        value["workflow_count"] = json!(1);
        assert!(!github_actions_state_valid_for_tracked(
            &value, true, &tracked
        ));
        assert!(github_disabled_workflow_path_valid(
            ".github/workflows/qemu-test.yml.disabled"
        ));
        assert!(!github_disabled_workflow_path_valid(
            ".github/workflows/nested/qemu-test.yml.disabled"
        ));
    }

    #[test]
    fn cleanup_baseline_distinguishes_preexisting_from_new_unclassified_resources() {
        let baseline = json!({
            "resources": [{
                "path": "out/prior/target-vmstate.qcow2",
                "classification": "unclassified_owner",
                "current_identity": {"device": 1, "inode": 2},
                "exists_after": true,
                "error": "TARGET_RESOURCE_OWNER_SESSION_MISSING_OR_INVALID"
            }]
        });
        let current = json!({
            "resources": [
                {
                    "path": "out/prior/target-vmstate.qcow2",
                    "classification": "unclassified_owner",
                    "current_identity": {"device": 1, "inode": 2},
                    "exists_after": true,
                    "error": "TARGET_RESOURCE_OWNER_SESSION_MISSING_OR_INVALID"
                },
                {
                    "path": "out/new/target-vmstate.qcow2",
                    "classification": "unclassified_owner",
                    "current_identity": {"device": 1, "inode": 3},
                    "exists_after": true,
                    "error": "TARGET_RESOURCE_OWNER_SESSION_MISSING_OR_INVALID"
                }
            ]
        });
        let baseline_set = unclassified_resource_identity_set(&baseline);
        let current_set = unclassified_resource_identity_set(&current);

        assert_eq!(baseline_set.len(), 1);
        assert_eq!(current_set.len(), 2);
        assert_eq!(current_set.difference(&baseline_set).count(), 1);
    }

    /// A target the prior cycle ensured, as `target start` leaves it: session,
    /// RAM backing, vmstate and an exact owner manifest bound to its record.
    fn prior_cycle_target_fixture(artifact_dir: &Path, pid: u64) -> (PathBuf, PathBuf, PathBuf) {
        let root = artifact_dir.join("live/01-dawn-ready/target");
        let ram = root.join("hotload/host-mappable-ram.mem");
        let vmstate = root.join("target-vmstate.qcow2");
        fs::create_dir_all(ram.parent().expect("ram parent")).expect("target root");
        fs::write(&ram, b"ram").expect("ram backing");
        fs::write(&vmstate, b"vmstate").expect("vmstate");
        let session_path = root.join("target-session.json");
        let process_start_identity = u32::try_from(pid)
            .ok()
            .and_then(|pid| super::target_runtime::process_start_identity(pid).ok())
            .unwrap_or_else(|| format!("dead_or_unavailable:prior-cycle-target:{pid}"));
        let session = json!({
            "run_id": "prior-cycle-target",
            "pid": pid,
            "process_start_identity": process_start_identity,
            "run_process_identity": format!("prior-cycle-target:{pid}"),
            "host_mappable_ram": {"backend_path": path_str(&ram)},
            "vmstate_snapshot": {"path": path_str(&vmstate)},
        });
        write_json(&session_path, &session).expect("session");
        let manifest_path = root.join("target-resource-owner.json");
        let mut manifest =
            super::target_run::target_resource_owner_manifest_value(&session_path, &session);
        manifest["owner_state"] = json!("live_owner");
        write_json(&manifest_path, &manifest).expect("owner manifest");
        let identity = super::target_runtime::target_owned_file_identity(&manifest_path)
            .expect("manifest identity");
        manifest["owner_record_identity"] = identity.clone();
        super::target_runtime::replace_target_owned_file_bytes_exact(
            &manifest_path,
            &identity,
            &serde_json::to_vec_pretty(&manifest).expect("manifest json"),
        )
        .expect("bind owner record identity");
        (manifest_path, ram, vmstate)
    }

    #[test]
    fn cycle_start_reclaims_the_prior_cycles_dead_targets_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (manifest_path, ram, vmstate) = prior_cycle_target_fixture(dir.path(), u32::MAX as u64);

        let first = reclaim_prior_cycle_targets(dir.path()).expect("reclaim");
        assert_eq!(first["acceptance_eligible"], true, "{first:#}");
        assert_eq!(first["target_count"], 1);
        assert_eq!(first["targets"][0]["outcome"], "reclaimed");
        assert_eq!(first["targets"][0]["receipt"]["size_limits_relaxed"], false);
        assert!(!ram.exists() && !vmstate.exists());
        let manifest = read_json(&manifest_path).expect("manifest");
        assert_eq!(manifest["owner_state"], "reclaimed");

        let second = reclaim_prior_cycle_targets(dir.path()).expect("reclaim again");
        assert_eq!(second["acceptance_eligible"], true, "{second:#}");
        assert_eq!(second["targets"][0]["outcome"], "already_terminal");
        assert_eq!(read_json(&manifest_path).expect("manifest"), manifest);

        let empty = tempfile::tempdir().expect("tempdir");
        let none = reclaim_prior_cycle_targets(empty.path()).expect("no live");
        assert_eq!(none["acceptance_eligible"], true);
        assert_eq!(none["target_count"], 0);
    }

    #[test]
    fn cycle_start_stops_before_the_reset_when_a_prior_target_cannot_be_reclaimed() {
        // A target still running (here: this process) is not reclaimed, and the
        // reset must not remove the only record that owns its resources.
        let dir = tempfile::tempdir().expect("tempdir");
        let (manifest_path, ram, _) =
            prior_cycle_target_fixture(dir.path(), u64::from(std::process::id()));
        let report = reclaim_prior_cycle_targets(dir.path()).expect("reclaim");
        assert_eq!(report["acceptance_eligible"], false);
        assert_eq!(report["targets"][0]["outcome"], "blocked");
        assert!(
            report["blocking_reason"]
                .as_str()
                .is_some_and(|reason| reason.starts_with("TARGET_RECLAIM_OWNER_PROCESS_LIVE:"))
        );

        let error = reset_cycle_artifacts_after_target_reclaim(dir.path())
            .expect_err("the reset must not run");
        assert!(
            error.to_string().starts_with(
                "PRIOR_CYCLE_TARGET_RECLAIM_BLOCKED:TARGET_RECLAIM_OWNER_PROCESS_LIVE:"
            ),
            "{error:#}"
        );
        assert!(ram.is_file(), "a running target's RAM must survive");
        assert!(manifest_path.is_file(), "the owner record must survive");
    }

    #[test]
    fn orphan_scan_counts_terminal_owners_as_a_normal_end() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Reclaimed by the cycle start.
        let (reclaimed_manifest, _, _) = prior_cycle_target_fixture(dir.path(), u32::MAX as u64);
        assert_eq!(
            reclaim_prior_cycle_targets(dir.path()).expect("reclaim")["acceptance_eligible"],
            true
        );
        // A start that failed before any spawn and cleaned up after itself.
        let failed = dir.path().join("live/02-failed-start/target");
        fs::create_dir_all(&failed).expect("failed root");
        let session_path = failed.join("target-session.json");
        let session = json!({"run_id": "failed-start", "pid": Value::Null});
        write_json(&session_path, &session).expect("session");
        let mut manifest =
            super::target_run::target_resource_owner_manifest_value(&session_path, &session);
        manifest["owner_state"] = json!("failed_start_cleaned");
        write_json(&failed.join("target-resource-owner.json"), &manifest).expect("manifest");

        let scan = scan_or_cleanup_orphan_target_resources(dir.path(), true).expect("scan");

        assert_eq!(scan["invalid_manifest_count"], 0, "{scan:#}");
        assert_eq!(scan["terminal_owner_count"], 2);
        assert_eq!(scan["removed_count"], 0);
        assert_eq!(scan["unclassified_resource_count"], 0);
        assert_eq!(scan["acceptance_eligible"], true);
        assert!(
            scan["resources"]
                .as_array()
                .expect("resources")
                .iter()
                .all(|resource| {
                    resource["owner_manifest"] == path_str(&reclaimed_manifest)
                        && resource["owner_manifest_classification"] == "terminal_reclaimed"
                        && resource["exists_after"] == false
                })
        );
    }

    #[test]
    fn orphan_scan_grants_no_ownership_to_a_relocated_owner_copy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (manifest_path, ram, vmstate) = prior_cycle_target_fixture(dir.path(), u32::MAX as u64);
        // As a failed-cycle archive keeps it: the record and its session, elsewhere.
        let copy = dir
            .path()
            .join("failed-cycles/prior/live/01-dawn-ready/target");
        fs::create_dir_all(&copy).expect("archive");
        let source = manifest_path.parent().expect("owner root");
        for name in ["target-resource-owner.json", "target-session.json"] {
            fs::copy(source.join(name), copy.join(name)).expect("copy record");
        }

        let scan = scan_or_cleanup_orphan_target_resources(dir.path(), true).expect("scan");

        assert_eq!(scan["relocated_owner_copy_count"], 1, "{scan:#}");
        assert_eq!(
            scan["relocated_owner_copies"][0],
            path_str(&copy.join("target-resource-owner.json"))
        );
        assert_eq!(scan["invalid_manifest_count"], 0);
        // The resources are removed under their own record, not the copy's.
        assert_eq!(scan["removed_count"], 2);
        assert!(
            scan["resources"]
                .as_array()
                .expect("resources")
                .iter()
                .all(|resource| { resource["owner_manifest"] == path_str(&manifest_path) })
        );
        assert_eq!(scan["acceptance_eligible"], true);
        assert!(!ram.exists() && !vmstate.exists());
    }

    #[test]
    fn orphan_state_reads_stable_after_the_scan_removes_its_own_resources() {
        let dir = tempfile::tempdir().expect("tempdir");
        prior_cycle_target_fixture(dir.path(), u32::MAX as u64);

        let first = scan_or_cleanup_orphan_target_resources(dir.path(), true).expect("first");
        let second = scan_or_cleanup_orphan_target_resources(dir.path(), true).expect("second");

        assert_eq!(first["removed_count"], 2);
        assert_eq!(second["removed_count"], 0);
        assert_eq!(
            orphan_resource_state_digest(&first),
            orphan_resource_state_digest(&second)
        );
        // A resource that appears between the scans is a different state.
        let ram = dir
            .path()
            .join("live/01-dawn-ready/target/hotload/host-mappable-ram.mem");
        fs::write(&ram, b"again").expect("reappeared");
        let third = scan_or_cleanup_orphan_target_resources(dir.path(), false).expect("third");
        assert_ne!(
            orphan_resource_state_digest(&second),
            orphan_resource_state_digest(&third)
        );
    }

    #[test]
    fn orphan_cleanup_removes_dead_manifest_owned_resources_and_keeps_primary_artifacts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("target");
        let hotload = target.join("hotload");
        let primary = dir.path().join("evidence/klog2");
        fs::create_dir_all(&hotload).expect("hotload");
        fs::create_dir_all(&primary).expect("primary");
        let vmstate = target.join("target-vmstate.qcow2");
        let ram = hotload.join("host-mappable-ram.mem");
        fs::write(&vmstate, b"vmstate").expect("vmstate");
        fs::write(&ram, b"ram").expect("ram");
        let pid = 999_999u64;
        let process_start_identity = "unix_ps_lstart:999999:dead-owner";
        let session = json!({
            "run_id": "dead-owner",
            "pid": pid,
            "process_start_identity": process_start_identity,
            "run_process_identity": format!("dead-owner:{pid}"),
            "persistent_process_live": false,
            "vmstate_snapshot": {"path": path_str(&vmstate)},
            "host_mappable_ram": {"backend_path": path_str(&ram)},
        });
        let session_path = target.join("target-session.json");
        fs::write(
            &session_path,
            serde_json::to_vec(&session).expect("session json"),
        )
        .expect("session");
        let session_identity = super::target_runtime::target_owned_file_identity(&session_path)
            .expect("session identity");
        let vmstate_identity =
            super::target_runtime::target_owned_file_identity(&vmstate).expect("vmstate identity");
        let ram_identity =
            super::target_runtime::target_owned_file_identity(&ram).expect("ram identity");
        let vmstate_identity_digest = sha256_json(&vmstate_identity);
        let ram_identity_digest = sha256_json(&ram_identity);
        let manifest = json!({
            "schema": "kagiroi.autogenesis.target_resource_owner.v1",
            "run_id": "dead-owner",
            "pid": pid,
            "process_start_identity": process_start_identity,
            "run_process_identity": format!("dead-owner:{pid}"),
            "owner_root": path_str(&target),
            "owner_root_identity": super::target_runtime::target_owned_directory_identity(&target).expect("owner root identity"),
            "target_session": path_str(&session_path),
            "target_session_digest": sha256_json(&session),
            "target_session_identity": session_identity,
            "resources": [
                {"kind": "vmstate_snapshot", "path": path_str(&vmstate), "creation_identity": vmstate_identity, "creation_identity_digest": vmstate_identity_digest},
                {"kind": "host_mappable_ram", "path": path_str(&ram), "creation_identity": ram_identity, "creation_identity_digest": ram_identity_digest},
            ],
            "acceptance_eligible": true,
        });
        fs::write(
            target.join("target-resource-owner.json"),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )
        .expect("manifest");
        let primary_path = primary.join("artifact-stream-primary-ram.mem");
        fs::write(&primary_path, b"primary evidence").expect("primary evidence");

        let cleanup = scan_or_cleanup_orphan_target_resources(dir.path(), true).expect("cleanup");

        assert_eq!(cleanup["removed_count"], 2);
        assert_eq!(cleanup["orphan_survivor_count"], 0);
        assert_eq!(cleanup["acceptance_eligible"], true);
        let expected_manifest_digest = sha256_json(&manifest);
        assert_eq!(
            cleanup["resources"][0]["owner_manifest_digest"],
            expected_manifest_digest
        );
        assert_eq!(
            cleanup["resources"][1]["owner_manifest_digest"],
            expected_manifest_digest
        );
        assert_eq!(cleanup["owner_manifest_digest_calculation_count"], 1);
        assert_eq!(cleanup["owner_manifest_digest_reuse_count"], 1);
        assert_eq!(cleanup["owner_manifest_path_count"], 1);
        assert_eq!(cleanup["inventory_file_count"], 5);
        assert!(!target.join("target-vmstate.qcow2").exists());
        assert!(!hotload.join("host-mappable-ram.mem").exists());
        assert!(primary_path.is_file());
    }

    #[test]
    fn orphan_cleanup_fails_closed_for_unclassified_owned_resource() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("target");
        fs::create_dir_all(&target).expect("target");
        let vmstate = target.join("target-vmstate.qcow2");
        fs::write(&vmstate, b"unknown owner").expect("vmstate");

        let cleanup = scan_or_cleanup_orphan_target_resources(dir.path(), false).expect("cleanup");

        assert_eq!(cleanup["removed_count"], 0);
        assert_eq!(cleanup["orphan_survivor_count"], 0);
        assert_eq!(cleanup["unclassified_resource_count"], 1);
        assert_eq!(cleanup["acceptance_eligible"], false);
        assert!(vmstate.is_file());
    }

    #[test]
    fn orphan_cleanup_retains_resource_owned_by_current_live_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("target");
        fs::create_dir_all(&target).expect("target");
        let vmstate = target.join("target-vmstate.qcow2");
        fs::write(&vmstate, b"live owner").expect("vmstate");
        let pid = std::process::id() as u64;
        let process_start_identity = super::target_runtime::process_start_identity(pid as u32)
            .expect("current process start identity");
        let session = json!({
            "run_id": "live-owner",
            "pid": pid,
            "process_start_identity": process_start_identity,
            "run_process_identity": format!("live-owner:{pid}"),
            "persistent_process_live": true,
            "vmstate_snapshot": {"path": path_str(&vmstate)},
        });
        let session_path = target.join("target-session.json");
        fs::write(
            &session_path,
            serde_json::to_vec(&session).expect("session json"),
        )
        .expect("session");
        let session_identity = super::target_runtime::target_owned_file_identity(&session_path)
            .expect("session identity");
        let vmstate_identity =
            super::target_runtime::target_owned_file_identity(&vmstate).expect("vmstate identity");
        let vmstate_identity_digest = sha256_json(&vmstate_identity);
        let manifest = json!({
            "schema": "kagiroi.autogenesis.target_resource_owner.v1",
            "run_id": "live-owner",
            "pid": pid,
            "process_start_identity": process_start_identity,
            "run_process_identity": format!("live-owner:{pid}"),
            "owner_root": path_str(&target),
            "owner_root_identity": super::target_runtime::target_owned_directory_identity(&target).expect("owner root identity"),
            "target_session": path_str(&session_path),
            "target_session_digest": sha256_json(&session),
            "target_session_identity": session_identity,
            "resources": [{
                "kind": "vmstate_snapshot",
                "path": path_str(&vmstate),
                "creation_identity": vmstate_identity,
                "creation_identity_digest": vmstate_identity_digest,
            }],
            "acceptance_eligible": true,
        });
        fs::write(
            target.join("target-resource-owner.json"),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )
        .expect("manifest");

        let cleanup = scan_or_cleanup_orphan_target_resources(dir.path(), true).expect("cleanup");

        assert_eq!(cleanup["removed_count"], 0);
        assert_eq!(cleanup["orphan_survivor_count"], 0);
        assert_eq!(cleanup["active_owner_count"], 1);
        assert_eq!(cleanup["acceptance_eligible"], true);
        assert!(vmstate.is_file());
    }

    #[test]
    fn orphan_scan_skips_only_top_level_tool_owned_out_roots_and_reports_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vmstate_name = TargetResourceFile::VmstateSnapshot.file_name_for_observation();
        for root in TOOL_OWNED_OUT_ROOTS {
            let nested = dir.path().join(root.name).join("nested");
            fs::create_dir_all(&nested).expect("tool-owned root");
            fs::write(nested.join(vmstate_name), b"tool owned").expect("tool-owned file");
        }
        let review = dir.path().join("review/run/cargo");
        fs::create_dir_all(&review).expect("review run");
        let unregistered = review.join(vmstate_name);
        fs::write(&unregistered, b"unregistered").expect("unregistered resource");
        fs::write(dir.path().join("cargo-like"), b"file").expect("top-level file");

        let scan = scan_or_cleanup_orphan_target_resources(dir.path(), false).expect("scan");

        let skipped = scan["skipped_tool_owned_roots"]
            .as_array()
            .expect("skipped roots");
        let skipped_names = skipped
            .iter()
            .map(|root| root["name"].as_str().expect("name"))
            .collect::<BTreeSet<_>>();
        let expected_names = TOOL_OWNED_OUT_ROOTS
            .iter()
            .map(|root| root.name)
            .collect::<BTreeSet<_>>();
        assert_eq!(skipped_names, expected_names);
        assert!(skipped.iter().all(|root| {
            root["walked"] == false
                && root["reason"]
                    .as_str()
                    .is_some_and(|reason| !reason.is_empty())
        }));
        assert_eq!(scan["unclassified_resource_count"], 1);
        assert_eq!(scan["resources"][0]["path"], path_str(&unregistered));
        assert_eq!(scan["acceptance_eligible"], false);
        assert_eq!(scan["inventory_file_count"], 2);
        assert_eq!(
            scan["tool_owned_out_root_policy"]["roots"]
                .as_array()
                .map(Vec::len),
            Some(TOOL_OWNED_OUT_ROOTS.len())
        );

        let mut unskipped = TargetResourceInventory::default();
        collect_target_resource_inventory(dir.path(), &[], &mut unskipped).expect("full walk");
        assert!(unskipped.skipped_tool_owned_roots.is_empty());
        assert_eq!(
            unskipped.owned_resource_paths.len(),
            TOOL_OWNED_OUT_ROOTS.len() + 1
        );
    }

    #[test]
    fn atomic_temp_cleanup_only_matches_the_current_owner_pid() {
        assert_eq!(
            atomic_json_temp_owner_pid(".report.json.42.123456.0.tmp"),
            Some(42)
        );
        assert_eq!(
            atomic_json_temp_owner_pid(".report.json.7.123456.0.tmp"),
            Some(7)
        );
        assert_eq!(atomic_json_temp_owner_pid(".unowned.tmp"), None);
    }
}
