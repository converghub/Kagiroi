//! Immutable failed DevelopmentCycle archive ownership boundary.

use super::*;
#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

const MUTABLE_CYCLE_DIRECTORIES: &[&str] = &["gate-plan", "impact", "live", "preflight"];
const MUTABLE_CYCLE_FILES: &[&str] = &[
    "artifact-hashes.json",
    "artifact-lifecycle-baseline.json",
    "artifact-lifecycle-closeout.json",
    "broker-process-exit-observation.json",
    "current-cycle-reset.json",
    "development-cycle-slo.json",
    "development-cycle.json",
    "generation-preparation.json",
    "goal-current.json",
    "goal-frontier.json",
    "review-decision.json",
    "runtime-env-no-rebuild.json",
    "runtime-env-no-rebuild.log",
];
const FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const FAILED_CYCLE_ARCHIVE_MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const DEVELOPMENT_CYCLE_JSON_MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct GenerationPreparationSnapshot {
    original_receipt_path: PathBuf,
    original_cycle_path: PathBuf,
    receipt_path: PathBuf,
    receipt: Value,
    receipt_digest: String,
    cycle_path: PathBuf,
    cycle: Value,
    cycle_digest: String,
    lineage_manifest_path: PathBuf,
    lineage_manifest_digest: String,
    failed_cycle_archive: bool,
}

#[derive(Clone, Debug)]
struct DurableCycleLineage {
    original_receipt_path: PathBuf,
    original_cycle_path: PathBuf,
    receipt_path: PathBuf,
    cycle_path: PathBuf,
    manifest_path: PathBuf,
    manifest_digest: String,
    failed_cycle_archive: bool,
    generation_reuse_eligible: bool,
}

#[derive(Clone, Debug)]
struct PriorCycleDisposition {
    lineage: Option<DurableCycleLineage>,
    report: Value,
}

#[derive(Clone, Debug)]
struct CopiedArchiveFile {
    path: String,
    sha256: String,
    size: u64,
}

#[derive(Clone, Debug)]
struct SecureJsonFile {
    value: Value,
    digest: String,
    size: u64,
}

#[derive(Clone, Debug)]
struct SecureFileBytes {
    bytes: Vec<u8>,
    digest: String,
    size: u64,
}

fn reset_mutable_cycle_artifacts(artifact_dir: &Path) -> Result<Value> {
    validate_mutable_cycle_source_types(artifact_dir)?;
    let mut removed = Vec::new();
    for name in MUTABLE_CYCLE_DIRECTORIES {
        let path = artifact_dir.join(name);
        if path_exists_no_follow(&path)? {
            fs::remove_dir_all(&path)
                .with_context(|| format!("remove owned cycle directory {}", path.display()))?;
            removed.push(path_str(&path));
        }
    }
    for name in MUTABLE_CYCLE_FILES {
        let path = artifact_dir.join(name);
        if path_exists_no_follow(&path)? {
            fs::remove_file(&path)
                .with_context(|| format!("remove owned cycle artifact {}", path.display()))?;
            removed.push(path_str(&path));
        }
    }
    removed.sort();
    Ok(json!({
        "schema": "kagiroi.autogenesis.current_cycle_reset.v1",
        "artifact_dir": path_str(artifact_dir),
        "ownership_contract": "exact DevelopmentCycleV1 mutable artifact allowlist",
        "preserved": ["history", "broker-process-exit-history", "broker-process-exit-current.json", "github-actions-state.json", "cycles", "current.json", "failed-cycles"],
        "removed_paths": removed,
        "unknown_paths_removed": false,
        "release_proof": false,
        "acceptance_eligible": true,
        "role": "artifact_lifecycle_receipt",
        "blocking_reason": "not_applicable",
    }))
}

pub(super) fn reset_mutable_cycle_artifacts_with_generation_snapshot(
    artifact_dir: &Path,
) -> Result<(Value, Option<GenerationPreparationSnapshot>)> {
    let disposition = inspect_and_archive_prior_development_cycle(artifact_dir, None)?;
    let previous_generation_preparation = disposition
        .lineage
        .as_ref()
        .map(load_generation_preparation_snapshot)
        .transpose()?
        .flatten();
    let generation_reuse_snapshot_available = previous_generation_preparation.is_some();
    let mut reset_report = reset_mutable_cycle_artifacts(artifact_dir)?;
    reset_report["prior_cycle_disposition"] = disposition.report;
    reset_report["generation_reuse_snapshot_available"] =
        json!(generation_reuse_snapshot_available);
    Ok((reset_report, previous_generation_preparation))
}

fn inspect_and_archive_prior_development_cycle(
    artifact_dir: &Path,
    temp_nonce_override: Option<&str>,
) -> Result<PriorCycleDisposition> {
    require_real_directory(artifact_dir, "DEVELOPMENT_CYCLE_ARTIFACT_ROOT_UNSAFE")?;
    validate_mutable_cycle_source_types(artifact_dir)?;
    let cycle_path = artifact_dir.join("development-cycle.json");
    let Some(cycle_file) = secure_json_if_present(&cycle_path)? else {
        if mutable_cycle_artifact_exists(artifact_dir)? {
            bail!("PRIOR_DEVELOPMENT_CYCLE_IDENTITY_MISSING_WITH_OWNED_ARTIFACTS");
        }
        return Ok(PriorCycleDisposition {
            lineage: None,
            report: json!({
                "schema": "kagiroi.autogenesis.prior_cycle_disposition.v1",
                "disposition": "no_prior_cycle",
                "release_proof": false,
                "acceptance_eligible": true,
                "role": "artifact_lifecycle_receipt",
                "blocking_reason": "not_applicable",
            }),
        });
    };
    let cycle = &cycle_file.value;
    if cycle.get("schema").and_then(Value::as_str) != Some(DEVELOPMENT_CYCLE_V1_SCHEMA) {
        bail!("PRIOR_DEVELOPMENT_CYCLE_SCHEMA_INVALID");
    }
    let cycle_id = cycle
        .get("cycle_id")
        .and_then(Value::as_str)
        .context("PRIOR_DEVELOPMENT_CYCLE_ID_MISSING")?;
    if !safe_failed_cycle_id(cycle_id) {
        bail!("PRIOR_DEVELOPMENT_CYCLE_ID_UNSAFE");
    }
    let source_generation = cycle
        .get("source_generation")
        .and_then(Value::as_str)
        .or_else(|| cycle.get("final_source_generation").and_then(Value::as_str))
        .context("PRIOR_DEVELOPMENT_CYCLE_SOURCE_GENERATION_MISSING")?;
    if !is_exact_sha256_for_cycle(source_generation) {
        bail!("PRIOR_DEVELOPMENT_CYCLE_SOURCE_GENERATION_INVALID");
    }
    let generation_reuse_eligible =
        validate_prior_cycle_source_consistency(artifact_dir, cycle, source_generation)?;
    let nominal_acceptance_claim = cycle.get("status").and_then(Value::as_str) == Some("done")
        || cycle.get("verdict").and_then(Value::as_str) == Some("pass")
        || cycle.get("blocked").and_then(Value::as_bool) == Some(false)
        || cycle.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    let accepted = nominal_acceptance_claim
        && cycle.get("status").and_then(Value::as_str) == Some("done")
        && cycle.get("verdict").and_then(Value::as_str) == Some("pass")
        && cycle.get("blocked").and_then(Value::as_bool) == Some(false)
        && cycle.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        && cycle.get("release_proof").and_then(Value::as_bool) == Some(false)
        && cycle.get("role").and_then(Value::as_str) == Some("fast_path_structured_receipt")
        && cycle.get("blocking_reason").and_then(Value::as_str) == Some("not_applicable")
        && cycle
            .get("source_generation_stale")
            .and_then(Value::as_bool)
            == Some(false)
        && cycle.get("final_source_generation").and_then(Value::as_str) == Some(source_generation)
        && cycle
            .get("parent_closeout_accepted")
            .and_then(Value::as_bool)
            == Some(true);
    if accepted {
        match validate_published_cycle_lineage(
            artifact_dir,
            cycle_id,
            source_generation,
            &cycle_file.digest,
        ) {
            Ok(lineage) => {
                return Ok(PriorCycleDisposition {
                    lineage: Some(lineage.clone()),
                    report: json!({
                        "schema": "kagiroi.autogenesis.prior_cycle_disposition.v1",
                        "cycle_id": cycle_id,
                        "source_generation": source_generation,
                        "disposition": "accepted_immutable_snapshot_valid",
                        "manifest_path": path_str(&lineage.manifest_path),
                        "manifest_digest": lineage.manifest_digest,
                        "release_proof": false,
                        "acceptance_eligible": true,
                        "role": "artifact_lifecycle_receipt",
                        "blocking_reason": "not_applicable",
                    }),
                });
            }
            Err(publication_error) => {
                return archive_failed_development_cycle(
                    artifact_dir,
                    cycle,
                    cycle_id,
                    source_generation,
                    true,
                    false,
                    Some(&publication_error.to_string()),
                    generation_reuse_eligible,
                    temp_nonce_override,
                );
            }
        }
    }
    archive_failed_development_cycle(
        artifact_dir,
        cycle,
        cycle_id,
        source_generation,
        false,
        nominal_acceptance_claim,
        None,
        generation_reuse_eligible,
        temp_nonce_override,
    )
}

fn archive_failed_development_cycle(
    artifact_dir: &Path,
    cycle: &Value,
    cycle_id: &str,
    source_generation: &str,
    accepted_without_publication: bool,
    terminal_posture_invalid: bool,
    publication_error: Option<&str>,
    generation_reuse_eligible: bool,
    temp_nonce_override: Option<&str>,
) -> Result<PriorCycleDisposition> {
    let failed_root = artifact_dir.join("failed-cycles");
    ensure_real_directory(&failed_root, "FAILED_CYCLE_ARCHIVE_ROOT_UNSAFE")?;
    reject_failed_cycle_temp_residue(&failed_root, cycle_id)?;
    let destination = failed_root.join(cycle_id);
    if fs::symlink_metadata(&destination).is_ok() {
        bail!("FAILED_CYCLE_ARCHIVE_COLLISION:{}", destination.display());
    }
    let nonce = temp_nonce_override
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}-{}", std::process::id(), now_ms()));
    if !nonce
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        bail!("FAILED_CYCLE_ARCHIVE_TEMP_NONCE_UNSAFE");
    }
    let temp_name = format!(".{cycle_id}.{nonce}.tmp");
    let temp_dir = failed_root.join(&temp_name);
    fs::create_dir(&temp_dir).with_context(|| {
        format!(
            "FAILED_CYCLE_ARCHIVE_TEMP_COLLISION_OR_CREATE_FAILED:{}",
            temp_dir.display()
        )
    })?;
    let archive_result = (|| -> Result<(DurableCycleLineage, Value)> {
        let mut files = Vec::new();
        let mut total_bytes = 0u64;
        for name in MUTABLE_CYCLE_DIRECTORIES {
            let source = artifact_dir.join(name);
            if path_exists_no_follow(&source)? {
                copy_archive_directory(
                    &source,
                    &temp_dir.join(name),
                    Path::new(name),
                    &mut files,
                    &mut total_bytes,
                )?;
            }
        }
        for name in MUTABLE_CYCLE_FILES {
            let source = artifact_dir.join(name);
            if path_exists_no_follow(&source)? {
                copy_archive_regular_file(
                    &source,
                    &temp_dir.join(name),
                    Path::new(name),
                    &mut files,
                    &mut total_bytes,
                )?;
            }
        }
        files.sort_by(|left, right| left.path.cmp(&right.path));
        let original_blocking_reason = cycle
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("PRIOR_DEVELOPMENT_CYCLE_NONACCEPTED");
        let archive_blocking_reason = if accepted_without_publication {
            "ACCEPTED_CYCLE_IMMUTABLE_PUBLICATION_INVALID"
        } else if terminal_posture_invalid {
            "PRIOR_CYCLE_TERMINAL_POSTURE_INVALID"
        } else {
            original_blocking_reason
        };
        let failure_class = if accepted_without_publication {
            "accepted_cycle_missing_valid_immutable_publication"
        } else if terminal_posture_invalid {
            "prior_cycle_terminal_posture_invalid"
        } else {
            cycle
                .get("failure_class")
                .and_then(Value::as_str)
                .unwrap_or("development_cycle_blocked_or_nonaccepted")
        };
        let manifest = json!({
            "schema": "kagiroi.autogenesis.failed_development_cycle_snapshot.v1",
            "cycle_id": cycle_id,
            "source_generation": source_generation,
            "final_source_generation": cycle.get("final_source_generation").cloned().unwrap_or(Value::Null),
            "source_generation_stale": cycle.get("source_generation_stale").cloned().unwrap_or(Value::Null),
            "original_status": cycle.get("status").cloned().unwrap_or(Value::Null),
            "original_acceptance_eligible": cycle.get("acceptance_eligible").cloned().unwrap_or(Value::Null),
            "original_blocking_reason": original_blocking_reason,
            "failure_class": failure_class,
            "publication_validation_error_digest": publication_error.map(|error| format!("sha256:{}", sha256_text(error))),
            "files": files.iter().map(|file| json!({
                "path": file.path,
                "sha256": file.sha256,
                "size": file.size,
            })).collect::<Vec<_>>(),
            "file_count": files.len(),
            "copy_limits": {
                "max_file_bytes": FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES,
                "max_total_bytes": FAILED_CYCLE_ARCHIVE_MAX_TOTAL_BYTES,
                "observed_total_bytes": total_bytes,
            },
            "immutable": true,
            "release_proof": false,
            "acceptance_eligible": false,
            "role": "immutable_failed_cycle_diagnostic_snapshot",
            "blocking_reason": archive_blocking_reason,
        });
        let manifest_path_in_temp = temp_dir.join("cycle-manifest.json");
        write_new_synced_file(
            &manifest_path_in_temp,
            &serde_json::to_vec(&manifest).context("serialize failed cycle manifest")?,
        )?;
        sync_real_directory(&temp_dir)?;
        fs::create_dir(&destination)
            .with_context(|| format!("FAILED_CYCLE_ARCHIVE_COLLISION:{}", destination.display()))?;
        if let Err(error) = fs::rename(&temp_dir, &destination) {
            let _ = fs::remove_dir(&destination);
            return Err(error).with_context(|| {
                format!(
                    "publish failed cycle archive {} -> {}",
                    temp_dir.display(),
                    destination.display()
                )
            });
        }
        sync_real_directory(&failed_root)?;
        let manifest_path = destination.join("cycle-manifest.json");
        let manifest_file = secure_json_file(&manifest_path)?;
        if manifest_file.value != manifest {
            bail!("FAILED_CYCLE_ARCHIVE_MANIFEST_CHANGED_AFTER_PUBLISH");
        }
        validate_immutable_manifest_files(&destination, &manifest_file.value, true)?;
        let lineage = DurableCycleLineage {
            original_receipt_path: artifact_dir.join("generation-preparation.json"),
            original_cycle_path: artifact_dir.join("development-cycle.json"),
            receipt_path: destination.join("generation-preparation.json"),
            cycle_path: destination.join("development-cycle.json"),
            manifest_path: manifest_path.clone(),
            manifest_digest: manifest_file.digest.clone(),
            failed_cycle_archive: true,
            generation_reuse_eligible,
        };
        let report = json!({
            "schema": "kagiroi.autogenesis.prior_cycle_disposition.v1",
            "cycle_id": cycle_id,
            "source_generation": source_generation,
            "disposition": "failed_cycle_archived_before_reset",
            "manifest_path": path_str(&manifest_path),
            "manifest_digest": manifest_file.digest,
            "failure_class": failure_class,
            "original_blocking_reason": original_blocking_reason,
            "release_proof": false,
            "acceptance_eligible": false,
            "role": "immutable_failed_cycle_diagnostic_snapshot",
            "blocking_reason": archive_blocking_reason,
        });
        Ok((lineage, report))
    })();
    match archive_result {
        Ok((lineage, report)) => Ok(PriorCycleDisposition {
            lineage: Some(lineage),
            report,
        }),
        Err(error) => {
            if temp_dir.is_dir() {
                let _ = fs::remove_dir_all(&temp_dir);
            }
            Err(error)
        }
    }
}

fn load_generation_preparation_snapshot(
    lineage: &DurableCycleLineage,
) -> Result<Option<GenerationPreparationSnapshot>> {
    if !lineage.generation_reuse_eligible {
        return Ok(None);
    }
    if !path_exists_no_follow(&lineage.receipt_path)? {
        return Ok(None);
    }
    let cycle = secure_json_file(&lineage.cycle_path)?;
    let manifest = secure_json_file(&lineage.manifest_path)?;
    if manifest.digest != lineage.manifest_digest {
        bail!("GENERATION_PREPARATION_LINEAGE_MANIFEST_DIGEST_MISMATCH");
    }
    let receipt_file = secure_regular_file(&lineage.receipt_path)?;
    validate_manifest_file_entry(
        &manifest.value,
        "generation-preparation.json",
        &receipt_file.digest,
        receipt_file.size,
    )?;
    validate_manifest_file_entry(
        &manifest.value,
        "development-cycle.json",
        &cycle.digest,
        cycle.size,
    )?;
    let Ok(receipt) = serde_json::from_slice::<Value>(&receipt_file.bytes) else {
        return Ok(None);
    };
    Ok(Some(GenerationPreparationSnapshot {
        original_receipt_path: lineage.original_receipt_path.clone(),
        original_cycle_path: lineage.original_cycle_path.clone(),
        receipt_path: lineage.receipt_path.clone(),
        receipt,
        receipt_digest: receipt_file.digest,
        cycle_path: lineage.cycle_path.clone(),
        cycle: cycle.value,
        cycle_digest: cycle.digest,
        lineage_manifest_path: lineage.manifest_path.clone(),
        lineage_manifest_digest: lineage.manifest_digest.clone(),
        failed_cycle_archive: lineage.failed_cycle_archive,
    }))
}

fn validate_published_cycle_lineage(
    artifact_dir: &Path,
    cycle_id: &str,
    source_generation: &str,
    mutable_cycle_digest: &str,
) -> Result<DurableCycleLineage> {
    let current_path = artifact_dir.join("current.json");
    let current = secure_json_file(&current_path)
        .context("ACCEPTED_CYCLE_CURRENT_POINTER_MISSING_OR_INVALID")?;
    if current.value.get("schema").and_then(Value::as_str)
        != Some("kagiroi.autogenesis.development_cycle_pointer.v1")
        || current.value.get("cycle_id").and_then(Value::as_str) != Some(cycle_id)
        || current
            .value
            .get("source_generation")
            .and_then(Value::as_str)
            != Some(source_generation)
        || current
            .value
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            != Some(true)
        || current.value.get("release_proof").and_then(Value::as_bool) != Some(false)
        || current.value.get("role").and_then(Value::as_str)
            != Some("latest_accepted_local_cycle_pointer")
        || current.value.get("blocking_reason").and_then(Value::as_str) != Some("not_applicable")
    {
        bail!("ACCEPTED_CYCLE_CURRENT_POINTER_IDENTITY_MISMATCH");
    }
    let snapshot_dir = artifact_dir.join("cycles").join(cycle_id);
    let manifest_path = snapshot_dir.join("cycle-manifest.json");
    if !pointer_path_matches(
        current.value.get("snapshot_path").and_then(Value::as_str),
        &snapshot_dir,
    ) || !pointer_path_matches(
        current.value.get("manifest_path").and_then(Value::as_str),
        &manifest_path,
    ) {
        bail!("ACCEPTED_CYCLE_CURRENT_POINTER_PATH_MISMATCH");
    }
    let manifest = secure_json_file(&manifest_path)
        .context("ACCEPTED_CYCLE_IMMUTABLE_MANIFEST_MISSING_OR_INVALID")?;
    if current.value.get("manifest_digest").and_then(Value::as_str)
        != Some(manifest.digest.as_str())
    {
        bail!("ACCEPTED_CYCLE_CURRENT_POINTER_MANIFEST_DIGEST_MISMATCH");
    }
    if manifest.value.get("schema").and_then(Value::as_str)
        != Some("kagiroi.autogenesis.development_cycle_snapshot.v1")
        || manifest.value.get("cycle_id").and_then(Value::as_str) != Some(cycle_id)
        || manifest
            .value
            .get("source_generation")
            .and_then(Value::as_str)
            != Some(source_generation)
        || manifest
            .value
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            != Some(true)
        || manifest.value.get("release_proof").and_then(Value::as_bool) != Some(false)
        || manifest.value.get("role").and_then(Value::as_str)
            != Some("immutable_local_development_cycle_snapshot")
        || manifest
            .value
            .get("blocking_reason")
            .and_then(Value::as_str)
            != Some("not_applicable")
    {
        bail!("ACCEPTED_CYCLE_IMMUTABLE_MANIFEST_IDENTITY_MISMATCH");
    }
    validate_immutable_manifest_files(&snapshot_dir, &manifest.value, false)?;
    let archived_cycle_path = snapshot_dir.join("development-cycle.json");
    let archived_cycle = secure_json_file(&archived_cycle_path)?;
    if archived_cycle.digest != mutable_cycle_digest {
        bail!("ACCEPTED_CYCLE_MUTABLE_AND_IMMUTABLE_CYCLE_DIGEST_MISMATCH");
    }
    validate_manifest_file_entry(
        &manifest.value,
        "development-cycle.json",
        &archived_cycle.digest,
        archived_cycle.size,
    )?;
    let receipt_path = snapshot_dir.join("generation-preparation.json");
    let receipt = secure_json_file(&receipt_path)?;
    validate_manifest_file_entry(
        &manifest.value,
        "generation-preparation.json",
        &receipt.digest,
        receipt.size,
    )?;
    Ok(DurableCycleLineage {
        original_receipt_path: artifact_dir.join("generation-preparation.json"),
        original_cycle_path: artifact_dir.join("development-cycle.json"),
        receipt_path,
        cycle_path: archived_cycle_path,
        manifest_path,
        manifest_digest: manifest.digest,
        failed_cycle_archive: false,
        generation_reuse_eligible: true,
    })
}

fn validate_immutable_manifest_files(
    snapshot_dir: &Path,
    manifest: &Value,
    failed_archive: bool,
) -> Result<()> {
    require_real_directory(snapshot_dir, "IMMUTABLE_CYCLE_SNAPSHOT_ROOT_UNSAFE")?;
    let expected_schema = if failed_archive {
        "kagiroi.autogenesis.failed_development_cycle_snapshot.v1"
    } else {
        "kagiroi.autogenesis.development_cycle_snapshot.v1"
    };
    if manifest.get("schema").and_then(Value::as_str) != Some(expected_schema) {
        bail!("IMMUTABLE_CYCLE_MANIFEST_SCHEMA_MISMATCH");
    }
    let files = manifest
        .get("files")
        .and_then(Value::as_array)
        .context("IMMUTABLE_CYCLE_MANIFEST_FILES_MISSING")?;
    if manifest.get("file_count").and_then(Value::as_u64) != Some(files.len() as u64) {
        bail!("IMMUTABLE_CYCLE_MANIFEST_FILE_COUNT_MISMATCH");
    }
    let mut seen_paths = BTreeSet::new();
    let mut expected_directories = BTreeSet::new();
    let mut total_size = 0u64;
    for entry in files {
        let relative = entry
            .get("path")
            .and_then(Value::as_str)
            .context("IMMUTABLE_CYCLE_MANIFEST_FILE_PATH_MISSING")?;
        if !seen_paths.insert(relative.to_string()) {
            bail!("IMMUTABLE_CYCLE_MANIFEST_FILE_PATH_DUPLICATED:{relative}");
        }
        let relative_path = safe_relative_archive_path(relative)?;
        let mut parent = relative_path.parent();
        while let Some(directory) = parent.filter(|directory| !directory.as_os_str().is_empty()) {
            expected_directories.insert(path_str(directory).replace('\\', "/"));
            parent = directory.parent();
        }
        let (digest, size) = secure_regular_file_digest(
            &snapshot_dir.join(relative_path),
            FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES,
        )?;
        let expected_size = entry
            .get("size")
            .and_then(Value::as_u64)
            .context("IMMUTABLE_CYCLE_MANIFEST_FILE_SIZE_MISSING")?;
        if expected_size > FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES {
            bail!("IMMUTABLE_CYCLE_MANIFEST_FILE_SIZE_LIMIT_EXCEEDED:{relative}");
        }
        total_size = total_size
            .checked_add(expected_size)
            .context("IMMUTABLE_CYCLE_MANIFEST_TOTAL_SIZE_OVERFLOW")?;
        if total_size > FAILED_CYCLE_ARCHIVE_MAX_TOTAL_BYTES {
            bail!("IMMUTABLE_CYCLE_MANIFEST_TOTAL_SIZE_LIMIT_EXCEEDED");
        }
        if expected_size != size
            || !manifest_digest_matches(entry.get("sha256").and_then(Value::as_str), &digest)
        {
            bail!("IMMUTABLE_CYCLE_MANIFEST_FILE_DIGEST_OR_SIZE_MISMATCH:{relative}");
        }
    }
    let copy_limits = manifest
        .get("copy_limits")
        .and_then(Value::as_object)
        .context("IMMUTABLE_CYCLE_MANIFEST_COPY_LIMITS_MISSING")?;
    if copy_limits.get("max_file_bytes").and_then(Value::as_u64)
        != Some(FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES)
        || copy_limits.get("max_total_bytes").and_then(Value::as_u64)
            != Some(FAILED_CYCLE_ARCHIVE_MAX_TOTAL_BYTES)
        || copy_limits
            .get("observed_total_bytes")
            .and_then(Value::as_u64)
            != Some(total_size)
    {
        bail!("IMMUTABLE_CYCLE_MANIFEST_COPY_LIMITS_MISMATCH");
    }
    let (actual_files, actual_directories) = snapshot_tree_paths(snapshot_dir)?;
    let actual_directories_allowed = actual_directories.iter().all(|directory| {
        Path::new(directory)
            .components()
            .next()
            .and_then(|component| match component {
                std::path::Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .is_some_and(|root| MUTABLE_CYCLE_DIRECTORIES.contains(&root))
    });
    if actual_files != seen_paths
        || !expected_directories.is_subset(&actual_directories)
        || !actual_directories_allowed
    {
        bail!("IMMUTABLE_CYCLE_MANIFEST_FILESYSTEM_SET_MISMATCH");
    }
    Ok(())
}

fn snapshot_tree_paths(root: &Path) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
    fn collect(
        root: &Path,
        directory: &Path,
        files: &mut BTreeSet<String>,
        directories: &mut BTreeSet<String>,
    ) -> Result<()> {
        for name in sorted_directory_names(directory)? {
            let path = directory.join(&name);
            let metadata = fs::symlink_metadata(&path)
                .with_context(|| format!("lstat snapshot tree entry {}", path.display()))?;
            let relative = path
                .strip_prefix(root)
                .context("snapshot tree entry escaped root")?;
            let relative = path_str(relative).replace('\\', "/");
            if metadata.file_type().is_dir() {
                directories.insert(relative);
                collect(root, &path, files, directories)?;
            } else if metadata.file_type().is_file() {
                if relative != "cycle-manifest.json" {
                    files.insert(relative);
                }
            } else {
                bail!("IMMUTABLE_CYCLE_SNAPSHOT_TREE_UNSAFE:{}", path.display());
            }
        }
        Ok(())
    }
    let mut files = BTreeSet::new();
    let mut directories = BTreeSet::new();
    collect(root, root, &mut files, &mut directories)?;
    Ok((files, directories))
}

fn validate_manifest_file_entry(
    manifest: &Value,
    expected_path: &str,
    expected_digest: &str,
    expected_size: u64,
) -> Result<()> {
    let matches = manifest
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| entry.get("path").and_then(Value::as_str) == Some(expected_path))
        .filter(|entry| entry.get("size").and_then(Value::as_u64) == Some(expected_size))
        .filter(|entry| {
            manifest_digest_matches(entry.get("sha256").and_then(Value::as_str), expected_digest)
        })
        .count();
    if matches != 1 {
        bail!("CYCLE_MANIFEST_REQUIRED_FILE_BINDING_MISMATCH:{expected_path}");
    }
    Ok(())
}

fn manifest_digest_matches(value: Option<&str>, expected_prefixed: &str) -> bool {
    value.is_some_and(|value| {
        value == expected_prefixed
            || expected_prefixed
                .strip_prefix("sha256:")
                .is_some_and(|raw| value == raw)
    })
}

fn pointer_path_matches(value: Option<&str>, expected: &Path) -> bool {
    let Some(value) = value else {
        return false;
    };
    let candidate = Path::new(value);
    if candidate
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return false;
    }
    if candidate == expected {
        return true;
    }
    env::current_dir()
        .ok()
        .map(|cwd| {
            let candidate_absolute = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                cwd.join(candidate)
            };
            let expected_absolute = if expected.is_absolute() {
                expected.to_path_buf()
            } else {
                cwd.join(expected)
            };
            candidate_absolute == expected_absolute
        })
        .unwrap_or(false)
}

fn broker_parent_observation_binds_abort(
    artifact_dir: &Path,
    cycle: &Value,
    source_generation: &str,
) -> Result<bool> {
    let Some(reference) = cycle
        .get("broker_parent_observation")
        .and_then(Value::as_object)
    else {
        return Ok(false);
    };
    let observation_path = artifact_dir.join("broker-process-exit-observation.json");
    if reference.len() != 5
        || !pointer_path_matches(
            reference.get("path").and_then(Value::as_str),
            &observation_path,
        )
        || reference.get("exists").and_then(Value::as_bool) != Some(true)
        || reference
            .get("physical_path_exists")
            .and_then(Value::as_bool)
            != Some(true)
        || reference
            .get("current_cycle_identity_matches")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Ok(false);
    }
    let Some(observation_file) = secure_json_if_present(&observation_path)? else {
        return Ok(false);
    };
    if reference.get("digest").and_then(Value::as_str) != Some(observation_file.digest.as_str()) {
        return Ok(false);
    }
    let observation = &observation_file.value;
    let terminal = cycle.get("structured_terminal_event");
    let emitted_at = terminal
        .and_then(|event| event.get("emitted_at_unix_ms"))
        .and_then(Value::as_u64);
    let process_exit_at = observation
        .get("process_exit_at_unix_ms")
        .and_then(Value::as_u64);
    let observed_delta = observation
        .get("terminal_to_process_exit_ms")
        .and_then(Value::as_u64);
    Ok(observation.get("schema").and_then(Value::as_str)
        == Some("kagiroi.build_flight_broker.development_cycle_process_exit.v1")
        && observation.get("cycle_id") == cycle.get("cycle_id")
        && observation.get("source_generation").and_then(Value::as_str) == Some(source_generation)
        && observation.get("terminal_event") == terminal
        && observation.get("status").and_then(Value::as_str) == Some("awaiting_review")
        && observation.get("verdict").and_then(Value::as_str) == Some("blocked")
        && observation.get("blocked").and_then(Value::as_bool) == Some(true)
        && observation
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(false)
        && observation
            .get("goal_closeout_eligible")
            .and_then(Value::as_bool)
            == Some(false)
        && observation.get("release_proof").and_then(Value::as_bool) == Some(false)
        && observation.get("role").and_then(Value::as_str) == Some(DIAGNOSTIC_ROLE)
        && observation
            .get("child_blocking_reason")
            .and_then(Value::as_str)
            == Some("BROKER_OBSERVED_DEVELOPMENT_CYCLE_ABORT_BEFORE_CLOSEOUT")
        && observation
            .get("child_blocking_reason_preserved")
            .and_then(Value::as_bool)
            == Some(false)
        && observation
            .get("first_parent_failure")
            .and_then(Value::as_str)
            == Some("DEVELOPMENT_CYCLE_ARTIFACT_MISSING_OR_MALFORMED")
        && observation.get("blocking_reason").and_then(Value::as_str)
            == Some("DEVELOPMENT_CYCLE_ARTIFACT_MISSING_OR_MALFORMED")
        && observation
            .get("failures")
            .and_then(Value::as_array)
            .and_then(|failures| failures.first())
            .and_then(Value::as_str)
            == Some("DEVELOPMENT_CYCLE_ARTIFACT_MISSING_OR_MALFORMED")
        && observation
            .get("wrapper_exit_code")
            .and_then(Value::as_i64)
            .is_some_and(|code| code != 0)
        && observed_delta.is_some()
        && process_exit_at
            .zip(emitted_at)
            .and_then(|(exit, emitted)| exit.checked_sub(emitted))
            == observed_delta)
}

fn validate_prior_cycle_source_consistency(
    artifact_dir: &Path,
    cycle: &Value,
    source_generation: &str,
) -> Result<bool> {
    let final_generation = cycle.get("final_source_generation").and_then(Value::as_str);
    let closeout_generation_fields_absent = cycle.as_object().is_some_and(|object| {
        !object.contains_key("final_source_generation")
            && !object.contains_key("source_generation_stale")
    });
    // Migration reader for the retired synthetic broker abort producer.
    // Its parent observation never establishes the origin of residual files.
    let broker_abort_claim = cycle
        .pointer("/structured_terminal_event/event")
        .and_then(Value::as_str)
        == Some("DevelopmentCycleAborted");
    let broker_abort_without_closeout = closeout_generation_fields_absent
        && cycle.get("status").and_then(Value::as_str) == Some("blocked")
        && cycle.get("verdict").and_then(Value::as_str) == Some("blocked")
        && cycle.get("blocked").and_then(Value::as_bool) == Some(true)
        && cycle.get("acceptance_eligible").and_then(Value::as_bool) == Some(false)
        && cycle.get("release_proof").and_then(Value::as_bool) == Some(false)
        && cycle.get("role").and_then(Value::as_str) == Some(DIAGNOSTIC_ROLE)
        && cycle
            .get("structured_terminal_event")
            .and_then(|event| event.get("schema"))
            .and_then(Value::as_str)
            == Some("kagiroi.autogenesis.development_cycle_terminal.v1")
        && cycle
            .get("structured_terminal_event")
            .and_then(|event| event.get("event"))
            .and_then(Value::as_str)
            == Some("DevelopmentCycleAborted")
        && cycle
            .get("structured_terminal_event")
            .and_then(|event| event.get("measurement_owner"))
            .and_then(Value::as_str)
            == Some("BuildFlightBrokerV1")
        && cycle
            .get("structured_terminal_event")
            .and_then(|event| event.get("release_proof"))
            .and_then(Value::as_bool)
            == Some(false)
        && broker_parent_observation_binds_abort(artifact_dir, cycle, source_generation)?;
    if broker_abort_claim && !broker_abort_without_closeout {
        bail!("PRIOR_BROKER_ABORT_BINDING_INVALID");
    }
    let typed_stale = final_generation.is_some_and(|generation| generation != source_generation)
        && cycle
            .get("source_generation_stale")
            .and_then(Value::as_bool)
            == Some(true)
        && final_generation.is_some_and(is_exact_sha256_for_cycle);
    if final_generation.is_some_and(|generation| generation != source_generation) && !typed_stale {
        bail!("PRIOR_DEVELOPMENT_CYCLE_MIXED_SOURCE_GENERATION");
    }
    let phase_mixed = cycle
        .get("phases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|phase| phase.get("source_generation").and_then(Value::as_str))
        .any(|generation| generation != source_generation);
    if phase_mixed && !typed_stale {
        bail!("PRIOR_DEVELOPMENT_CYCLE_PHASE_MIXED_SOURCE_GENERATION");
    }
    let mut preparation_mixed = false;
    let mut preparation_parseable = true;
    let preparation_path = artifact_dir.join("generation-preparation.json");
    if path_exists_no_follow(&preparation_path)? {
        let preparation_file = secure_regular_file(&preparation_path)?;
        match serde_json::from_slice::<Value>(&preparation_file.bytes) {
            Ok(preparation) => {
                preparation_mixed = preparation
                    .get("post_source_generation")
                    .and_then(Value::as_str)
                    != Some(source_generation);
            }
            Err(_) => preparation_parseable = false,
        }
        if preparation_parseable
            && preparation_mixed
            && !typed_stale
            && !broker_abort_without_closeout
        {
            bail!("PRIOR_GENERATION_PREPARATION_MIXED_SOURCE_GENERATION");
        }
    }
    Ok(!broker_abort_claim
        && final_generation == Some(source_generation)
        && cycle
            .get("source_generation_stale")
            .and_then(Value::as_bool)
            == Some(false)
        && !typed_stale
        && !phase_mixed
        && preparation_parseable
        && !preparation_mixed)
}

fn safe_failed_cycle_id(cycle_id: &str) -> bool {
    !cycle_id.is_empty()
        && cycle_id.len() <= 128
        && cycle_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn safe_relative_archive_path(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    if value.is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        bail!("CYCLE_MANIFEST_UNSAFE_RELATIVE_PATH:{value}");
    }
    Ok(path.to_path_buf())
}

fn mutable_cycle_artifact_exists(artifact_dir: &Path) -> Result<bool> {
    for name in MUTABLE_CYCLE_DIRECTORIES
        .iter()
        .chain(MUTABLE_CYCLE_FILES.iter())
    {
        if path_exists_no_follow(&artifact_dir.join(name))? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn reject_failed_cycle_temp_residue(failed_root: &Path, cycle_id: &str) -> Result<()> {
    let prefix = format!(".{cycle_id}.");
    let entries = fs::read_dir(failed_root)
        .with_context(|| format!("read failed cycle archive root {}", failed_root.display()))?;
    for entry in entries {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("FAILED_CYCLE_ARCHIVE_NON_UTF8_RESIDUE"))?;
        if name.starts_with(&prefix) && name.ends_with(".tmp") {
            bail!("FAILED_CYCLE_ARCHIVE_TEMP_RESIDUE:{name}");
        }
    }
    Ok(())
}

fn validate_mutable_cycle_source_types(artifact_dir: &Path) -> Result<()> {
    for name in MUTABLE_CYCLE_DIRECTORIES {
        let path = artifact_dir.join(name);
        if path_exists_no_follow(&path)? {
            validate_real_directory_tree(&path)?;
        }
    }
    for name in MUTABLE_CYCLE_FILES {
        let path = artifact_dir.join(name);
        if path_exists_no_follow(&path)? {
            let metadata = fs::symlink_metadata(&path)
                .with_context(|| format!("lstat mutable cycle artifact {}", path.display()))?;
            if !metadata.file_type().is_file() {
                bail!("MUTABLE_CYCLE_SOURCE_NOT_REGULAR:{}", path.display());
            }
        }
    }
    Ok(())
}

fn validate_real_directory_tree(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("lstat mutable cycle directory {}", path.display()))?;
    if !metadata.file_type().is_dir() {
        bail!("MUTABLE_CYCLE_SOURCE_TREE_UNSAFE:{}", path.display());
    }
    let mut entries = fs::read_dir(path)
        .with_context(|| format!("read mutable cycle directory {}", path.display()))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let entry_path = entry.path();
        let entry_metadata = fs::symlink_metadata(&entry_path)
            .with_context(|| format!("lstat mutable cycle tree entry {}", entry_path.display()))?;
        if entry_metadata.file_type().is_dir() {
            validate_real_directory_tree(&entry_path)?;
        } else if !entry_metadata.file_type().is_file() {
            bail!("MUTABLE_CYCLE_SOURCE_TREE_UNSAFE:{}", entry_path.display());
        }
    }
    Ok(())
}

fn require_real_directory(path: &Path, reason: &str) -> Result<()> {
    require_no_symlink_path_components(path, reason)?;
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("{reason}:{}", path.display()))?;
    if !metadata.file_type().is_dir() {
        bail!("{reason}:{}", path.display());
    }
    Ok(())
}

fn ensure_real_directory(path: &Path, reason: &str) -> Result<()> {
    require_no_symlink_path_components(path.parent().unwrap_or_else(|| Path::new(".")), reason)?;
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(()),
        Ok(_) => bail!("{reason}:{}", path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path).with_context(|| format!("create {}", path.display()))?;
            require_real_directory(path, reason)
        }
        Err(error) => Err(error).with_context(|| format!("lstat {}", path.display())),
    }
}

fn path_exists_no_follow(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("lstat {}", path.display())),
    }
}

fn require_no_symlink_path_components(path: &Path, reason: &str) -> Result<()> {
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        bail!("{reason}:PARENT_COMPONENT:{}", path.display());
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .context("resolve current directory for path component validation")?
            .join(path)
    };
    let mut ancestors = absolute.ancestors().collect::<Vec<_>>();
    ancestors.reverse();
    for component_path in ancestors {
        match fs::symlink_metadata(component_path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                bail!("{reason}:SYMLINK_COMPONENT:{}", component_path.display())
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("{reason}:LSTAT_COMPONENT:{}", component_path.display())
                });
            }
        }
    }
    Ok(())
}

fn secure_json_if_present(path: &Path) -> Result<Option<SecureJsonFile>> {
    if !path_exists_no_follow(path)? {
        return Ok(None);
    }
    secure_json_file(path).map(Some)
}

fn secure_json_file(path: &Path) -> Result<SecureJsonFile> {
    let file = secure_regular_file(path)?;
    let value = serde_json::from_slice(&file.bytes)
        .with_context(|| format!("parse secure JSON {}", path.display()))?;
    Ok(SecureJsonFile {
        value,
        digest: file.digest,
        size: file.size,
    })
}

fn secure_regular_file(path: &Path) -> Result<SecureFileBytes> {
    require_no_symlink_path_components(path, "SECURE_REGULAR_FILE_PATH_UNSAFE")?;
    let path_metadata = fs::symlink_metadata(path)
        .with_context(|| format!("lstat regular file {}", path.display()))?;
    if !path_metadata.file_type().is_file() {
        bail!("SECURE_REGULAR_FILE_REQUIRED:{}", path.display());
    }
    if path_metadata.len() > DEVELOPMENT_CYCLE_JSON_MAX_BYTES {
        bail!("SECURE_REGULAR_FILE_SIZE_LIMIT_EXCEEDED:{}", path.display());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options
        .open(path)
        .with_context(|| format!("open regular file without symlink {}", path.display()))?;
    let opened = file
        .metadata()
        .with_context(|| format!("fstat regular file {}", path.display()))?;
    if !opened.file_type().is_file() || !same_file_identity(&path_metadata, &opened) {
        bail!("SECURE_REGULAR_FILE_IDENTITY_CHANGED:{}", path.display());
    }
    let mut bytes = Vec::with_capacity(usize::try_from(opened.len()).unwrap_or(0));
    file.read_to_end(&mut bytes)
        .with_context(|| format!("read regular file {}", path.display()))?;
    let closed = file
        .metadata()
        .with_context(|| format!("fstat regular file after read {}", path.display()))?;
    if !same_file_version(&opened, &closed) || bytes.len() as u64 != opened.len() {
        bail!("SECURE_REGULAR_FILE_CHANGED_DURING_READ:{}", path.display());
    }
    let digest = format!("sha256:{:x}", Sha256::digest(&bytes));
    Ok(SecureFileBytes {
        bytes,
        digest,
        size: opened.len(),
    })
}

fn secure_regular_file_digest(path: &Path, max_bytes: u64) -> Result<(String, u64)> {
    require_no_symlink_path_components(path, "SECURE_DIGEST_PATH_UNSAFE")?;
    let path_metadata = fs::symlink_metadata(path)
        .with_context(|| format!("lstat digest source {}", path.display()))?;
    if !path_metadata.file_type().is_file() || path_metadata.len() > max_bytes {
        bail!(
            "SECURE_DIGEST_REGULAR_FILE_OR_SIZE_REQUIRED:{}",
            path.display()
        );
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options
        .open(path)
        .with_context(|| format!("open digest source {}", path.display()))?;
    let opened = file
        .metadata()
        .with_context(|| format!("fstat digest source {}", path.display()))?;
    if !opened.file_type().is_file() || !same_file_identity(&path_metadata, &opened) {
        bail!("SECURE_DIGEST_SOURCE_IDENTITY_CHANGED:{}", path.display());
    }
    let mut digest = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 1024 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("read digest source {}", path.display()))?;
        if read == 0 {
            break;
        }
        size = size.saturating_add(read as u64);
        if size > max_bytes {
            bail!("SECURE_DIGEST_SIZE_LIMIT_EXCEEDED:{}", path.display());
        }
        digest.update(&buffer[..read]);
    }
    let closed = file
        .metadata()
        .with_context(|| format!("fstat digest source after read {}", path.display()))?;
    if !same_file_version(&opened, &closed) || size != opened.len() {
        bail!(
            "SECURE_DIGEST_SOURCE_CHANGED_DURING_READ:{}",
            path.display()
        );
    }
    Ok((format!("sha256:{:x}", digest.finalize()), size))
}

fn same_file_identity(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        left.dev() == right.dev() && left.ino() == right.ino()
    }
    #[cfg(not(unix))]
    {
        left.len() == right.len()
    }
}

fn same_file_version(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        same_file_identity(left, right)
            && left.len() == right.len()
            && left.mtime() == right.mtime()
            && left.mtime_nsec() == right.mtime_nsec()
    }
    #[cfg(not(unix))]
    {
        left.len() == right.len() && left.modified().ok() == right.modified().ok()
    }
}

fn copy_archive_directory(
    source: &Path,
    destination: &Path,
    relative: &Path,
    files: &mut Vec<CopiedArchiveFile>,
    total_bytes: &mut u64,
) -> Result<()> {
    require_no_symlink_path_components(source, "FAILED_CYCLE_ARCHIVE_SOURCE_PATH_UNSAFE")?;
    require_no_symlink_path_components(
        destination.parent().unwrap_or_else(|| Path::new(".")),
        "FAILED_CYCLE_ARCHIVE_DESTINATION_PATH_UNSAFE",
    )?;
    let before = fs::symlink_metadata(source)
        .with_context(|| format!("lstat archive directory {}", source.display()))?;
    if !before.file_type().is_dir() {
        bail!("FAILED_CYCLE_ARCHIVE_DIRECTORY_UNSAFE:{}", source.display());
    }
    fs::create_dir(destination)
        .with_context(|| format!("create archive directory {}", destination.display()))?;
    let before_names = sorted_directory_names(source)?;
    for name in &before_names {
        let name_str = name
            .to_str()
            .context("FAILED_CYCLE_ARCHIVE_NON_UTF8_PATH")?;
        let source_path = source.join(name);
        let destination_path = destination.join(name);
        let relative_path = relative.join(name_str);
        let metadata = fs::symlink_metadata(&source_path)
            .with_context(|| format!("lstat archive source {}", source_path.display()))?;
        if metadata.file_type().is_dir() {
            copy_archive_directory(
                &source_path,
                &destination_path,
                &relative_path,
                files,
                total_bytes,
            )?;
        } else if metadata.file_type().is_file() {
            copy_archive_regular_file(
                &source_path,
                &destination_path,
                &relative_path,
                files,
                total_bytes,
            )?;
        } else {
            bail!(
                "FAILED_CYCLE_ARCHIVE_SOURCE_UNSAFE:{}",
                source_path.display()
            );
        }
    }
    let after = fs::symlink_metadata(source)
        .with_context(|| format!("lstat archive directory after copy {}", source.display()))?;
    if !same_file_version(&before, &after) || before_names != sorted_directory_names(source)? {
        bail!(
            "FAILED_CYCLE_ARCHIVE_DIRECTORY_CHANGED_DURING_COPY:{}",
            source.display()
        );
    }
    sync_real_directory(destination)
}

fn sorted_directory_names(path: &Path) -> Result<Vec<std::ffi::OsString>> {
    let mut names = fs::read_dir(path)
        .with_context(|| format!("read directory {}", path.display()))?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    names.sort();
    Ok(names)
}

fn copy_archive_regular_file(
    source: &Path,
    destination: &Path,
    relative: &Path,
    files: &mut Vec<CopiedArchiveFile>,
    total_bytes: &mut u64,
) -> Result<()> {
    require_no_symlink_path_components(source, "FAILED_CYCLE_ARCHIVE_SOURCE_PATH_UNSAFE")?;
    require_no_symlink_path_components(
        destination.parent().unwrap_or_else(|| Path::new(".")),
        "FAILED_CYCLE_ARCHIVE_DESTINATION_PATH_UNSAFE",
    )?;
    let path_metadata = fs::symlink_metadata(source)
        .with_context(|| format!("lstat archive source {}", source.display()))?;
    if !path_metadata.file_type().is_file() {
        bail!(
            "FAILED_CYCLE_ARCHIVE_SOURCE_NOT_REGULAR:{}",
            source.display()
        );
    }
    if path_metadata.len() > FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES {
        bail!(
            "FAILED_CYCLE_ARCHIVE_FILE_SIZE_LIMIT_EXCEEDED:{}",
            source.display()
        );
    }
    let projected_total = total_bytes
        .checked_add(path_metadata.len())
        .context("FAILED_CYCLE_ARCHIVE_TOTAL_SIZE_OVERFLOW")?;
    if projected_total > FAILED_CYCLE_ARCHIVE_MAX_TOTAL_BYTES {
        bail!("FAILED_CYCLE_ARCHIVE_TOTAL_SIZE_LIMIT_EXCEEDED");
    }
    let mut source_options = fs::OpenOptions::new();
    source_options.read(true);
    #[cfg(unix)]
    source_options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut source_file = source_options
        .open(source)
        .with_context(|| format!("open archive source {}", source.display()))?;
    let opened = source_file
        .metadata()
        .with_context(|| format!("fstat archive source {}", source.display()))?;
    if !opened.file_type().is_file() || !same_file_identity(&path_metadata, &opened) {
        bail!(
            "FAILED_CYCLE_ARCHIVE_SOURCE_IDENTITY_CHANGED:{}",
            source.display()
        );
    }
    let mut destination_options = fs::OpenOptions::new();
    destination_options.write(true).create_new(true);
    #[cfg(unix)]
    destination_options
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut destination_file = destination_options
        .open(destination)
        .with_context(|| format!("create archive destination {}", destination.display()))?;
    let mut digest = Sha256::new();
    let mut copied = 0u64;
    let mut buffer = [0u8; 1024 * 1024];
    loop {
        let read = source_file
            .read(&mut buffer)
            .with_context(|| format!("read archive source {}", source.display()))?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        destination_file
            .write_all(&buffer[..read])
            .with_context(|| format!("write archive destination {}", destination.display()))?;
        copied = copied.saturating_add(read as u64);
    }
    destination_file
        .sync_all()
        .with_context(|| format!("sync archive destination {}", destination.display()))?;
    let closed = source_file
        .metadata()
        .with_context(|| format!("fstat archive source after copy {}", source.display()))?;
    let path_after = fs::symlink_metadata(source)
        .with_context(|| format!("lstat archive source after copy {}", source.display()))?;
    if !same_file_version(&opened, &closed)
        || !same_file_identity(&closed, &path_after)
        || copied != opened.len()
    {
        bail!(
            "FAILED_CYCLE_ARCHIVE_SOURCE_CHANGED_DURING_COPY:{}",
            source.display()
        );
    }
    let relative = relative
        .to_str()
        .context("FAILED_CYCLE_ARCHIVE_NON_UTF8_PATH")?
        .replace('\\', "/");
    files.push(CopiedArchiveFile {
        path: relative,
        sha256: format!("sha256:{:x}", digest.finalize()),
        size: copied,
    });
    *total_bytes = projected_total;
    Ok(())
}

fn write_new_synced_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options
        .open(path)
        .with_context(|| format!("create new synced file {}", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("write new synced file {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("sync new file {}", path.display()))
}

fn sync_real_directory(path: &Path) -> Result<()> {
    require_real_directory(path, "SYNC_DIRECTORY_UNSAFE")?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let directory = options
        .open(path)
        .with_context(|| format!("open directory for sync {}", path.display()))?;
    directory
        .sync_all()
        .with_context(|| format!("sync directory {}", path.display()))
}

pub(super) fn generation_preparation_receipt_reusable(
    previous_preparation: Option<&GenerationPreparationSnapshot>,
    base: &str,
    source_generation: &str,
    current_outputs: &[Value],
) -> bool {
    let Some(snapshot) = previous_preparation else {
        return false;
    };
    let previous = &snapshot.receipt;
    let generator_valid = previous
        .get("generator")
        .and_then(Value::as_str)
        .is_some_and(|generator| {
            matches!(
                generator,
                "doc_governance::docgen_doc_index" | "prior_digest_bound_preparation_reused"
            )
        });
    previous.get("schema").and_then(Value::as_str)
        == Some("kagiroi.autogenesis.generation_preparation.v1")
        && previous.get("base").and_then(Value::as_str) == Some(base)
        && previous.get("docs_changed").and_then(Value::as_bool) == Some(true)
        && generator_valid
        && previous.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        && previous.get("release_proof").and_then(Value::as_bool) == Some(false)
        && previous.get("role").and_then(Value::as_str) == Some("fast_path_structured_receipt")
        && previous.get("blocking_reason").and_then(Value::as_str) == Some("not_applicable")
        && is_exact_sha256_for_cycle(source_generation)
        && previous
            .get("post_source_generation")
            .and_then(Value::as_str)
            == Some(source_generation)
        && current_outputs
            .iter()
            .all(|output| output.get("exists").and_then(Value::as_bool) == Some(true))
        && previous.get("outputs") == Some(&Value::Array(current_outputs.to_vec()))
        && generation_preparation_cycle_lineage_valid(snapshot, source_generation)
        && generation_preparation_durable_lineage_valid(snapshot)
}

fn generation_preparation_durable_lineage_valid(snapshot: &GenerationPreparationSnapshot) -> bool {
    let Ok((receipt_digest, receipt_size)) =
        secure_regular_file_digest(&snapshot.receipt_path, DEVELOPMENT_CYCLE_JSON_MAX_BYTES)
    else {
        return false;
    };
    let Ok((cycle_digest, cycle_size)) =
        secure_regular_file_digest(&snapshot.cycle_path, DEVELOPMENT_CYCLE_JSON_MAX_BYTES)
    else {
        return false;
    };
    let Ok(manifest) = secure_json_file(&snapshot.lineage_manifest_path) else {
        return false;
    };
    if receipt_digest != snapshot.receipt_digest
        || cycle_digest != snapshot.cycle_digest
        || manifest.digest != snapshot.lineage_manifest_digest
        || manifest.value.get("release_proof").and_then(Value::as_bool) != Some(false)
    {
        return false;
    }
    let manifest_identity_valid = if snapshot.failed_cycle_archive {
        manifest.value.get("schema").and_then(Value::as_str)
            == Some("kagiroi.autogenesis.failed_development_cycle_snapshot.v1")
            && manifest
                .value
                .get("acceptance_eligible")
                .and_then(Value::as_bool)
                == Some(false)
            && manifest.value.get("role").and_then(Value::as_str)
                == Some("immutable_failed_cycle_diagnostic_snapshot")
    } else {
        manifest.value.get("schema").and_then(Value::as_str)
            == Some("kagiroi.autogenesis.development_cycle_snapshot.v1")
            && manifest
                .value
                .get("acceptance_eligible")
                .and_then(Value::as_bool)
                == Some(true)
            && manifest.value.get("role").and_then(Value::as_str)
                == Some("immutable_local_development_cycle_snapshot")
    };
    manifest_identity_valid
        && validate_manifest_file_entry(
            &manifest.value,
            "generation-preparation.json",
            &receipt_digest,
            receipt_size,
        )
        .is_ok()
        && validate_manifest_file_entry(
            &manifest.value,
            "development-cycle.json",
            &cycle_digest,
            cycle_size,
        )
        .is_ok()
}

fn generation_preparation_cycle_lineage_valid(
    snapshot: &GenerationPreparationSnapshot,
    source_generation: &str,
) -> bool {
    let phases = snapshot
        .cycle
        .get("phases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|phase| {
            phase.get("phase").and_then(Value::as_str) == Some("generation_preparation")
        })
        .collect::<Vec<_>>();
    let [phase] = phases.as_slice() else {
        return false;
    };
    snapshot.cycle.get("schema").and_then(Value::as_str) == Some(DEVELOPMENT_CYCLE_V1_SCHEMA)
        && snapshot
            .cycle
            .get("cycle_id")
            .and_then(Value::as_str)
            .is_some_and(|cycle_id| !cycle_id.is_empty())
        && snapshot
            .cycle
            .get("source_generation")
            .and_then(Value::as_str)
            == Some(source_generation)
        && snapshot.cycle.get("release_proof").and_then(Value::as_bool) == Some(false)
        && phase.get("status").and_then(Value::as_str) == Some("passed")
        && phase.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        && phase.get("release_proof").and_then(Value::as_bool) == Some(false)
        && phase.get("source_generation").and_then(Value::as_str) == Some(source_generation)
        && phase
            .get("source_generation_matches")
            .and_then(Value::as_bool)
            == Some(true)
        && phase.get("blocking_reason").and_then(Value::as_str) == Some("not_applicable")
        && phase.pointer("/artifact/path").and_then(Value::as_str)
            == Some(path_str(&snapshot.original_receipt_path).as_str())
        && phase.pointer("/artifact/exists").and_then(Value::as_bool) == Some(true)
        && phase.pointer("/artifact/digest").and_then(Value::as_str)
            == Some(snapshot.receipt_digest.as_str())
}

pub(super) fn generation_preparation_lineage_value(
    snapshot: &GenerationPreparationSnapshot,
    source_generation: &str,
) -> Value {
    json!({
        "schema": "kagiroi.autogenesis.generation_preparation_lineage.v1",
        "source_generation": source_generation,
        "original_mutable_receipt_path": path_str(&snapshot.original_receipt_path),
        "durable_receipt_path": path_str(&snapshot.receipt_path),
        "prior_receipt_digest": snapshot.receipt_digest,
        "original_mutable_development_cycle_path": path_str(&snapshot.original_cycle_path),
        "durable_development_cycle_path": path_str(&snapshot.cycle_path),
        "prior_development_cycle_digest": snapshot.cycle_digest,
        "prior_cycle_id": snapshot.cycle.get("cycle_id").and_then(Value::as_str),
        "origin_generator": snapshot.receipt.get("generator").and_then(Value::as_str),
        "lineage_manifest_path": path_str(&snapshot.lineage_manifest_path),
        "lineage_manifest_digest": snapshot.lineage_manifest_digest,
        "failed_cycle_archive": snapshot.failed_cycle_archive,
        "durable_copy": true,
        "available_after_reset": true,
        "release_proof": false,
        "acceptance_eligible": false,
        "role": "artifact_lineage_metadata",
        "blocking_reason": "lineage_metadata_not_acceptance",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn development_cycle_tempdir(prefix: &str) -> tempfile::TempDir {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root");
        let out = workspace_root.join("out");
        fs::create_dir_all(&out).expect("out dir");
        tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(out)
            .expect("development cycle tempdir")
    }

    #[derive(Clone)]
    struct PriorCycleFixture {
        cycle_id: String,
        source_generation: String,
        receipt_bytes: Vec<u8>,
        cycle_bytes: Vec<u8>,
    }

    fn write_prior_cycle_fixture(
        artifact_dir: &Path,
        cycle_id: &str,
        accepted: bool,
        final_generation: Option<&str>,
        source_generation_stale: bool,
    ) -> PriorCycleFixture {
        let source_generation =
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let receipt_path = artifact_dir.join("generation-preparation.json");
        let cycle_path = artifact_dir.join("development-cycle.json");
        let outputs = vec![
            json!({
                "path": "docs/reference/traceability/doc-index.generated.yaml",
                "exists": true,
                "digest": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            }),
            json!({
                "path": "docs/reference/traceability/traceability-matrix.md",
                "exists": true,
                "digest": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            }),
        ];
        write_json(
            &receipt_path,
            &json!({
                "schema": "kagiroi.autogenesis.generation_preparation.v1",
                "base": "HEAD",
                "docs_changed": true,
                "generator": "doc_governance::docgen_doc_index",
                "acceptance_eligible": true,
                "release_proof": false,
                "role": "fast_path_structured_receipt",
                "blocking_reason": "not_applicable",
                "post_source_generation": source_generation,
                "outputs": outputs,
            }),
        )
        .expect("fixture generation receipt");
        let receipt_digest = format!(
            "sha256:{}",
            sha256_file(&receipt_path).expect("fixture receipt digest")
        );
        let final_generation = final_generation.unwrap_or(source_generation);
        write_json(
            &cycle_path,
            &json!({
                "schema": DEVELOPMENT_CYCLE_V1_SCHEMA,
                "cycle_id": cycle_id,
                "source_generation": source_generation,
                "final_source_generation": final_generation,
                "source_generation_stale": source_generation_stale,
                "status": if accepted { "done" } else { "blocked" },
                "verdict": if accepted { "pass" } else { "blocked" },
                "blocked": !accepted,
                "blocking_reason": if accepted { "not_applicable" } else if source_generation_stale { "STALE_SOURCE_GENERATION" } else { "FIXTURE_BLOCKED" },
                "acceptance_eligible": accepted,
                "release_proof": false,
                "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
                "parent_closeout_accepted": accepted,
                "phases": [{
                    "phase": "generation_preparation",
                    "status": "passed",
                    "artifact": {
                        "path": path_str(&receipt_path),
                        "exists": true,
                        "digest": receipt_digest,
                    },
                    "source_generation": source_generation,
                    "source_generation_matches": true,
                    "blocking_reason": "not_applicable",
                    "release_proof": false,
                    "acceptance_eligible": true,
                }],
            }),
        )
        .expect("fixture development cycle");
        PriorCycleFixture {
            cycle_id: cycle_id.to_string(),
            source_generation: source_generation.to_string(),
            receipt_bytes: fs::read(&receipt_path).expect("receipt bytes"),
            cycle_bytes: fs::read(&cycle_path).expect("cycle bytes"),
        }
    }

    fn publish_fixture_snapshot(artifact_dir: &Path, fixture: &PriorCycleFixture) {
        let snapshot_dir = artifact_dir.join("cycles").join(&fixture.cycle_id);
        fs::create_dir_all(&snapshot_dir).expect("snapshot dir");
        let cycle_path = snapshot_dir.join("development-cycle.json");
        let receipt_path = snapshot_dir.join("generation-preparation.json");
        fs::write(&cycle_path, &fixture.cycle_bytes).expect("snapshot cycle");
        fs::write(&receipt_path, &fixture.receipt_bytes).expect("snapshot receipt");
        let cycle_digest = format!("sha256:{}", sha256_file(&cycle_path).expect("cycle digest"));
        let receipt_digest = format!(
            "sha256:{}",
            sha256_file(&receipt_path).expect("receipt digest")
        );
        let observed_total_bytes = fixture.receipt_bytes.len() + fixture.cycle_bytes.len();
        let manifest_path = snapshot_dir.join("cycle-manifest.json");
        write_json(
            &manifest_path,
            &json!({
                "schema": "kagiroi.autogenesis.development_cycle_snapshot.v1",
                "cycle_id": fixture.cycle_id,
                "source_generation": fixture.source_generation,
                "files": [
                    {"path": "generation-preparation.json", "sha256": receipt_digest, "size": fixture.receipt_bytes.len()},
                    {"path": "development-cycle.json", "sha256": cycle_digest, "size": fixture.cycle_bytes.len()},
                ],
                "file_count": 2,
                "copy_limits": {
                    "max_file_bytes": FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES,
                    "max_total_bytes": FAILED_CYCLE_ARCHIVE_MAX_TOTAL_BYTES,
                    "observed_total_bytes": observed_total_bytes,
                },
                "release_proof": false,
                "acceptance_eligible": true,
                "role": "immutable_local_development_cycle_snapshot",
                "blocking_reason": "not_applicable",
            }),
        )
        .expect("snapshot manifest");
        let manifest_digest = format!(
            "sha256:{}",
            sha256_file(&manifest_path).expect("manifest digest")
        );
        write_json(
            &artifact_dir.join("current.json"),
            &json!({
                "schema": "kagiroi.autogenesis.development_cycle_pointer.v1",
                "cycle_id": fixture.cycle_id,
                "source_generation": fixture.source_generation,
                "snapshot_path": path_str(&snapshot_dir),
                "manifest_path": path_str(&manifest_path),
                "manifest_digest": manifest_digest,
                "release_proof": false,
                "acceptance_eligible": true,
                "role": "latest_accepted_local_cycle_pointer",
                "blocking_reason": "not_applicable",
            }),
        )
        .expect("current pointer");
    }

    #[test]
    fn mutable_cycle_reset_removes_only_exact_owned_artifacts() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("gate-plan/gate-executions")).expect("gate plan dir");
        fs::create_dir_all(dir.path().join("history")).expect("history dir");
        fs::create_dir_all(dir.path().join("cycles/accepted-cycle")).expect("cycles dir");
        fs::write(dir.path().join("gate-plan/old.json"), b"old").expect("old gate");
        fs::write(dir.path().join("development-cycle.json"), b"old").expect("old cycle");
        fs::write(dir.path().join("history/sample.json"), b"history").expect("history");
        fs::write(dir.path().join("github-actions-state.json"), b"remote").expect("remote state");
        fs::write(
            dir.path().join("broker-process-exit-current.json"),
            b"diagnostic-pointer",
        )
        .expect("diagnostic pointer");
        fs::write(dir.path().join("unknown-user-artifact.bin"), b"preserve").expect("unknown");

        let report = reset_mutable_cycle_artifacts(dir.path()).expect("reset");

        assert!(!dir.path().join("gate-plan").exists());
        assert!(!dir.path().join("development-cycle.json").exists());
        assert!(dir.path().join("history/sample.json").is_file());
        assert!(dir.path().join("cycles/accepted-cycle").is_dir());
        assert!(dir.path().join("github-actions-state.json").is_file());
        assert_eq!(
            fs::read(dir.path().join("broker-process-exit-current.json"))
                .expect("preserved diagnostic pointer"),
            b"diagnostic-pointer"
        );
        assert!(dir.path().join("unknown-user-artifact.bin").is_file());
        assert!(
            report["preserved"]
                .as_array()
                .expect("preserved array")
                .iter()
                .any(|value| value == "broker-process-exit-current.json")
        );
        assert_eq!(report["unknown_paths_removed"], false);
        assert_eq!(report["acceptance_eligible"], true);
    }

    #[test]
    fn broker_accepted_snapshot_allowlist_matches_rust_mutable_cycle_contract() {
        // The bash broker's tuples were removed at the standard-entry switch;
        // the native DevelopmentCycle snapshot contract is the producer now.
        use kagiroi_broker::devcycle::snapshot;
        let broker_directories = snapshot::DIRECTORIES
            .iter()
            .map(|value| (*value).to_string())
            .collect::<BTreeSet<_>>();
        let broker_files = snapshot::FILES
            .iter()
            .map(|value| (*value).to_string())
            .collect::<BTreeSet<_>>();
        let rust_directories = MUTABLE_CYCLE_DIRECTORIES
            .iter()
            .map(|value| (*value).to_string())
            .collect::<BTreeSet<_>>();
        let mut rust_files = MUTABLE_CYCLE_FILES
            .iter()
            .map(|value| (*value).to_string())
            .collect::<BTreeSet<_>>();
        rust_files.insert("github-actions-state.json".to_string());
        assert_eq!(broker_directories, rust_directories);
        assert_eq!(broker_files, rust_files);
        assert_eq!(snapshot::MAX_FILE, FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES);
        assert_eq!(snapshot::MAX_TOTAL, FAILED_CYCLE_ARCHIVE_MAX_TOTAL_BYTES);
    }

    #[test]
    fn failed_cycle_archive_distinguishes_empty_from_partial_prior_state() {
        let empty = development_cycle_tempdir("failed-cycle-empty-");
        let (report, previous) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(empty.path()).expect("empty");
        assert!(previous.is_none());
        assert_eq!(
            report["prior_cycle_disposition"]["disposition"],
            "no_prior_cycle"
        );

        let partial = development_cycle_tempdir("failed-cycle-partial-");
        write_json(
            &partial.path().join("goal-current.json"),
            &json!({"partial": true}),
        )
        .expect("partial artifact");
        let error = reset_mutable_cycle_artifacts_with_generation_snapshot(partial.path())
            .expect_err("partial prior must fail");
        assert!(
            error
                .to_string()
                .contains("PRIOR_DEVELOPMENT_CYCLE_IDENTITY_MISSING_WITH_OWNED_ARTIFACTS")
        );
        assert!(partial.path().join("goal-current.json").is_file());
    }

    #[test]
    fn blocked_cycle_is_raw_archived_before_reset_and_preserves_unknown_state() {
        let dir = development_cycle_tempdir("failed-cycle-blocked-");
        let fixture =
            write_prior_cycle_fixture(dir.path(), "development-cycle-blocked", false, None, false);
        fs::create_dir_all(dir.path().join("gate-plan/nested-empty")).expect("empty gate dir");
        fs::write(dir.path().join("gate-plan/gate.json"), b"gate-bytes").expect("gate file");
        fs::create_dir_all(dir.path().join("history")).expect("history");
        fs::write(dir.path().join("history/keep.json"), b"history").expect("history file");
        fs::write(dir.path().join("github-actions-state.json"), b"remote").expect("remote file");
        fs::write(dir.path().join("unknown.bin"), b"unknown").expect("unknown file");
        let preserved = [
            (
                "history/keep.json",
                sha256_file(&dir.path().join("history/keep.json")).unwrap(),
            ),
            (
                "github-actions-state.json",
                sha256_file(&dir.path().join("github-actions-state.json")).unwrap(),
            ),
            (
                "unknown.bin",
                sha256_file(&dir.path().join("unknown.bin")).unwrap(),
            ),
        ];

        let (report, previous) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(dir.path()).expect("archive");

        assert_eq!(
            report["prior_cycle_disposition"]["disposition"],
            "failed_cycle_archived_before_reset"
        );
        assert!(previous.is_some());
        assert!(!dir.path().join("development-cycle.json").exists());
        let archive = dir.path().join("failed-cycles/development-cycle-blocked");
        assert_eq!(
            fs::read(archive.join("generation-preparation.json")).unwrap(),
            fixture.receipt_bytes
        );
        assert_eq!(
            fs::read(archive.join("development-cycle.json")).unwrap(),
            fixture.cycle_bytes
        );
        let manifest = read_json(&archive.join("cycle-manifest.json")).expect("manifest");
        assert_eq!(manifest["acceptance_eligible"], false);
        assert_eq!(manifest["release_proof"], false);
        assert_eq!(
            manifest["role"],
            "immutable_failed_cycle_diagnostic_snapshot"
        );
        assert_eq!(manifest["original_blocking_reason"], "FIXTURE_BLOCKED");
        let manifest_paths = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap())
            .collect::<Vec<_>>();
        let mut sorted_paths = manifest_paths.clone();
        sorted_paths.sort_unstable();
        assert_eq!(manifest_paths, sorted_paths);
        for (path, digest) in preserved {
            assert_eq!(sha256_file(&dir.path().join(path)).unwrap(), digest);
        }
    }

    #[test]
    fn failed_cycle_manifest_rejects_extra_duplicate_and_tampered_entries() {
        let dir = development_cycle_tempdir("failed-cycle-manifest-negative-");
        write_prior_cycle_fixture(
            dir.path(),
            "development-cycle-manifest-negative",
            false,
            None,
            false,
        );
        reset_mutable_cycle_artifacts_with_generation_snapshot(dir.path()).expect("archive");
        let archive = dir
            .path()
            .join("failed-cycles/development-cycle-manifest-negative");
        let manifest = read_json(&archive.join("cycle-manifest.json")).expect("manifest");
        validate_immutable_manifest_files(&archive, &manifest, true).expect("valid manifest");

        fs::write(archive.join("extra.bin"), b"extra").expect("extra file");
        assert!(validate_immutable_manifest_files(&archive, &manifest, true).is_err());
        fs::remove_file(archive.join("extra.bin")).expect("remove extra");

        let mut duplicate = manifest.clone();
        let first = duplicate["files"][0].clone();
        duplicate["files"].as_array_mut().unwrap().push(first);
        duplicate["file_count"] = json!(duplicate["files"].as_array().unwrap().len());
        assert!(validate_immutable_manifest_files(&archive, &duplicate, true).is_err());

        let mut tampered = manifest.clone();
        tampered["files"][0]["sha256"] =
            json!("sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff");
        assert!(validate_immutable_manifest_files(&archive, &tampered, true).is_err());

        let mut missing_limits = manifest.clone();
        missing_limits
            .as_object_mut()
            .unwrap()
            .remove("copy_limits");
        assert!(validate_immutable_manifest_files(&archive, &missing_limits, true).is_err());

        let mut wrong_limits = manifest.clone();
        wrong_limits["copy_limits"]["max_file_bytes"] = json!(1);
        assert!(validate_immutable_manifest_files(&archive, &wrong_limits, true).is_err());
        let mut wrong_total = manifest.clone();
        wrong_total["copy_limits"]["observed_total_bytes"] = json!(0);
        assert!(validate_immutable_manifest_files(&archive, &wrong_total, true).is_err());

        let mut negative_size = manifest.clone();
        negative_size["files"][0]["size"] = json!(-1);
        assert!(validate_immutable_manifest_files(&archive, &negative_size, true).is_err());
        let mut oversized_entry = manifest.clone();
        oversized_entry["files"][0]["size"] = json!(FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES + 1);
        assert!(validate_immutable_manifest_files(&archive, &oversized_entry, true).is_err());
    }

    #[test]
    fn accepted_cycle_without_valid_publication_is_diagnostic_archived() {
        let dir = development_cycle_tempdir("failed-cycle-unpublished-");
        write_prior_cycle_fixture(
            dir.path(),
            "development-cycle-unpublished",
            true,
            None,
            false,
        );

        let (report, _) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(dir.path()).expect("archive");
        let manifest = read_json(
            &dir.path()
                .join("failed-cycles/development-cycle-unpublished/cycle-manifest.json"),
        )
        .expect("manifest");
        assert_eq!(
            manifest["blocking_reason"],
            "ACCEPTED_CYCLE_IMMUTABLE_PUBLICATION_INVALID"
        );
        assert_eq!(manifest["original_blocking_reason"], "not_applicable");
        assert_eq!(
            report["prior_cycle_disposition"]["failure_class"],
            "accepted_cycle_missing_valid_immutable_publication"
        );
    }

    #[test]
    fn valid_published_accepted_cycle_is_not_failed_archived() {
        let dir = development_cycle_tempdir("failed-cycle-published-");
        let fixture =
            write_prior_cycle_fixture(dir.path(), "development-cycle-published", true, None, false);
        publish_fixture_snapshot(dir.path(), &fixture);

        let (report, previous) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(dir.path()).expect("reset");

        assert_eq!(
            report["prior_cycle_disposition"]["disposition"],
            "accepted_immutable_snapshot_valid"
        );
        assert!(previous.is_some());
        assert!(!dir.path().join("failed-cycles").exists());
        assert!(
            dir.path()
                .join("cycles/development-cycle-published/cycle-manifest.json")
                .is_file()
        );

        let contradictory = development_cycle_tempdir("failed-cycle-contradictory-");
        let contradictory_fixture = write_prior_cycle_fixture(
            contradictory.path(),
            "development-cycle-contradictory",
            true,
            None,
            false,
        );
        publish_fixture_snapshot(contradictory.path(), &contradictory_fixture);
        let cycle_path = contradictory.path().join("development-cycle.json");
        let mut cycle = read_json(&cycle_path).unwrap();
        cycle["role"] = json!(DIAGNOSTIC_ROLE);
        write_json(&cycle_path, &cycle).unwrap();
        let (report, _) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(contradictory.path())
                .expect("contradictory accepted cycle should archive, not adopt");
        assert_eq!(
            report["prior_cycle_disposition"]["disposition"],
            "failed_cycle_archived_before_reset"
        );
        assert_eq!(
            report["prior_cycle_disposition"]["blocking_reason"],
            "PRIOR_CYCLE_TERMINAL_POSTURE_INVALID"
        );

        let legacy = development_cycle_tempdir("failed-cycle-legacy-capless-");
        let legacy_fixture = write_prior_cycle_fixture(
            legacy.path(),
            "development-cycle-legacy-capless",
            true,
            None,
            false,
        );
        publish_fixture_snapshot(legacy.path(), &legacy_fixture);
        let legacy_manifest_path = legacy
            .path()
            .join("cycles/development-cycle-legacy-capless/cycle-manifest.json");
        let mut legacy_manifest = read_json(&legacy_manifest_path).unwrap();
        legacy_manifest
            .as_object_mut()
            .unwrap()
            .remove("copy_limits");
        write_json(&legacy_manifest_path, &legacy_manifest).unwrap();
        let mut legacy_pointer = read_json(&legacy.path().join("current.json")).unwrap();
        legacy_pointer["manifest_digest"] = json!(format!(
            "sha256:{}",
            sha256_file(&legacy_manifest_path).unwrap()
        ));
        write_json(&legacy.path().join("current.json"), &legacy_pointer).unwrap();
        let (legacy_report, _) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(legacy.path())
                .expect("capless legacy snapshot should migrate to diagnostic archive");
        assert_eq!(
            legacy_report["prior_cycle_disposition"]["blocking_reason"],
            "ACCEPTED_CYCLE_IMMUTABLE_PUBLICATION_INVALID"
        );
    }

    #[test]
    fn stale_generation_cycle_archives_but_cannot_seed_generation_reuse() {
        let dir = development_cycle_tempdir("failed-cycle-stale-");
        write_prior_cycle_fixture(
            dir.path(),
            "development-cycle-stale",
            false,
            Some("sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"),
            true,
        );

        let (report, previous) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(dir.path()).expect("archive");
        assert!(previous.is_none());
        assert_eq!(report["generation_reuse_snapshot_available"], false);
        let manifest = read_json(
            &dir.path()
                .join("failed-cycles/development-cycle-stale/cycle-manifest.json"),
        )
        .expect("manifest");
        assert_eq!(manifest["source_generation_stale"], true);
        assert_eq!(
            manifest["final_source_generation"],
            "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
        );
    }

    #[test]
    fn malformed_generation_receipt_is_archived_without_blocking_retry() {
        let dir = development_cycle_tempdir("failed-cycle-malformed-receipt-");
        write_prior_cycle_fixture(
            dir.path(),
            "development-cycle-malformed-receipt",
            false,
            None,
            false,
        );
        fs::write(
            dir.path().join("generation-preparation.json"),
            b"{malformed",
        )
        .expect("malformed receipt");

        let (report, previous) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(dir.path()).expect("archive");
        assert!(previous.is_none());
        assert_eq!(report["generation_reuse_snapshot_available"], false);
        assert!(
            dir.path()
                .join(
                    "failed-cycles/development-cycle-malformed-receipt/generation-preparation.json"
                )
                .is_file()
        );
    }

    #[test]
    fn broker_owned_abort_archives_mixed_preparation_without_generation_reuse() {
        let write_mixed_abort = |artifact_dir: &Path, cycle_id: &str, bind_parent: bool| {
            write_prior_cycle_fixture(artifact_dir, cycle_id, false, None, false);
            let cycle_path = artifact_dir.join("development-cycle.json");
            let mut cycle = read_json(&cycle_path).expect("fixture cycle");
            let broker_generation =
                "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
            cycle["source_generation"] = json!(broker_generation);
            let cycle_object = cycle.as_object_mut().expect("cycle object");
            cycle_object.remove("final_source_generation");
            cycle_object.remove("source_generation_stale");
            cycle_object.remove("phases");
            let terminal = json!({
                "schema": "kagiroi.autogenesis.development_cycle_terminal.v1",
                "event": "DevelopmentCycleAborted",
                "emitted_at_unix_ms": 1,
                "measurement_owner": "BuildFlightBrokerV1",
                "release_proof": false,
            });
            cycle["structured_terminal_event"] = terminal.clone();
            cycle["blocking_reason"] = json!("DEVELOPMENT_CYCLE_ARTIFACT_MISSING_OR_MALFORMED");
            if bind_parent {
                let observation_path = artifact_dir.join("broker-process-exit-observation.json");
                write_json(
                    &observation_path,
                    &json!({
                        "schema": "kagiroi.build_flight_broker.development_cycle_process_exit.v1",
                        "cycle_id": cycle_id,
                        "source_generation": broker_generation,
                        "terminal_event": terminal,
                        "process_exit_at_unix_ms": 2,
                        "terminal_to_process_exit_ms": 1,
                        "status": "awaiting_review",
                        "verdict": "blocked",
                        "blocked": true,
                        "blocking_reason": "DEVELOPMENT_CYCLE_ARTIFACT_MISSING_OR_MALFORMED",
                        "first_parent_failure": "DEVELOPMENT_CYCLE_ARTIFACT_MISSING_OR_MALFORMED",
                        "failures": ["DEVELOPMENT_CYCLE_ARTIFACT_MISSING_OR_MALFORMED"],
                        "child_blocking_reason": "BROKER_OBSERVED_DEVELOPMENT_CYCLE_ABORT_BEFORE_CLOSEOUT",
                        "child_blocking_reason_preserved": false,
                        "wrapper_exit_code": 78,
                        "goal_closeout_eligible": false,
                        "acceptance_eligible": false,
                        "release_proof": false,
                        "role": DIAGNOSTIC_ROLE,
                    }),
                )
                .expect("broker observation");
                let observation_digest = format!(
                    "sha256:{}",
                    sha256_file(&observation_path).expect("observation digest")
                );
                cycle["broker_parent_observation"] = json!({
                    "path": path_str(&observation_path),
                    "exists": true,
                    "physical_path_exists": true,
                    "current_cycle_identity_matches": true,
                    "digest": observation_digest,
                });
            }
            write_json(&cycle_path, &cycle).expect("mixed abort cycle");
        };

        let broker_owned = development_cycle_tempdir("failed-cycle-broker-abort-");
        write_mixed_abort(broker_owned.path(), "broker-owned-abort", true);
        let (report, previous) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(broker_owned.path())
                .expect("broker-owned abort must archive");
        assert!(previous.is_none());
        assert_eq!(report["generation_reuse_snapshot_available"], false);
        assert_eq!(
            report["prior_cycle_disposition"]["disposition"],
            "failed_cycle_archived_before_reset"
        );
        assert!(
            broker_owned
                .path()
                .join("failed-cycles/broker-owned-abort/development-cycle.json")
                .is_file()
        );
        assert!(
            broker_owned
                .path()
                .join("failed-cycles/broker-owned-abort/generation-preparation.json")
                .is_file()
        );
        assert!(!broker_owned.path().join("development-cycle.json").exists());

        let assert_mixed_rejected = |artifact_dir: &Path, label: &str| {
            let error = reset_mutable_cycle_artifacts_with_generation_snapshot(artifact_dir)
                .expect_err(label);
            assert!(
                error
                    .to_string()
                    .contains("PRIOR_BROKER_ABORT_BINDING_INVALID"),
                "{label}: {error:#}"
            );
            assert!(artifact_dir.join("development-cycle.json").is_file());
        };

        // Matching source bytes do not establish which interrupted cycle
        // produced the preparation. Neither valid nor tampered aborts may reuse it.
        for same_source in [false, true] {
            for (field, replacement) in [
                ("valid", Value::Null),
                (
                    "child_blocking_reason",
                    json!("DEVELOPMENT_CYCLE_ARTIFACT_MISSING_OR_MALFORMED"),
                ),
                ("first_parent_failure", json!("ANOTHER_PARENT_FAILURE")),
                ("blocking_reason", json!("ANOTHER_EFFECTIVE_FAILURE")),
                ("failures", json!(["ANOTHER_PARENT_FAILURE"])),
                ("child_blocking_reason_preserved", json!(true)),
                ("wrapper_exit_code", json!(0)),
                ("source_generation", json!("sha256:wrong-source")),
                ("terminal_to_process_exit_ms", json!(0)),
                ("digest", json!("sha256:wrong-digest")),
            ] {
                let dir = development_cycle_tempdir("failed-cycle-abort-context-");
                write_mixed_abort(dir.path(), "abort-context", true);
                let cycle_path = dir.path().join("development-cycle.json");
                let observation_path = dir.path().join("broker-process-exit-observation.json");
                let mut cycle = read_json(&cycle_path).expect("cycle");
                if same_source {
                    let path = dir.path().join("generation-preparation.json");
                    let mut preparation = read_json(&path).expect("preparation");
                    preparation["post_source_generation"] = cycle["source_generation"].clone();
                    write_json(&path, &preparation).expect("same-source preparation");
                }
                if field != "valid" {
                    let mut observation = read_json(&observation_path).expect("observation");
                    observation[field] = replacement;
                    write_json(&observation_path, &observation).expect("mutated observation");
                    cycle["broker_parent_observation"]["digest"] = if field == "digest" {
                        json!("sha256:wrong-digest")
                    } else {
                        json!(format!(
                            "sha256:{}",
                            sha256_file(&observation_path).expect("rehashed observation")
                        ))
                    };
                    write_json(&cycle_path, &cycle).expect("coherently rebound cycle");
                }
                let before = MUTABLE_CYCLE_FILES
                    .iter()
                    .filter_map(|name| {
                        fs::read(dir.path().join(name))
                            .ok()
                            .map(|bytes| (name, bytes))
                    })
                    .collect::<Vec<_>>();
                let result = reset_mutable_cycle_artifacts_with_generation_snapshot(dir.path());
                if field == "valid" {
                    let (report, previous) = result.expect("archive-only abort");
                    assert!(previous.is_none());
                    assert_eq!(report["generation_reuse_snapshot_available"], false);
                    assert_eq!(
                        report["prior_cycle_disposition"]["acceptance_eligible"],
                        false
                    );
                } else {
                    assert!(
                        result
                            .expect_err(field)
                            .to_string()
                            .contains("PRIOR_BROKER_ABORT_BINDING_INVALID")
                    );
                    for (name, bytes) in before {
                        assert_eq!(fs::read(dir.path().join(name)).expect("preserved"), bytes);
                    }
                }
            }
        }

        let self_report_only = development_cycle_tempdir("failed-cycle-self-report-abort-");
        write_mixed_abort(self_report_only.path(), "self-report-abort", false);
        assert_mixed_rejected(
            self_report_only.path(),
            "self-reported broker owner without observation binding must reject",
        );

        for (label, invalid_final_generation) in
            [("null-final", Value::Null), ("typed-final", json!(7))]
        {
            let invalid = development_cycle_tempdir(&format!("failed-cycle-{label}-"));
            write_mixed_abort(invalid.path(), label, true);
            let cycle_path = invalid.path().join("development-cycle.json");
            let mut cycle = read_json(&cycle_path).expect("invalid fixture cycle");
            cycle["final_source_generation"] = invalid_final_generation;
            write_json(&cycle_path, &cycle).expect("invalid final generation fixture");
            assert_mixed_rejected(
                invalid.path(),
                "present null or wrong-type final generation must reject",
            );
        }

        let tampered = development_cycle_tempdir("failed-cycle-tampered-observation-");
        write_mixed_abort(tampered.path(), "tampered-observation", true);
        let observation_path = tampered.path().join("broker-process-exit-observation.json");
        let mut observation = read_json(&observation_path).expect("observation fixture");
        observation["wrapper_exit_code"] = json!(0);
        write_json(&observation_path, &observation).expect("tampered observation");
        assert_mixed_rejected(
            tampered.path(),
            "tampered parent observation digest must reject",
        );
    }

    #[test]
    fn archive_collision_temp_residue_unsafe_id_and_mixed_source_preserve_originals() {
        let collision = development_cycle_tempdir("failed-cycle-collision-");
        write_prior_cycle_fixture(
            collision.path(),
            "development-cycle-collision",
            false,
            None,
            false,
        );
        fs::create_dir_all(
            collision
                .path()
                .join("failed-cycles/development-cycle-collision"),
        )
        .expect("collision");
        assert!(reset_mutable_cycle_artifacts_with_generation_snapshot(collision.path()).is_err());
        assert!(collision.path().join("development-cycle.json").is_file());

        let residue = development_cycle_tempdir("failed-cycle-residue-");
        write_prior_cycle_fixture(
            residue.path(),
            "development-cycle-residue",
            false,
            None,
            false,
        );
        fs::create_dir_all(
            residue
                .path()
                .join("failed-cycles/.development-cycle-residue.crash.tmp"),
        )
        .expect("temp residue");
        let error = reset_mutable_cycle_artifacts_with_generation_snapshot(residue.path())
            .expect_err("residue must block");
        assert!(
            error
                .to_string()
                .contains("FAILED_CYCLE_ARCHIVE_TEMP_RESIDUE")
        );
        assert!(residue.path().join("development-cycle.json").is_file());

        let unsafe_id = development_cycle_tempdir("failed-cycle-unsafe-id-");
        write_prior_cycle_fixture(unsafe_id.path(), "../escape", false, None, false);
        let error = reset_mutable_cycle_artifacts_with_generation_snapshot(unsafe_id.path())
            .expect_err("unsafe id must block");
        assert!(
            error
                .to_string()
                .contains("PRIOR_DEVELOPMENT_CYCLE_ID_UNSAFE")
        );
        assert!(unsafe_id.path().join("development-cycle.json").is_file());

        let mixed = development_cycle_tempdir("failed-cycle-mixed-");
        write_prior_cycle_fixture(
            mixed.path(),
            "development-cycle-mixed",
            false,
            Some("sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"),
            false,
        );
        let error = reset_mutable_cycle_artifacts_with_generation_snapshot(mixed.path())
            .expect_err("mixed source must block");
        assert!(
            error
                .to_string()
                .contains("PRIOR_DEVELOPMENT_CYCLE_MIXED_SOURCE_GENERATION")
        );
        assert!(mixed.path().join("development-cycle.json").is_file());
    }

    #[test]
    fn outer_cycle_does_not_overwrite_prior_evidence_when_archive_boundary_fails() {
        let dir = development_cycle_tempdir("failed-cycle-outer-collision-");
        write_prior_cycle_fixture(
            dir.path(),
            "development-cycle-outer-collision",
            false,
            None,
            false,
        );
        write_json(
            &dir.path().join("artifact-lifecycle-closeout.json"),
            &json!({"prior": "cleanup"}),
        )
        .expect("prior cleanup");
        write_json(
            &dir.path().join("review-decision.json"),
            &json!({"prior": "review"}),
        )
        .expect("prior review");
        write_json(
            &dir.path().join("artifact-hashes.json"),
            &json!({"prior": "hashes"}),
        )
        .expect("prior hashes");
        fs::create_dir_all(
            dir.path()
                .join("failed-cycles/development-cycle-outer-collision"),
        )
        .expect("collision");
        let before = MUTABLE_CYCLE_FILES
            .iter()
            .filter_map(|name| {
                let path = dir.path().join(name);
                path.is_file()
                    .then(|| ((*name).to_string(), fs::read(path).expect("prior bytes")))
            })
            .collect::<BTreeMap<_, _>>();
        let args = DevelopmentCycleArgs {
            changed: true,
            base: "HEAD".to_string(),
            goal: PathBuf::from("docs/goal.md"),
            artifact_dir: dir.path().to_path_buf(),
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

        let context =
            development_cycle_broker_context(|_| Some(format!("sha256:{}", "a".repeat(64))))
                .expect("test broker context");
        assert!(run_development_cycle_with_context(&args, &context).is_err());
        let after = MUTABLE_CYCLE_FILES
            .iter()
            .filter_map(|name| {
                let path = dir.path().join(name);
                path.is_file()
                    .then(|| ((*name).to_string(), fs::read(path).expect("prior bytes")))
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(after, before);
    }

    #[cfg(unix)]
    #[test]
    fn archive_rejects_source_destination_parent_symlinks_and_special_files() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        let source_symlink = development_cycle_tempdir("failed-cycle-source-symlink-");
        write_prior_cycle_fixture(
            source_symlink.path(),
            "development-cycle-source-symlink",
            false,
            None,
            false,
        );
        symlink(
            source_symlink.path().join("development-cycle.json"),
            source_symlink.path().join("review-decision.json"),
        )
        .expect("source symlink");
        assert!(
            reset_mutable_cycle_artifacts_with_generation_snapshot(source_symlink.path()).is_err()
        );
        assert!(
            source_symlink
                .path()
                .join("development-cycle.json")
                .is_file()
        );

        let special = development_cycle_tempdir("failed-cycle-special-");
        write_prior_cycle_fixture(
            special.path(),
            "development-cycle-special",
            false,
            None,
            false,
        );
        let fifo = special.path().join("review-decision.json");
        let fifo_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).expect("fifo path");
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        assert!(reset_mutable_cycle_artifacts_with_generation_snapshot(special.path()).is_err());
        assert!(special.path().join("development-cycle.json").is_file());

        let destination = development_cycle_tempdir("failed-cycle-destination-symlink-");
        write_prior_cycle_fixture(
            destination.path(),
            "development-cycle-destination-symlink",
            false,
            None,
            false,
        );
        let external = development_cycle_tempdir("failed-cycle-external-");
        symlink(external.path(), destination.path().join("failed-cycles"))
            .expect("destination symlink");
        assert!(
            reset_mutable_cycle_artifacts_with_generation_snapshot(destination.path()).is_err()
        );
        assert!(destination.path().join("development-cycle.json").is_file());

        let parent = development_cycle_tempdir("failed-cycle-parent-symlink-");
        let real = parent.path().join("real/artifact");
        fs::create_dir_all(&real).expect("real artifact root");
        write_prior_cycle_fixture(
            &real,
            "development-cycle-parent-symlink",
            false,
            None,
            false,
        );
        symlink(parent.path().join("real"), parent.path().join("alias")).expect("parent alias");
        assert!(
            reset_mutable_cycle_artifacts_with_generation_snapshot(
                &parent.path().join("alias/artifact")
            )
            .is_err()
        );
        assert!(real.join("development-cycle.json").is_file());
    }

    #[test]
    fn archive_rejects_oversized_owned_file_before_reset() {
        let dir = development_cycle_tempdir("failed-cycle-oversized-");
        write_prior_cycle_fixture(
            dir.path(),
            "development-cycle-oversized",
            false,
            None,
            false,
        );
        let oversized = fs::File::create(dir.path().join("runtime-env-no-rebuild.log"))
            .expect("oversized file");
        oversized
            .set_len(FAILED_CYCLE_ARCHIVE_MAX_FILE_BYTES + 1)
            .expect("sparse oversized file");
        let error = reset_mutable_cycle_artifacts_with_generation_snapshot(dir.path())
            .expect_err("oversized archive must block");
        assert!(
            error
                .to_string()
                .contains("FAILED_CYCLE_ARCHIVE_FILE_SIZE_LIMIT_EXCEEDED")
        );
        assert!(dir.path().join("development-cycle.json").is_file());
    }

    #[test]
    fn generation_preparation_snapshot_survives_reset_for_digest_bound_reuse() {
        let dir = development_cycle_tempdir("generation-reuse-");
        let receipt_path = dir.path().join("generation-preparation.json");
        let cycle_path = dir.path().join("development-cycle.json");
        let source_generation =
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let outputs = vec![
            json!({
                "path": "docs/reference/traceability/doc-index.generated.yaml",
                "exists": true,
                "digest": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            }),
            json!({
                "path": "docs/reference/traceability/traceability-matrix.md",
                "exists": true,
                "digest": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            }),
        ];
        let valid_receipt = json!({
            "schema": "kagiroi.autogenesis.generation_preparation.v1",
            "base": "HEAD",
            "docs_changed": true,
            "generator": "doc_governance::docgen_doc_index",
            "acceptance_eligible": true,
            "release_proof": false,
            "role": "fast_path_structured_receipt",
            "blocking_reason": "not_applicable",
            "post_source_generation": source_generation,
            "outputs": outputs,
        });
        write_json(&receipt_path, &valid_receipt).expect("generation preparation receipt");
        let receipt_digest = format!(
            "sha256:{}",
            sha256_file(&receipt_path).expect("receipt digest")
        );
        write_json(
            &cycle_path,
            &json!({
                "schema": DEVELOPMENT_CYCLE_V1_SCHEMA,
                "cycle_id": "development-cycle-prior",
                "source_generation": source_generation,
                "final_source_generation": source_generation,
                "source_generation_stale": false,
                "release_proof": false,
                "phases": [{
                    "phase": "generation_preparation",
                    "status": "passed",
                    "artifact": {
                        "path": path_str(&receipt_path),
                        "exists": true,
                        "digest": receipt_digest,
                    },
                    "source_generation": source_generation,
                    "source_generation_matches": true,
                    "blocking_reason": "not_applicable",
                    "release_proof": false,
                    "acceptance_eligible": true,
                }],
            }),
        )
        .expect("development cycle receipt");

        let complete = read_json(&cycle_path).expect("complete prior cycle");
        for field in ["final_source_generation", "source_generation_stale"] {
            for replacement in [None, Some(Value::Null), Some(json!(7))] {
                let mut incomplete = complete.clone();
                match replacement {
                    Some(value) => incomplete[field] = value,
                    None => {
                        incomplete.as_object_mut().expect("object").remove(field);
                    }
                }
                assert!(
                    !validate_prior_cycle_source_consistency(
                        dir.path(),
                        &incomplete,
                        source_generation,
                    )
                    .expect("unknown closeout can be archived but cannot be reused")
                );
            }
        }

        let (_report, previous) =
            reset_mutable_cycle_artifacts_with_generation_snapshot(dir.path()).expect("reset");

        assert!(!receipt_path.exists());
        assert!(!cycle_path.exists());
        assert!(generation_preparation_receipt_reusable(
            previous.as_ref(),
            "HEAD",
            source_generation,
            &outputs,
        ));

        let invalid_scalar_fields = [
            (
                "schema",
                json!("kagiroi.autogenesis.generation_preparation.v0"),
            ),
            ("base", json!("origin/main")),
            ("generator", json!("user_supplied")),
            ("role", json!(DIAGNOSTIC_ROLE)),
            ("release_proof", json!(true)),
            ("acceptance_eligible", json!(false)),
            (
                "blocking_reason",
                json!("GENERATED_DOC_USER_OWNED_CHANGES_PRESENT"),
            ),
            (
                "post_source_generation",
                json!("sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"),
            ),
        ];
        for (field, invalid_value) in invalid_scalar_fields {
            let mut invalid_snapshot = previous.clone().expect("snapshot");
            invalid_snapshot.receipt[field] = invalid_value;
            assert!(
                !generation_preparation_receipt_reusable(
                    Some(&invalid_snapshot),
                    "HEAD",
                    source_generation,
                    &outputs,
                ),
                "accepted invalid prior receipt field {field}"
            );
        }

        let mut arbitrary_dirty_outputs = outputs.clone();
        arbitrary_dirty_outputs[0]["digest"] =
            json!("sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd");
        assert!(!generation_preparation_receipt_reusable(
            previous.as_ref(),
            "HEAD",
            source_generation,
            &arbitrary_dirty_outputs,
        ));

        let mut missing_output_snapshot = previous.clone().expect("snapshot");
        missing_output_snapshot.receipt["outputs"]
            .as_array_mut()
            .expect("outputs")
            .pop();
        assert!(!generation_preparation_receipt_reusable(
            Some(&missing_output_snapshot),
            "HEAD",
            source_generation,
            &outputs,
        ));

        let invalid_cycle_fields = [
            ("status", json!("blocked")),
            ("blocking_reason", json!("GENERATION_PREPARATION_BLOCKED")),
            ("source_generation_matches", json!(false)),
        ];
        for (field, invalid_value) in invalid_cycle_fields {
            let mut invalid_snapshot = previous.clone().expect("snapshot");
            invalid_snapshot.cycle["phases"][0][field] = invalid_value;
            assert!(
                !generation_preparation_receipt_reusable(
                    Some(&invalid_snapshot),
                    "HEAD",
                    source_generation,
                    &outputs,
                ),
                "accepted invalid prior cycle phase field {field}"
            );
        }
        let invalid_cycle_scalar_fields = [
            ("schema", json!("kagiroi.autogenesis.development_cycle.v0")),
            (
                "source_generation",
                json!("sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"),
            ),
            ("release_proof", json!(true)),
            ("cycle_id", json!("")),
        ];
        for (field, invalid_value) in invalid_cycle_scalar_fields {
            let mut invalid_snapshot = previous.clone().expect("snapshot");
            invalid_snapshot.cycle[field] = invalid_value;
            assert!(
                !generation_preparation_receipt_reusable(
                    Some(&invalid_snapshot),
                    "HEAD",
                    source_generation,
                    &outputs,
                ),
                "accepted invalid prior cycle field {field}"
            );
        }
        let mut duplicate_phase = previous.clone().expect("snapshot");
        let phase = duplicate_phase.cycle["phases"][0].clone();
        duplicate_phase.cycle["phases"]
            .as_array_mut()
            .expect("phases")
            .push(phase);
        assert!(!generation_preparation_receipt_reusable(
            Some(&duplicate_phase),
            "HEAD",
            source_generation,
            &outputs,
        ));
        let mut missing_phase = previous.clone().expect("snapshot");
        missing_phase.cycle["phases"] = json!([]);
        assert!(!generation_preparation_receipt_reusable(
            Some(&missing_phase),
            "HEAD",
            source_generation,
            &outputs,
        ));
        let mut wrong_phase_digest = previous.clone().expect("snapshot");
        wrong_phase_digest.cycle["phases"][0]["artifact"]["digest"] =
            json!("sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff");
        assert!(!generation_preparation_receipt_reusable(
            Some(&wrong_phase_digest),
            "HEAD",
            source_generation,
            &outputs,
        ));
        let mut wrong_phase_path = previous.clone().expect("snapshot");
        wrong_phase_path.cycle["phases"][0]["artifact"]["path"] =
            json!("out/forged/generation-preparation.json");
        assert!(!generation_preparation_receipt_reusable(
            Some(&wrong_phase_path),
            "HEAD",
            source_generation,
            &outputs,
        ));

        let lineage = generation_preparation_lineage_value(
            previous.as_ref().expect("snapshot"),
            source_generation,
        );
        assert_eq!(lineage["acceptance_eligible"], false);
        assert_eq!(lineage["release_proof"], false);
        assert_eq!(lineage["available_after_reset"], true);
        assert_eq!(
            lineage["blocking_reason"],
            "lineage_metadata_not_acceptance"
        );
        assert_eq!(lineage["prior_receipt_digest"], receipt_digest);
        assert_eq!(lineage["prior_cycle_id"], "development-cycle-prior");
        assert_eq!(
            lineage["origin_generator"],
            "doc_governance::docgen_doc_index"
        );
        assert_eq!(lineage["durable_copy"], true);

        let durable_receipt_path = previous.as_ref().expect("snapshot").receipt_path.clone();
        fs::write(&durable_receipt_path, b"{}\n").expect("tamper durable receipt");
        assert!(!generation_preparation_receipt_reusable(
            previous.as_ref(),
            "HEAD",
            source_generation,
            &outputs,
        ));
    }
}
