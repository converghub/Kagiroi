pub(super) use super::impact_inputs::*;
use super::*;

pub(super) fn ensure_or_read_dev_loop_target(
    args: &DevLoopArgs,
    git: &Value,
) -> Result<Option<PathBuf>> {
    if let Some(target) = args.target.as_ref() {
        return Ok(Some(target.clone()));
    }
    if !args.ensure_target {
        return Ok(None);
    }
    let target_dir = args.artifact_dir.join("target");
    let start = dev_loop_target_start_args(target_dir.clone());
    #[cfg(unix)]
    let storage_frontier = super::dev_loop_live_paths::selected_device_profile_required(args, git);
    #[cfg(not(unix))]
    let storage_frontier = {
        let _ = git;
        false
    };
    if storage_frontier
        || matches!(
            args.scenario.as_str(),
            "storage-write-check" | "hotload-orchestratoros"
        )
    {
        super::target_run::run_storage_target_start(&start)?;
    } else {
        run_target_start(&start)?;
    }
    Ok(Some(target_dir.join("target-session.json")))
}

/// A target this dev-loop started with `--ensure-target` is owned by this run
/// and is stopped through the exact owner-manifest path before the run ends.
/// A caller-supplied `--target` is never stopped here. A target whose start
/// already cleaned its own resources has nothing left to stop. A stop this run
/// already accepted for the same target (a live path that stops it before
/// starting another target) is final and is returned again, not repeated.
pub(super) fn stop_dev_loop_ensured_target(
    args: &DevLoopArgs,
    target_path: Option<&Path>,
) -> Result<Option<Value>> {
    let Some(target_path) = target_path.filter(|_| args.target.is_none() && args.ensure_target)
    else {
        return Ok(None);
    };
    let session = read_target_session(target_path);
    // Stop only a process observed live now; the stored flag can be stale
    // after an earlier stop or after the broker ended the target.
    let observed_live = session
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .is_some_and(process_is_live);
    let stop_dir = args.artifact_dir.join("target-stop");
    if !observed_live
        && let Some(closeout) = read_json(&stop_dir.join("target-closeout.json"))
            .ok()
            .filter(|closeout| accepted_stop_of(closeout, &session))
    {
        return Ok(Some(closeout));
    }
    if session
        .get("persistent_process_live")
        .and_then(Value::as_bool)
        != Some(true)
        || !observed_live
    {
        return Ok(None);
    }
    run_target_stop(&TargetStopArgs {
        target: target_path.to_path_buf(),
        artifact_dir: stop_dir.clone(),
        strict: false,
    })?;
    let closeout = read_json(&stop_dir.join("target-closeout.json"))?;
    if closeout.get("acceptance_eligible").and_then(Value::as_bool) != Some(true) {
        bail!(
            "DEV_LOOP_ENSURED_TARGET_STOP_INCOMPLETE:{}",
            closeout
                .pointer("/shutdown_receipt/blocking_reason")
                .and_then(Value::as_str)
                .unwrap_or("TARGET_CLOSEOUT_INCOMPLETE")
        );
    }
    Ok(Some(closeout))
}

/// An accepted closeout of an exact, observed stop of this session's run.
fn accepted_stop_of(closeout: &Value, session: &Value) -> bool {
    let run = session
        .get("run_id")
        .and_then(Value::as_str)
        .filter(|run| !run.is_empty());
    run.is_some()
        && closeout.pointer("/target/run_id").and_then(Value::as_str) == run
        && closeout["acceptance_eligible"] == true
        && closeout["shutdown_receipt"]["acceptance_eligible"] == true
        && closeout["shutdown_receipt"]["process_stopped"] == true
        && closeout["artifact_lifecycle"]["acceptance_eligible"] == true
}

fn dev_loop_target_start_args(target_dir: PathBuf) -> TargetStartArgs {
    TargetStartArgs {
        profile: "qemu-aarch64-virt".to_string(),
        snapshot_backend: "qmp-snapshot-job".to_string(),
        baseline_phase: "dawn-ready".to_string(),
        artifact_dir: target_dir,
        strict: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_git(repo: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .expect("git command starts");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_fixture() -> tempfile::TempDir {
        let temp = tempfile::tempdir().expect("temporary git repository");
        run_git(temp.path(), &["init", "--quiet"]);
        run_git(
            temp.path(),
            &["config", "user.email", "autogenesis@test.invalid"],
        );
        run_git(temp.path(), &["config", "user.name", "Autogenesis Test"]);
        run_git(temp.path(), &["config", "commit.gpgSign", "false"]);
        fs::write(temp.path().join("README.md"), "baseline\n").expect("write baseline");
        run_git(temp.path(), &["add", "--", "README.md"]);
        run_git(temp.path(), &["commit", "--quiet", "-m", "baseline"]);
        temp
    }

    #[test]
    fn standalone_base_commit_requires_an_actual_ancestor_commit() {
        let dir = git_fixture();
        let repo = dir.path();
        let oid = |reference: &str| {
            let output = Command::new("git")
                .current_dir(repo)
                .args(["rev-parse", reference])
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        let parent = oid("HEAD");
        run_git(repo, &["tag", "-a", "annotated", "-m", "annotated"]);
        run_git(repo, &["commit", "--allow-empty", "-m", "sibling"]);
        let sibling = oid("HEAD");
        run_git(repo, &["switch", "--detach", &parent]);
        run_git(repo, &["commit", "--allow-empty", "-m", "mainline"]);
        assert!(standalone_base_commit(repo, &parent).is_ok());
        for invalid in [
            sibling.as_str(),
            &oid("annotated"),
            &oid("HEAD^{tree}"),
            "HEAD",
            "--help",
            &parent[..12],
            &"0".repeat(40),
        ] {
            assert!(standalone_base_commit(repo, invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn only_an_accepted_observed_stop_of_the_same_run_is_reused() {
        let session = json!({"run_id": "run-1"});
        let closeout = json!({
            "acceptance_eligible": true,
            "target": {"run_id": "run-1"},
            "shutdown_receipt": {"acceptance_eligible": true, "process_stopped": true},
            "artifact_lifecycle": {"acceptance_eligible": true},
        });
        assert!(accepted_stop_of(&closeout, &session));
        for (pointer, value) in [
            ("/target/run_id", json!("run-0")),
            ("/acceptance_eligible", json!(false)),
            ("/shutdown_receipt/acceptance_eligible", json!(false)),
            ("/shutdown_receipt/process_stopped", json!(false)),
            ("/artifact_lifecycle/acceptance_eligible", json!(false)),
        ] {
            let mut other = closeout.clone();
            *other.pointer_mut(pointer).unwrap() = value;
            assert!(!accepted_stop_of(&other, &session), "{pointer}");
        }
        assert!(!accepted_stop_of(&closeout, &json!({"run_id": ""})));
        assert!(!accepted_stop_of(&closeout, &json!({})));
    }

    #[test]
    fn changed_path_collector_classifies_untracked_kernel_source_as_live_runtime_impact() {
        let tracked = ChangedPathCommandOutput::successful(b"");
        let untracked = ChangedPathCommandOutput::successful(b"kernel/src/memory/new_core.rs\0");

        let (paths, diff_source) = collect_changed_paths("HEAD", &tracked, &untracked);
        let report = autogenesis_impact_report_from_paths(
            &json!({"commit": "test"}),
            "HEAD",
            paths,
            diff_source,
        );

        assert_eq!(
            report["changed_paths"],
            json!(["kernel/src/memory/new_core.rs"])
        );
        assert_eq!(report["diff_source"]["includes_untracked_paths"], true);
        assert_eq!(
            report["diff_source"]["tracked_diff"]["status_success"],
            true
        );
        assert_eq!(
            report["diff_source"]["untracked_files"]["status_success"],
            true
        );
        assert_eq!(report["classifications"][0]["class"], "kernel-abi-runtime");
        assert_eq!(report["classifications"][0]["requires_live"], true);
        assert_eq!(report["acceptance_eligible"], true);
    }

    #[test]
    fn changed_path_collector_deduplicates_tracked_and_untracked_sources() {
        let tracked = ChangedPathCommandOutput::successful(
            concat!(":100644 100644 0000000000000000000000000000000000000000 0000000000000000000000000000000000000000 M\0kernel/src/memory/new_core.rs\0",
                    ":100644 100644 0000000000000000000000000000000000000000 0000000000000000000000000000000000000000 M\0xtask/src/main.rs\0").as_bytes(),
        );
        let untracked = ChangedPathCommandOutput::successful(b"kernel/src/memory/new_core.rs\0");

        let (paths, diff_source) = collect_changed_paths("HEAD", &tracked, &untracked);

        assert_eq!(
            paths,
            vec![
                "kernel/src/memory/new_core.rs".to_string(),
                "xtask/src/main.rs".to_string(),
            ]
        );
        assert_eq!(diff_source["acceptance_eligible"], true);
        assert_eq!(
            diff_source["tracked_diff"]["modified_regular_paths"],
            json!(["xtask/src/main.rs"])
        );
    }

    #[test]
    fn changed_path_collector_fails_closed_without_synthesizing_no_delta() {
        let tracked = ChangedPathCommandOutput::failed();
        let untracked = ChangedPathCommandOutput::successful(b"kernel/src/memory/untracked.rs\0");

        let (paths, diff_source) = collect_changed_paths("HEAD", &tracked, &untracked);

        assert!(paths.is_empty());
        assert_eq!(diff_source["acceptance_eligible"], false);
        assert_eq!(
            diff_source["tracked_diff"]["blocking_reason"],
            "IMPACT_BASE_DIFF_FAILED"
        );
        assert!(paths.is_empty());
        let failed_report = autogenesis_impact_report_from_paths(
            &json!({"commit": "test"}),
            "HEAD",
            paths,
            diff_source,
        );
        assert_eq!(failed_report["changed_paths"], json!([]));
        assert_eq!(failed_report["acceptance_eligible"], false);

        let (empty_paths, empty_source) = collect_changed_paths(
            "HEAD",
            &ChangedPathCommandOutput::successful(b""),
            &ChangedPathCommandOutput::successful(b""),
        );
        assert!(empty_paths.is_empty());
        assert_eq!(empty_source["acceptance_eligible"], true);
        assert_eq!(empty_source["changed_path_count"], 0);
        assert_eq!(empty_source["delta_present"], false);
        assert_eq!(empty_source["no_delta_observed"], true);

        let (unbound_paths, unbound_source) = collect_changed_paths_with_generation(
            "HEAD",
            &ChangedPathCommandOutput::successful(b""),
            &ChangedPathCommandOutput::successful(b""),
            Err(anyhow::anyhow!("generation unavailable")),
            Ok("generation-after".to_string()),
        );
        assert!(unbound_paths.is_empty());
        assert_eq!(unbound_source["acceptance_eligible"], false);
        assert_eq!(unbound_source["source_generation_stable"], false);
        assert_eq!(unbound_source["no_delta_observed"], false);
        assert_eq!(
            unbound_source["blocking_reason"],
            "IMPACT_SOURCE_GENERATION_UNSTABLE"
        );
        let unbound_impact = autogenesis_impact_report_from_paths(
            &json!({"commit": "test"}),
            "HEAD",
            unbound_paths,
            unbound_source,
        );
        assert_eq!(unbound_impact["acceptance_eligible"], false);
        assert_eq!(
            unbound_impact["blocking_reason"],
            "IMPACT_SOURCE_GENERATION_UNSTABLE"
        );
    }

    #[test]
    fn changed_path_collector_rejects_invalid_utf8_and_nul_framing() {
        let invalid_utf8 = ChangedPathCommandOutput::successful(&[0xff, 0]);
        let invalid_nul = ChangedPathCommandOutput::successful(b"kernel/src/new.rs");
        let empty = ChangedPathCommandOutput::successful(b"");

        let (utf8_paths, utf8_source) = collect_changed_paths("HEAD", &invalid_utf8, &empty);
        assert!(utf8_paths.is_empty());
        assert_eq!(utf8_source["acceptance_eligible"], false);
        assert_eq!(
            utf8_source["tracked_diff"]["blocking_reason"],
            "IMPACT_CHANGED_PATH_SOURCE_INVALID_UTF8"
        );

        let (nul_paths, nul_source) = collect_changed_paths("HEAD", &empty, &invalid_nul);
        assert!(nul_paths.is_empty());
        assert_eq!(nul_source["acceptance_eligible"], false);
        assert_eq!(
            nul_source["untracked_files"]["blocking_reason"],
            "IMPACT_CHANGED_PATH_SOURCE_INVALID_NUL_FRAME"
        );
    }

    #[test]
    fn changed_path_git_inventory_rejects_option_shaped_base_before_git() {
        let repo = git_fixture();

        let (clean_paths, clean_source) = changed_files_for_impact_base_in(repo.path(), "HEAD");
        assert!(clean_paths.is_empty());
        assert_eq!(clean_source["acceptance_eligible"], true);
        assert_eq!(clean_source["changed_path_count"], 0);
        assert_eq!(clean_source["delta_present"], false);
        assert_eq!(clean_source["no_delta_observed"], true);

        let (paths, source) = changed_files_for_impact_base_in(repo.path(), "--cached");

        assert!(paths.is_empty());
        assert_eq!(source["acceptance_eligible"], false);
        assert_eq!(source["base_argument_valid"], false);
        assert_eq!(source["no_delta_observed"], false);
        assert_eq!(source["tracked_diff_status_success"], false);
        assert_eq!(
            source["tracked_diff"]["blocking_reason"],
            "IMPACT_BASE_ARGUMENT_INVALID"
        );
    }

    #[test]
    fn changed_path_git_inventory_treats_none_as_a_real_tracked_or_untracked_path() {
        let repo = git_fixture();
        fs::write(repo.path().join("none"), "untracked\n").expect("write untracked none");

        let (untracked_paths, untracked_source) =
            changed_files_for_impact_base_in(repo.path(), "HEAD");
        assert_eq!(untracked_paths, vec!["none".to_string()]);
        assert_eq!(untracked_source["changed_path_count"], 1);
        assert_eq!(untracked_source["delta_present"], true);
        assert_eq!(untracked_source["no_delta_observed"], false);

        run_git(repo.path(), &["add", "--", "none"]);
        run_git(repo.path(), &["commit", "--quiet", "-m", "track none"]);
        fs::write(repo.path().join("none"), "tracked modification\n").expect("modify tracked none");

        let (tracked_paths, tracked_source) = changed_files_for_impact_base_in(repo.path(), "HEAD");
        assert_eq!(tracked_paths, vec!["none".to_string()]);
        assert_eq!(tracked_source["changed_path_count"], 1);
        assert_eq!(tracked_source["delta_present"], true);
        assert_eq!(tracked_source["no_delta_observed"], false);
    }

    #[test]
    fn only_an_observed_unchanged_matrix_can_skip_retirement_tests() {
        let repo = git_fixture();
        let root = repo.path();
        let manifest = root.join(AUTOGENESIS_IMPACT_MANIFEST_PATH);
        fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        let mut doc = json!({
            "schema": autogenesis_core::impact_manifest::AUTOGENESIS_IMPACT_MANIFEST_SCHEMA,
            "version": "v1", "owner": "fixture",
            "rules": [{"rule_id":"retirement", "path_root":"runtime/", "match":"prefix",
                "class":"tests", "baseline_effect":"none", "scenario":"test",
                "verification":autogenesis_core::fault_matrix_gate::FAULT_MATRIX_GATES[0].command}]
        });
        fs::write(&manifest, serde_json::to_vec(&doc).unwrap()).unwrap();
        run_git(root, &["add", "--", AUTOGENESIS_IMPACT_MANIFEST_PATH]);
        run_git(root, &["commit", "-qm", "manifest"]);
        // A different encoding of the same routing is a real modified file.
        fs::write(&manifest, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
        let observation = || {
            let (_, source) = changed_files_for_impact_base_in(root, "HEAD");
            assert_eq!(source["acceptance_eligible"], true);
            source["tracked_diff"]["unchanged_fault_matrix"].clone()
        };
        assert!(observation()["base_blob"].is_string());
        doc["rules"][0]["verification"] = json!("cargo test --package autogenesis_core gate_plan");
        fs::write(&manifest, serde_json::to_vec(&doc).unwrap()).unwrap();
        assert!(observation().is_null());
    }

    #[test]
    fn changed_path_git_inventory_expands_cross_domain_rename_and_keeps_deletion() {
        let repo = git_fixture();
        fs::create_dir_all(repo.path().join("kernel/src")).expect("create kernel fixture");
        fs::write(repo.path().join("kernel/src/old.rs"), "old\n").expect("write old source");
        fs::write(repo.path().join("obsolete.rs"), "obsolete\n").expect("write deletion source");
        run_git(
            repo.path(),
            &["add", "--", "kernel/src/old.rs", "obsolete.rs"],
        );
        run_git(repo.path(), &["commit", "--quiet", "-m", "domain sources"]);

        fs::create_dir_all(repo.path().join("docs")).expect("create docs fixture");
        run_git(
            repo.path(),
            &["mv", "--", "kernel/src/old.rs", "docs/new.md"],
        );
        fs::write(
            repo.path().join("docs/new.md"),
            "staged rename plus unstaged edit\n",
        )
        .expect("modify renamed destination");
        fs::remove_file(repo.path().join("obsolete.rs")).expect("delete tracked source");

        let (paths, source) = changed_files_for_impact_base_in(repo.path(), "HEAD");

        assert_eq!(
            paths,
            vec![
                "docs/new.md".to_string(),
                "kernel/src/old.rs".to_string(),
                "obsolete.rs".to_string(),
            ]
        );
        assert_eq!(source["acceptance_eligible"], true);
        assert_eq!(source["changed_path_count"], 3);
        assert_eq!(source["tracked_diff"]["path_count"], 3);
        assert_eq!(source["tracked_diff"]["modified_regular_paths"], json!([]));
    }

    #[test]
    fn development_cycle_inventory_uses_the_parent_probe_and_one_post_scan_probe() {
        let repo = git_fixture();
        fs::write(repo.path().join("README.md"), "edited\n").expect("tracked edit");
        let probes = std::cell::Cell::new(0);
        let (paths, source) =
            changed_files_after_parent_probe_in(repo.path(), "HEAD", "fixture-generation", || {
                probes.set(probes.get() + 1);
                Ok("fixture-generation".to_string())
            });
        assert_eq!(probes.get(), 1, "only the post-scan probe runs");
        assert_eq!(paths, vec!["README.md".to_string()]);
        assert_eq!(source["acceptance_eligible"], true);
        assert_eq!(source["generation_before"], "fixture-generation");
        assert_eq!(source["generation_after"], "fixture-generation");
        assert_eq!(source["stable_source_generation"], "fixture-generation");
        assert_eq!(
            source["generation_probe_mode"],
            "parent_probe_before_scan_plus_post_scan_probe"
        );
        assert_eq!(source["generation_fence_owner"], "development_cycle_parent");

        let (paths, source) =
            changed_files_after_parent_probe_in(repo.path(), "HEAD", "fixture-generation", || {
                Ok("fixture-generation-after-edit".to_string())
            });
        assert!(
            paths.is_empty(),
            "drift after the parent probe is unaccepted"
        );
        assert_eq!(source["acceptance_eligible"], false);
        assert_eq!(source["source_generation_stable"], false);
        assert_eq!(source["generation_before"], "fixture-generation");
        assert_eq!(source["generation_after"], "fixture-generation-after-edit");
        assert_eq!(
            source["blocking_reason"],
            "IMPACT_SOURCE_GENERATION_UNSTABLE"
        );

        let (paths, source) =
            changed_files_after_parent_probe_in(repo.path(), "HEAD", "fixture-generation", || {
                bail!("probe unavailable")
            });
        assert!(paths.is_empty(), "a failed post-scan probe is unaccepted");
        assert_eq!(source["acceptance_eligible"], false);
        assert_eq!(source["generation_after"], Value::Null);
        assert_eq!(source["generation_after_error"], "probe unavailable");
    }

    #[test]
    fn changed_path_git_inventory_rejects_mutation_between_tracked_and_untracked_scans() {
        let repo = git_fixture();
        let generation = std::rc::Rc::new(std::cell::RefCell::new(
            "fixture-generation-before".to_string(),
        ));
        let probe_generation = generation.clone();
        let mutate_generation = generation.clone();
        let repo_path = repo.path().to_path_buf();

        let (paths, source) = changed_files_for_impact_base_with_probe(
            repo.path(),
            "HEAD",
            move || Ok(probe_generation.borrow().clone()),
            move || {
                fs::write(repo_path.join("staged-between-scans.rs"), "mutation\n")
                    .expect("write between-scan mutation");
                run_git(&repo_path, &["add", "--", "staged-between-scans.rs"]);
                *mutate_generation.borrow_mut() = "fixture-generation-after".to_string();
            },
        );

        assert!(paths.is_empty());
        assert_eq!(source["acceptance_eligible"], false);
        assert_eq!(source["source_generation_stable"], false);
        assert_eq!(source["generation_before"], "fixture-generation-before");
        assert_eq!(source["generation_after"], "fixture-generation-after");
        assert_eq!(source["stable_source_generation"], Value::Null);
        assert_eq!(source["no_delta_observed"], false);
        assert_eq!(
            source["blocking_reason"],
            "IMPACT_SOURCE_GENERATION_UNSTABLE"
        );
    }
}

pub(super) fn dev_loop_missing_target_health_value() -> Value {
    json!({
        "schema": "kagiroi.autogenesis.target_health.v1",
        "run_id": "target-session-missing",
        "release_proof": false,
        "acceptance_eligible": false,
        "role": DIAGNOSTIC_ROLE,
        "blocking_reason": "TARGET_SESSION_MISSING",
    })
}

/// Check the diagnostic comparison before a target is started or touched.
pub(super) fn standalone_base_commit(repo: &Path, base: &str) -> Result<()> {
    anyhow::ensure!(
        base.len() == 40
            && base
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
        "--base-commit requires a full lowercase Git commit ID"
    );
    let ancestor = Command::new("git")
        .current_dir(repo)
        .args(["merge-base", "--is-ancestor", base, "HEAD"])
        .output()
        .context("check standalone comparison commit")?;
    anyhow::ensure!(
        ancestor.status.success(),
        "--base-commit must be an ancestor of HEAD"
    );
    // merge-base peels annotated tags. The supplied ID must itself name a commit.
    let kind = Command::new("git")
        .current_dir(repo)
        .args(["cat-file", "-t", base])
        .output()?;
    anyhow::ensure!(
        kind.status.success() && kind.stdout == b"commit\n",
        "--base-commit must name a commit object"
    );
    Ok(())
}

pub(super) fn standalone_impact(git: &Value, base: &str) -> Result<Value, &'static str> {
    let impact = autogenesis_impact_report_value_with_base(git, base);
    if impact["acceptance_eligible"] != true || impact["delta_present"] != true {
        return Err("LIVE_STANDALONE_IMPACT_UNAVAILABLE");
    }
    Ok(impact)
}

pub(super) fn scenario_selection_report_value(impact: &Value, requested: &str) -> Value {
    let scenarios = impact
        .get("classifications")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("scenario").and_then(Value::as_str))
                .filter(|scenario| *scenario != "frontier-only")
                .fold(vec![requested.to_string()], |mut acc, scenario| {
                    if !acc.iter().any(|item| item == scenario) {
                        acc.push(scenario.to_string());
                    }
                    acc
                })
        })
        .unwrap_or_else(|| vec![requested.to_string()]);
    let full_qemu_run_required = scenarios.iter().any(|scenario| {
        scenario == "autogenesis-qemu-control-plane" || scenario == "boot-to-dawn-screen"
    });
    json!({
        "schema": "kagiroi.autogenesis.scenario_selection_report.v1",
        "requested_scenario": requested,
        "selected_scenarios": scenarios,
        "impact_digest": sha256_json(impact),
        "full_qemu_run_required": full_qemu_run_required,
        "docs_only_change_set": impact.get("docs_only_change_set").cloned().unwrap_or(json!(false)),
        "docs_only_triggers_full_qemu": impact.get("docs_only_change_set").and_then(Value::as_bool) == Some(true) && full_qemu_run_required,
        "release_proof": false,
        "role": "fast_path_structured_receipt",
        "acceptance_eligible": true,
        "blocking_reason": "not_applicable",
    })
}

pub(super) fn dev_loop_baseline_report_value(
    baseline: &Value,
    impact: &Value,
    phase: &str,
) -> Value {
    let git = git_provenance_from_sources(&[baseline, impact]);
    let baseline_ready = baseline.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    let current_status_digest = impact.pointer("/git/status_digest").and_then(Value::as_str);
    let baseline_status_digest = baseline
        .get("baseline_artifact")
        .and_then(|artifact| artifact.pointer("/target/git/status_digest"))
        .and_then(Value::as_str);
    let source_digest_bound = current_status_digest.is_some() && baseline_status_digest.is_some();
    let baseline_matches_current_source =
        source_digest_bound && current_status_digest == baseline_status_digest;
    let impact_would_invalidate = impact
        .get("classifications")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| {
                matches!(
                    item.get("baseline_effect").and_then(Value::as_str),
                    Some("display-ready-and-later-invalid")
                        | Some("artifact-stream-ready-and-later-invalid")
                        | Some("storage-domain-baseline-invalid")
                        | Some("impact-review-required")
                )
            })
        });
    let stale = baseline_ready && impact_would_invalidate && !baseline_matches_current_source;
    let accepted = baseline_ready && !stale;
    json!({
        "schema": "kagiroi.autogenesis.dev_loop_baseline_report.v1",
        "git": git,
        "phase": phase,
        "probe": baseline,
        "stale": stale,
        "source_digest_bound": source_digest_bound,
        "baseline_matches_current_source": baseline_matches_current_source,
        "impact_would_invalidate_if_source_mismatched": impact_would_invalidate,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else if stale { "BASELINE_STALE" } else { "BASELINE_NOT_READY" },
    })
}

pub(super) fn baseline_invalidation_from_impact_engine_value(impact: &Value) -> Value {
    let git = git_provenance_from_sources(&[impact]);
    let invalidating = impact
        .get("classifications")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| {
                    matches!(
                        item.get("baseline_effect").and_then(Value::as_str),
                        Some("display-ready-and-later-invalid")
                            | Some("artifact-stream-ready-and-later-invalid")
                            | Some("storage-domain-baseline-invalid")
                            | Some("impact-review-required")
                            | Some("controller-cache-invalid")
                    )
                })
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let baseline_stale = invalidating.iter().any(|item| {
        !matches!(
            item.get("baseline_effect").and_then(Value::as_str),
            Some("controller-cache-invalid")
        )
    });
    json!({
        "schema": "kagiroi.autogenesis.impact_engine.v1",
        "git": git,
        "artifact_kind": "baseline-invalidation-from-impact",
        "artifacts": ["baseline-invalidation-from-impact.json"],
        "impact_digest": sha256_json(impact),
        "invalidating_classifications": invalidating,
        "baseline_stale": baseline_stale,
        "docs_only_changes_do_not_invalidate_guest_baseline": true,
        "controller_cache_invalidation_is_not_guest_baseline_stale": true,
        "baseline_invalidation_generated": true,
        "release_proof": false,
        "role": "fast_path_structured_receipt",
        "acceptance_eligible": true,
        "blocking_reason": "not_applicable",
    })
}

pub(super) fn dev_loop_restore_baseline(target: Option<&Value>, baseline: &str) -> Value {
    let git = git_provenance_from_sources(&[target.unwrap_or(&Value::Null)]);
    let Some(target) = target else {
        return json!({
            "schema": "kagiroi.autogenesis.dev_loop_baseline_restore_receipt.v1",
            "git": git,
            "baseline": baseline,
            "release_proof": false,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": "TARGET_SESSION_MISSING_FOR_RESTORE",
        });
    };
    let tag = format!("baseline-{baseline}");
    match connect_target_qmp(target)
        .and_then(|mut conn| execute_target_restore(&mut conn, target, &tag))
    {
        Ok(receipt) => receipt,
        Err(err) => json!({
            "schema": "kagiroi.autogenesis.dev_loop_baseline_restore_receipt.v1",
            "git": git,
            "baseline": baseline,
            "tag": tag,
            "target_digest": format!("sha256:{}", sha256_json(target)),
            "release_proof": false,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": format!("BASELINE_RESTORE_FAILED:{err}"),
        }),
    }
}
