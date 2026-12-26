use super::development_cycle::workspace_generation;
use super::*;
use autogenesis_core::source_context::{Role, SourceContext};
use std::io::Read as _;

pub(super) const GOAL_CURRENT_V1_SCHEMA: &str = "kagiroi.autogenesis.goal_current.v1";
pub(super) const GOAL_FRONTIER_V1_SCHEMA: &str = "kagiroi.autogenesis.goal_frontier.v1";

pub(super) fn run_goal_current(args: &GoalCurrentArgs) -> Result<()> {
    let current = goal_current_value(&args.goal)?;
    let observed_generation = workspace_generation()?;
    schema::validate_goal_current_v1_for_source_generation(&current, &observed_generation)
        .context("validate GoalCurrentV1 freshness before publish")?;
    let frontier = goal_frontier_value(&current);
    if let Some(parent) = args.out.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    write_json(&args.out, &current)?;
    let frontier_path = args
        .out
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("goal-frontier.json");
    write_json(&frontier_path, &frontier)?;
    let accepted = current.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        && frontier.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    if args.strict && !accepted {
        let reason = current
            .get("blocking_reason")
            .or_else(|| frontier.get("blocking_reason"))
            .and_then(Value::as_str)
            .unwrap_or("GOAL_CURRENT_INCOMPLETE");
        bail!("autogenesis goal-current strict failed: {reason}");
    }
    Ok(())
}

pub(super) fn goal_current_value(goal_path: &Path) -> Result<Value> {
    goal_current_value_with_source_generation(goal_path, None)
}

pub(super) fn goal_current_for_generation(
    goal_path: &Path,
    source_generation: &str,
) -> Result<Value> {
    if !source_generation
        .strip_prefix("sha256:")
        .is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    {
        bail!("goal projection source generation is invalid");
    }
    goal_current_value_with_source_generation(goal_path, Some(source_generation))
}

/// A development check can use either planner. Check both input files before
/// reading them even when a change would otherwise produce an empty plan.
pub(super) fn check_development_goal(generation: &str) -> Result<Value> {
    let context = crate::env::workspace_context::context().map_err(anyhow::Error::msg)?;
    let root = context.root();
    let loaded = kagiroi_broker::policy::load_from(root)
        .map_err(|error| anyhow::anyhow!("load policy to check goal inputs: {error:?}"))?;
    let runtime = kagiroi_broker::runtime::os_owned_runtime(
        &loaded.policy.preexec.os_owned_runtime,
        &kagiroi_broker::runtime::host_identity().system,
    )
    .context("resolve the system Git for the goal check")?;
    let git = kagiroi_broker::gitio::Git::new(&loaded.policy, &runtime.git);
    if loaded.root != root || !kagiroi_broker::flight::goal_sources_tracked_regular(&git, root) {
        bail!("expected two tracked, regular goal documents in the active checkout");
    }
    let current = goal_current_for_generation(Path::new("docs/goal.md"), generation)?;
    require_current_goal(&current, generation)?;
    Ok(current)
}

fn require_current_goal(current: &Value, generation: &str) -> Result<()> {
    schema::validate_goal_current_v1_for_source_generation(current, generation)?;
    if current["acceptance_eligible"] != true {
        bail!("development goal refused: {}", current["blocking_reason"]);
    }
    Ok(())
}

fn goal_current_value_with_source_generation(
    goal_path: &Path,
    prevalidated_source_generation: Option<&str>,
) -> Result<Value> {
    let context = crate::env::workspace_context::context().map_err(anyhow::Error::msg)?;
    project_goal_from(context, goal_path, prevalidated_source_generation)
}

fn read_goal(context: &SourceContext<impl Role>, path: &Path) -> Result<String> {
    let mut body = String::new();
    context
        .open_read(path)?
        .read_to_string(&mut body)
        .with_context(|| format!("read goal {}", path.display()))?;
    Ok(body)
}

fn project_goal_from(
    context: &SourceContext<impl Role>,
    goal_path: &Path,
    prevalidated_source_generation: Option<&str>,
) -> Result<Value> {
    let product_text = read_goal(context, goal_path)?;
    let product_digest = format!("sha256:{}", sha256_text(&product_text));
    let product_goal_id = frontmatter_value(&product_text, "active_goal_id")
        .or_else(|| frontmatter_value(&product_text, "doc_id"));
    let execution_goal_id = frontmatter_value(&product_text, "active_execution_goal_id");
    let execution_goal_path =
        frontmatter_value(&product_text, "active_execution_goal_path").map(PathBuf::from);
    let execution_goal_status = frontmatter_value(&product_text, "active_execution_goal_status");

    let execution = execution_goal_path
        .as_ref()
        .map(|path| read_execution_goal(path, execution_goal_id.as_deref(), context))
        .transpose();
    let (mut execution_value, execution_error) = match execution {
        Ok(Some(value)) => (value, None),
        Ok(None) => (
            Value::Null,
            Some("ACTIVE_EXECUTION_GOAL_PATH_MISSING".to_string()),
        ),
        Err(err) => (Value::Null, Some(err.to_string())),
    };
    if let Some(execution) = execution_value.as_object_mut() {
        execution.insert(
            "parent_goal_id".to_string(),
            json!(frontmatter_value(
                &product_text,
                "active_execution_goal_parent_id"
            )),
        );
        execution.insert(
            "current_phase".to_string(),
            json!(frontmatter_value(
                &product_text,
                "active_execution_goal_current_phase"
            )),
        );
        execution.insert(
            "current_work_item".to_string(),
            json!(frontmatter_value(
                &product_text,
                "active_execution_goal_current_work_item"
            )),
        );
        execution.insert(
            "primary_blocker".to_string(),
            json!(frontmatter_value(
                &product_text,
                "active_execution_goal_primary_blocker"
            )),
        );
        execution.insert(
            "evidence_root".to_string(),
            json!(frontmatter_value(
                &product_text,
                "active_execution_goal_evidence_root"
            )),
        );
        execution.insert(
            "progress".to_string(),
            json!({
                "implementation": frontmatter_value(&product_text, "active_execution_goal_progress_implementation"),
                "local_runtime": frontmatter_value(&product_text, "active_execution_goal_progress_local_runtime"),
                "review_lineage": frontmatter_value(&product_text, "active_execution_goal_progress_review_lineage"),
                "governed_release": frontmatter_value(&product_text, "active_execution_goal_progress_governed_release"),
                "cycle_health": frontmatter_value(&product_text, "active_execution_goal_progress_cycle_health"),
            }),
        );
    }
    let execution_id_matches = execution_value
        .get("goal_id")
        .and_then(Value::as_str)
        .zip(execution_goal_id.as_deref())
        .is_some_and(|(actual, expected)| actual == expected);
    let execution_status_matches = execution_value
        .get("status")
        .and_then(Value::as_str)
        .zip(execution_goal_status.as_deref())
        .is_some_and(|(actual, expected)| actual == expected);
    let execution_proof_posture_valid = execution_value
        .get("proof_posture_valid")
        .and_then(Value::as_bool)
        == Some(true);
    let product_complete = product_goal_id.as_deref().is_some_and(|id| !id.is_empty())
        && frontmatter_value(&product_text, "active_goal_status").is_some()
        && frontmatter_value(&product_text, "active_goal_current_phase").is_some()
        && frontmatter_value(&product_text, "active_goal_primary_blocker").is_some();
    let accepted = product_complete
        && execution_error.is_none()
        && execution_id_matches
        && execution_status_matches
        && execution_proof_posture_valid;
    let blocking_reason = if !product_complete {
        "PRODUCT_GOAL_CURRENT_FIELDS_INCOMPLETE"
    } else if let Some(error) = execution_error.as_deref() {
        if error.contains("ACTIVE_EXECUTION_GOAL_PATH_MISSING") {
            "ACTIVE_EXECUTION_GOAL_PATH_MISSING"
        } else {
            "ACTIVE_EXECUTION_GOAL_INVALID"
        }
    } else if !execution_id_matches {
        "ACTIVE_EXECUTION_GOAL_ID_MISMATCH"
    } else if !execution_status_matches {
        "ACTIVE_EXECUTION_GOAL_STATUS_MISMATCH"
    } else if !execution_proof_posture_valid {
        "ACTIVE_EXECUTION_GOAL_PROOF_POSTURE_INVALID"
    } else {
        "not_applicable"
    };
    let composite_digest = sha256_json(&json!({
        "product_goal_digest": product_digest,
        "execution_goal_digest": execution_value.get("ssot_digest"),
    }));
    let source_generation = match prevalidated_source_generation {
        Some(source_generation) => source_generation.to_string(),
        None => workspace_generation()?,
    };
    let current = json!({
        "schema": GOAL_CURRENT_V1_SCHEMA,
        "verdict_scope": "goal_projection",
        "product_goal": {
            "goal_id": product_goal_id,
            "ssot_path": path_str(goal_path),
            "ssot_digest": product_digest,
            "status": frontmatter_value(&product_text, "active_goal_status"),
            "phase": frontmatter_value(&product_text, "active_goal_current_phase"),
            "review_lineage_phase": frontmatter_value(&product_text, "active_goal_current_review_lineage_phase"),
            "primary_blocker": frontmatter_value(&product_text, "active_goal_primary_blocker"),
            "runtime_blocker": frontmatter_value(&product_text, "active_goal_guest_codex_current_runtime_blocker"),
            "evidence_root": frontmatter_value(&product_text, "active_goal_required_evidence_root"),
        },
        "execution_goal": execution_value,
        "composite_ssot_digest": composite_digest,
        "source_generation": source_generation,
        "selection_policy": "explicit_active_execution_goal_pointer",
        "execution_goal_id_matches": execution_id_matches,
        "execution_goal_status_matches": execution_status_matches,
        "execution_goal_proof_posture_valid": execution_proof_posture_valid,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "status": if accepted { "done" } else { "blocked" },
        "verdict": if accepted { "pass" } else { "blocked" },
        "blocked": !accepted,
        "role": if accepted { "goal_ssot_projection" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": blocking_reason,
        "error": execution_error,
    });
    schema::validate_goal_current_v1(&current)
        .context("validate generated GoalCurrentV1 projection")?;
    Ok(current)
}

fn read_execution_goal(
    path: &Path,
    expected_goal_id: Option<&str>,
    context: &SourceContext<impl Role>,
) -> Result<Value> {
    let text = read_goal(context, path)?;
    let goal_id =
        frontmatter_value(&text, "doc_id").context("active execution goal doc_id missing")?;
    if expected_goal_id.is_some_and(|expected| expected != goal_id) {
        bail!(
            "active execution goal id mismatch: expected={} actual={goal_id}",
            expected_goal_id.unwrap_or_default()
        );
    }
    let status =
        frontmatter_value(&text, "status").context("active execution goal status missing")?;
    let source_of_truth = frontmatter_value(&text, "source_of_truth")
        .context("active execution goal source_of_truth missing")?;
    if Path::new(&source_of_truth) != path {
        bail!(
            "active execution goal source_of_truth mismatch: expected={} actual={source_of_truth}",
            path.display()
        );
    }
    let release_proof = frontmatter_value(&text, "release_proof")
        .context("active execution goal release_proof missing")?;
    let acceptance_eligible = frontmatter_value(&text, "acceptance_eligible")
        .context("active execution goal acceptance_eligible missing")?;
    let local_acceptance = json!({
        "schema": frontmatter_value(&text, "local_acceptance_schema"),
        "cycle_id": frontmatter_value(&text, "local_acceptance_cycle_id"),
        "source_generation": frontmatter_value(&text, "local_acceptance_source_generation"),
        "commit": frontmatter_value(&text, "local_acceptance_commit"),
        "manifest_path": frontmatter_value(&text, "local_acceptance_manifest_path"),
        "manifest_sha256": frontmatter_value(&text, "local_acceptance_manifest_sha256"),
    });
    // A local goal never claims release proof or acceptance for itself.
    let proof_posture_valid = release_proof == "false" && acceptance_eligible == "false";
    Ok(json!({
        "goal_id": goal_id,
        "ssot_path": path_str(path),
        "ssot_digest": format!("sha256:{}", sha256_text(&text)),
        "status": status,
        "source_of_truth": source_of_truth,
        "artifact_root": frontmatter_nested_value(&text, "artifact_root"),
        "release_proof": release_proof == "true",
        "acceptance_eligible": acceptance_eligible == "true",
        "local_acceptance": local_acceptance,
        "proof_posture_valid": proof_posture_valid,
    }))
}

pub(super) fn goal_frontier_value(current: &Value) -> Value {
    let accepted = current.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    json!({
        "schema": GOAL_FRONTIER_V1_SCHEMA,
        "goal_current_digest": sha256_json(current),
        "product_goal_id": current.pointer("/product_goal/goal_id").cloned().unwrap_or(Value::Null),
        "execution_goal_id": current.pointer("/execution_goal/goal_id").cloned().unwrap_or(Value::Null),
        "product_phase": current.pointer("/product_goal/phase").cloned().unwrap_or(Value::Null),
        "product_blocker": current.pointer("/product_goal/primary_blocker").cloned().unwrap_or(Value::Null),
        "execution_status": current.pointer("/execution_goal/status").cloned().unwrap_or(Value::Null),
        "artifact_root": current.pointer("/execution_goal/artifact_root").cloned().unwrap_or(Value::Null),
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else { "GOAL_CURRENT_NOT_ACCEPTED" },
    })
}

pub(super) fn frontmatter_value(text: &str, key: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return None;
    }
    let normalized = key.trim().to_ascii_lowercase();
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        let Some((candidate, value)) = trimmed.split_once(':') else {
            continue;
        };
        if candidate.trim().to_ascii_lowercase() == normalized {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.trim_matches('`').to_string());
            }
        }
    }
    None
}

fn frontmatter_nested_value(text: &str, key: &str) -> Option<String> {
    frontmatter_value(text, key).or_else(|| {
        text.lines().find_map(|line| {
            let trimmed = line.trim();
            let (candidate, value) = trimmed.split_once(':')?;
            (candidate.trim() == key && !value.trim().is_empty())
                .then(|| value.trim().trim_matches('`').to_string())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_context(
        dir: &Path,
    ) -> SourceContext<autogenesis_core::source_context::ControllerCheckout> {
        let root = dir.canonicalize().unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir(root.join("xtask")).unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
        fs::write(
            root.join("xtask/Cargo.toml"),
            "[package]\nname = \"xtask\"\n",
        )
        .unwrap();
        autogenesis_core::source_context::resolve_legacy_start_directory(&root).unwrap()
    }

    fn write_goal_pair(
        execution_status_in_product: &str,
        execution_status: &str,
    ) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let execution_path = dir.path().canonicalize().unwrap().join("execution-goal.md");
        fs::write(
            &execution_path,
            format!(
                "---\ndoc_id: GOAL-EXECUTION-V1\ntype: goal\nstatus: {execution_status}\nsource_of_truth: {}\nvalidated_at:\n  artifact_root: out/test/development-cycle\nrelease_proof: false\nacceptance_eligible: false\n---\n# Execution\n",
                execution_path.display()
            ),
        )
        .expect("write execution goal");
        let product_path = dir.path().canonicalize().unwrap().join("goal.md");
        fs::write(
            &product_path,
            format!(
                "---\ndoc_id: GOAL-PRODUCT-V1\nactive_goal_id: GOAL-PRODUCT-V1\nactive_goal_status: active\nactive_goal_current_phase: p1\nactive_goal_primary_blocker: not_applicable\nactive_goal_required_evidence_root: out/test/product\nactive_execution_goal_id: GOAL-EXECUTION-V1\nactive_execution_goal_path: {}\nactive_execution_goal_status: {execution_status_in_product}\n---\n# Product\n",
                execution_path.display()
            ),
        )
        .expect("write product goal");
        (dir, product_path)
    }

    #[test]
    fn goal_current_reads_both_relative_documents_from_the_declared_checkout() {
        let (dir, product) = write_goal_pair("active", "active");
        let context = fixture_context(dir.path());
        let execution = context.root().join("execution-goal.md");
        let absolute = execution.to_str().unwrap();
        for path in [&product, &execution] {
            let text = fs::read_to_string(path).unwrap();
            assert!(text.contains(absolute));
            fs::write(path, text.replace(absolute, "execution-goal.md")).unwrap();
        }
        let relative = Path::new(product.file_name().unwrap());
        let generation = format!("sha256:{}", "a".repeat(64));
        let result = project_goal_from(&context, relative, Some(&generation)).unwrap();
        assert_eq!(result["acceptance_eligible"], true, "{result}");
        assert_eq!(result["execution_goal"]["goal_id"], "GOAL-EXECUTION-V1");
        let different = tempfile::tempdir().unwrap();
        let outside = fixture_context(different.path());
        assert!(project_goal_from(&outside, &product, Some(&generation)).is_err());
        let alias = context.root().join("linked-goal.md");
        std::os::unix::fs::symlink(&product, &alias).unwrap();
        assert!(project_goal_from(&context, &alias, Some(&generation)).is_err());
        // A product inside this checkout cannot nominate a foreign execution goal.
        let foreign = outside.root().join("execution-goal.md");
        fs::copy(&execution, &foreign).unwrap();
        let changed = fs::read_to_string(&product)
            .unwrap()
            .replace("execution-goal.md", foreign.to_str().unwrap());
        fs::write(&product, changed).unwrap();
        let rejected = project_goal_from(&context, relative, Some(&generation)).unwrap();
        assert_eq!(rejected["acceptance_eligible"], false);
        assert!(
            rejected["error"]
                .as_str()
                .unwrap()
                .contains("source_context_access_denied")
        );
    }

    #[test]
    fn goal_current_projects_product_and_execution_goal_without_replacing_product_id() {
        let (dir, product_path) = write_goal_pair("active", "active");
        let current = project_goal_from(&fixture_context(dir.path()), &product_path, None)
            .expect("goal current");
        assert_eq!(current["schema"], GOAL_CURRENT_V1_SCHEMA);
        assert_eq!(current["product_goal"]["goal_id"], "GOAL-PRODUCT-V1");
        assert_eq!(current["execution_goal"]["goal_id"], "GOAL-EXECUTION-V1");
        assert_eq!(current["acceptance_eligible"], true);
        assert_eq!(current["release_proof"], false);
        assert_eq!(current["blocking_reason"], "not_applicable");
    }

    // The quick check and the full cycle start from the same two documents.
    #[test]
    fn goal_current_accepts_the_goal_documents_of_this_repository() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .canonicalize()
            .unwrap();
        let context =
            autogenesis_core::source_context::resolve_legacy_start_directory(&root).unwrap();
        let generation = format!("sha256:{}", "a".repeat(64));
        let current =
            project_goal_from(&context, Path::new("docs/goal.md"), Some(&generation)).unwrap();
        assert_eq!(current["acceptance_eligible"], true, "{current}");
        require_current_goal(&current, &generation).unwrap();
        assert!(require_current_goal(&current, &format!("sha256:{}", "b".repeat(64))).is_err());
        assert_eq!(current["release_proof"], false);
    }

    #[test]
    fn goal_current_rejects_stale_execution_goal_status() {
        let (dir, product_path) = write_goal_pair("active", "complete");
        let generation = format!("sha256:{}", "a".repeat(64));
        let current = project_goal_from(
            &fixture_context(dir.path()),
            &product_path,
            Some(&generation),
        )
        .expect("goal current");
        assert!(
            require_current_goal(&current, &generation)
                .unwrap_err()
                .to_string()
                .contains("ACTIVE_EXECUTION_GOAL_STATUS_MISMATCH")
        );
        assert_eq!(current["acceptance_eligible"], false);
        assert_eq!(
            current["blocking_reason"],
            "ACTIVE_EXECUTION_GOAL_STATUS_MISMATCH"
        );
        assert_eq!(current["role"], DIAGNOSTIC_ROLE);
    }

    #[test]
    fn goal_current_rejects_execution_goal_release_overclaim_instead_of_laundering_it() {
        let (dir, product_path) = write_goal_pair("active", "active");
        let execution_path = PathBuf::from(
            frontmatter_value(
                &fs::read_to_string(&product_path).expect("product goal"),
                "active_execution_goal_path",
            )
            .expect("execution path"),
        );
        let execution = fs::read_to_string(&execution_path)
            .expect("execution goal")
            .replace("release_proof: false", "release_proof: true");
        fs::write(&execution_path, execution).expect("write release overclaim");

        let current = project_goal_from(&fixture_context(dir.path()), &product_path, None)
            .expect("goal current");

        assert_eq!(current["acceptance_eligible"], false);
        assert_eq!(
            current["blocking_reason"],
            "ACTIVE_EXECUTION_GOAL_PROOF_POSTURE_INVALID"
        );
        assert_eq!(current["execution_goal"]["release_proof"], true);
        assert_eq!(current["execution_goal"]["proof_posture_valid"], false);
    }

    #[test]
    fn goal_current_rejects_forged_complete_local_prefix_without_manifest_binding() {
        let (dir, product_path) = write_goal_pair("complete_local_forged", "complete_local_forged");
        let execution_path = PathBuf::from(
            frontmatter_value(
                &fs::read_to_string(&product_path).expect("product goal"),
                "active_execution_goal_path",
            )
            .expect("execution path"),
        );
        let execution = fs::read_to_string(&execution_path)
            .expect("execution goal")
            .replace("acceptance_eligible: false", "acceptance_eligible: true");
        fs::write(&execution_path, execution).expect("write forged completion");

        let current = project_goal_from(&fixture_context(dir.path()), &product_path, None)
            .expect("goal current");

        assert_eq!(current["acceptance_eligible"], false);
        assert_eq!(
            current["blocking_reason"],
            "ACTIVE_EXECUTION_GOAL_PROOF_POSTURE_INVALID"
        );
    }

    #[test]
    fn goal_current_does_not_promote_completed_markdown_fields_into_evidence() {
        let status = "complete_local_development_cycle";
        let (dir, product_path) = write_goal_pair(status, status);
        let execution_path = PathBuf::from(
            frontmatter_value(
                &fs::read_to_string(&product_path).expect("product goal"),
                "active_execution_goal_path",
            )
            .expect("execution path"),
        );
        let execution = fs::read_to_string(&execution_path)
            .expect("execution goal")
            .replace(
                "acceptance_eligible: false",
                "acceptance_eligible: true\nlocal_acceptance_schema: kagiroi.autogenesis.development_cycle_snapshot.v1\nlocal_acceptance_cycle_id: development-cycle-1234567890-aaaaaaaa\nlocal_acceptance_source_generation: sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\nlocal_acceptance_commit: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nlocal_acceptance_manifest_path: out/reactor/development-cycle-v1/cycles/development-cycle-1234567890-aaaaaaaa/cycle-manifest.json\nlocal_acceptance_manifest_sha256: sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            );
        fs::write(&execution_path, execution).expect("write syntactic completion");

        let current = project_goal_from(&fixture_context(dir.path()), &product_path, None)
            .expect("goal current");

        assert_eq!(current["acceptance_eligible"], false);
        assert_eq!(current["execution_goal"]["proof_posture_valid"], false);
        assert_eq!(
            current["blocking_reason"],
            "ACTIVE_EXECUTION_GOAL_PROOF_POSTURE_INVALID"
        );
    }
}
