use super::failed_archive::{
    GenerationPreparationSnapshot, generation_preparation_lineage_value,
    generation_preparation_receipt_reusable,
};
use super::*;
use std::collections::BTreeSet;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

const GENERATED_DOC_CURRENTNESS_SCHEMA: &str =
    "kagiroi.autogenesis.generated_docs_staged_currentness.v1";
const GENERATED_DOC_MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
struct StableGeneratedDoc {
    digest: String,
    size: u64,
    mode: u32,
}

fn stable_generated_doc(path: &Path) -> Result<StableGeneratedDoc> {
    let before = fs::symlink_metadata(path)
        .with_context(|| format!("lstat generated documentation {}", path.display()))?;
    if !before.file_type().is_file() || before.len() > GENERATED_DOC_MAX_BYTES {
        bail!("GENERATED_DOC_REGULAR_FILE_REQUIRED:{}", path.display());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options
        .open(path)
        .with_context(|| format!("open generated documentation {}", path.display()))?;
    let opened = file
        .metadata()
        .with_context(|| format!("fstat generated documentation {}", path.display()))?;
    if !opened.file_type().is_file() || !generated_doc_same_identity(&before, &opened) {
        bail!("GENERATED_DOC_IDENTITY_CHANGED:{}", path.display());
    }
    let mut digest = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 1024 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("read generated documentation {}", path.display()))?;
        if read == 0 {
            break;
        }
        size = size.saturating_add(read as u64);
        if size > GENERATED_DOC_MAX_BYTES {
            bail!("GENERATED_DOC_SIZE_LIMIT_EXCEEDED:{}", path.display());
        }
        digest.update(&buffer[..read]);
    }
    let closed = file.metadata().with_context(|| {
        format!(
            "fstat generated documentation after read {}",
            path.display()
        )
    })?;
    let after = fs::symlink_metadata(path)
        .with_context(|| format!("relstat generated documentation {}", path.display()))?;
    if size != opened.len()
        || !generated_doc_same_version(&opened, &closed)
        || !generated_doc_same_version(&closed, &after)
    {
        bail!("GENERATED_DOC_CHANGED_DURING_READ:{}", path.display());
    }
    Ok(StableGeneratedDoc {
        digest: format!("sha256:{:x}", digest.finalize()),
        size,
        mode: generated_doc_mode(&opened),
    })
}

fn generated_doc_same_identity(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        left.dev() == right.dev() && left.ino() == right.ino()
    }
    #[cfg(not(unix))]
    {
        left.len() == right.len()
    }
}

fn generated_doc_same_version(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        generated_doc_same_identity(left, right)
            && left.len() == right.len()
            && left.mtime() == right.mtime()
            && left.mtime_nsec() == right.mtime_nsec()
            && left.mode() == right.mode()
    }
    #[cfg(not(unix))]
    {
        left.len() == right.len()
            && left.modified().ok() == right.modified().ok()
            && left.permissions().readonly() == right.permissions().readonly()
    }
}

fn generated_doc_mode(metadata: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        metadata.mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        u32::from(metadata.permissions().readonly())
    }
}

fn strict_generated_doc_digest_evidence(path: &Path) -> Result<Value> {
    let file = stable_generated_doc(path)?;
    Ok(json!({
        "path": path_str(path),
        "exists": true,
        "digest": file.digest,
    }))
}

fn generated_doc_directory_names(path: &Path) -> Result<BTreeSet<std::ffi::OsString>> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("lstat staged generated-doc directory {}", path.display()))?;
    if !metadata.file_type().is_dir() {
        bail!("GENERATED_DOC_STAGED_DIRECTORY_REQUIRED:{}", path.display());
    }
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(path)
        .with_context(|| format!("read staged generated-doc directory {}", path.display()))?
    {
        names.insert(
            entry
                .with_context(|| format!("read staged generated-doc entry in {}", path.display()))?
                .file_name(),
        );
    }
    Ok(names)
}

fn run_isolated_docgen(staged_dir: &Path) -> Result<()> {
    let staged_index = staged_dir.join(
        Path::new(crate::cmd::doc_governance::DEFAULT_DOC_INDEX_PATH)
            .file_name()
            .context("default document index path has no basename")?,
    );
    let staged_matrix = staged_dir.join(
        Path::new(crate::cmd::doc_governance::DEFAULT_TRACEABILITY_MATRIX_PATH)
            .file_name()
            .context("default traceability matrix path has no basename")?,
    );
    crate::cmd::doc_governance::docgen_doc_index(&staged_index, &staged_matrix)
}

fn staged_generated_docs_currentness_attestation(
    canonical_paths: &[PathBuf],
    staged_dir: &Path,
    source_generation_before: &str,
    source_generation_after: &str,
) -> Value {
    if source_generation_before != source_generation_after {
        return staged_generated_docs_blocked_attestation(
            source_generation_before,
            source_generation_after,
            "GENERATED_DOC_STAGED_SOURCE_DRIFT",
            None,
            Vec::new(),
        );
    }
    if canonical_paths.len() != 5 {
        return staged_generated_docs_blocked_attestation(
            source_generation_before,
            source_generation_after,
            "GENERATED_DOC_OUTPUT_SET_INVALID",
            Some(format!(
                "expected 5 canonical outputs, got {}",
                canonical_paths.len()
            )),
            Vec::new(),
        );
    }
    let expected_names = canonical_paths
        .iter()
        .filter_map(|path| path.file_name().map(|name| name.to_os_string()))
        .collect::<BTreeSet<_>>();
    let staged_directory_before = match fs::symlink_metadata(staged_dir) {
        Ok(metadata) if metadata.file_type().is_dir() => metadata,
        Ok(_) => {
            return staged_generated_docs_blocked_attestation(
                source_generation_before,
                source_generation_after,
                "GENERATED_DOC_STAGED_OUTPUT_INVALID",
                Some("staged output root is not a real directory".to_string()),
                Vec::new(),
            );
        }
        Err(error) => {
            return staged_generated_docs_blocked_attestation(
                source_generation_before,
                source_generation_after,
                "GENERATED_DOC_STAGED_OUTPUT_INVALID",
                Some(error.to_string()),
                Vec::new(),
            );
        }
    };
    let staged_names = match generated_doc_directory_names(staged_dir) {
        Ok(names) => names,
        Err(error) => {
            return staged_generated_docs_blocked_attestation(
                source_generation_before,
                source_generation_after,
                "GENERATED_DOC_STAGED_OUTPUT_INVALID",
                Some(error.to_string()),
                Vec::new(),
            );
        }
    };
    if expected_names.len() != 5 || staged_names != expected_names {
        return staged_generated_docs_blocked_attestation(
            source_generation_before,
            source_generation_after,
            "GENERATED_DOC_STAGED_OUTPUT_SET_MISMATCH",
            Some(format!(
                "expected={:?}; observed={:?}",
                expected_names, staged_names
            )),
            Vec::new(),
        );
    }

    let mut outputs = Vec::with_capacity(5);
    for canonical_path in canonical_paths {
        let Some(name) = canonical_path.file_name() else {
            return staged_generated_docs_blocked_attestation(
                source_generation_before,
                source_generation_after,
                "GENERATED_DOC_OUTPUT_SET_INVALID",
                Some(format!(
                    "missing canonical basename: {}",
                    canonical_path.display()
                )),
                outputs,
            );
        };
        let staged_path = staged_dir.join(name);
        let canonical = match stable_generated_doc(canonical_path) {
            Ok(file) => file,
            Err(error) => {
                return staged_generated_docs_blocked_attestation(
                    source_generation_before,
                    source_generation_after,
                    "GENERATED_DOC_CANONICAL_OUTPUT_INVALID",
                    Some(error.to_string()),
                    outputs,
                );
            }
        };
        let staged = match stable_generated_doc(&staged_path) {
            Ok(file) => file,
            Err(error) => {
                return staged_generated_docs_blocked_attestation(
                    source_generation_before,
                    source_generation_after,
                    "GENERATED_DOC_STAGED_OUTPUT_INVALID",
                    Some(error.to_string()),
                    outputs,
                );
            }
        };
        let matches = canonical.digest == staged.digest && canonical.size == staged.size;
        outputs.push(json!({
            "path": path_str(canonical_path),
            "staged_name": name.to_string_lossy(),
            "canonical": {
                "regular_file": true,
                "stable": true,
                "digest": canonical.digest,
                "size": canonical.size,
                "mode": canonical.mode,
            },
            "staged": {
                "regular_file": true,
                "stable": true,
                "digest": staged.digest,
                "size": staged.size,
                "mode": staged.mode,
            },
            "matches": matches,
        }));
        if !matches {
            return staged_generated_docs_blocked_attestation(
                source_generation_before,
                source_generation_after,
                "GENERATED_DOC_STAGED_OUTPUT_MISMATCH",
                None,
                outputs,
            );
        }
    }

    let staged_names_after = match generated_doc_directory_names(staged_dir) {
        Ok(names) => names,
        Err(error) => {
            return staged_generated_docs_blocked_attestation(
                source_generation_before,
                source_generation_after,
                "GENERATED_DOC_STAGED_OUTPUT_INVALID",
                Some(error.to_string()),
                outputs,
            );
        }
    };
    let staged_directory_after = match fs::symlink_metadata(staged_dir) {
        Ok(metadata) if metadata.file_type().is_dir() => metadata,
        Ok(_) => {
            return staged_generated_docs_blocked_attestation(
                source_generation_before,
                source_generation_after,
                "GENERATED_DOC_STAGED_OUTPUT_INVALID",
                Some("staged output root changed type".to_string()),
                outputs,
            );
        }
        Err(error) => {
            return staged_generated_docs_blocked_attestation(
                source_generation_before,
                source_generation_after,
                "GENERATED_DOC_STAGED_OUTPUT_INVALID",
                Some(error.to_string()),
                outputs,
            );
        }
    };
    if staged_names_after != expected_names
        || staged_names_after != staged_names
        || !generated_doc_same_version(&staged_directory_before, &staged_directory_after)
    {
        return staged_generated_docs_blocked_attestation(
            source_generation_before,
            source_generation_after,
            "GENERATED_DOC_STAGED_OUTPUT_SET_CHANGED_DURING_ATTESTATION",
            None,
            outputs,
        );
    }

    json!({
        "schema": GENERATED_DOC_CURRENTNESS_SCHEMA,
        "complete": true,
        "attestation_scope": "content_currentness_only",
        "canonical_write_performed": false,
        "canonical_write_authorized": false,
        "mutation_authority": false,
        "ownership_authority": false,
        "expected_output_count": 5,
        "attested_output_count": outputs.len(),
        "source_generation_before": source_generation_before,
        "source_generation_after": source_generation_after,
        "source_generation_unchanged": true,
        "outputs": outputs,
        "staged_outputs_retained": false,
        "release_proof": false,
        "acceptance_eligible": true,
        "role": "fast_path_structured_receipt",
        "blocking_reason": "not_applicable",
    })
}

fn staged_generated_docs_blocked_attestation(
    source_generation_before: &str,
    source_generation_after: &str,
    blocking_reason: &str,
    error: Option<String>,
    outputs: Vec<Value>,
) -> Value {
    json!({
        "schema": GENERATED_DOC_CURRENTNESS_SCHEMA,
        "complete": false,
        "attestation_scope": "content_currentness_only",
        "canonical_write_performed": false,
        "canonical_write_authorized": false,
        "mutation_authority": false,
        "ownership_authority": false,
        "expected_output_count": 5,
        "attested_output_count": outputs.len(),
        "source_generation_before": source_generation_before,
        "source_generation_after": source_generation_after,
        "source_generation_unchanged": source_generation_before == source_generation_after,
        "outputs": outputs,
        "staged_outputs_retained": false,
        "error": error,
        "release_proof": false,
        "acceptance_eligible": false,
        "role": DIAGNOSTIC_ROLE,
        "blocking_reason": blocking_reason,
    })
}

fn staged_generation_preparation_value(
    base: &str,
    changed_paths: &[String],
    dirty_generated_paths: &[String],
    pre_source_generation: &str,
    post_source_generation: &str,
    attestation: Value,
    error: Option<String>,
) -> Value {
    let accepted = attestation
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let outputs = attestation
        .get("outputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|output| {
            Some(json!({
                "path": output.get("path")?.as_str()?,
                "exists": true,
                "digest": output.get("canonical")?.get("digest")?.as_str()?,
            }))
        })
        .collect::<Vec<_>>();
    let blocking_reason = attestation
        .get("blocking_reason")
        .and_then(Value::as_str)
        .unwrap_or("GENERATED_DOC_STAGED_ATTESTATION_INVALID")
        .to_string();
    json!({
        "schema": "kagiroi.autogenesis.generation_preparation.v1",
        "base": base,
        "docs_changed": true,
        "changed_paths": changed_paths,
        "generator": "doc_governance::docgen_doc_index",
        "execution_mode": "isolated_staged_currentness",
        "dirty_generated_paths": dirty_generated_paths,
        "pre_source_generation": pre_source_generation,
        "post_source_generation": post_source_generation,
        "authorized_generation_transition": false,
        "canonical_write_performed": false,
        "canonical_write_authorized": false,
        "mutation_authority": false,
        "ownership_authority": false,
        "outputs": outputs,
        "staged_currentness_attestation": attestation,
        "error": error,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable".to_string() } else { blocking_reason },
    })
}

fn close_generated_doc_stage(stage: kagiroi_broker::fsio::DocgenStage, mut result: Value) -> Value {
    let stage_path = path_str(stage.path());
    if let Err(error) = stage.cleanup_after_synchronous_docgen() {
        let reason = "GENERATED_DOC_STAGED_CLEANUP_UNKNOWN";
        let detail = error.to_string();
        result["acceptance_eligible"] = json!(false);
        result["role"] = json!(DIAGNOSTIC_ROLE);
        result["blocking_reason"] = json!(reason);
        result["error"] = json!(detail);
        let attestation = &mut result["staged_currentness_attestation"];
        attestation["complete"] = json!(false);
        attestation["acceptance_eligible"] = json!(false);
        attestation["role"] = json!(DIAGNOSTIC_ROLE);
        attestation["blocking_reason"] = json!(reason);
        attestation["error"] = json!(detail);
        attestation["staged_outputs_retained"] = json!(true);
        attestation["retained_stage_path"] = json!(stage_path);
    }
    result
}

pub(super) fn prepare_generated_docs_if_needed(
    base: &str,
    pre_source_generation: &str,
    previous_preparation: Option<&GenerationPreparationSnapshot>,
) -> Result<Value> {
    let changed_paths = development_cycle_changed_paths(base)?;
    let docs_changed = changed_paths.iter().any(|path| path.starts_with("docs/"));
    let generated_paths = [
        crate::cmd::doc_governance::DEFAULT_DOC_INDEX_PATH,
        crate::cmd::doc_governance::DEFAULT_TRACEABILITY_MATRIX_PATH,
        crate::cmd::doc_governance::DEFAULT_INTERFACE_GOVERNANCE_MATRIX_PATH,
        crate::cmd::doc_governance::DEFAULT_RELEASE_030_ACCEPTANCE_MATRIX_PATH,
        crate::cmd::doc_governance::DEFAULT_RELEASE_040_ACCEPTANCE_MATRIX_PATH,
    ];
    if !docs_changed {
        return Ok(json!({
            "schema": "kagiroi.autogenesis.generation_preparation.v1",
            "base": base,
            "docs_changed": false,
            "changed_paths": changed_paths,
            "generator": "not_required",
            "pre_source_generation": pre_source_generation,
            "post_source_generation": pre_source_generation,
            "release_proof": false,
            "acceptance_eligible": true,
            "role": "fast_path_structured_receipt",
            "blocking_reason": "not_applicable",
        }));
    }

    let generated_status = Command::new("git")
        .arg("status")
        .args(["--short", "--untracked-files=normal", "--"])
        .args(generated_paths)
        .output()
        .context("inspect generated documentation ownership before preparation")?;
    if !generated_status.status.success() {
        return Ok(generation_preparation_blocked_value(
            base,
            &changed_paths,
            pre_source_generation,
            "GENERATED_DOC_STATUS_FAILED",
            Vec::new(),
        ));
    }
    let dirty_generated_paths = String::from_utf8_lossy(&generated_status.stdout)
        .lines()
        .filter_map(status_porcelain_path_for_cycle)
        .collect::<Vec<_>>();
    if !dirty_generated_paths.is_empty() {
        let canonical_paths = generated_paths
            .iter()
            .map(|path| PathBuf::from(*path))
            .collect::<Vec<_>>();
        let strict_outputs = canonical_paths
            .iter()
            .map(|path| strict_generated_doc_digest_evidence(path))
            .collect::<Result<Vec<_>>>();
        let prior_matches = strict_outputs.as_ref().ok().is_some_and(|outputs| {
            generation_preparation_receipt_reusable(
                previous_preparation,
                base,
                pre_source_generation,
                outputs,
            )
        });
        if prior_matches {
            let outputs = strict_outputs.context("validated strict generated outputs missing")?;
            let reused_preparation = generation_preparation_lineage_value(
                previous_preparation
                    .context("validated generation preparation snapshot missing")?,
                pre_source_generation,
            );
            return Ok(json!({
                "schema": "kagiroi.autogenesis.generation_preparation.v1",
                "base": base,
                "docs_changed": true,
                "changed_paths": changed_paths,
                "generator": "prior_digest_bound_preparation_reused",
                "dirty_generated_paths": dirty_generated_paths,
                "pre_source_generation": pre_source_generation,
                "post_source_generation": pre_source_generation,
                "canonical_write_performed": false,
                "canonical_write_authorized": false,
                "mutation_authority": false,
                "ownership_authority": false,
                "outputs": outputs,
                "reused_preparation": reused_preparation,
                "release_proof": false,
                "acceptance_eligible": true,
                "role": "fast_path_structured_receipt",
                "blocking_reason": "not_applicable",
            }));
        }

        let source_generation_before_stage = match workspace_generation() {
            Ok(generation) => generation,
            Err(error) => {
                let attestation = staged_generated_docs_blocked_attestation(
                    pre_source_generation,
                    pre_source_generation,
                    "GENERATED_DOC_SOURCE_GENERATION_FAILED",
                    Some(error.to_string()),
                    Vec::new(),
                );
                return Ok(staged_generation_preparation_value(
                    base,
                    &changed_paths,
                    &dirty_generated_paths,
                    pre_source_generation,
                    pre_source_generation,
                    attestation,
                    Some(error.to_string()),
                ));
            }
        };
        if source_generation_before_stage != pre_source_generation {
            let attestation = staged_generated_docs_blocked_attestation(
                pre_source_generation,
                &source_generation_before_stage,
                "GENERATED_DOC_STAGED_SOURCE_DRIFT",
                None,
                Vec::new(),
            );
            return Ok(staged_generation_preparation_value(
                base,
                &changed_paths,
                &dirty_generated_paths,
                pre_source_generation,
                &source_generation_before_stage,
                attestation,
                None,
            ));
        }

        let staged_root = match kagiroi_broker::fsio::DocgenStage::create() {
            Ok(directory) => directory,
            Err(error) => {
                let attestation = staged_generated_docs_blocked_attestation(
                    pre_source_generation,
                    pre_source_generation,
                    "GENERATED_DOC_STAGED_DIRECTORY_FAILED",
                    Some(error.to_string()),
                    Vec::new(),
                );
                return Ok(staged_generation_preparation_value(
                    base,
                    &changed_paths,
                    &dirty_generated_paths,
                    pre_source_generation,
                    pre_source_generation,
                    attestation,
                    Some(error.to_string()),
                ));
            }
        };
        let staged_value = (|| {
            let generation_result = run_isolated_docgen(staged_root.path());
            let post_source_generation = match workspace_generation() {
                Ok(generation) => generation,
                Err(error) => {
                    let attestation = staged_generated_docs_blocked_attestation(
                        pre_source_generation,
                        pre_source_generation,
                        "GENERATED_DOC_SOURCE_GENERATION_FAILED",
                        Some(error.to_string()),
                        Vec::new(),
                    );
                    return staged_generation_preparation_value(
                        base,
                        &changed_paths,
                        &dirty_generated_paths,
                        pre_source_generation,
                        pre_source_generation,
                        attestation,
                        Some(error.to_string()),
                    );
                }
            };
            let generation_error = generation_result.err().map(|error| error.to_string());
            let attestation = if post_source_generation != pre_source_generation {
                staged_generated_docs_blocked_attestation(
                    pre_source_generation,
                    &post_source_generation,
                    "GENERATED_DOC_STAGED_SOURCE_DRIFT",
                    generation_error.clone(),
                    Vec::new(),
                )
            } else if let Some(error) = generation_error.as_ref() {
                staged_generated_docs_blocked_attestation(
                    pre_source_generation,
                    &post_source_generation,
                    "GENERATED_DOC_STAGED_GENERATION_FAILED",
                    Some(error.clone()),
                    Vec::new(),
                )
            } else {
                staged_generated_docs_currentness_attestation(
                    &canonical_paths,
                    staged_root.path(),
                    pre_source_generation,
                    &post_source_generation,
                )
            };
            staged_generation_preparation_value(
                base,
                &changed_paths,
                &dirty_generated_paths,
                pre_source_generation,
                &post_source_generation,
                attestation,
                generation_error,
            )
        })();
        // The synchronous generator has returned. Unknown exits and panics do
        // not reach this point and intentionally leave the owned stage intact.
        return Ok(close_generated_doc_stage(staged_root, staged_value));
    }

    let generation_result = crate::cmd::doc_governance::docgen_doc_index(
        Path::new(crate::cmd::doc_governance::DEFAULT_DOC_INDEX_PATH),
        Path::new(crate::cmd::doc_governance::DEFAULT_TRACEABILITY_MATRIX_PATH),
    );
    let post_source_generation = workspace_generation()?;
    let outputs = generated_paths
        .iter()
        .map(|path| file_digest_evidence(Path::new(path)))
        .collect::<Vec<_>>();
    let accepted = generation_result.is_ok()
        && outputs
            .iter()
            .all(|output| output.get("exists").and_then(Value::as_bool) == Some(true));
    let error = generation_result.err().map(|err| err.to_string());
    Ok(json!({
        "schema": "kagiroi.autogenesis.generation_preparation.v1",
        "base": base,
        "docs_changed": true,
        "changed_paths": changed_paths,
        "generator": "doc_governance::docgen_doc_index",
        "generated_paths_were_clean_before_write": true,
        "pre_source_generation": pre_source_generation,
        "post_source_generation": post_source_generation,
        "authorized_generation_transition": pre_source_generation != post_source_generation,
        "outputs": outputs,
        "error": error,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else { "DOC_INDEX_GENERATION_FAILED" },
    }))
}

fn generation_preparation_blocked_value(
    base: &str,
    changed_paths: &[String],
    source_generation: &str,
    blocking_reason: &str,
    dirty_generated_paths: Vec<String>,
) -> Value {
    json!({
        "schema": "kagiroi.autogenesis.generation_preparation.v1",
        "base": base,
        "docs_changed": true,
        "changed_paths": changed_paths,
        "generator": "not_run",
        "dirty_generated_paths": dirty_generated_paths,
        "pre_source_generation": source_generation,
        "post_source_generation": source_generation,
        "release_proof": false,
        "acceptance_eligible": false,
        "role": DIAGNOSTIC_ROLE,
        "blocking_reason": blocking_reason,
    })
}

fn development_cycle_changed_paths(base: &str) -> Result<Vec<String>> {
    let mut paths = BTreeSet::new();
    let diff = Command::new("git")
        .args(["diff", "--name-only", base, "--"])
        .output()
        .with_context(|| format!("run git diff for development cycle base {base}"))?;
    if !diff.status.success() {
        bail!("git diff --name-only {base} failed");
    }
    paths.extend(
        String::from_utf8_lossy(&diff.stdout)
            .lines()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_string),
    );
    let status = Command::new("git")
        .args(["status", "--short", "--untracked-files=normal"])
        .output()
        .context("run git status for development cycle")?;
    if !status.status.success() {
        bail!("git status --short failed for development cycle");
    }
    paths.extend(
        String::from_utf8_lossy(&status.stdout)
            .lines()
            .filter_map(status_porcelain_path_for_cycle),
    );
    Ok(paths.into_iter().collect())
}

fn status_porcelain_path_for_cycle(line: &str) -> Option<String> {
    let path = line.get(3..)?.trim();
    if path.is_empty() {
        None
    } else if let Some((_, new_path)) = path.split_once(" -> ") {
        Some(new_path.trim().to_string())
    } else {
        Some(path.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generated_doc_attestation_fixture() -> (tempfile::TempDir, Vec<PathBuf>, PathBuf) {
        let root = tempfile::tempdir().expect("tempdir");
        let canonical_dir = root.path().join("canonical");
        let staged_dir = root.path().join("staged");
        fs::create_dir_all(&canonical_dir).expect("canonical dir");
        fs::create_dir_all(&staged_dir).expect("staged dir");
        let paths = (0..5)
            .map(|index| {
                let name = format!("generated-{index}.md");
                let canonical = canonical_dir.join(&name);
                fs::write(&canonical, format!("generated output {index}\n"))
                    .expect("canonical output");
                fs::write(
                    staged_dir.join(&name),
                    format!("generated output {index}\n"),
                )
                .expect("staged output");
                canonical
            })
            .collect();
        (root, paths, staged_dir)
    }

    #[test]
    fn staged_generated_docs_attestation_accepts_exact_stable_match_without_canonical_write() {
        let (_root, canonical, staged) = generated_doc_attestation_fixture();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                staged.join("generated-0.md"),
                fs::Permissions::from_mode(0o600),
            )
            .expect("change staged mode");
        }
        let attestation = staged_generated_docs_currentness_attestation(
            &canonical,
            &staged,
            "sha256:source",
            "sha256:source",
        );

        assert_eq!(attestation["complete"], true);
        assert_eq!(attestation["attestation_scope"], "content_currentness_only");
        assert_eq!(attestation["canonical_write_performed"], false);
        assert_eq!(attestation["canonical_write_authorized"], false);
        assert_eq!(attestation["mutation_authority"], false);
        assert_eq!(attestation["ownership_authority"], false);
        assert_eq!(attestation["attested_output_count"], 5);
        assert_eq!(attestation["acceptance_eligible"], true);
    }

    #[test]
    fn isolated_production_docgen_keeps_repository_outputs_unchanged_and_mints_no_write_receipt() {
        let repository_root = crate::env::workspace_context::test_source_root();
        let repository_outputs = [
            crate::cmd::doc_governance::DEFAULT_DOC_INDEX_PATH,
            crate::cmd::doc_governance::DEFAULT_TRACEABILITY_MATRIX_PATH,
            crate::cmd::doc_governance::DEFAULT_INTERFACE_GOVERNANCE_MATRIX_PATH,
            crate::cmd::doc_governance::DEFAULT_RELEASE_030_ACCEPTANCE_MATRIX_PATH,
            crate::cmd::doc_governance::DEFAULT_RELEASE_040_ACCEPTANCE_MATRIX_PATH,
        ]
        .map(|path| repository_root.join(path));
        let repository_versions_before = repository_outputs
            .iter()
            .map(|path| regular_file_version_marker(path))
            .collect::<Vec<_>>();
        let repository_contents_before = repository_outputs
            .iter()
            .map(|path| stable_generated_doc(path).expect("repository generated output"))
            .collect::<Vec<_>>();

        let first_stage = tempfile::tempdir().expect("first stage");
        run_isolated_docgen(first_stage.path()).expect("first isolated docgen");
        let fixture = tempfile::tempdir().expect("canonical fixture");
        let fixture_canonical = repository_outputs
            .iter()
            .map(|path| {
                let name = path.file_name().expect("generated basename");
                let destination = fixture.path().join(name);
                fs::copy(first_stage.path().join(name), &destination)
                    .expect("copy staged output into canonical fixture");
                destination
            })
            .collect::<Vec<_>>();
        let second_stage = tempfile::tempdir().expect("second stage");
        run_isolated_docgen(second_stage.path()).expect("second isolated docgen");
        let attestation = staged_generated_docs_currentness_attestation(
            &fixture_canonical,
            second_stage.path(),
            "sha256:source",
            "sha256:source",
        );
        let preparation = staged_generation_preparation_value(
            "HEAD",
            &["docs/goal.md".to_string()],
            &["docs/reference/traceability/doc-index.generated.yaml".to_string()],
            "sha256:source",
            "sha256:source",
            attestation,
            None,
        );

        let repository_versions_after = repository_outputs
            .iter()
            .map(|path| regular_file_version_marker(path))
            .collect::<Vec<_>>();
        let repository_contents_after = repository_outputs
            .iter()
            .map(|path| stable_generated_doc(path).expect("repository generated output after"))
            .collect::<Vec<_>>();
        assert_eq!(repository_versions_after, repository_versions_before);
        assert_eq!(repository_contents_after, repository_contents_before);
        assert_eq!(preparation["acceptance_eligible"], true);
        assert_eq!(preparation["canonical_write_performed"], false);
        assert_eq!(preparation["canonical_write_authorized"], false);
        assert_eq!(preparation["mutation_authority"], false);
        assert_eq!(preparation["ownership_authority"], false);
        assert_eq!(preparation["outputs"].as_array().map(Vec::len), Some(5));
    }

    #[test]
    fn staged_generated_docs_attestation_rejects_content_mismatch() {
        let (_root, canonical, staged) = generated_doc_attestation_fixture();
        let canonical_before = fs::read(&canonical[2]).expect("canonical before");
        fs::write(staged.join("generated-2.md"), b"different\n").expect("mismatch");

        let attestation = staged_generated_docs_currentness_attestation(
            &canonical,
            &staged,
            "sha256:source",
            "sha256:source",
        );

        assert_eq!(attestation["acceptance_eligible"], false);
        assert_eq!(
            attestation["blocking_reason"],
            "GENERATED_DOC_STAGED_OUTPUT_MISMATCH"
        );
        assert_eq!(
            fs::read(&canonical[2]).expect("canonical after"),
            canonical_before
        );
    }

    #[test]
    fn staged_generated_docs_attestation_rejects_missing_and_symlink_outputs() {
        let (_root, canonical, staged) = generated_doc_attestation_fixture();
        fs::remove_file(staged.join("generated-4.md")).expect("remove staged output");
        let missing = staged_generated_docs_currentness_attestation(
            &canonical,
            &staged,
            "sha256:source",
            "sha256:source",
        );
        assert_eq!(missing["acceptance_eligible"], false);
        assert_eq!(
            missing["blocking_reason"],
            "GENERATED_DOC_STAGED_OUTPUT_SET_MISMATCH"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&canonical[4], staged.join("generated-4.md")).expect("staged symlink");
            let symlinked = staged_generated_docs_currentness_attestation(
                &canonical,
                &staged,
                "sha256:source",
                "sha256:source",
            );
            assert_eq!(symlinked["acceptance_eligible"], false);
            assert_eq!(
                symlinked["blocking_reason"],
                "GENERATED_DOC_STAGED_OUTPUT_INVALID"
            );

            fs::remove_file(staged.join("generated-4.md")).expect("remove staged symlink");
            fs::write(staged.join("generated-4.md"), b"generated output 4\n")
                .expect("restore staged output");
            let canonical_target = canonical[4].with_extension("target");
            fs::rename(&canonical[4], &canonical_target).expect("move canonical target");
            symlink(&canonical_target, &canonical[4]).expect("canonical symlink");
            let canonical_symlinked = staged_generated_docs_currentness_attestation(
                &canonical,
                &staged,
                "sha256:source",
                "sha256:source",
            );
            assert_eq!(canonical_symlinked["acceptance_eligible"], false);
            assert_eq!(
                canonical_symlinked["blocking_reason"],
                "GENERATED_DOC_CANONICAL_OUTPUT_INVALID"
            );
        }
    }

    #[test]
    fn staged_generated_docs_attestation_rejects_source_generation_drift() {
        let (_root, canonical, staged) = generated_doc_attestation_fixture();
        let attestation = staged_generated_docs_currentness_attestation(
            &canonical,
            &staged,
            "sha256:before",
            "sha256:after",
        );

        assert_eq!(attestation["acceptance_eligible"], false);
        assert_eq!(
            attestation["blocking_reason"],
            "GENERATED_DOC_STAGED_SOURCE_DRIFT"
        );
        assert_eq!(attestation["canonical_write_performed"], false);
    }
}
