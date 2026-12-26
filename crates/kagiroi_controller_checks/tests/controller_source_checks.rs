//! Existing source-only boundary obligations moved off the large xtask test binary.
//! The production source is the same module used by both xtask and controller.
#![allow(dead_code)]
#[path = "../../../xtask/src/cmd/boundary_policy/source_io.rs"]
mod source_io;
use source_io::{fs, glob};
#[path = "../../../xtask/src/cmd/boundary_policy/source_checks.rs"]
mod source_checks;

fn declared_boundary_root() -> Result<std::path::PathBuf, String> {
    let root = test_source_root();
    let runtime = std::env::var_os("CARGO_MANIFEST_DIR")
        .ok_or_else(|| "boundary-policy test source declaration missing".to_string())?;
    let expected = root.join("crates/kagiroi_controller_checks");
    if std::path::Path::new(&runtime) != expected {
        return Err("boundary-policy test source declaration changed".into());
    }
    Ok(root)
}

use source_checks::*;

// Only tests use Cargo's explicit materialized workspace context. The
// production controller continues to resolve/validate its runtime checkout.
fn test_source_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .canonicalize()
        .expect("materialized Cargo source root")
}

mod tests {
    use super::*;
    use std::path::Path;

    fn read_workspace_source(path: &str) -> String {
        let root = test_source_root();
        fs::read_to_string(root.join(path)).expect("read workspace source")
    }

    fn boundary_wiring_fixture(statements: &[&str]) -> String {
        let canonical = include_str!("../../../xtask/src/cmd/boundary_policy.rs");
        let wrapper = extract_braced_item(canonical, "pub fn check_boundary_policy(").unwrap();
        let report_impl =
            extract_braced_item(canonical, "impl BoundaryPolicyCheckReportV1").unwrap();
        format!(
            "{wrapper}\n{report_impl}\npub fn evaluate_boundary_policy_v1(probes: &dyn BoundaryPolicyProbesV1) -> Result<BoundaryPolicyCheckReportV1> {{\n    let mut failures = Vec::new();\n    let mut pass_count = 0usize;\n{}\n    let report = BoundaryPolicyCheckReportV1::from_observations(pass_count, failures)?;\n    Ok(report)\n\n}}",
            statements.join("\n")
        )
    }

    #[test]
    fn boundary_wiring_development_rejects_missing_call() {
        let required = BOUNDARY_WIRING_DEVELOPMENT_REQUIRED_CHECKS;
        assert!(
            collect_boundary_wiring_development_issues(&boundary_wiring_fixture(required))
                .is_empty()
        );
        for (index, check) in required.iter().enumerate() {
            let name = check.split_once('(').unwrap().0;
            let mut statements = required.to_vec();
            statements.remove(index);
            let issues =
                collect_boundary_wiring_development_issues(&boundary_wiring_fixture(&statements));
            assert!(
                issues.iter().any(|issue| issue.contains(name)),
                "{issues:?}"
            );
        }
    }

    #[test]
    fn checked_in_evaluator_runs_the_step_table_once_and_propagates_errors() {
        let source = include_str!("../../../xtask/src/cmd/boundary_policy.rs");
        let issues = collect_boundary_wiring_development_issues(source);
        assert!(issues.is_empty(), "{issues:?}");
        let call = "step_order::check(&mut failures, &mut pass_count)?;";
        assert_eq!(source.matches(call).count(), 1);
        for mutation in [
            "",
            "other::check(&mut failures, &mut pass_count)?;",
            "if false { step_order::check(&mut failures, &mut pass_count)?; }",
            "step_order::check(&mut failures, &mut pass_count);",
            "step_order::check(&mut failures, &mut pass_count)?; step_order::check(&mut failures, &mut pass_count)?;",
        ] {
            let issues =
                collect_boundary_wiring_development_issues(&source.replacen(call, mutation, 1));
            assert!(
                issues
                    .iter()
                    .any(|issue| issue.contains("step_order::check")),
                "{mutation}: {issues:?}"
            );
        }
    }

    #[test]
    fn kernel_boundary_v2_backflow_enforcement_supports_real_caller_zero() {
        let source = read_workspace_source(super::KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH);
        // The checked-in contract has retired the forwarding calls. Keep
        // exercising its historical ceiling with an independent fixture.
        let owner = "kernel/src/arch/x86_64/syscall/handlers/linux_forward.rs";
        assert_eq!(
            super::KERNEL_LINUX_POLICY_LEGACY_BACKFLOW_CEILINGS_V2
                .iter()
                .find(|(path, _)| *path == owner)
                .map(|(_, ceiling)| *ceiling),
            Some(9)
        );
        let row = source
            .lines()
            .find(|line| line.starts_with(&format!("backflow|{owner}|")))
            .expect("Linux-forward legacy backflow row");
        assert_eq!(source.matches(row).count(), 1);
        let head = row
            .strip_suffix("|caller_zero|0")
            .expect("Linux-forward must remain caller-zero");
        let parsed = super::parse_kernel_linux_boundary_inventory_source(&source, "fixture")
            .expect("caller_zero with an exact zero is representable");
        assert_eq!(parsed.backflow_counts[owner], 0);

        let with = |tail: &str| source.replacen(row, &format!("{head}{tail}"), 1);
        let legacy = with("|no_growth|9");
        let parsed = super::parse_kernel_linux_boundary_inventory_source(&legacy, "fixture")
            .expect("the reviewed migration ceiling is inclusive");
        assert_eq!(parsed.backflow_counts[owner], 9);

        for malformed in [
            with("|no_growth|0"),
            with("|caller_zero|1"),
            with("|no_growth|10"),
            format!(
                "{source}\nbackflow|kernel/src/new_linux_policy.rs|kernel/src/compat|kernel_compat_linux_policy|{}|{}|no_growth|1\n",
                "0".repeat(64),
                "1".repeat(64),
            ),
        ] {
            assert!(
                super::parse_kernel_linux_boundary_inventory_source(&malformed, "fixture").is_err(),
                "enforcement/count/legacy-owner envelope mismatch must fail closed"
            );
        }
    }

    #[test]
    fn kernel_boundary_v2_unicode_and_glob_rebinding_fail_closed() {
        assert!(
            super::rust_semantic_tokens_v2("fn 变数() {}", "fixture.rs").is_err(),
            "unsupported Unicode identifiers must not be silently skipped"
        );
        super::rust_semantic_tokens_v2("const MESSAGE: &str = \"日本語\";", "fixture.rs")
            .expect("Unicode inside a literal is data, not a skipped semantic token");
        assert!(
            validate_kernel_macro_fixture("use crate::safe as arch; use arch::*;").is_err(),
            "a local-looking glob root rebound through an alias must fail closed"
        );
    }

    #[test]
    fn kernel_boundary_v2_generated_authority_is_exact() {
        let policy = super::load_kernel_linux_boundary_inventory_at(&super::test_source_root())
            .expect("parse current V2 boundary inventory");
        let root = test_source_root();
        super::render_kernel_generated_output_v2(&root, &policy)
            .expect("five reviewed inputs reproduce the exact generated output");

        let mut wrong_input = policy.clone();
        wrong_input
            .generated_inputs_v2
            .get_mut("gen/kernel_bindings.rs")
            .expect("generated bindings input")
            .digest = "0".repeat(64);
        assert!(
            super::render_kernel_generated_output_v2(&root, &wrong_input).is_err(),
            "generated input substitution must fail closed"
        );
        let mut wrong_transform = policy;
        wrong_transform
            .generated_transform_v2
            .as_mut()
            .expect("generated transform")
            .normalized_transform_digest = "1".repeat(64);
        assert!(
            super::render_kernel_generated_output_v2(&root, &wrong_transform).is_err(),
            "generate_spec_codegen transform substitution must fail closed"
        );
    }

    #[test]
    fn kernel_boundary_v2_actual_edge_sections_cannot_be_stale_or_partial() {
        let source = read_workspace_source(super::KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH);
        let without_source_edge = source
            .lines()
            .filter(|line| !line.starts_with("source_edge|"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            super::parse_kernel_linux_boundary_inventory_source(&without_source_edge, "fixture")
                .is_err(),
            "missing exact static/generated source-edge closure must fail closed"
        );
        let source_edge = source
            .lines()
            .find(|line| line.starts_with("source_edge|"))
            .expect("canonical inventory carries at least one source edge");
        assert!(
            super::parse_kernel_linux_boundary_inventory_source(
                &format!("{source}\n{source_edge}\n"),
                "fixture",
            )
            .is_err(),
            "duplicate source-edge authority must fail closed"
        );
        let without_globs = source
            .lines()
            .filter(|line| !line.starts_with("actual_edge|glob_import|"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            super::parse_kernel_linux_boundary_inventory_source(&without_globs, "fixture").is_err(),
            "missing exact glob/alias edge projection must fail closed"
        );
        let duplicate = format!("{source}\nactual_edge|macro_use|1|{}\n", "0".repeat(64));
        assert!(
            super::parse_kernel_linux_boundary_inventory_source(&duplicate, "fixture").is_err(),
            "duplicate/stale actual edge projection must fail closed"
        );
    }

    fn validate_kernel_macro_fixture(
        source: &str,
    ) -> std::result::Result<super::KernelRustMacroClosureInventory, String> {
        let policy = super::load_kernel_linux_boundary_inventory_at(&super::test_source_root())
            .map_err(|error| error.to_string())?;
        let source_root = Path::new("/fixture/kernel/src");
        let sources = std::collections::BTreeMap::from([(
            source_root.join("fixture.rs"),
            source.to_string(),
        )]);
        super::validate_kernel_rust_macro_closure(&sources, source_root, &policy)
    }
}
