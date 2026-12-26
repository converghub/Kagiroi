//! One source observation for xtask and the host-only development controller.
//! Both use the same generation fence, Git path kinds and comparison of the
//! fault-injection routing. Neither reader needs the live target implementation.
use super::*;
use std::collections::BTreeSet;

use autogenesis_core::impact_manifest::{TRACKED_DIFF_SOURCE, parse_tracked_diff};
const UNTRACKED_FILES_SOURCE: &str = "git ls-files --others --exclude-standard -z";

#[derive(Debug)]
pub(super) struct ChangedPathCommandOutput {
    status_success: bool,
    status_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    start_error: Option<String>,
    blocking_reason: Option<&'static str>,
}

impl ChangedPathCommandOutput {
    fn from_command(result: std::io::Result<std::process::Output>) -> Self {
        match result {
            Ok(output) => Self {
                status_success: output.status.success(),
                status_code: output.status.code(),
                stdout: output.stdout,
                stderr: output.stderr,
                start_error: None,
                blocking_reason: None,
            },
            Err(err) => Self {
                status_success: false,
                status_code: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
                start_error: Some(err.to_string()),
                blocking_reason: None,
            },
        }
    }

    #[cfg(test)]
    pub(super) fn successful(stdout: &[u8]) -> Self {
        Self {
            status_success: true,
            status_code: Some(0),
            stdout: stdout.to_vec(),
            stderr: Vec::new(),
            start_error: None,
            blocking_reason: None,
        }
    }

    #[cfg(test)]
    pub(super) fn failed() -> Self {
        Self {
            status_success: false,
            status_code: Some(1),
            stdout: Vec::new(),
            stderr: b"synthetic failure".to_vec(),
            start_error: None,
            blocking_reason: None,
        }
    }

    fn rejected_base() -> Self {
        Self {
            status_success: false,
            status_code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            start_error: Some("option-shaped or empty base rejected before git invocation".into()),
            blocking_reason: Some("IMPACT_BASE_ARGUMENT_INVALID"),
        }
    }
}

pub(super) fn autogenesis_impact_report_value(git: &Value) -> Value {
    let (changed, diff_source) = changed_files_for_impact_base("HEAD");
    autogenesis_impact_report_from_paths(git, "working-tree-vs-head", changed, diff_source)
}

pub(super) fn autogenesis_impact_report_value_with_base(git: &Value, base: &str) -> Value {
    let (changed, diff_source) = changed_files_for_impact_base(base);
    autogenesis_impact_report_from_paths(git, base, changed, diff_source)
}

pub(super) fn autogenesis_impact_report_from_paths(
    git: &Value,
    base: &str,
    changed: Vec<String>,
    diff_source: Value,
) -> Value {
    manifest_driven_autogenesis_impact_report_from_paths(
        git,
        base,
        changed,
        diff_source,
        load_impact_manifest(Path::new(AUTOGENESIS_IMPACT_MANIFEST_PATH)),
    )
}

pub(super) fn changed_files_for_impact_base(base: &str) -> (Vec<String>, Value) {
    changed_files_for_impact_base_with_probe(Path::new("."), base, workspace_generation, || {})
}

/// The canonical DevelopmentCycle's scan: the parent's own probe, taken after
/// generation preparation, is the generation before the scan, and one fresh
/// probe after the scan closes the bracket. Equal values make the inventory
/// stable; any drift leaves it unaccepted exactly like the two-probe scan.
pub(super) fn changed_files_for_impact_base_after_parent_probe(
    base: &str,
    parent_source_generation: &str,
) -> (Vec<String>, Value) {
    changed_files_after_parent_probe_in(
        Path::new("."),
        base,
        parent_source_generation,
        workspace_generation,
    )
}

pub(super) fn changed_files_after_parent_probe_in<P>(
    repo: &Path,
    base: &str,
    parent_source_generation: &str,
    mut post_scan_probe: P,
) -> (Vec<String>, Value)
where
    P: FnMut() -> Result<String>,
{
    let mut parent_probe = Some(parent_source_generation.to_string());
    let (changed, mut source) = changed_files_for_impact_base_with_probe(
        repo,
        base,
        || match parent_probe.take() {
            Some(generation) => Ok(generation),
            None => post_scan_probe(),
        },
        || {},
    );
    source["generation_probe_mode"] = json!("parent_probe_before_scan_plus_post_scan_probe");
    source["generation_fence_owner"] = json!("development_cycle_parent");
    (changed, source)
}

#[cfg(test)]
pub(super) fn changed_files_for_impact_base_in(repo: &Path, base: &str) -> (Vec<String>, Value) {
    changed_files_for_impact_base_with_probe(
        repo,
        base,
        || Ok("test-stable-source-generation".to_string()),
        || {},
    )
}

fn unchanged_matrix_observation(repo: &Path, raw: &[u8]) -> Option<Value> {
    use autogenesis_core::{
        gate_plan::IMPACT_MANIFEST_PATH,
        impact_manifest::{MANIFEST_COMPARISON_LIMIT, matrix_comparison},
    };
    let oid = parse_tracked_diff(raw)
        .ok()?
        .previous_impact_manifest_blob?;
    let git = |mode| {
        let value = Command::new("git")
            .current_dir(repo)
            .args(["cat-file", mode, &oid])
            .output()
            .ok()?;
        value.status.success().then_some(value.stdout)
    };
    let size: usize = std::str::from_utf8(&git("-s")?).ok()?.trim().parse().ok()?;
    let path = repo.join(IMPACT_MANIFEST_PATH);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if size > MANIFEST_COMPARISON_LIMIT
        || !meta.is_file()
        || meta.len() > MANIFEST_COMPARISON_LIMIT as u64
    {
        return None;
    }
    let current = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    matrix_comparison(&oid, &git("blob")?, &current)
}

pub(super) fn changed_files_for_impact_base_with_probe<G, H>(
    repo: &Path,
    base: &str,
    mut generation_probe: G,
    mut between_scans: H,
) -> (Vec<String>, Value)
where
    G: FnMut() -> Result<String>,
    H: FnMut(),
{
    let generation_before = generation_probe();
    let tracked = if base.is_empty() || base.starts_with('-') {
        ChangedPathCommandOutput::rejected_base()
    } else {
        ChangedPathCommandOutput::from_command(
            Command::new("git")
                .current_dir(repo)
                .args([
                    "diff",
                    "--raw",
                    "--no-abbrev",
                    "-z",
                    "--no-renames",
                    "--end-of-options",
                    base,
                    "--",
                ])
                .output(),
        )
    };
    between_scans();
    let untracked = ChangedPathCommandOutput::from_command(
        Command::new("git")
            .current_dir(repo)
            .args(["ls-files", "--others", "--exclude-standard", "-z"])
            .output(),
    );
    let matrix = unchanged_matrix_observation(repo, &tracked.stdout);
    let generation_after = generation_probe();
    let (paths, mut source) = collect_changed_paths_with_generation(
        base,
        &tracked,
        &untracked,
        generation_before,
        generation_after,
    );
    if source["acceptance_eligible"] == true
        && let Some(observation) = matrix
    {
        source["tracked_diff"]["unchanged_fault_matrix"] = observation;
    }
    (paths, source)
}

#[cfg(test)]
pub(super) fn collect_changed_paths(
    base: &str,
    tracked: &ChangedPathCommandOutput,
    untracked: &ChangedPathCommandOutput,
) -> (Vec<String>, Value) {
    collect_changed_paths_with_generation(
        base,
        tracked,
        untracked,
        Ok("test-stable-source-generation".to_string()),
        Ok("test-stable-source-generation".to_string()),
    )
}

pub(super) fn collect_changed_paths_with_generation(
    base: &str,
    tracked: &ChangedPathCommandOutput,
    untracked: &ChangedPathCommandOutput,
    generation_before: Result<String>,
    generation_after: Result<String>,
) -> (Vec<String>, Value) {
    let (tracked_paths, mut tracked_source) =
        parse_changed_path_source(TRACKED_DIFF_SOURCE, tracked, "IMPACT_BASE_DIFF_FAILED");
    let (untracked_paths, untracked_source) = parse_changed_path_source(
        UNTRACKED_FILES_SOURCE,
        untracked,
        "IMPACT_UNTRACKED_FILES_FAILED",
    );
    let untracked_set: BTreeSet<_> = untracked_paths.iter().map(String::as_str).collect();
    for key in [
        "modified_regular_paths",
        "added_regular_paths",
        "deleted_regular_paths",
    ] {
        if let Some(rows) = tracked_source.get_mut(key).and_then(Value::as_array_mut) {
            rows.retain(|path| path.as_str().is_some_and(|p| !untracked_set.contains(p)));
        }
    }
    let tracked_accepted = tracked_source
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let untracked_accepted = untracked_source
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let generation_before_error = generation_before.as_ref().err().map(ToString::to_string);
    let generation_after_error = generation_after.as_ref().err().map(ToString::to_string);
    let generation_before = generation_before.ok();
    let generation_after = generation_after.ok();
    let source_generation_stable =
        generation_before.is_some() && generation_before == generation_after;
    let stable_source_generation = if source_generation_stable {
        generation_before.clone()
    } else {
        None
    };
    let accepted = tracked_accepted && untracked_accepted && source_generation_stable;
    let mut paths = tracked_paths
        .into_iter()
        .chain(untracked_paths)
        .collect::<BTreeSet<_>>();
    if !accepted {
        paths.clear();
    }
    let changed_path_count = paths.len();
    let delta_present = changed_path_count != 0;
    let no_delta_observed = accepted && !delta_present;
    (
        paths.into_iter().collect(),
        json!({
            "source": "tracked diff plus untracked files",
            "base": base,
            "base_argument_valid": !base.is_empty() && !base.starts_with('-'),
            "includes_untracked_paths": true,
            "tracked_diff_status_success": tracked.status_success,
            "untracked_files_status_success": untracked.status_success,
            "tracked_diff": tracked_source,
            "untracked_files": untracked_source,
            "generation_before": generation_before,
            "generation_after": generation_after,
            "generation_before_error": generation_before_error,
            "generation_after_error": generation_after_error,
            "stable_source_generation": stable_source_generation,
            "source_generation_stable": source_generation_stable,
            "changed_path_count": changed_path_count,
            "delta_present": delta_present,
            "no_delta_observed": no_delta_observed,
            "acceptance_eligible": accepted,
            "blocking_reason": if !source_generation_stable {
                "IMPACT_SOURCE_GENERATION_UNSTABLE"
            } else if accepted {
                "not_applicable"
            } else {
                "IMPACT_CHANGED_PATH_SOURCE_FAILED"
            },
        }),
    )
}

fn parse_changed_path_source(
    source: &str,
    output: &ChangedPathCommandOutput,
    command_failure_reason: &str,
) -> (Vec<String>, Value) {
    if !output.status_success {
        return (
            Vec::new(),
            json!({
                "source": source,
                "status_success": false,
                "status_code": output.status_code,
                "stderr": String::from_utf8_lossy(&output.stderr),
                "start_error": output.start_error.as_deref(),
                "stdout_utf8_valid": Value::Null,
                "nul_framing_valid": Value::Null,
                "acceptance_eligible": false,
                "path_count": 0,
                "blocking_reason": output.blocking_reason.unwrap_or(command_failure_reason),
            }),
        );
    }

    let parsed = if source == TRACKED_DIFF_SOURCE {
        parse_tracked_diff(&output.stdout).map(|diff| {
            (
                diff.paths,
                Some((
                    diff.modified_regular,
                    diff.added_regular,
                    diff.deleted_regular,
                )),
            )
        })
    } else {
        parse_nul_changed_paths(&output.stdout).map(|paths| (paths, None))
    };
    match parsed {
        Ok((paths, modified)) => {
            let path_count = paths.len();
            let mut record = json!({
            "source": source,
            "status_success": true,
            "status_code": output.status_code,
            "stdout_utf8_valid": true,
            "nul_framing_valid": true,
            "path_count": path_count,
            "acceptance_eligible": true,
            "blocking_reason": "not_applicable",
            });
            if let Some((modified, added, deleted)) = modified {
                if !deleted.is_empty() {
                    record["deleted_regular_paths"] = json!(deleted);
                }
                record["modified_regular_paths"] = json!(modified);
                if !added.is_empty() {
                    record["added_regular_paths"] = json!(added);
                }
            }
            (paths, record)
        }
        Err((reason, utf8_valid, nul_framing_valid)) => (
            Vec::new(),
            json!({
                "source": source,
                "status_success": true,
                "status_code": output.status_code,
                "stdout_utf8_valid": utf8_valid,
                "nul_framing_valid": nul_framing_valid,
                "path_count": 0,
                "acceptance_eligible": false,
                "blocking_reason": reason,
            }),
        ),
    }
}

fn parse_nul_changed_paths(
    stdout: &[u8],
) -> std::result::Result<Vec<String>, (&'static str, bool, bool)> {
    let text = std::str::from_utf8(stdout)
        .map_err(|_| ("IMPACT_CHANGED_PATH_SOURCE_INVALID_UTF8", false, false))?;
    if !stdout.is_empty() && !stdout.ends_with(&[0]) {
        return Err(("IMPACT_CHANGED_PATH_SOURCE_INVALID_NUL_FRAME", true, false));
    }
    let payload = text.strip_suffix('\0').unwrap_or(text);
    if payload.is_empty() {
        return Ok(Vec::new());
    }
    payload
        .split('\0')
        .map(|path| {
            if path.is_empty() {
                Err(("IMPACT_CHANGED_PATH_SOURCE_INVALID_NUL_FRAME", true, false))
            } else {
                Ok(path.to_string())
            }
        })
        .collect()
}

#[cfg(test)]
pub(super) fn classify_impact_path(path: &str) -> (String, String, String, String) {
    let manifest = load_impact_manifest(Path::new(AUTOGENESIS_IMPACT_MANIFEST_PATH));
    let classification = manifest_classification_for_path(path, &manifest);
    (
        classification
            .get("class")
            .and_then(Value::as_str)
            .unwrap_or("source")
            .to_string(),
        classification
            .get("baseline_effect")
            .and_then(Value::as_str)
            .unwrap_or("impact-review-required")
            .to_string(),
        classification
            .get("scenario")
            .and_then(Value::as_str)
            .unwrap_or("frontier-plus-domain-check")
            .to_string(),
        classification
            .get("verification")
            .and_then(Value::as_str)
            .unwrap_or("cargo check --package xtask --all-targets")
            .to_string(),
    )
}

pub(super) fn minimal_verification_plan_value(selection: &Value) -> Value {
    let selected = selection
        .get("selected_scenarios")
        .cloned()
        .unwrap_or_else(|| json!([]));
    json!({
        "schema": "kagiroi.autogenesis.minimal_verification_plan.v1",
        "scenario_selection": selection,
        "selected_scenarios": selected,
        "steps": super::development_cycle::DEVELOPMENT_CYCLE_PHASES,
        "docs_only_full_qemu_rejected": selection
            .get("docs_only_triggers_full_qemu")
            .and_then(Value::as_bool)
            != Some(true),
        "verification_plan_generated": true,
        "release_path_kept_strict": true,
        "release_proof": false,
        "role": "fast_path_structured_receipt",
        "acceptance_eligible": true,
        "blocking_reason": "not_applicable",
    })
}
