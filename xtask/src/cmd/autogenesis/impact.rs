use super::*;
#[cfg(test)]
pub(super) use autogenesis_core::impact_manifest::manifest_classification_for_path;
#[cfg(test)]
use autogenesis_core::impact_manifest::{
    AUTOGENESIS_IMPACT_MANIFEST_SCHEMA, IMPACT_MANIFEST_STALE_PATH_ROOT,
};
use autogenesis_core::impact_manifest::{
    IMPACT_MANIFEST_INVALID, IMPACT_MANIFEST_ROOT_MISSING, invalid_impact_manifest_report,
};
pub(super) use autogenesis_core::impact_manifest::{
    ImpactManifestLoad, manifest_driven_autogenesis_impact_report_from_paths,
};
#[cfg(test)]
use std::collections::BTreeSet;

pub(super) const AUTOGENESIS_IMPACT_MANIFEST_PATH: &str =
    "docs/reference/traceability/autogenesis-impact-manifest.json";

/// The source-bound input of one impact evaluation: the git provenance and
/// the changed-path inventory observed at one source generation. A parent
/// cycle builds it once and
/// hands the same value to Impact and GatePlan, so one cycle does not rescan
/// the working tree. The parent keeps owning the source fence around it.
#[derive(Clone, Debug)]
pub(super) struct ImpactInventory {
    pub(super) source_generation: String,
    pub(super) git: Value,
    pub(super) changed_paths: Vec<String>,
    pub(super) diff_source: Value,
}

pub(super) fn run_impact(args: &ImpactArgs) -> Result<()> {
    run_impact_with_inventory(args, None).map(|_| ())
}

/// The canonical DevelopmentCycle impact. `source_generation` is the cycle's
/// probe taken after generation preparation; the returned inventory is the
/// only changed-path scan of the cycle and is passed on to GatePlan.
pub(super) fn run_impact_for_development_cycle(
    args: &ImpactArgs,
    source_generation: &str,
) -> Result<ImpactInventory> {
    let inventory = impact_inventory_at_generation(&args.base, source_generation)?;
    run_impact_with_inventory(args, Some(inventory))?
        .context("development cycle impact inventory missing")
}

fn impact_inventory_at_generation(base: &str, source_generation: &str) -> Result<ImpactInventory> {
    if !source_generation
        .strip_prefix("sha256:")
        .is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    {
        bail!("impact inventory source generation is invalid");
    }
    let git = git_provenance().unwrap_or_else(|err| json!({"error": err.to_string()}));
    let (changed_paths, diff_source) =
        changed_files_for_impact_base_after_parent_probe(base, source_generation);
    Ok(ImpactInventory {
        source_generation: source_generation.to_string(),
        git,
        changed_paths,
        diff_source,
    })
}

fn run_impact_with_inventory(
    args: &ImpactArgs,
    inventory: Option<ImpactInventory>,
) -> Result<Option<ImpactInventory>> {
    prepare_impact_artifact_dir(args)?;
    let impact = match inventory.as_ref() {
        Some(inventory) => autogenesis_impact_report_from_paths(
            &inventory.git,
            &args.base,
            inventory.changed_paths.clone(),
            inventory.diff_source.clone(),
        ),
        None => {
            let git = git_provenance().unwrap_or_else(|err| json!({"error": err.to_string()}));
            autogenesis_impact_report_value_with_base(&git, &args.base)
        }
    };
    let selection = scenario_selection_report_value(&impact, "frontier-only");
    let minimal_plan = minimal_verification_plan_value(&selection);
    let invalidation = baseline_invalidation_from_impact_engine_value(&impact);
    let accepted = impact.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        && selection
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(true)
        && minimal_plan
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(true)
        && invalidation
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(true);
    write_json(
        &args.artifact_dir.join("autogenesis-impact-report.json"),
        &impact,
    )?;
    write_json(
        &args.artifact_dir.join("scenario-selection-report.json"),
        &selection,
    )?;
    write_json(
        &args.artifact_dir.join("minimal-verification-plan.json"),
        &minimal_plan,
    )?;
    write_json(
        &args
            .artifact_dir
            .join("baseline-invalidation-from-impact.json"),
        &invalidation,
    )?;
    write_artifact_hashes(&args.artifact_dir, IMPACT_ENGINE_ARTIFACTS)?;
    if args.strict && !accepted {
        let reason = [&impact, &selection, &minimal_plan, &invalidation]
            .iter()
            .find_map(|value| {
                value
                    .get("blocking_reason")
                    .and_then(Value::as_str)
                    .filter(|reason| *reason != "not_applicable")
            })
            .unwrap_or("IMPACT_ENGINE_INCOMPLETE");
        bail!("autogenesis impact strict failed: {reason}");
    }
    Ok(inventory)
}

fn prepare_impact_artifact_dir(args: &ImpactArgs) -> Result<()> {
    fs::create_dir_all(&args.artifact_dir)
        .with_context(|| format!("create {}", args.artifact_dir.display()))?;
    Ok(())
}

pub(super) fn load_impact_manifest(path: &Path) -> ImpactManifestLoad {
    let readable_path = if path.exists() {
        path.to_path_buf()
    } else {
        match impact_manifest_repo_root() {
            Ok(root) => root.join(path),
            Err(err) => {
                return invalid_impact_manifest_report(
                    path,
                    json!([{
                        "blocking_reason": IMPACT_MANIFEST_INVALID,
                        "error": format!("{err:#}"),
                        "acceptance_eligible": false,
                    }]),
                );
            }
        }
    };
    match fs::read_to_string(&readable_path) {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => impact_manifest_from_value(path, value),
            Err(err) => invalid_impact_manifest_report(
                path,
                json!([{
                    "blocking_reason": IMPACT_MANIFEST_INVALID,
                    "error": err.to_string(),
                    "acceptance_eligible": false,
                }]),
            ),
        },
        Err(err) => invalid_impact_manifest_report(
            path,
            json!([{
                "blocking_reason": IMPACT_MANIFEST_ROOT_MISSING,
                "path": path.display().to_string(),
                "error": err.to_string(),
                "acceptance_eligible": false,
            }]),
        ),
    }
}

/// Parse a manifest document, checking rule roots against this checkout.
fn impact_manifest_from_value(path: &Path, value: Value) -> ImpactManifestLoad {
    autogenesis_core::impact_manifest::impact_manifest_from_value(path, value, &|relative| {
        // Without a resolved checkout no root exists: the rule is reported missing.
        impact_manifest_repo_root().is_ok_and(|root| root.join(relative).exists())
    })
}

fn impact_manifest_repo_root() -> Result<PathBuf> {
    crate::env::env_utils::try_workspace_root()
}

#[cfg(test)]
mod impact_manifest_tests {
    use super::*;

    /// #239 fix 6: every verification command of every rule plans to an
    /// executor contract that can complete. A bare `python3 scripts/tests/...`
    /// or `bash -n ...` had no typed artifact and no process-exit contract, so
    /// a cycle that selected it always stopped at
    /// `CHILD_TYPED_ARTIFACT_EXPECTATION_MISSING`.
    #[test]
    fn every_manifest_verification_has_a_completable_executor_contract() {
        use autogenesis_core::gate_plan::{
            GatePlanInput, gate_spec_for_command, normalize_gate_command,
        };
        use autogenesis_core::impact_manifest::expanded_impact_rules;
        let raw = fs::read_to_string(
            impact_manifest_repo_root()
                .expect("test executor tree")
                .join(AUTOGENESIS_IMPACT_MANIFEST_PATH),
        )
        .expect("read impact manifest");
        let manifest: Value = serde_json::from_str(&raw).expect("parse impact manifest");
        let rules = expanded_impact_rules(&manifest).expect("impact rules");
        let mut checked = 0;
        let args = GatePlanInput {
            artifact_dir: PathBuf::from("out/test/manifest-contracts"),
            full: false,
        };
        for rule in &rules {
            let rule_id = rule["rule_id"].as_str().expect("rule_id");
            let verification = rule["verification"].as_str().expect("verification");
            for raw_command in verification.split(';').map(str::trim) {
                assert!(
                    !raw_command.starts_with("python")
                        && !raw_command.starts_with("bash ")
                        && !raw_command.starts_with("/usr/bin/python3"),
                    "{rule_id}: bare script obligation {raw_command}"
                );
                let command = normalize_gate_command(raw_command, &args);
                if command.is_empty() {
                    continue;
                }
                let gate = gate_spec_for_command(&command, "manifest", "manifest", rule_id, &args);
                if let Err(reason) = autogenesis_core::gate_executor::contract(&gate) {
                    panic!("{rule_id}: {raw_command}: {reason}");
                }
                match gate.completion_contract.as_str() {
                    "process_exit" => {}
                    "typed_artifact" => assert!(
                        gate.expected_artifact_path.is_some()
                            && gate.expected_artifact_schema.is_some(),
                        "{rule_id}: {raw_command} has no typed artifact"
                    ),
                    other => panic!("{rule_id}: {raw_command}: completion {other}"),
                }
                checked += 1;
            }
        }
        assert!(checked > 300, "checked {checked} obligations");
    }

    /// Issue #195 D2a moved the broker_policy_v1 and power_controller_retirement
    /// test targets from xtask to kagiroi_contract_checks. Every selector that ran
    /// them as part of an xtask test command now also names the new package with
    /// the same filter, and no selector names them in xtask any more.
    #[test]
    fn contract_checks_run_wherever_their_xtask_selectors_ran() {
        let raw = fs::read_to_string(
            impact_manifest_repo_root()
                .expect("test executor tree")
                .join(AUTOGENESIS_IMPACT_MANIFEST_PATH),
        )
        .expect("read impact manifest");
        let manifest: Value = serde_json::from_str(&raw).expect("parse impact manifest");
        let followers = [
            (
                "cargo test --package xtask",
                "cargo test --package kagiroi_contract_checks",
            ),
            (
                "cargo test --package xtask displayos",
                "cargo test --package kagiroi_contract_checks displayos",
            ),
        ];
        let mut followed = 0;
        for rule in autogenesis_core::impact_manifest::expanded_impact_rules(&manifest)
            .expect("impact rules")
        {
            let verification = rule["verification"].as_str().expect("verification");
            let commands = verification.split(';').map(str::trim).collect::<Vec<_>>();
            for command in &commands {
                assert!(
                    !(command.contains("--package xtask")
                        && (command.contains("broker_policy_v1")
                            || command.contains("power_controller_retirement"))),
                    "{}: {command}",
                    rule["rule_id"]
                );
            }
            for (xtask, contract) in followers {
                if commands.contains(&xtask) {
                    assert!(commands.contains(&contract), "{}", rule["rule_id"]);
                    followed += 1;
                }
            }
        }
        assert!(
            followed >= 3,
            "selectors that ran the moved checks: {followed}"
        );
        let manifest = load_impact_manifest(Path::new(AUTOGENESIS_IMPACT_MANIFEST_PATH));
        for (path, command) in [
            (
                "crates/kagiroi_contract_checks/tests/broker_policy_v1.rs",
                "cargo test --package kagiroi_contract_checks --test broker_policy_v1",
            ),
            (
                "crates/kagiroi_contract_checks/tests/power_controller_retirement.rs",
                "cargo test --package kagiroi_contract_checks --test power_controller_retirement",
            ),
            (
                "crates/kagiroi_contract_checks/Cargo.toml",
                "cargo test --package kagiroi_contract_checks",
            ),
            (
                "tools/kagiroi_broker/src/policy.rs",
                "cargo test --package kagiroi_broker; cargo test --package kagiroi_contract_checks --test broker_policy_v1",
            ),
        ] {
            let class = manifest_classification_for_path(path, &manifest);
            assert_eq!(class["acceptance_eligible"], true, "{path}");
            assert_eq!(class["verification"], command, "{path}");
        }
    }

    /// boundary-policy compares each of these files with a pinned digest. A
    /// change to one must select that gate in the same cycle; otherwise the
    /// drift is found only by a later, unrelated change (#175 review).
    #[test]
    fn every_cargo_authority_input_selects_the_boundary_policy_gate() {
        let manifest = load_impact_manifest(Path::new(AUTOGENESIS_IMPACT_MANIFEST_PATH));
        assert!(manifest.acceptance_eligible);
        for path in crate::cmd::boundary_policy::KERNEL_CARGO_AUTHORITY_PATHS_V2 {
            let class = manifest_classification_for_path(path, &manifest);
            assert_eq!(class["manifest_match"], "exact", "{path}");
            assert_eq!(class["acceptance_eligible"], true, "{path}");
            let verification = class["verification"].as_str().unwrap();
            assert!(
                verification
                    .split("; ")
                    .any(|gate| gate == "host-gate boundary-policy"),
                "{path}: {verification}"
            );
        }
        // The manifests keep what the rule of their directory requires.
        for path in ["kernel/Cargo.toml", "abi/Cargo.toml"] {
            let class = manifest_classification_for_path(path, &manifest);
            let source = manifest_classification_for_path(
                &path.replace("Cargo.toml", "Cargo.toml.other"),
                &manifest,
            );
            assert_eq!(source["manifest_match"], "prefix", "{path}");
            assert_eq!(class["requires_live"], source["requires_live"], "{path}");
            assert_eq!(
                class["verification"].as_str().unwrap(),
                format!(
                    "{}; host-gate boundary-policy",
                    source["verification"].as_str().unwrap()
                ),
                "{path}"
            );
        }
    }

    #[test]
    fn impact_creates_its_artifact_directory() {
        let directory = tempfile::tempdir().expect("tempdir");
        let full_path = directory.path().join("full/created");
        let full_args = ImpactArgs {
            base: "HEAD".to_string(),
            artifact_dir: full_path.clone(),
            strict: false,
        };
        prepare_impact_artifact_dir(&full_args).expect("full preparation");
        assert!(full_path.is_dir());
    }

    #[test]
    fn impact_report_selects_minimal_scenarios_from_paths() {
        assert_eq!(
            classify_impact_path("xtask/src/qemu/qmp.rs").2,
            "qmp-backend-tests"
        );
        assert_eq!(
            classify_impact_path("libraryOS/displayos/src/ui/dawn.rs").2,
            "hotload-displayos-dawn"
        );
        assert_eq!(
            classify_impact_path("docs/ops/runbooks/autogenesis-xtask-cli.md").3,
            "docgen doc-index; check doc-lint; check boundary-policy"
        );
    }

    /// A path without a rule stops every check of the change that touches it.
    /// Find it here, before a contributor does.
    #[test]
    fn every_tracked_file_has_an_impact_rule() {
        let root = impact_manifest_repo_root().expect("workspace root");
        let output = std::process::Command::new("git")
            .current_dir(&root)
            .args(["ls-files", "-z"])
            .output()
            .expect("run git ls-files");
        assert!(output.status.success(), "git ls-files failed");
        let manifest = load_impact_manifest(Path::new(AUTOGENESIS_IMPACT_MANIFEST_PATH));
        let tracked = String::from_utf8(output.stdout).expect("UTF-8 paths");
        let paths = tracked.split_terminator('\0').collect::<Vec<_>>();
        assert!(!paths.is_empty(), "git ls-files listed nothing");
        let missing = paths
            .into_iter()
            .filter(|path| {
                manifest_classification_for_path(path, &manifest)["acceptance_eligible"] != true
            })
            .collect::<Vec<_>>();
        assert!(
            missing.is_empty(),
            "add a rule to {AUTOGENESIS_IMPACT_MANIFEST_PATH} for: {missing:#?}"
        );
    }

    #[test]
    fn impact_manifest_fails_closed_for_missing_roots_and_fallback_paths() {
        let missing_root_manifest = impact_manifest_from_value(
            Path::new("docs/reference/traceability/autogenesis-impact-manifest.json"),
            json!({
                "schema": AUTOGENESIS_IMPACT_MANIFEST_SCHEMA,
                "rules": [
                    {
                        "rule_id": "missing",
                        "path_root": "missing/autogenesis/root/",
                        "match": "prefix",
                        "class": "displayos",
                        "baseline_effect": "display-ready-and-later-invalid",
                        "scenario": "hotload-displayos-dawn",
                        "verification": "autogenesis dev-loop"
                    }
                ]
            }),
        );
        assert!(!missing_root_manifest.acceptance_eligible);
        assert_eq!(
            missing_root_manifest.blocking_reason,
            IMPACT_MANIFEST_ROOT_MISSING
        );

        let duplicate_rule_manifest = impact_manifest_from_value(
            Path::new("docs/reference/traceability/autogenesis-impact-manifest.json"),
            json!({
                "schema": AUTOGENESIS_IMPACT_MANIFEST_SCHEMA,
                "rules": [
                    {
                        "rule_id": "duplicate",
                        "path_root": "docs/goal.md",
                        "match": "exact",
                        "class": "docs",
                        "baseline_effect": "guest-baseline-may-remain-valid",
                        "scenario": "docs-governance",
                        "verification": "check doc-lint"
                    },
                    {
                        "rule_id": "duplicate",
                        "path_root": "docs/goal.md",
                        "match": "exact",
                        "class": "docs",
                        "baseline_effect": "guest-baseline-may-remain-valid",
                        "scenario": "docs-governance",
                        "verification": "check doc-lint"
                    }
                ]
            }),
        );
        assert!(!duplicate_rule_manifest.acceptance_eligible);
        assert_eq!(
            duplicate_rule_manifest.blocking_reason,
            IMPACT_MANIFEST_INVALID
        );

        let fallback = autogenesis_impact_report_from_paths(
            &json!({"status_digest": "test"}),
            "fixture",
            vec!["unmapped/new-domain/file.rs".to_string()],
            json!({"acceptance_eligible": true}),
        );
        assert_eq!(fallback["acceptance_eligible"], false);
        assert_eq!(fallback["blocking_reason"], IMPACT_MANIFEST_STALE_PATH_ROOT);
        assert_eq!(
            fallback["classifications"][0]["blocking_reason"],
            IMPACT_MANIFEST_STALE_PATH_ROOT
        );

        let real_none_path = autogenesis_impact_report_from_paths(
            &json!({"status_digest": "test"}),
            "fixture",
            vec!["none".to_string()],
            json!({"acceptance_eligible": true}),
        );
        assert_eq!(real_none_path["changed_path_count"], 1);
        assert_eq!(real_none_path["delta_present"], true);
        assert_eq!(real_none_path["no_delta_observed"], false);
        assert_eq!(real_none_path["classifications"][0]["class"], "source");
        assert_eq!(
            real_none_path["classifications"][0]["manifest_rule_id"],
            "fallback-stale-path-root"
        );
    }

    #[test]
    fn source_license_and_manifest_rules_preserve_domain_checks() {
        let manifest = load_impact_manifest(Path::new(AUTOGENESIS_IMPACT_MANIFEST_PATH));
        assert!(manifest.acceptance_eligible);
        let classify = |path| manifest_classification_for_path(path, &manifest);
        let root = classify("Cargo.toml");
        let property = classify("tests/property/Cargo.toml");
        assert_eq!(property["acceptance_eligible"], true);
        assert_eq!(property["verification"], root["verification"]);
        let boot = classify("boot/Cargo.toml");
        assert_eq!(boot["requires_live"], true);
        let kernel = classify("kernel/Cargo.toml");
        let license = classify("LICENSE");
        let notices = classify("THIRD_PARTY.md");
        for (rule, required) in [(boot, kernel), (license, notices)] {
            assert_eq!(rule["acceptance_eligible"], true);
            let gates = rule["verification"].as_str().unwrap();
            for gate in required["verification"].as_str().unwrap().split("; ") {
                assert!(gates.split("; ").any(|item| item == gate), "{gate}");
            }
            assert!(gates.contains("host-gate build-orchestration"));
        }
        for path in [
            "LICENSE.local",
            "boot/Cargo.toml.old",
            "tests/other/Cargo.toml",
        ] {
            assert_eq!(classify(path)["acceptance_eligible"], false, "{path}");
        }
    }

    #[test]
    fn ci_inputs_run_the_local_checkout_checks_without_requesting_live() {
        let manifest = load_impact_manifest(Path::new(AUTOGENESIS_IMPACT_MANIFEST_PATH));
        let workflow = ".github/workflows/xtask-ci.yml";
        let class = manifest_classification_for_path(workflow, &manifest);
        assert_eq!(class["acceptance_eligible"], true);
        assert_eq!(class["requires_live"], false);
        assert_eq!(class["manifest_match"], "exact");
        let checks: Vec<_> = class["verification"]
            .as_str()
            .unwrap()
            .split("; ")
            .collect();
        for check in [
            "host-gate build-orchestration",
            "cargo check --package xtask --all-targets",
            "cargo test --package xtask tests::ci_",
        ] {
            assert!(checks.contains(&check), "{check}");
        }
    }

    /// #160 E11a review 9 (§20.3): the fault matrix's own gate is chosen from
    /// what the matrix really runs, and every rule that chooses it keeps the
    /// Task tests. One rule decides a path (the first that matches), so each
    /// row is checked through the real manifest.
    #[test]
    fn the_fault_matrix_gate_is_selected_from_real_dependencies() {
        use autogenesis_core::fault_matrix_gate::FAULT_MATRIX_GATES;
        // All four dedicated gates (#160 E11a review 13/14, §23.4a, §24.8), or
        // (Issue #239) only the two whole-lane ones for a helper only they run.
        assert_eq!(FAULT_MATRIX_GATES.len(), 4);
        let present = |commands: &[String]| {
            FAULT_MATRIX_GATES
                .iter()
                .filter(|gate| commands.iter().any(|c| c == gate.command))
                .map(|gate| gate.name)
                .collect::<Vec<_>>()
        };
        let gated = |commands: &[String]| {
            let present = present(commands);
            assert!(present.is_empty() || present.len() == 4, "{commands:?}");
            present.len() == 4
        };
        let manifest = load_impact_manifest(Path::new(AUTOGENESIS_IMPACT_MANIFEST_PATH));
        assert!(manifest.acceptance_eligible);
        let runtime_tests = "cargo test --package kagiroi_task_runtime --lib --tests";
        let commands = |path: &str| -> (Value, Vec<String>) {
            let class = manifest_classification_for_path(path, &manifest);
            let commands = class["verification"]
                .as_str()
                .unwrap_or_default()
                .split(';')
                .map(|command| command.trim().to_string())
                .collect();
            (class, commands)
        };
        // The body, its callers and tests, and what it shares: both gates.
        // The release tool runs in the payload matrices too (`release`, from
        // `run_case` and `release_points`), so it keeps all four.
        for path in [
            "crates/kagiroi_task_runtime/src/lane_sweep.rs",
            "crates/kagiroi_task_runtime/src/lane_sweep_children.rs",
            "crates/kagiroi_task_runtime/src/runner.rs",
            "crates/kagiroi_task_runtime/src/maintenance_budget.rs",
            "crates/kagiroi_task_runtime/src/cargo_domain.rs",
            "crates/kagiroi_task_runtime/src/supervisor_tree.py",
            "crates/kagiroi_task_runtime/src/domain.rs",
            "crates/kagiroi_task_runtime/Cargo.toml",
            "crates/kagiroi_host_admission/src/lib.rs",
            "scripts/kagiroi_task_lane_release.py",
        ] {
            let (class, commands) = commands(path);
            assert_eq!(class["acceptance_eligible"], true, "{path}");
            assert!(gated(&commands), "{path}: {commands:?}");
            assert!(
                commands.iter().any(|c| c == runtime_tests),
                "{path}: {commands:?}"
            );
        }
        // Issue #239: the lifecycle helper, its test, the payload kind's
        // backends (§21.3 addendum) and the bootstrap helper run only in the
        // whole-lane matrices (`real_lane`, `real_fixture`) and in the Task
        // tests (`*_by_the_real_helper`). The payload matrices start from the
        // fixture `HELPER` (`Fixture::new`, `Case::real` unset), never one of
        // these, so a change to one of them selects the whole-lane gates and
        // the Task tests, not the payload gates.
        for path in [
            "scripts/kagiroi_storage_lifecycle.py",
            "scripts/tests/kagiroi_storage_lifecycle_test.py",
            "scripts/kagiroi_reuse_retention_lifecycle.py",
            "scripts/kagiroi_dependency_area_lifecycle.py",
            "scripts/kagiroi_parallel_workspace.py",
        ] {
            let (class, commands) = commands(path);
            assert_eq!(class["acceptance_eligible"], true, "{path}");
            assert_eq!(
                present(&commands),
                ["whole_lane_a", "whole_lane_b"],
                "{path}: {commands:?}"
            );
            assert!(
                commands.iter().any(|c| c == runtime_tests),
                "{path}: {commands:?}"
            );
        }
        // The matrix, its plan, and the gate's own selection, estimate and
        // coverage check: the dedicated gate, and the tests of what changed.
        for (path, own) in [
            (
                "crates/kagiroi_task_runtime/src/lane_sweep_fault_tests.rs",
                runtime_tests,
            ),
            (
                "crates/kagiroi_task_runtime/src/lane_sweep_fault_plan.json",
                runtime_tests,
            ),
            (
                "crates/autogenesis_core/src/fault_matrix_gate.rs",
                "cargo test --package autogenesis_core fault_matrix_gate",
            ),
            (
                "crates/autogenesis_core/src/fault_matrix_gate_tests.rs",
                "cargo test --package autogenesis_core fault_matrix_gate",
            ),
            (
                "crates/autogenesis_core/src/gate_plan.rs",
                "cargo test --package autogenesis_core gate_plan",
            ),
            (
                "xtask/src/cmd/autogenesis/gate_plan.rs",
                "cargo test --package xtask cmd::autogenesis::gate_plan::tests",
            ),
            (
                AUTOGENESIS_IMPACT_MANIFEST_PATH,
                "cargo test --package xtask impact_manifest",
            ),
        ] {
            let (class, commands) = commands(path);
            assert_eq!(class["acceptance_eligible"], true, "{path}");
            assert!(gated(&commands), "{path}: {commands:?}");
            assert!(commands.iter().any(|c| c == own), "{path}: {commands:?}");
        }
        // A file of the crate removed or moved (its old or new name): still
        // the crate's rule, never fewer gates.
        for path in [
            "crates/kagiroi_task_runtime/src/lane_sweep_fault_tests_removed.rs",
            "crates/kagiroi_task_runtime/tests/fault_matrix.rs",
        ] {
            let (class, commands) = commands(path);
            assert_eq!(class["manifest_rule_id"], "host-task-runtime", "{path}");
            assert!(gated(&commands), "{path}");
            assert!(commands.iter().any(|c| c == runtime_tests), "{path}");
        }
        // Changes known to be unrelated may leave it out.
        for path in [
            "apps/hello_world/src/main.rs",
            "docs/goal.md",
            "kernel/src/main.rs",
        ] {
            let (class, commands) = commands(path);
            assert_eq!(class["acceptance_eligible"], true, "{path}");
            assert!(!gated(&commands), "{path}: {commands:?}");
        }
        // A change no rule decides stops the plan (never a silent omission).
        let (class, _) = commands("unknown-root/fault_matrix.rs");
        assert_eq!(class["acceptance_eligible"], false);
    }

    /// The text of the item that starts at `start` in `source`, through its
    /// matching closing brace.
    fn braced_item(source: &str, start: usize) -> &str {
        let open = start + source[start..].find('{').expect("item body");
        let mut depth = 0usize;
        for (offset, byte) in source[open..].bytes().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[start..=open + offset];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced item at {start}");
    }

    /// Issue #239: the rules of the lifecycle helper, its test, the payload
    /// backends and the bootstrap helper leave the payload fault gates out
    /// because the payload matrices never start one of those scripts. A
    /// source-level guard of that premise (a test, not a proof): the payload
    /// module, the matrix functions it calls and the payload base never name
    /// the real-script fixtures or a real script, and never set `Case::real`
    /// (the switch to the real lifecycle helper in `converge`). A change that
    /// breaks it must put the payload gates back on those rules.
    #[test]
    fn payload_fault_matrices_never_reach_a_real_script() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/kagiroi_task_runtime/src/lane_sweep_fault_tests.rs");
        let source = std::fs::read_to_string(&path).expect("fault tests source");
        let module = braced_item(
            &source,
            source.find("\nmod payload {").expect("payload module") + 1,
        );
        // The functions the payload tests run: `report(f(..))` and
        // `super::super::f()`.
        let mut called = BTreeSet::new();
        for marker in ["report(", "super::super::"] {
            for (index, _) in module.match_indices(marker) {
                let rest = &module[index + marker.len()..];
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() && rest[name.len()..].starts_with('(') {
                    called.insert(name);
                }
            }
        }
        for expected in [
            "crashed",
            "stopped_at_stages",
            "orphaned",
            "fault_records",
            "second_fault",
            "release_points",
            "a_whole_lane_child_that_removed_the_lane_before_the_runtime_crashed_settles",
        ] {
            assert!(called.contains(expected), "{expected}: {called:?}");
        }
        called.insert("base_kind".to_string());
        let mut items = vec![("mod payload".to_string(), module)];
        for name in &called {
            let start = source
                .find(&format!("\nfn {name}("))
                .unwrap_or_else(|| panic!("fn {name}"))
                + 1;
            items.push((name.clone(), braced_item(&source, start)));
        }
        for (name, text) in items {
            for forbidden in [
                "real:",
                "real_fixture",
                "real_lane",
                "quota_helper",
                "production_lifecycle",
                "REAL_WRAPPER",
                "kagiroi_storage_lifecycle",
                "kagiroi_reuse_retention_lifecycle",
                "kagiroi_dependency_area_lifecycle",
                "kagiroi_parallel_workspace",
            ] {
                assert!(
                    !text.contains(forbidden),
                    "{name} names `{forbidden}`: the payload fault gates must go back on \
                     the rules of the scripts it reaches"
                );
            }
        }
        // The fixture they start from puts the test `HELPER` where the
        // lifecycle helper is read, and embeds no real script.
        let tests_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/kagiroi_task_runtime/src/lane_sweep_tests.rs");
        let tests = std::fs::read_to_string(&tests_path).expect("lane sweep tests source");
        let fixture = braced_item(
            &tests,
            tests
                .find("\n    fn with_run_tail(")
                .expect("Fixture::with_run_tail")
                + 1,
        );
        assert!(
            fixture.contains("fs::write(source.join(c::LIFECYCLE), HELPER)"),
            "{fixture}"
        );
        for forbidden in ["include_str!", "scripts/kagiroi_"] {
            assert!(!fixture.contains(forbidden), "Fixture names `{forbidden}`");
        }
        // Both sources select this guard.
        let manifest = load_impact_manifest(Path::new(AUTOGENESIS_IMPACT_MANIFEST_PATH));
        for path in [
            "crates/kagiroi_task_runtime/src/lane_sweep_fault_tests.rs",
            "crates/kagiroi_task_runtime/src/lane_sweep_tests.rs",
        ] {
            let class = manifest_classification_for_path(path, &manifest);
            assert!(
                class["verification"]
                    .as_str()
                    .unwrap_or_default()
                    .split("; ")
                    .any(|c| c == "cargo test --package xtask cmd::autogenesis::impact::impact_manifest_tests"),
                "{path}: {class}"
            );
        }
    }
}
