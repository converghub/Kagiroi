use crate::util::fs_utils;
use anyhow::{Context, Result, bail};
use glob::{Pattern, glob};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

const RUNBOOK_COMMAND_SCANNER: &str = "scripts/kagiroi_runbook_command_scan.py";
pub const DEFAULT_DOC_INDEX_PATH: &str = "docs/reference/traceability/doc-index.generated.yaml";
pub const DEFAULT_TRACEABILITY_MATRIX_PATH: &str =
    "docs/reference/traceability/traceability-matrix.md";
pub const DEFAULT_INTERFACE_GOVERNANCE_MATRIX_PATH: &str =
    "docs/reference/traceability/interface-governance-matrix.md";
pub const DEFAULT_RELEASE_030_ACCEPTANCE_MATRIX_PATH: &str =
    "docs/reference/traceability/release-0.3.0-acceptance-matrix.md";
pub const DEFAULT_RELEASE_040_ACCEPTANCE_MATRIX_PATH: &str =
    "docs/reference/traceability/release-0.4.0-acceptance-matrix.md";

const INTERFACE_GOVERNANCE_EXCEPTION_REGISTER_PATH: &str =
    "xtask/support/boundary-policy/interface_governance_exceptions.yaml";
const RELEASE_BUDGETS_PATH: &str = "xtask/support/boundary-policy/release_budgets.yaml";
const ACTIVE_EXECUTION_GOAL_POINTER_DOC: &str = "docs/goal.md";
const MACHINE_LOCAL_APPLIES_TO_ROOTS: &[(&str, &str)] =
    &[(".agents", "/.agents/"), ("out", "/out/")];
const MACHINE_LOCAL_IGNORE_SENTINEL: &str = "__kagiroi_doc_lint_ignore_probe__";
const GOVERNED_MEMBER_PREFIXES: &[&str] = &[
    "abi",
    "kernel",
    "libraryOS",
    "xtask",
    "tools/mcp_bridge",
    "tools/improvementd",
    "crates/kagiroi_proof",
    "crates/kagiroi_kxps",
    "crates/autogenesis_core",
];
const ACTIVE_DOC_GLOBS: &[&str] = &[
    "docs/README.md",
    "docs/architecture/README.md",
    "docs/architecture/as-is/*.md",
    "docs/architecture/decisions/*.md",
    "docs/architecture/target/*.md",
    "docs/ops/README.md",
    "docs/ops/policies/*.md",
    "docs/ops/runbooks/*.md",
    "docs/ops/setup/*.md",
    "docs/plans/README.md",
    "docs/plans/**/*.md",
    "docs/reference/README.md",
    "docs/reference/generated/*.md",
    "docs/reference/traceability/*.md",
    "docs/reviews/README.md",
    "docs/reviews/**/*.md",
    "docs/specs/README.md",
    "docs/specs/*.md",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidatedAt {
    pub commit: String,
    pub ci_job: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocFrontMatter {
    pub doc_id: String,
    #[serde(rename = "type")]
    pub doc_type: String,
    pub status: String,
    pub owner: Vec<String>,
    pub version: String,
    pub source_of_truth: String,
    pub applies_to: Vec<String>,
    pub related_tests: Vec<String>,
    pub supersedes: Vec<String>,
    pub validated_at: ValidatedAt,
    pub replaced_by: Option<String>,
    pub generated_from: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct DocIndexEntry {
    path: String,
    doc_id: String,
    doc_type: String,
    status: String,
    owner: Vec<String>,
    version: String,
    source_of_truth: String,
    applies_to: Vec<String>,
    related_tests: Vec<String>,
    supersedes: Vec<String>,
    validated_at: ValidatedAt,
    replaced_by: Option<String>,
    generated_from: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct InterfaceGovernanceRegister {
    version: u32,
    entries: Vec<InterfaceGovernanceException>,
}

#[derive(Debug, Clone, Deserialize)]
struct InterfaceGovernanceException {
    edge: String,
    target: String,
    owner: String,
    reason: String,
    expires_on: String,
}

#[derive(Debug, Clone, Deserialize)]
#[expect(
    dead_code,
    reason = "release budget fields are deserialized to validate the register schema"
)]
struct ReleaseBudgetRegister {
    version: u32,
    release: String,
    categories: BTreeMap<String, ReleaseBudgetCategory>,
}

#[derive(Debug, Clone, Deserialize)]
#[expect(
    dead_code,
    reason = "release budget category fields are deserialized to validate required YAML shape"
)]
struct ReleaseBudgetCategory {
    label: String,
    manifest_path: String,
    baseline_total: usize,
    target_total: usize,
    carry_over_version: String,
    residual_debt: String,
}

#[derive(Debug, Clone)]
struct WorkspacePackage {
    name: String,
    member_path: String,
    scope_paths: Vec<String>,
    dependency_member_paths: Vec<String>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct WorkspaceDependencyEdge {
    from_name: String,
    from_member_path: String,
    to_name: String,
    to_member_path: String,
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct DependencyCoverage {
    edge: WorkspaceDependencyEdge,
    doc_ids: Vec<String>,
}

#[derive(Debug)]
struct RepoPathIndex {
    tracked_paths: BTreeSet<String>,
    anchored_machine_local_roots: BTreeSet<String>,
    canonical_root: PathBuf,
}

pub fn docgen_doc_index(output: &Path, matrix_output: &Path) -> Result<()> {
    let count = generate_doc_index(output, matrix_output)?;
    println!(
        "generated doc index: {} docs -> {}, {}, {}, {}, {}",
        count,
        output.display(),
        matrix_output.display(),
        interface_governance_output_path(output).display(),
        release_030_acceptance_output_path(output).display(),
        release_040_acceptance_output_path(output).display()
    );
    Ok(())
}

/// Read-only drift check for the docgen outputs.
///
/// The generator runs exactly as `docgen doc-index` does inside the broker's
/// staged docgen transaction, but into a private temporary directory, and the
/// staged bytes are compared with the tracked outputs. Nothing under the
/// workspace is written, so doc-lint can run alongside this check.
pub fn check_doc_index_current() -> Result<usize> {
    let root = workspace_root();
    let stage = kagiroi_broker::fsio::DocgenStage::create()
        .context("failed to create doc-index check stage")?;
    let stage_path = stage.path().to_owned();
    let outcome = (|| -> Result<usize> {
        let staged_index = stage.path().join(
            Path::new(DEFAULT_DOC_INDEX_PATH)
                .file_name()
                .expect("doc index filename"),
        );
        let staged_matrix = stage.path().join(
            Path::new(DEFAULT_TRACEABILITY_MATRIX_PATH)
                .file_name()
                .expect("traceability matrix filename"),
        );
        let count = generate_doc_index(&staged_index, &staged_matrix)?;

        let pairs = [
            (staged_index.clone(), DEFAULT_DOC_INDEX_PATH),
            (staged_matrix.clone(), DEFAULT_TRACEABILITY_MATRIX_PATH),
            (
                interface_governance_output_path(&staged_index),
                DEFAULT_INTERFACE_GOVERNANCE_MATRIX_PATH,
            ),
            (
                release_030_acceptance_output_path(&staged_index),
                DEFAULT_RELEASE_030_ACCEPTANCE_MATRIX_PATH,
            ),
            (
                release_040_acceptance_output_path(&staged_index),
                DEFAULT_RELEASE_040_ACCEPTANCE_MATRIX_PATH,
            ),
        ];
        let mut drift = Vec::new();
        for (staged, tracked) in pairs {
            let expected = fs::read(&staged)
                .with_context(|| format!("failed to read {}", staged.display()))?;
            match fs::read(root.join(tracked)) {
                Ok(actual) if actual == expected => {}
                Ok(_) => drift.push(format!("{tracked}: generated content differs")),
                Err(error) => drift.push(format!("{tracked}: unreadable ({error})")),
            }
        }
        if !drift.is_empty() {
            bail!(
                "doc-index drift (run the broker `docgen doc-index` gate to regenerate):\n{}",
                drift.join("\n")
            );
        }
        Ok(count)
    })();
    // The generator performs synchronous in-process writes. A returned error
    // also ends those writes; panic/unknown exit skips this explicit cleanup.
    stage
        .cleanup_after_synchronous_docgen()
        .with_context(|| format!("doc-index stage retained: {}", stage_path.display()))?;
    outcome
}

fn generate_doc_index(output: &Path, matrix_output: &Path) -> Result<usize> {
    let root = workspace_root();
    let interface_output = interface_governance_output_path(output);
    let release_030_output = release_030_acceptance_output_path(output);
    let release_040_output = release_040_acceptance_output_path(output);
    let _release_budgets = parse_release_budgets(&root.join(RELEASE_BUDGETS_PATH))?;

    write_release_030_acceptance_matrix(release_030_output.as_path())?;
    write_release_040_acceptance_matrix(release_040_output.as_path())?;

    // First pass bootstraps the interface-governance generated doc if it is absent.
    let initial_entries = collect_doc_entries(&root)?;
    let packages = collect_governed_workspace_packages(&root)?;
    let edges = collect_governed_dependency_edges(&packages);
    let register =
        parse_exception_register(&root.join(INTERFACE_GOVERNANCE_EXCEPTION_REGISTER_PATH))?;
    let initial_coverage = collect_dependency_coverage(&initial_entries, &packages, &edges);
    write_interface_governance_matrix(
        interface_output.as_path(),
        &initial_entries,
        &register,
        &initial_coverage,
    )?;

    let entries = collect_doc_entries(&root)?;
    let coverage = collect_dependency_coverage(&entries, &packages, &edges);
    write_doc_index(output, &entries)?;
    write_traceability_matrix(matrix_output, &entries)?;
    write_interface_governance_matrix(interface_output.as_path(), &entries, &register, &coverage)?;
    write_release_030_acceptance_matrix(release_030_output.as_path())?;
    write_release_040_acceptance_matrix(release_040_output.as_path())?;
    Ok(entries.len())
}

pub fn check_doc_lint() -> Result<()> {
    check_doc_lint_for(RunbookIndex::Checkout)
}

enum RunbookIndex {
    Checkout,
    #[cfg(test)]
    DocumentCandidate,
}

fn check_doc_lint_for(index: RunbookIndex) -> Result<()> {
    let (docs, edges) = run_doc_lint_for(index)?;
    println!("doc-lint passed: {docs} docs, {edges} governed dependency edges");
    Ok(())
}

/// Runbooks, workflows and their helpers start builds through the broker.
/// `kagiroi-broker --check-instructions` runs the same scanner.
fn runbook_command_failures(root: &Path, index: RunbookIndex) -> Result<Vec<String>> {
    // Only the isolated document test can request its private index. Never
    // select a different instruction inventory based on an ambient Git setting.
    let options: &[&str] = match index {
        RunbookIndex::Checkout => &[],
        #[cfg(test)]
        RunbookIndex::DocumentCandidate => &["--isolated-document"],
    };
    let output = Command::new("python3")
        .args(["-I", "-S", RUNBOOK_COMMAND_SCANNER])
        .args(options)
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("start {RUNBOOK_COMMAND_SCANNER}"))?;
    if !output.status.success() {
        bail!(
            "{RUNBOOK_COMMAND_SCANNER} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    String::from_utf8(output.stdout)?
        .lines()
        .map(|row| {
            let mut fields = row.splitn(3, '\t');
            let (Some(path), Some(line)) = (fields.next(), fields.next()) else {
                bail!("{RUNBOOK_COMMAND_SCANNER} printed an unknown row: {row}");
            };
            Ok(format!(
                "{path}:{line}: active runbook build/test/run command must use out/broker/bin/kagiroi-broker with exactly one recognized --execution-class, or python3 dev.py setup, example, pkg or web"
            ))
        })
        .collect()
}

/// Runs every doc-lint rule and returns `(docs, governed dependency edges)`.
pub fn run_doc_lint() -> Result<(usize, usize)> {
    run_doc_lint_for(RunbookIndex::Checkout)
}

fn run_doc_lint_for(index: RunbookIndex) -> Result<(usize, usize)> {
    let root = workspace_root();
    let entries = collect_doc_entries(&root)?;
    let repo_paths = RepoPathIndex::load(&root)?;
    if entries.is_empty() {
        bail!("doc-lint: no active docs collected");
    }

    let mut failures = Vec::new();
    let mut seen_doc_ids = BTreeMap::<String, String>::new();

    for entry in &entries {
        if entry.owner.is_empty() {
            failures.push(format!("{}: owner must not be empty", entry.path));
        }
        if entry.doc_id.trim().is_empty() {
            failures.push(format!("{}: doc_id must not be empty", entry.path));
        }
        if entry.doc_type.trim().is_empty() {
            failures.push(format!("{}: type must not be empty", entry.path));
        }
        if entry.status.trim().is_empty() {
            failures.push(format!("{}: status must not be empty", entry.path));
        }
        if entry.version.trim().is_empty() {
            failures.push(format!("{}: version must not be empty", entry.path));
        }
        if entry.source_of_truth.trim().is_empty() {
            failures.push(format!("{}: source_of_truth must not be empty", entry.path));
        }
        if entry.validated_at.commit.trim().is_empty()
            || entry.validated_at.ci_job.trim().is_empty()
        {
            failures.push(format!(
                "{}: validated_at.commit and validated_at.ci_job are required",
                entry.path
            ));
        }

        if let Some(prev) = seen_doc_ids.insert(entry.doc_id.clone(), entry.path.clone()) {
            failures.push(format!(
                "{}: duplicate doc_id {} already used by {}",
                entry.path, entry.doc_id, prev
            ));
        }

        let doc_path = root.join(&entry.path);
        let markdown = fs::read_to_string(&doc_path)
            .with_context(|| format!("failed to read {}", doc_path.display()))?;
        for missing in missing_doc_body_refs(root.as_path(), &markdown)? {
            failures.push(format!(
                "{}: body references missing doc {}",
                entry.path, missing
            ));
        }
        for missing in missing_markdown_links(root.as_path(), &doc_path, &markdown)? {
            failures.push(format!(
                "{}:{}: markdown link target missing {} -> {}",
                entry.path, missing.line, missing.target, missing.resolved_path
            ));
        }

        for scope in &entry.applies_to {
            if !applies_to_pattern_matches(root.as_path(), &repo_paths, scope)? {
                failures.push(format!(
                    "{}: applies_to missing target {}",
                    entry.path, scope
                ));
            }
        }
        for test in &entry.related_tests {
            if !source_pattern_matches(root.as_path(), &repo_paths, test)? {
                failures.push(format!(
                    "{}: related_tests missing target {}",
                    entry.path, test
                ));
            }
        }

        if is_generated_doc(&entry.path) && entry.generated_from.is_none() {
            failures.push(format!(
                "{}: generated doc requires generated_from",
                entry.path
            ));
        }
    }

    failures.extend(runbook_command_failures(&root, index)?);

    for entry in &entries {
        if entry.status == "deprecated"
            && entry.replaced_by.as_deref().unwrap_or("").trim().is_empty()
        {
            failures.push(format!(
                "{}: deprecated doc requires replaced_by",
                entry.path
            ));
        }
        if let Some(replaced_by) = entry.replaced_by.as_deref() {
            if !replaced_by.trim().is_empty() && !seen_doc_ids.contains_key(replaced_by) {
                failures.push(format!(
                    "{}: replaced_by references unknown doc_id {}",
                    entry.path, replaced_by
                ));
            }
        }
    }

    let packages = collect_governed_workspace_packages(&root)?;
    let edges = collect_governed_dependency_edges(&packages);
    let coverage = collect_dependency_coverage(&entries, &packages, &edges);
    for item in &coverage {
        if item.doc_ids.is_empty() {
            failures.push(format!(
                "dependency edge {} -> {} is not covered by any non-generated doc applies_to",
                item.edge.from_name, item.edge.to_name
            ));
        }
    }

    if !failures.is_empty() {
        bail!("doc-lint failed:\n{}", failures.join("\n"));
    }

    Ok((entries.len(), coverage.len()))
}

fn write_doc_index(output: &Path, entries: &[DocIndexEntry]) -> Result<()> {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let yaml = serde_yaml::to_string(entries).context("failed to serialize doc index")?;
    fs_utils::write_if_changed(output, yaml.as_bytes())?;
    Ok(())
}

fn write_traceability_matrix(output: &Path, entries: &[DocIndexEntry]) -> Result<()> {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let mut out = String::new();
    out.push_str("---\n");
    out.push_str("doc_id: DOCS-TRACEABILITY-MATRIX\n");
    out.push_str("type: reference\n");
    out.push_str("status: active\n");
    out.push_str("owner:\n");
    out.push_str("  - docs\n");
    out.push_str("version: 2026-03\n");
    out.push_str("source_of_truth: docs\n");
    out.push_str("applies_to:\n");
    out.push_str("  - docs/**\n");
    out.push_str("related_tests:\n");
    out.push_str("  - xtask/src/cmd/doc_governance.rs\n");
    out.push_str("supersedes: []\n");
    out.push_str("validated_at:\n");
    out.push_str("  commit: generated\n");
    out.push_str("  ci_job: xtask-doc-index\n");
    out.push_str("replaced_by: null\n");
    out.push_str("generated_from: cargo run --package xtask -- docgen doc-index\n");
    out.push_str("---\n\n");
    out.push_str("# Traceability Matrix\n\n");
    out.push_str(
        "この文書は `cargo run --package xtask -- docgen doc-index` で更新される generated matrix です。\n\n",
    );
    out.push_str("| Doc ID | Type | Status | Path | Applies To | Related Tests |\n");
    out.push_str("|---|---|---|---|---|---|\n");
    for entry in entries {
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | `{}` | `{}` | `{}` |\n",
            entry.doc_id,
            entry.doc_type,
            entry.status,
            escape_table(&entry.path),
            escape_table(&entry.applies_to.join("<br>")),
            escape_table(&entry.related_tests.join("<br>"))
        ));
    }

    fs_utils::write_if_changed(output, out.as_bytes())?;
    Ok(())
}

fn write_interface_governance_matrix(
    output: &Path,
    entries: &[DocIndexEntry],
    register: &InterfaceGovernanceRegister,
    coverage: &[DependencyCoverage],
) -> Result<()> {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let missing_edges = coverage
        .iter()
        .filter(|item| item.doc_ids.is_empty())
        .count();
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str("doc_id: DOCS-INTERFACE-GOVERNANCE-MATRIX\n");
    out.push_str("type: reference\n");
    out.push_str("status: active\n");
    out.push_str("owner:\n");
    out.push_str("  - docs\n");
    out.push_str("  - architecture\n");
    out.push_str("version: 2026-03\n");
    out.push_str("source_of_truth: docs\n");
    out.push_str("applies_to:\n");
    out.push_str("  - docs/**\n");
    out.push_str("  - xtask/src/**\n");
    out.push_str("  - xtask/support/boundary-policy/**\n");
    out.push_str("related_tests:\n");
    out.push_str("  - xtask/src/cmd/doc_governance.rs\n");
    out.push_str("  - xtask/src/cmd/boundary_policy.rs\n");
    out.push_str("supersedes: []\n");
    out.push_str("validated_at:\n");
    out.push_str("  commit: generated\n");
    out.push_str("  ci_job: xtask-doc-index\n");
    out.push_str("replaced_by: null\n");
    out.push_str("generated_from: cargo run --package xtask -- docgen doc-index\n");
    out.push_str("---\n\n");
    out.push_str("# Interface Governance Matrix\n\n");
    out.push_str(
        "この文書は interface owner / version / deprecation / exception register / dependency matrix を 1 か所へ集約する generated reference です。\n\n",
    );
    out.push_str(&format!(
        "- governed dependency edges: `{}`\n- uncovered edges: `{}`\n- exception register version: `{}`\n\n",
        coverage.len(),
        missing_edges,
        register.version
    ));

    out.push_str("## Interface Inventory\n\n");
    out.push_str("| Doc ID | Owner | Version | Status | Deprecation | Path |\n");
    out.push_str("|---|---|---|---|---|---|\n");
    for entry in entries {
        let deprecation = if entry.status == "deprecated" {
            entry
                .replaced_by
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .map(|value| format!("deprecated -> {value}"))
                .unwrap_or_else(|| "deprecated".to_string())
        } else {
            entry
                .replaced_by
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .map(|value| format!("replaced_by {value}"))
                .unwrap_or_else(|| "active".to_string())
        };
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | `{}` | `{}` | `{}` |\n",
            entry.doc_id,
            escape_table(&entry.owner.join(", ")),
            entry.version,
            entry.status,
            escape_table(&deprecation),
            escape_table(&entry.path)
        ));
    }

    out.push_str("\n## Exception Register\n\n");
    if register.entries.is_empty() {
        out.push_str("現在の interface governance exception register は空です。\n");
    } else {
        out.push_str("| Edge | Target | Owner | Expires On | Reason |\n");
        out.push_str("|---|---|---|---|---|\n");
        for entry in &register.entries {
            out.push_str(&format!(
                "| `{}` | `{}` | `{}` | `{}` | `{}` |\n",
                entry.edge,
                escape_table(&entry.target),
                escape_table(&entry.owner),
                entry.expires_on,
                escape_table(&entry.reason)
            ));
        }
    }

    out.push_str("\n## Dependency Matrix\n\n");
    out.push_str(
        "対象は `abi` / `kernel` / `libraryOS` / `xtask` / `tools/*` / `crates/kagiroi_kxps` の path dependency に限定し、non-generated docs の `applies_to` で coverage を判定します。\n\n",
    );
    out.push_str("| From | To | Covered By | Status |\n");
    out.push_str("|---|---|---|---|\n");
    for item in coverage {
        let covered_by = if item.doc_ids.is_empty() {
            "-".to_string()
        } else {
            item.doc_ids.join("<br>")
        };
        let status = if item.doc_ids.is_empty() {
            "missing"
        } else {
            "covered"
        };
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | `{}` |\n",
            item.edge.from_name, item.edge.to_name, covered_by, status
        ));
    }

    fs_utils::write_if_changed(output, out.as_bytes())?;
    Ok(())
}

fn collect_doc_entries(root: &Path) -> Result<Vec<DocIndexEntry>> {
    let paths = collect_active_doc_paths(root)?;
    let mut entries = Vec::new();
    for path in paths {
        if path.extension().and_then(|v| v.to_str()) != Some("md") {
            continue;
        }
        let body = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let front_matter = parse_front_matter(&body)
            .with_context(|| format!("front matter parse failed: {}", path.display()))?;
        let relative = normalize_path(path.strip_prefix(root).unwrap_or(path.as_path()));
        entries.push(DocIndexEntry {
            path: relative,
            doc_id: front_matter.doc_id,
            doc_type: front_matter.doc_type,
            status: front_matter.status,
            owner: front_matter.owner,
            version: front_matter.version,
            source_of_truth: front_matter.source_of_truth,
            applies_to: front_matter.applies_to,
            related_tests: front_matter.related_tests,
            supersedes: front_matter.supersedes,
            validated_at: front_matter.validated_at,
            replaced_by: front_matter.replaced_by,
            generated_from: front_matter.generated_from,
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

fn collect_active_doc_paths(root: &Path) -> Result<Vec<PathBuf>> {
    let mut set = BTreeSet::new();
    for pattern in ACTIVE_DOC_GLOBS {
        let abs_pattern = root.join(pattern);
        let abs_pattern = abs_pattern.to_string_lossy().to_string();
        for entry in glob(&abs_pattern).with_context(|| format!("invalid glob: {}", pattern))? {
            let path = entry.with_context(|| format!("glob failed: {}", pattern))?;
            if path.is_file() {
                set.insert(path);
            }
        }
    }
    set.insert(active_execution_goal_path(root)?);
    Ok(set.into_iter().collect())
}

fn active_execution_goal_path(root: &Path) -> Result<PathBuf> {
    let pointer_doc = root.join(ACTIVE_EXECUTION_GOAL_POINTER_DOC);
    let markdown = fs::read_to_string(&pointer_doc)
        .with_context(|| format!("failed to read {}", pointer_doc.display()))?;
    let (yaml, _) = split_front_matter(&markdown)
        .with_context(|| format!("front matter parse failed: {}", pointer_doc.display()))?;
    let value: serde_yaml::Value = serde_yaml::from_str(yaml).with_context(|| {
        format!(
            "failed to decode YAML front matter: {}",
            pointer_doc.display()
        )
    })?;
    let relative = value
        .get("active_execution_goal_path")
        .and_then(serde_yaml::Value::as_str)
        .context("docs/goal.md active_execution_goal_path is missing")?;
    let relative_path = Path::new(relative);
    let safe_relative_path = !relative.is_empty()
        && !relative.contains('\\')
        && !relative_path.is_absolute()
        && relative_path.starts_with("docs/goals")
        && relative_path.extension().and_then(|value| value.to_str()) == Some("md")
        && relative_path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if !safe_relative_path {
        bail!(
            "docs/goal.md active_execution_goal_path must be a safe relative docs/goals/*.md path: {relative}"
        );
    }

    let path = root.join(relative_path);
    if !path.is_file() {
        bail!(
            "docs/goal.md active_execution_goal_path does not exist: {}",
            path.display()
        );
    }
    let canonical_goals =
        fs::canonicalize(root.join("docs/goals")).context("failed to canonicalize docs/goals")?;
    let canonical_path = fs::canonicalize(&path)
        .with_context(|| format!("failed to canonicalize {}", path.display()))?;
    if !canonical_path.starts_with(&canonical_goals) {
        bail!("docs/goal.md active_execution_goal_path escapes docs/goals: {relative}");
    }
    Ok(path)
}

fn collect_governed_workspace_packages(root: &Path) -> Result<Vec<WorkspacePackage>> {
    let root_manifest_path = root.join("Cargo.toml");
    let root_manifest = fs::read_to_string(&root_manifest_path)
        .with_context(|| format!("failed to read {}", root_manifest_path.display()))?;
    let root_value: toml::Value = toml::from_str(&root_manifest)
        .with_context(|| format!("failed to parse {}", root_manifest_path.display()))?;
    let members = root_value
        .get("workspace")
        .and_then(|value| value.get("members"))
        .and_then(|value| value.as_array())
        .context("workspace.members is missing")?;

    let mut packages = Vec::new();
    for member in members {
        let Some(member_path) = member.as_str() else {
            continue;
        };
        if !is_governed_workspace_member(member_path) {
            continue;
        }
        let manifest_path = root.join(member_path).join("Cargo.toml");
        if !manifest_path.exists() {
            continue;
        }
        let raw = fs::read_to_string(&manifest_path)
            .with_context(|| format!("failed to read {}", manifest_path.display()))?;
        let value: toml::Value = toml::from_str(&raw)
            .with_context(|| format!("failed to parse {}", manifest_path.display()))?;
        let package_name = value
            .get("package")
            .and_then(|pkg| pkg.get("name"))
            .and_then(|name| name.as_str())
            .with_context(|| format!("package.name missing in {}", manifest_path.display()))?
            .to_string();
        let dependency_member_paths = collect_path_dependencies(member_path, &value);
        let mut scope_paths = vec![
            member_path.to_string(),
            format!("{member_path}/src"),
            format!("{member_path}/Cargo.toml"),
        ];
        scope_paths.sort();
        scope_paths.dedup();
        packages.push(WorkspacePackage {
            name: package_name,
            member_path: member_path.to_string(),
            scope_paths,
            dependency_member_paths,
        });
    }
    packages.sort_by(|a, b| a.member_path.cmp(&b.member_path));
    Ok(packages)
}

fn collect_path_dependencies(member_path: &str, manifest: &toml::Value) -> Vec<String> {
    let mut deps = BTreeSet::new();
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        let Some(table) = manifest.get(section).and_then(|value| value.as_table()) else {
            continue;
        };
        for dep in table.values() {
            let Some(path) = dep
                .as_table()
                .and_then(|value| value.get("path"))
                .and_then(|value| value.as_str())
            else {
                continue;
            };
            let combined = lexical_normalize_path(Path::new(member_path).join(path).as_path());
            deps.insert(normalize_path(&combined));
        }
    }
    deps.into_iter().collect()
}

fn collect_governed_dependency_edges(
    packages: &[WorkspacePackage],
) -> Vec<WorkspaceDependencyEdge> {
    let package_by_member = packages
        .iter()
        .map(|package| (package.member_path.as_str(), package))
        .collect::<BTreeMap<_, _>>();
    let mut edges = Vec::new();
    for package in packages {
        for dep_member_path in &package.dependency_member_paths {
            let Some(dep) = package_by_member.get(dep_member_path.as_str()) else {
                continue;
            };
            edges.push(WorkspaceDependencyEdge {
                from_name: package.name.clone(),
                from_member_path: package.member_path.clone(),
                to_name: dep.name.clone(),
                to_member_path: dep.member_path.clone(),
            });
        }
    }
    edges.sort_by(|a, b| {
        a.from_name
            .cmp(&b.from_name)
            .then(a.to_name.cmp(&b.to_name))
            .then(a.from_member_path.cmp(&b.from_member_path))
            .then(a.to_member_path.cmp(&b.to_member_path))
    });
    edges.dedup_by(|a, b| {
        a.from_name == b.from_name
            && a.to_name == b.to_name
            && a.from_member_path == b.from_member_path
            && a.to_member_path == b.to_member_path
    });
    edges
}

fn collect_dependency_coverage(
    entries: &[DocIndexEntry],
    packages: &[WorkspacePackage],
    edges: &[WorkspaceDependencyEdge],
) -> Vec<DependencyCoverage> {
    let package_by_member = packages
        .iter()
        .map(|package| (package.member_path.as_str(), package))
        .collect::<BTreeMap<_, _>>();
    // Compute each referenced package's coverage once for this input set.
    // Resolving both endpoints first preserves missing-edge and duplicate-member behavior.
    let mut doc_ids_by_member = BTreeMap::<&str, BTreeSet<&str>>::new();
    edges
        .iter()
        .filter_map(|edge| {
            let from = package_by_member.get(edge.from_member_path.as_str())?;
            let to = package_by_member.get(edge.to_member_path.as_str())?;
            for package in [from, to] {
                doc_ids_by_member
                    .entry(package.member_path.as_str())
                    .or_insert_with(|| {
                        entries
                            .iter()
                            .filter(|entry| entry.generated_from.is_none())
                            .filter(|entry| doc_entry_covers_package(entry, package))
                            .map(|entry| entry.doc_id.as_str())
                            .collect()
                    });
            }
            let from_doc_ids = &doc_ids_by_member[from.member_path.as_str()];
            let to_doc_ids = &doc_ids_by_member[to.member_path.as_str()];
            let doc_ids = if from_doc_ids.is_empty() || to_doc_ids.is_empty() {
                Vec::new()
            } else {
                from_doc_ids
                    .union(to_doc_ids)
                    .map(|doc_id| (*doc_id).to_string())
                    .collect()
            };
            Some(DependencyCoverage {
                edge: edge.clone(),
                doc_ids,
            })
        })
        .collect()
}

#[cfg(test)]
fn dependency_doc_ids(
    entries: &[DocIndexEntry],
    from: &WorkspacePackage,
    to: &WorkspacePackage,
) -> Vec<String> {
    let mut from_doc_ids = BTreeSet::new();
    let mut to_doc_ids = BTreeSet::new();
    for entry in entries {
        if entry.generated_from.is_some() {
            continue;
        }
        if doc_entry_covers_package(entry, from) {
            from_doc_ids.insert(entry.doc_id.clone());
        }
        if doc_entry_covers_package(entry, to) {
            to_doc_ids.insert(entry.doc_id.clone());
        }
    }
    if from_doc_ids.is_empty() || to_doc_ids.is_empty() {
        return Vec::new();
    }
    from_doc_ids
        .into_iter()
        .chain(to_doc_ids)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn doc_entry_covers_package(entry: &DocIndexEntry, package: &WorkspacePackage) -> bool {
    entry.applies_to.iter().any(|pattern| {
        package
            .scope_paths
            .iter()
            .any(|scope| pattern_covers_scope(pattern, scope))
    })
}

fn pattern_covers_scope(pattern: &str, scope: &str) -> bool {
    let normalized_pattern = pattern.replace('\\', "/");
    let normalized_scope = scope.replace('\\', "/");
    if let Ok(glob_pattern) = Pattern::new(&normalized_pattern) {
        if glob_pattern.matches(&normalized_scope) {
            return true;
        }
    }
    let prefix = wildcard_prefix(&normalized_pattern);
    !prefix.is_empty()
        && (normalized_scope.starts_with(prefix) || prefix.starts_with(&normalized_scope))
}

fn parse_front_matter(markdown: &str) -> Result<DocFrontMatter> {
    let (yaml, _body) = split_front_matter(markdown)?;
    let front_matter: DocFrontMatter =
        serde_yaml::from_str(yaml).context("failed to decode YAML front matter")?;
    Ok(front_matter)
}

fn split_front_matter(markdown: &str) -> Result<(&str, &str)> {
    let Some(rest) = markdown.strip_prefix("---\n") else {
        bail!("front matter start `---` is missing");
    };
    let Some((yaml, body)) = rest.split_once("\n---\n") else {
        bail!("front matter closing `---` is missing");
    };
    Ok((yaml, body))
}

fn missing_doc_body_refs(root: &Path, markdown: &str) -> Result<Vec<String>> {
    let (_yaml, body) = split_front_matter(markdown)?;
    let mut missing = Vec::new();
    for path in extract_doc_path_refs(body) {
        if !root.join(&path).exists() {
            missing.push(path);
        }
    }
    Ok(missing)
}

#[derive(Debug, PartialEq, Eq)]
struct MarkdownLinkFailure {
    line: usize,
    target: String,
    resolved_path: String,
}

fn missing_markdown_links(
    root: &Path,
    doc_path: &Path,
    markdown: &str,
) -> Result<Vec<MarkdownLinkFailure>> {
    let (_yaml, body) = split_front_matter(markdown)?;
    let body_offset = markdown.len() - body.len();
    let body_start_line = markdown[..body_offset]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1;
    let base_dir = doc_path.parent().unwrap_or(root);
    let mut missing = Vec::new();

    for link in extract_markdown_link_targets(body, body_start_line) {
        let Some(local_path) = local_markdown_link_path(&link.target) else {
            continue;
        };
        let resolved = if local_path.starts_with('/') {
            lexical_normalize_path(&root.join(local_path.trim_start_matches('/')))
        } else {
            lexical_normalize_path(&base_dir.join(local_path))
        };
        if !resolved.exists() {
            let resolved_path = resolved
                .strip_prefix(root)
                .map(normalize_path)
                .unwrap_or_else(|_| normalize_path(&resolved));
            missing.push(MarkdownLinkFailure {
                line: link.line,
                target: link.target,
                resolved_path,
            });
        }
    }

    Ok(missing)
}

#[derive(Debug, PartialEq, Eq)]
struct MarkdownLinkTarget {
    line: usize,
    target: String,
}

fn extract_markdown_link_targets(markdown: &str, start_line: usize) -> Vec<MarkdownLinkTarget> {
    let mut links = Vec::new();
    let mut in_code_block = false;
    for (line_offset, line) in markdown.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code_block = !in_code_block;
            continue;
        }
        if in_code_block {
            continue;
        }

        let mut search_from = 0usize;
        while let Some(open_rel) = line[search_from..].find('[') {
            let open = search_from + open_rel;
            let Some(close_rel) = line[open + 1..].find(']') else {
                break;
            };
            let close = open + 1 + close_rel;
            if !line[close + 1..].starts_with('(') {
                search_from = close + 1;
                continue;
            }
            let target_start = close + 2;
            let Some(target_end_rel) = line[target_start..].find(')') else {
                break;
            };
            let target_end = target_start + target_end_rel;
            let raw_target = line[target_start..target_end].trim();
            if let Some(target) = markdown_link_target_path(raw_target) {
                links.push(MarkdownLinkTarget {
                    line: start_line + line_offset,
                    target,
                });
            }
            search_from = target_end + 1;
        }
    }
    links
}

fn markdown_link_target_path(raw_target: &str) -> Option<String> {
    if raw_target.is_empty() {
        return None;
    }
    if let Some(rest) = raw_target.strip_prefix('<') {
        return rest
            .split_once('>')
            .map(|(target, _)| target.trim().to_string())
            .filter(|target| !target.is_empty());
    }
    raw_target
        .split_whitespace()
        .next()
        .map(|target| target.trim().to_string())
        .filter(|target| !target.is_empty())
}

fn local_markdown_link_path(target: &str) -> Option<&str> {
    let target = target.trim();
    if target.is_empty()
        || target.starts_with('#')
        || target.starts_with("http://")
        || target.starts_with("https://")
        || target.starts_with("mailto:")
    {
        return None;
    }
    let path = target
        .split_once('#')
        .map(|(path, _)| path)
        .unwrap_or(target);
    let path = path
        .split_once('?')
        .map(|(path, _)| path)
        .unwrap_or(path)
        .trim();
    if path.is_empty() { None } else { Some(path) }
}

fn extract_doc_path_refs(markdown: &str) -> BTreeSet<String> {
    let bytes = markdown.as_bytes();
    let mut refs = BTreeSet::new();
    let mut idx = 0usize;
    while idx + 5 <= bytes.len() {
        if &bytes[idx..idx + 5] != b"docs/" {
            idx += 1;
            continue;
        }
        let start = idx;
        let mut end = idx + 5;
        while end < bytes.len() && is_doc_path_char(bytes[end]) {
            end += 1;
        }
        let candidate = &markdown[start..end];
        if is_explicit_doc_reference(candidate) {
            refs.insert(candidate.to_string());
        }
        idx = end;
    }
    refs
}

fn is_doc_path_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-')
}

fn is_explicit_doc_reference(path: &str) -> bool {
    path.ends_with(".md") || path.ends_with(".yaml") || path.ends_with(".yml")
}

impl RepoPathIndex {
    fn load(root: &Path) -> Result<Self> {
        let canonical_root = fs::canonicalize(root).with_context(|| {
            format!("failed to canonicalize repository root {}", root.display())
        })?;
        let output = Command::new("git")
            .current_dir(root)
            .args(["ls-files", "--cached", "-z"])
            .output()
            .context("failed to enumerate git index paths for doc-lint")?;
        if !output.status.success() {
            bail!(
                "git ls-files failed for doc-lint: status={} stderr={}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }

        let mut tracked_paths = BTreeSet::new();
        for raw in output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|raw| !raw.is_empty())
        {
            let path = std::str::from_utf8(raw)
                .context("git index contains a non-UTF-8 path unsupported by doc-lint")?;
            let normalized = normalize_safe_repo_path(path)
                .with_context(|| format!("git index contains unsafe path {path:?}"))?;
            tracked_paths.insert(normalized);
        }

        let gitignore_path = root.join(".gitignore");
        let gitignore = fs::read_to_string(&gitignore_path)
            .with_context(|| format!("failed to read {}", gitignore_path.display()))?;
        let syntactic_machine_local_roots = MACHINE_LOCAL_APPLIES_TO_ROOTS
            .iter()
            .filter_map(|(name, ignore_rule)| {
                anchored_machine_local_ignore_declared(&gitignore, name, ignore_rule)
                    .then_some((*name).to_string())
            })
            .collect::<BTreeSet<_>>();
        let effective_probes = syntactic_machine_local_roots
            .iter()
            .flat_map(|root| {
                [
                    format!("{root}/"),
                    format!("{root}/{MACHINE_LOCAL_IGNORE_SENTINEL}"),
                ]
            })
            .collect::<Vec<_>>();
        let effectively_ignored = repo_gitignored_paths(root, &effective_probes)?;
        let anchored_machine_local_roots = syntactic_machine_local_roots
            .into_iter()
            .filter(|root| {
                effectively_ignored.contains(&format!("{root}/"))
                    && effectively_ignored
                        .contains(&format!("{root}/{MACHINE_LOCAL_IGNORE_SENTINEL}"))
            })
            .collect();

        Ok(Self {
            tracked_paths,
            anchored_machine_local_roots,
            canonical_root,
        })
    }

    fn pattern_matches_tracked(&self, pattern: &Pattern) -> bool {
        self.tracked_paths
            .iter()
            .any(|path| pattern.matches_path(Path::new(path)))
    }

    fn pattern_matches_actual_tracked(&self, root: &Path, pattern: &Pattern) -> Result<bool> {
        for path in &self.tracked_paths {
            if pattern.matches_path(Path::new(path))
                && regular_file_within_repo(&self.canonical_root, &root.join(path))?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn source_pattern_matches(root: &Path, repo_paths: &RepoPathIndex, pattern: &str) -> Result<bool> {
    let normalized = normalize_safe_repo_pattern(pattern)?;
    let compiled = Pattern::new(&normalized)
        .with_context(|| format!("invalid repository path glob {pattern:?}"))?;
    if repo_paths.pattern_matches_actual_tracked(root, &compiled)? {
        return Ok(true);
    }

    let untracked_matches = actual_regular_file_matches(root, &normalized)?
        .into_iter()
        .filter(|path| !repo_paths.tracked_paths.contains(path))
        .collect::<Vec<_>>();
    if untracked_matches.is_empty() {
        return Ok(false);
    }
    let ignored = repo_gitignored_paths(root, &untracked_matches)?;
    Ok(untracked_matches.iter().any(|path| !ignored.contains(path)))
}

fn applies_to_pattern_matches(
    root: &Path,
    repo_paths: &RepoPathIndex,
    pattern: &str,
) -> Result<bool> {
    let normalized = normalize_safe_repo_pattern(pattern)?;
    let compiled = Pattern::new(&normalized)
        .with_context(|| format!("invalid repository path glob {pattern:?}"))?;
    if let Some(machine_local_root) = machine_local_applies_to_root(&normalized) {
        if repo_paths
            .anchored_machine_local_roots
            .contains(machine_local_root)
        {
            // A tracked descendant changes this from an optional local scope into a
            // repository-owned target. It must then be present as a regular file.
            if repo_paths.pattern_matches_tracked(&compiled) {
                return repo_paths.pattern_matches_actual_tracked(root, &compiled);
            }
            return Ok(true);
        }
    }
    source_pattern_matches(root, repo_paths, &normalized)
}

fn normalize_safe_repo_pattern(pattern: &str) -> Result<String> {
    let normalized = normalize_safe_repo_path(pattern)?;
    Pattern::new(&normalized)
        .with_context(|| format!("invalid repository path glob {pattern:?}"))?;
    Ok(normalized)
}

fn normalize_safe_repo_path(path: &str) -> Result<String> {
    if path.is_empty() || path.contains('\0') || path.contains('\\') {
        bail!("repository path must be a non-empty slash-separated path: {path:?}");
    }
    let bytes = path.as_bytes();
    if path.starts_with('/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        bail!("repository path must be relative: {path:?}");
    }

    let mut normalized = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("repository path escapes the repository root: {path:?}");
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        bail!("repository path must name a target: {path:?}");
    }
    Ok(normalize_path(&normalized))
}

fn machine_local_applies_to_root(pattern: &str) -> Option<&str> {
    let first = pattern.split('/').next()?;
    MACHINE_LOCAL_APPLIES_TO_ROOTS
        .iter()
        .find_map(|(root, _)| (*root == first).then_some(*root))
}

fn anchored_machine_local_ignore_declared(
    gitignore: &str,
    root: &str,
    canonical_rule: &str,
) -> bool {
    let canonical_without_slash = format!("/{root}");
    let negated_root = format!("!/{root}");
    let negated_descendant = format!("!/{root}/");
    let mut declared = false;
    for raw_line in gitignore.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line == canonical_rule || line == canonical_without_slash {
            declared = true;
        } else if line == negated_root || line.starts_with(&negated_descendant) {
            return false;
        }
    }
    declared
}

fn actual_regular_file_matches(root: &Path, pattern: &str) -> Result<Vec<String>> {
    let canonical_root = fs::canonicalize(root)
        .with_context(|| format!("failed to canonicalize repository root {}", root.display()))?;
    let abs_pattern = root.join(pattern).to_string_lossy().to_string();
    let mut matches = Vec::new();
    for entry in glob(&abs_pattern).with_context(|| format!("invalid glob: {pattern}"))? {
        let path = entry.with_context(|| format!("glob failed: {pattern}"))?;
        if !regular_file_within_repo(&canonical_root, &path)? {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .with_context(|| format!("glob result escaped repository root: {}", path.display()))?;
        matches.push(normalize_path(relative));
    }
    matches.sort();
    matches.dedup();
    Ok(matches)
}

fn regular_file_within_repo(canonical_root: &Path, path: &Path) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to inspect {}", path.display()));
        }
    };
    if !metadata.file_type().is_file() {
        return Ok(false);
    }
    let canonical = fs::canonicalize(path)
        .with_context(|| format!("failed to canonicalize path target {}", path.display()))?;
    if !canonical.starts_with(canonical_root) {
        bail!(
            "repository path target escapes physical root: path={} canonical={} root={}",
            path.display(),
            canonical.display(),
            canonical_root.display()
        );
    }
    Ok(true)
}

fn repo_gitignored_paths(root: &Path, paths: &[String]) -> Result<BTreeSet<String>> {
    let mut child = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "core.excludesFile=/dev/null",
            "check-ignore",
            "--no-index",
            "--verbose",
            "--non-matching",
            "-z",
            "--stdin",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to start git check-ignore for doc-lint")?;
    let mut stdin = child
        .stdin
        .take()
        .context("git check-ignore stdin is unavailable")?;
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    let writer = std::thread::spawn(move || {
        stdin.write_all(&input)?;
        Ok::<_, std::io::Error>(())
    });
    let output = child
        .wait_with_output()
        .context("failed to wait for git check-ignore")?;
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("git check-ignore stdin writer panicked"))?
        .context("failed to write git check-ignore paths")?;
    if !matches!(output.status.code(), Some(0 | 1)) {
        bail!(
            "git check-ignore failed for doc-lint: status={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let mut fields = output.stdout.split(|byte| *byte == 0).collect::<Vec<_>>();
    if fields.last().is_some_and(|field| field.is_empty()) {
        fields.pop();
    }
    if fields.len() != paths.len() * 4 {
        bail!(
            "git check-ignore returned malformed record count: expected={} actual={}",
            paths.len() * 4,
            fields.len()
        );
    }

    let mut ignored = BTreeSet::new();
    for (expected, record) in paths.iter().zip(fields.chunks_exact(4)) {
        let source =
            std::str::from_utf8(record[0]).context("git check-ignore returned non-UTF-8 source")?;
        let ignore_pattern = std::str::from_utf8(record[2])
            .context("git check-ignore returned non-UTF-8 pattern")?;
        let returned_path =
            std::str::from_utf8(record[3]).context("git check-ignore returned non-UTF-8 path")?;
        if returned_path != expected {
            bail!("git check-ignore path mismatch: expected={expected:?} actual={returned_path:?}");
        }
        if repo_gitignore_source(root, source) && !ignore_pattern.starts_with('!') {
            ignored.insert(expected.clone());
        }
    }
    Ok(ignored)
}

fn repo_gitignore_source(root: &Path, source: &str) -> bool {
    if source.is_empty() {
        return false;
    }
    let source_path = Path::new(source);
    let relative = if source_path.is_absolute() {
        let Ok(relative) = source_path.strip_prefix(root) else {
            return false;
        };
        relative
    } else {
        source_path
    };
    let Some(relative) = relative.to_str() else {
        return false;
    };
    let Ok(normalized) = normalize_safe_repo_path(relative) else {
        return false;
    };
    normalized == ".gitignore"
        || (normalized.ends_with("/.gitignore") && !normalized.starts_with(".git/"))
}

fn parse_exception_register(path: &Path) -> Result<InterfaceGovernanceRegister> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    serde_yaml::from_str(&raw).with_context(|| format!("failed to parse {}", path.display()))
}

fn parse_release_budgets(path: &Path) -> Result<ReleaseBudgetRegister> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let register: ReleaseBudgetRegister = serde_yaml::from_str(&raw)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    if register.version == 0 {
        bail!("{}: version must be >= 1", path.display());
    }
    if register.release.trim().is_empty() {
        bail!("{}: release must not be empty", path.display());
    }
    Ok(register)
}

fn interface_governance_output_path(output: &Path) -> PathBuf {
    output
        .parent()
        .unwrap_or_else(|| Path::new("docs/reference/traceability"))
        .join(
            Path::new(DEFAULT_INTERFACE_GOVERNANCE_MATRIX_PATH)
                .file_name()
                .expect("interface governance matrix filename"),
        )
}

fn release_030_acceptance_output_path(output: &Path) -> PathBuf {
    output
        .parent()
        .unwrap_or_else(|| Path::new("docs/reference/traceability"))
        .join(
            Path::new(DEFAULT_RELEASE_030_ACCEPTANCE_MATRIX_PATH)
                .file_name()
                .expect("release acceptance matrix filename"),
        )
}

fn release_040_acceptance_output_path(output: &Path) -> PathBuf {
    output
        .parent()
        .unwrap_or_else(|| Path::new("docs/reference/traceability"))
        .join(
            Path::new(DEFAULT_RELEASE_040_ACCEPTANCE_MATRIX_PATH)
                .file_name()
                .expect("release acceptance matrix filename"),
        )
}

fn write_release_030_acceptance_matrix(output: &Path) -> Result<()> {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let mut out = String::new();
    out.push_str("---\n");
    out.push_str("doc_id: REF-RELEASE-0-3-0-ACCEPTANCE\n");
    out.push_str("type: reference\n");
    out.push_str("status: active\n");
    out.push_str("owner:\n");
    out.push_str("  - docs\n");
    out.push_str("  - architecture\n");
    out.push_str("version: 0.3.0\n");
    out.push_str("source_of_truth: docs\n");
    out.push_str("applies_to:\n");
    out.push_str("  - docs/reference/traceability/**\n");
    out.push_str("  - docs/plans/releases/**\n");
    out.push_str("  - xtask/src/cmd/boundary_policy.rs\n");
    out.push_str("  - xtask/support/boundary-policy/**\n");
    out.push_str("related_tests:\n");
    out.push_str("  - xtask/src/cmd/boundary_policy.rs\n");
    out.push_str("  - xtask/src/cmd/doc_governance.rs\n");
    out.push_str("supersedes: []\n");
    out.push_str("validated_at:\n");
    out.push_str("  commit: generated\n");
    out.push_str("  ci_job: xtask-doc-index\n");
    out.push_str("replaced_by: null\n");
    out.push_str("generated_from: cargo run --package xtask -- docgen doc-index\n");
    out.push_str("---\n\n");
    out.push_str("# Roadmap 0.3.0 Acceptance Matrix\n\n");
    out.push_str("この文書は `cargo run --package xtask -- docgen doc-index` で更新される generated reference です。`0.3.0` closeout の required item と residual debt budget を同じ表で追跡します。\n\n");
    out.push_str("| Acceptance item | Requirement | Evidence | Status | Carry-over |\n");
    out.push_str("|---|---|---|---|---|\n");
    out.push_str("| `boundary budget` | release budget が category ごとの `baseline_total` と `target_total` を持ち、`xtask check boundary-policy` が target compare で fail-closed になる | `xtask/support/boundary-policy/release_budgets.yaml`, `xtask/src/cmd/boundary_policy.rs`, `docs/plans/releases/0.3.0-boundary-freeze-default.md` | required | `0.4.0+` は category ごとの burn-down 継続 |\n");
    out.push_str("| `ForwardOnly default` | `kernel-linux-personality-disabled + forward_only` の default knobs と dedicated exokernel-only evidence lane を維持し、main CI 全体は hybrid compatibility gate を併走させる。`Mixed` / `LegacyOnly` は rollback-only に限定する | `.github/workflows/xtask-ci.yml`, `docs/architecture/as-is/architecture.md`, `docs/architecture/as-is/orchestrator.md`, `docs/ops/runbooks/ops.md` | required | `0.7.0` で evidence lane/probe を固定し、primary promotion は `0.10.0` へ carry-over |\n");
    out.push_str("| `service -> linux_compat` | living service surface 上の direct edge を budget 管理し、新規 direct manifest edge は target-specific dependency table と `workspace = true` 継承を含む manifest/path dependency 監査で fail-closed に止める | `xtask/support/boundary-policy/service_linux_compat_file_counts.txt`, `xtask/support/boundary-policy/service_linux_compat_cargo_counts.txt`, `xtask/src/cmd/boundary_policy.rs`, `docs/architecture/as-is/runtime.md` | required | `0.7.0` で burn-down 継続 |\n");
    out.push_str("| `forbidden residual debt` | `ALLOW_UNSIGNED` / implicit root namespace / owner cutover / runtime-IPC closure の carry-over 境界を release contract で固定する | `docs/plans/releases/0.3.0-boundary-freeze-default.md`, `docs/plans/roadmap.md` | required | `0.4.0`, `0.5.0`, `0.6.0` |\n\n");

    out.push_str("## Release Budget Snapshot\n\n");
    out.push_str("| Category | Label | Baseline | Target | Carry-over | Residual debt |\n");
    out.push_str("|---|---|---|---|---|---|\n");
    out.push_str("| `allow_unsigned` | `ALLOW_UNSIGNED hotspots` | `14` | `14` | `0.4.0` | `strict sandbox mainline へ送る暫定 posture を 0.3.0 では増やさず固定する` |\n");
    out.push_str("| `kernel_linux_personality` | `kernel linux personality freeze` | `19842` | `19842` | `0.7.0` | `fixed kernel compat root set から mod/path/include で到達する surface を target compare で固定し、増加を fail-closed に止める` |\n");
    out.push_str("| `root_namespace` | `NamespaceId::root() hotspots` | `77` | `74` | `0.4.0` | `implicit root namespace の reject mainline は 0.4.0 に送るが 0.3.0 では baseline=77 / target=74 の target compare で固定する` |\n");
    out.push_str("| `service_linux_compat` | `service->linux_compat direct refs` | `0` | `0` | `0.7.0` | `living service surface 上の direct edge を target compare で固定し、新規 direct manifest edge は fail-closed に止める` |\n");

    out.push_str("\n## Notes\n\n");
    out.push_str("- `boundary budget` は ceiling-only ではなく、manifest total と actual total の両方を `baseline_total` / `target_total` で照合する。\n");
    out.push_str("- `ForwardOnly default` の証跡は main CI 全体の pin ではなく、default knob + dedicated `exokernel-only` evidence lane + rollback-only docs contract の組み合わせとして扱う。`0.7.0` では evidence lane/probe までを固定し、daily/PR lane の primary 化は `0.10.0` carry-over である。\n");
    out.push_str("- `service -> linux_compat` residual debt は active module graph 上の living surface に限定し、target-specific dependency table と `workspace = true` 継承を含む manifest/path dependency 監査で新規 direct edge を止める。orphan flat file は budget へ含めない。\n");
    out.push_str("- `common` / `kagiroi_rt` freeze は部分 facade ではなく、public module と正規化済み statement-level の module `pub` surface、multi-line `pub use` を含む `lib.rs` facade statement の drift を generated baseline で固定する。\n");

    fs_utils::write_if_changed(output, out.as_bytes())?;
    Ok(())
}

fn write_release_040_acceptance_matrix(output: &Path) -> Result<()> {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let mut out = String::new();
    out.push_str("---\n");
    out.push_str("doc_id: REF-RELEASE-0-4-0-ACCEPTANCE\n");
    out.push_str("type: reference\n");
    out.push_str("status: active\n");
    out.push_str("owner:\n");
    out.push_str("  - docs\n");
    out.push_str("  - architecture\n");
    out.push_str("  - diagnostics\n");
    out.push_str("version: 0.4.0\n");
    out.push_str("source_of_truth: docs\n");
    out.push_str("applies_to:\n");
    out.push_str("  - docs/reference/traceability/**\n");
    out.push_str("  - docs/plans/releases/**\n");
    out.push_str("  - libraryOS/common/src/**\n");
    out.push_str("  - libraryOS/orchestratoros/src/spawn_server/**\n");
    out.push_str("  - libraryOS/diagnosticsos/src/remote_ops.rs\n");
    out.push_str("  - xtask/src/cmd/app.rs\n");
    out.push_str("  - xtask/src/cmd/remote_ops.rs\n");
    out.push_str("  - tools/mcp_bridge/src/**\n");
    out.push_str("  - xtask/src/cmd/boundary_policy.rs\n");
    out.push_str("related_tests:\n");
    out.push_str("  - libraryOS/common/src/spawn_request.rs\n");
    out.push_str("  - libraryOS/orchestratoros/src/spawn_server/request_v2.rs\n");
    out.push_str("  - libraryOS/orchestratoros/src/spawn_server/request_v3.rs\n");
    out.push_str("  - libraryOS/diagnosticsos/src/remote_ops.rs\n");
    out.push_str("  - crates/remoteops_auth_protocol/src/tests.rs\n");
    out.push_str("  - xtask/src/cmd/app.rs\n");
    out.push_str("  - xtask/src/cmd/remote_ops.rs\n");
    out.push_str("  - tools/mcp_bridge/src/lib.rs\n");
    out.push_str("supersedes: []\n");
    out.push_str("validated_at:\n");
    out.push_str("  commit: generated\n");
    out.push_str("  ci_job: xtask-doc-index\n");
    out.push_str("replaced_by: null\n");
    out.push_str("generated_from: cargo run --package xtask -- docgen doc-index\n");
    out.push_str("---\n\n");
    out.push_str("# Roadmap 0.4.0 Acceptance Matrix\n\n");
    out.push_str("この文書は `cargo run --package xtask -- docgen doc-index` で更新される generated reference です。`0.4.0 Strict Sandbox Mainline` の required item と current evidence を同じ表で追跡します。\n\n");
    out.push_str("| Acceptance item | Requirement | Evidence | Status | Carry-over |\n");
    out.push_str("|---|---|---|---|---|\n");
    out.push_str("| `explicit namespace mainline` | User strict lane の spawn / import は root / unbound namespace を accept せず、明示 namespace が無い場合は fail-closed で止める。RemoteOps import は authenticated transport の production origin が無いため実行面を持たない | `libraryOS/common/src/spawn_request.rs`, `libraryOS/orchestratoros/src/spawn_server/request_v2.rs`, `libraryOS/orchestratoros/src/spawn_server/request_v3.rs`, `docs/ops/runbooks/ops.md` | required | service/bootstrap の内製 lane だけが明示的 relaxed posture を保持 |\n");
    out.push_str("| `integrity required mainline` | User direct lane の KEX / ELF / PE / OCI import は `ALLOW_UNSIGNED` を mainline で accept せず、少なくとも hash-required を満たす | `libraryOS/common/src/spawn_request.rs`, `libraryOS/orchestratoros/src/spawn_server/spawn_plan_kex_import.rs`, `libraryOS/orchestratoros/src/spawn_server/request_v2.rs`, `docs/architecture/as-is/orchestrator.md` | required | signed policy issuance と署名付き artifact 配布 tooling は後続 release へ carry-over |\n");
    out.push_str("| `RemoteOps zero-effect security floor` | authenticated channel の production origin が無い間、DiagnosticsOS / xtask / app / MCP の全入口は同一 canonical report で network write と mutation の前に停止する。旧 UDP / accept-all QUIC / hidden dispatch / receipt fixture は acceptance surface に残さない | `crates/remoteops_auth_protocol/src/lib.rs`, `libraryOS/diagnosticsos/src/remote_ops.rs`, `xtask/src/cmd/remote_ops.rs`, `xtask/src/cmd/app.rs`, `tools/mcp_bridge/src/lib.rs`, `docs/architecture/as-is/remote_ops.md` | required | `remoteops.authenticated_channel.v2` の descendant-contained production origin と same-run terminal verification は未実装 |\n");
    out.push_str("| `sandbox profile manifest` | strict package lane は `SpawnRequestV3` の `runtime_profile + wayland + dbus + portal + ime + package_ref` を sandbox profile manifest として扱う。RemoteOps artifact label は transport が absent のため acceptance fact にしない | `abi/src/spawn.rs`, `libraryOS/common/src/spawn_request.rs`, `libraryOS/orchestratoros/src/spawn_server/request_v3.rs`, `docs/plans/releases/0.4.0-strict-sandbox-mainline.md` | required | policy signing と external profile signing は後続 governance release へ carry-over |\n");
    out.push_str("| `retired RemoteOps receipt acceptance` | 旧 mutating response / audit receipt / host persistence artifact は current acceptance から除外し、canonical security-floor report は常に `acceptance_eligible=false` / `release_proof=false` を保持する | `crates/remoteops_auth_protocol/src/tests.rs`, `libraryOS/diagnosticsos/src/remote_ops.rs`, `xtask/src/cmd/remote_ops.rs`, `xtask/src/cmd/boundary_policy.rs`, `.github/workflows/xtask-ci.yml` | required | authenticated response receipt は replacement transport と同時に再定義する |\n");

    out.push_str("\n## Notes\n\n");
    out.push_str("- `ALLOW_UNSIGNED` と implicit root namespace は repo 全域から 0 hit にすることを `0.4.0` の意味にはしない。完了条件は **User strict lane の mainline reject** と **relaxed posture の dev/bootstrap 隔離**である。\n");
    out.push_str("- `sandbox profile manifest` は `SpawnRequestV3` の package/runtime UI policy bundleを指す。現行 RemoteOps は security floor だけで、profile projection や receipt を生成しない。\n");
    out.push_str("- canonical RemoteOps security-floor report は `attempted=false` / `network_write_attempted=false` / `mutation_allowed=false` / `acceptance_eligible=false` / `release_proof=false` を exact bytes で固定する。\n");
    out.push_str("- authenticated channel terminal receipt は `remoteops.authenticated_channel.v2` が descendant-contained OS-backed execution domain、exact channel/DiagnosticsOS identity、authority projection、same-run request/response MAC、terminal completeness を同時に実装するまで存在を主張しない。\n");

    fs_utils::write_if_changed(output, out.as_bytes())?;
    Ok(())
}

fn is_governed_workspace_member(member_path: &str) -> bool {
    GOVERNED_MEMBER_PREFIXES
        .iter()
        .any(|prefix| member_path == *prefix || member_path.starts_with(&format!("{prefix}/")))
}

fn is_generated_doc(path: &str) -> bool {
    path.contains("/reference/generated/")
        || path.ends_with("doc-index.generated.yaml")
        || path.ends_with("traceability-matrix.md")
        || path.ends_with("interface-governance-matrix.md")
        || path.ends_with("release-0.3.0-acceptance-matrix.md")
        || path.ends_with("release-0.4.0-acceptance-matrix.md")
}

fn wildcard_prefix(pattern: &str) -> &str {
    let wildcard_pos = pattern.find(['*', '?', '[']);
    let Some(idx) = wildcard_pos else {
        return pattern.trim_end_matches('/');
    };
    let prefix = &pattern[..idx];
    prefix.trim_end_matches('/')
}

fn workspace_root() -> PathBuf {
    crate::env::env_utils::workspace_root()
}

fn lexical_normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
            Component::RootDir | Component::Prefix(_) => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

fn normalize_path(path: &Path) -> String {
    lexical_normalize_path(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn escape_table(text: &str) -> String {
    text.replace('|', "\\|")
}

#[cfg(test)]
mod tests {
    /// The gate runner supplies the verified private tree and its own index.
    #[test]
    #[ignore = "run by the isolated document gate"]
    fn candidate_document_governance() -> anyhow::Result<()> {
        super::check_doc_index_current()?;
        super::check_doc_lint_for(super::RunbookIndex::DocumentCandidate)
    }

    use super::{
        DependencyCoverage, DocFrontMatter, DocIndexEntry, InterfaceGovernanceRegister,
        RepoPathIndex, ValidatedAt, WorkspaceDependencyEdge, WorkspacePackage,
        anchored_machine_local_ignore_declared, applies_to_pattern_matches,
        collect_active_doc_paths, collect_dependency_coverage, extract_doc_path_refs,
        missing_doc_body_refs, missing_markdown_links, parse_front_matter, pattern_covers_scope,
        source_pattern_matches, wildcard_prefix, write_doc_index,
        write_interface_governance_matrix, write_release_030_acceptance_matrix,
        write_release_040_acceptance_matrix, write_traceability_matrix,
    };

    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;

    #[test]
    fn doc_index_writers_preserve_identical_output_mtimes() {
        let tmp = tempdir().expect("tmp");
        let outputs = [
            tmp.path().join("doc-index.generated.yaml"),
            tmp.path().join("traceability-matrix.md"),
            tmp.path().join("interface-governance-matrix.md"),
            tmp.path().join("release-0.3.0-acceptance-matrix.md"),
            tmp.path().join("release-0.4.0-acceptance-matrix.md"),
        ];
        let entries = Vec::<DocIndexEntry>::new();
        let register = InterfaceGovernanceRegister {
            version: 1,
            entries: Vec::new(),
        };
        let write_all = || {
            write_doc_index(&outputs[0], &entries).expect("write doc index");
            write_traceability_matrix(&outputs[1], &entries).expect("write traceability matrix");
            write_interface_governance_matrix(&outputs[2], &entries, &register, &[])
                .expect("write interface governance matrix");
            write_release_030_acceptance_matrix(&outputs[3]).expect("write 0.3 matrix");
            write_release_040_acceptance_matrix(&outputs[4]).expect("write 0.4 matrix");
        };

        write_all();
        let initial_modified = outputs
            .iter()
            .map(|output| {
                fs::metadata(output)
                    .expect("initial metadata")
                    .modified()
                    .expect("initial modified time")
            })
            .collect::<Vec<_>>();

        thread::sleep(Duration::from_millis(25));
        write_all();
        assert_eq!(
            outputs
                .iter()
                .map(|output| {
                    fs::metadata(output)
                        .expect("unchanged metadata")
                        .modified()
                        .expect("unchanged modified time")
                })
                .collect::<Vec<_>>(),
            initial_modified
        );
    }

    #[test]
    fn parse_front_matter_reads_required_fields() {
        let markdown = r#"---
doc_id: DOCS-PORTAL
type: portal
status: active
owner:
  - docs
version: 2026-03
source_of_truth: docs
applies_to:
  - docs/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: abc
  ci_job: manual
replaced_by: null
generated_from: null
---

# Title
"#;

        let front_matter: DocFrontMatter = parse_front_matter(markdown).expect("front matter");
        assert_eq!(front_matter.doc_id, "DOCS-PORTAL");
        assert_eq!(front_matter.doc_type, "portal");
        assert_eq!(front_matter.owner, vec!["docs".to_string()]);
    }

    fn init_path_policy_repo(root: &Path) {
        let status = Command::new("git")
            .current_dir(root)
            .args(["init", "--quiet"])
            .status()
            .expect("git init");
        assert!(status.success());
        fs::write(root.join(".gitignore"), "/out/\n/.agents/\n/scratch/\n")
            .expect("write gitignore");
    }

    fn git_add(root: &Path, paths: &[&str]) {
        let status = Command::new("git")
            .current_dir(root)
            .arg("add")
            .arg("--")
            .args(paths)
            .status()
            .expect("git add");
        assert!(status.success());
    }

    #[test]
    fn source_patterns_require_actual_tracked_or_unignored_regular_files() {
        let tmp = tempdir().expect("tmp");
        init_path_policy_repo(tmp.path());
        for path in [
            "src/lib.rs",
            "tests/tracked.rs",
            "tests/new.rs",
            "scratch/residue.rs",
            "ambient/new.rs",
        ] {
            let path = tmp.path().join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
            fs::write(path, "// fixture\n").expect("write fixture");
        }
        fs::create_dir_all(tmp.path().join("tests/hollow")).expect("create hollow directory");
        fs::write(tmp.path().join(".git/info/exclude"), "/ambient/\n")
            .expect("write ambient exclude");
        git_add(
            tmp.path(),
            &[".gitignore", "src/lib.rs", "tests/tracked.rs"],
        );
        let index = RepoPathIndex::load(tmp.path()).expect("repo path index");

        assert!(source_pattern_matches(tmp.path(), &index, "src/**").expect("tracked glob"));
        assert!(
            applies_to_pattern_matches(tmp.path(), &index, "tests/new.rs")
                .expect("new untracked applies_to source")
        );
        assert!(
            source_pattern_matches(tmp.path(), &index, "tests/new.rs").expect("new untracked test")
        );
        assert!(
            source_pattern_matches(tmp.path(), &index, "ambient/new.rs")
                .expect("ambient exclude does not change repository contract")
        );
        assert!(
            !applies_to_pattern_matches(tmp.path(), &index, "scratch/**")
                .expect("ignored applies_to residue")
        );
        assert!(
            !source_pattern_matches(tmp.path(), &index, "scratch/**").expect("ignored residue")
        );
        assert!(
            !source_pattern_matches(tmp.path(), &index, "tests/hollow/**")
                .expect("hollow wildcard")
        );
        assert!(
            !source_pattern_matches(tmp.path(), &index, "tests/missing.rs")
                .expect("missing exact target")
        );
    }

    #[test]
    fn machine_local_applies_to_is_independent_of_ignored_residue() {
        assert!(anchored_machine_local_ignore_declared(
            "/.agents\n",
            ".agents",
            "/.agents/"
        ));
        assert!(!anchored_machine_local_ignore_declared(
            "/.agents/\n!/.agents/local.json\n",
            ".agents",
            "/.agents/"
        ));
        let tmp = tempdir().expect("tmp");
        init_path_policy_repo(tmp.path());
        git_add(tmp.path(), &[".gitignore"]);
        let index = RepoPathIndex::load(tmp.path()).expect("repo path index");

        assert!(
            applies_to_pattern_matches(tmp.path(), &index, ".agents/**")
                .expect("absent machine-local scope")
        );
        fs::create_dir_all(tmp.path().join(".agents")).expect("create local residue directory");
        fs::write(tmp.path().join(".agents/local.json"), "{}").expect("write local residue");
        assert!(
            applies_to_pattern_matches(tmp.path(), &index, ".agents/**")
                .expect("residue-present machine-local scope")
        );

        let undeclared = tempdir().expect("undeclared tmp");
        let status = Command::new("git")
            .current_dir(undeclared.path())
            .args(["init", "--quiet"])
            .status()
            .expect("git init undeclared repo");
        assert!(status.success());
        fs::write(undeclared.path().join(".gitignore"), "/scratch/\n")
            .expect("write undeclared gitignore");
        git_add(undeclared.path(), &[".gitignore"]);
        let undeclared_index = RepoPathIndex::load(undeclared.path()).expect("undeclared index");
        assert!(
            !applies_to_pattern_matches(undeclared.path(), &undeclared_index, ".agents/**")
                .expect("undeclared machine-local scope")
        );

        for broad_negation in ["!/*", "!/**"] {
            let negated = tempdir().expect("negated tmp");
            let status = Command::new("git")
                .current_dir(negated.path())
                .args(["init", "--quiet"])
                .status()
                .expect("git init negated repo");
            assert!(status.success());
            fs::write(
                negated.path().join(".gitignore"),
                format!("/.agents/\n{broad_negation}\n"),
            )
            .expect("write negated gitignore");
            git_add(negated.path(), &[".gitignore"]);
            let negated_index = RepoPathIndex::load(negated.path()).expect("negated index");
            assert!(
                !applies_to_pattern_matches(negated.path(), &negated_index, ".agents/**")
                    .expect("broad-negated machine-local scope"),
                "broad negation {broad_negation:?} kept optional scope"
            );
        }
    }

    #[test]
    fn frontmatter_patterns_reject_root_escape_for_applies_to_and_related_tests() {
        let tmp = tempdir().expect("tmp");
        init_path_policy_repo(tmp.path());
        git_add(tmp.path(), &[".gitignore"]);
        let index = RepoPathIndex::load(tmp.path()).expect("repo path index");

        for unsafe_pattern in [
            "../outside.rs",
            "/tmp/outside.rs",
            "C:/outside.rs",
            ".agents/../src/**",
            "out\\..\\src\\**",
        ] {
            assert!(
                applies_to_pattern_matches(tmp.path(), &index, unsafe_pattern).is_err(),
                "applies_to accepted {unsafe_pattern:?}"
            );
            assert!(
                source_pattern_matches(tmp.path(), &index, unsafe_pattern).is_err(),
                "related_tests accepted {unsafe_pattern:?}"
            );
        }
    }

    #[test]
    fn tracked_machine_local_descendant_must_exist_as_regular_file() {
        let tmp = tempdir().expect("tmp");
        init_path_policy_repo(tmp.path());
        fs::create_dir_all(tmp.path().join(".agents")).expect("create agents directory");
        fs::write(tmp.path().join(".agents/tracked.json"), "{}").expect("write tracked file");
        fs::write(tmp.path().join(".agents/residue.json"), "{}").expect("write residue file");
        git_add(tmp.path(), &[".gitignore"]);
        let status = Command::new("git")
            .current_dir(tmp.path())
            .args(["add", "--force", "--", ".agents/tracked.json"])
            .status()
            .expect("force add tracked machine-local file");
        assert!(status.success());
        let index = RepoPathIndex::load(tmp.path()).expect("repo path index");

        assert!(
            applies_to_pattern_matches(tmp.path(), &index, ".agents/**")
                .expect("present tracked descendant")
        );
        fs::remove_file(tmp.path().join(".agents/tracked.json")).expect("remove tracked file");
        assert!(
            !applies_to_pattern_matches(tmp.path(), &index, ".agents/**")
                .expect("missing tracked descendant")
        );
    }

    #[cfg(unix)]
    #[test]
    fn frontmatter_targets_reject_physical_escape_through_intermediate_symlink() {
        let tmp = tempdir().expect("tmp");
        let outside = tempdir().expect("outside");
        init_path_policy_repo(tmp.path());
        git_add(tmp.path(), &[".gitignore"]);
        fs::write(outside.path().join("external.rs"), "// outside\n").expect("write outside file");
        std::os::unix::fs::symlink(outside.path(), tmp.path().join("escape"))
            .expect("create escaping directory symlink");
        let mut index = RepoPathIndex::load(tmp.path()).expect("repo path index");

        assert!(
            !applies_to_pattern_matches(tmp.path(), &index, "escape/**")
                .expect("applies_to must skip escaping symlink tree")
        );
        assert!(
            !source_pattern_matches(tmp.path(), &index, "escape/**")
                .expect("related_tests must skip escaping symlink tree")
        );

        index.tracked_paths.insert("escape/external.rs".to_string());
        let tracked_error = source_pattern_matches(tmp.path(), &index, "escape/**")
            .expect_err("tracked physical escape must fail closed");
        assert!(tracked_error.to_string().contains("escapes physical root"));
    }

    #[test]
    fn active_doc_paths_include_execution_goal_and_architecture_decisions() {
        let tmp = tempdir().expect("tmp");
        let product_goal = tmp.path().join("docs/goal.md");
        let execution_goal = tmp.path().join("docs/goals/next-execution-goal.md");
        let decision_doc = tmp
            .path()
            .join("docs/architecture/decisions/frozen-contract.md");
        fs::create_dir_all(execution_goal.parent().expect("parent")).expect("create goals");
        fs::create_dir_all(decision_doc.parent().expect("parent"))
            .expect("create architecture decisions");
        fs::write(
            &product_goal,
            "---\nactive_execution_goal_path: docs/goals/next-execution-goal.md\n---\n# Goal\n",
        )
        .expect("write product goal");
        fs::write(&execution_goal, "---\n---\n# Execution goal\n").expect("write execution goal");
        fs::write(&decision_doc, "---\n---\n# Frozen contract\n")
            .expect("write architecture decision");

        let paths = collect_active_doc_paths(tmp.path()).expect("active docs");
        assert!(paths.contains(&execution_goal));
        assert!(paths.contains(&decision_doc));
    }

    #[test]
    fn active_doc_paths_reject_execution_goal_parent_traversal() {
        let tmp = tempdir().expect("tmp");
        let product_goal = tmp.path().join("docs/goal.md");
        let goals_dir = tmp.path().join("docs/goals");
        fs::create_dir_all(&goals_dir).expect("create goals");
        fs::write(
            &product_goal,
            "---\nactive_execution_goal_path: docs/goals/../outside.md\n---\n# Goal\n",
        )
        .expect("write product goal");
        fs::write(tmp.path().join("docs/outside.md"), "outside").expect("write outside");

        let error = collect_active_doc_paths(tmp.path()).expect_err("unsafe pointer must fail");
        assert!(error.to_string().contains("safe relative docs/goals"));
    }

    #[test]
    fn wildcard_prefix_supports_directory_globs() {
        assert_eq!(wildcard_prefix("abi/src/**"), "abi/src");
        assert_eq!(wildcard_prefix("docs/*.md"), "docs");
        assert_eq!(wildcard_prefix("docs/README.md"), "docs/README.md");
    }

    #[test]
    fn pattern_covers_scope_accepts_prefix_overlap() {
        assert!(pattern_covers_scope(
            "libraryOS/common/src/**",
            "libraryOS/common/src"
        ));
        assert!(pattern_covers_scope(
            "libraryOS/**",
            "libraryOS/displayos/src"
        ));
        assert!(!pattern_covers_scope("docs/**", "libraryOS/displayos/src"));
    }

    #[test]
    fn extract_doc_path_refs_finds_explicit_body_references_only() {
        let markdown = r#"
See `docs/README.md` and `docs/reference/traceability/doc-index.generated.yaml`.
Ignore docs/**/*.md and random text.
"#;

        let refs = extract_doc_path_refs(markdown);
        assert!(refs.contains("docs/README.md"));
        assert!(refs.contains("docs/reference/traceability/doc-index.generated.yaml"));
        assert!(!refs.contains("docs/**/*.md"));
    }

    #[test]
    fn missing_doc_body_refs_reports_missing_doc_paths() {
        let tmp = tempdir().expect("tmp");
        let readme = tmp.path().join("docs/README.md");
        fs::create_dir_all(readme.parent().expect("parent")).expect("create dirs");
        fs::write(&readme, "ok").expect("write");

        let markdown = r#"---
doc_id: DOCS-TEST
type: portal
status: active
owner:
  - docs
version: 2026-03
source_of_truth: docs
applies_to:
  - docs/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: abc
  ci_job: manual
replaced_by: null
generated_from: null
---

Current canonical:
- `docs/README.md`
- `docs/missing.md`
"#;

        let missing = missing_doc_body_refs(tmp.path(), markdown).expect("body refs");
        assert_eq!(missing, vec!["docs/missing.md".to_string()]);
    }

    #[test]
    fn missing_markdown_links_reports_missing_local_targets() {
        let tmp = tempdir().expect("tmp");
        let source = tmp.path().join("docs/source.md");
        let existing = tmp.path().join("docs/existing.md");
        fs::create_dir_all(source.parent().expect("parent")).expect("create dirs");
        fs::write(&existing, "ok").expect("write");

        let markdown = r#"---
doc_id: DOCS-TEST
type: portal
status: active
owner:
  - docs
version: 2026-03
source_of_truth: docs
applies_to:
  - docs/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: abc
  ci_job: manual
replaced_by: null
generated_from: null
---

[existing](existing.md)
[root existing](/docs/existing.md#section)
[missing](missing.md)
[anchor](#local)
[remote](https://example.com/doc.md)

```text
[ignored](missing-in-code.md)
```
"#;

        let missing =
            missing_markdown_links(tmp.path(), &source, markdown).expect("markdown links");
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].target, "missing.md");
        assert_eq!(missing[0].resolved_path, "docs/missing.md");
    }

    fn dependency_coverage_reference(
        entries: &[DocIndexEntry],
        packages: &[WorkspacePackage],
        edges: &[WorkspaceDependencyEdge],
    ) -> Vec<DependencyCoverage> {
        let package_by_member = packages
            .iter()
            .map(|package| (package.member_path.as_str(), package))
            .collect::<std::collections::BTreeMap<_, _>>();
        edges
            .iter()
            .filter_map(|edge| {
                let from = package_by_member.get(edge.from_member_path.as_str())?;
                let to = package_by_member.get(edge.to_member_path.as_str())?;
                Some(DependencyCoverage {
                    edge: edge.clone(),
                    doc_ids: super::dependency_doc_ids(entries, from, to),
                })
            })
            .collect()
    }

    #[test]
    fn dependency_coverage_index_matches_reference_on_edge_cases() {
        let doc = |id: &str, scopes: &[&str], generated: bool| DocIndexEntry {
            path: format!("docs/{id}.md"),
            doc_id: id.to_string(),
            doc_type: "reference".to_string(),
            status: "active".to_string(),
            owner: vec!["docs".to_string()],
            version: "test".to_string(),
            source_of_truth: "docs".to_string(),
            applies_to: scopes.iter().map(|scope| (*scope).to_string()).collect(),
            related_tests: Vec::new(),
            supersedes: Vec::new(),
            validated_at: ValidatedAt {
                commit: "test".to_string(),
                ci_job: "unit".to_string(),
            },
            replaced_by: None,
            generated_from: generated.then(|| "test-generator".to_string()),
        };
        let package = |member: &str, scopes: &[&str]| WorkspacePackage {
            name: format!("package-{member}"),
            member_path: member.to_string(),
            scope_paths: scopes.iter().map(|scope| (*scope).to_string()).collect(),
            dependency_member_paths: Vec::new(),
        };
        let edge = |from: &str, to: &str| WorkspaceDependencyEdge {
            from_name: format!("edge-{from}"),
            from_member_path: from.to_string(),
            to_name: format!("edge-{to}"),
            to_member_path: to.to_string(),
        };
        let entries = vec![
            doc("Z-FROM", &["src/from/**", "src/from/**"], false),
            doc("A-TO", &["src/to/**"], false),
            doc("M-BOTH", &["src/from/**", "src/to/**"], false),
            doc("Z-FROM", &["src/from/**"], false),
            doc("GENERATED", &["uncovered/**", "src/to/**"], true),
            doc("BRACKET", &["legacy/["], false),
        ];
        let packages = vec![
            package("from", &["retired/from"]),
            package("to", &["src/to"]),
            package("from", &["src/from"]),
            package("uncovered", &["uncovered"]),
            package("empty", &[]),
            package("bracket", &["legacy"]),
        ];
        let edges = vec![
            edge("from", "to"),
            edge("to", "from"),
            edge("from", "uncovered"),
            edge("uncovered", "to"),
            edge("from", "missing"),
            edge("missing", "to"),
            edge("from", "from"),
            edge("from", "to"),
            edge("bracket", "to"),
            edge("empty", "to"),
        ];
        let assert_matches = |docs: &[DocIndexEntry],
                              packages: &[WorkspacePackage],
                              edges: &[WorkspaceDependencyEdge]| {
            assert_eq!(
                collect_dependency_coverage(docs, packages, edges),
                dependency_coverage_reference(docs, packages, edges)
            );
        };
        assert_matches(&entries, &packages, &edges);
        assert_matches(&[], &packages, &edges);
        assert_matches(&entries, &[], &edges);
        assert_matches(&entries, &packages, &[]);
        let mut reversed_packages = packages.clone();
        reversed_packages.reverse();
        assert_matches(&entries, &reversed_packages, &edges);
        assert!(
            collect_dependency_coverage(&entries, &reversed_packages, &edges)[0]
                .doc_ids
                .is_empty()
        );
        let coverage = collect_dependency_coverage(&entries, &packages, &edges);
        assert_eq!(coverage.len(), 8);
        assert_eq!(coverage[0].doc_ids, ["A-TO", "M-BOTH", "Z-FROM"]);
        assert!(coverage[2].doc_ids.is_empty());
        assert!(coverage[3].doc_ids.is_empty());
        assert_eq!(coverage[4].doc_ids, ["M-BOTH", "Z-FROM"]);
        assert_eq!(coverage[0], coverage[5]);
        assert_eq!(coverage[6].doc_ids, ["A-TO", "BRACKET", "M-BOTH"]);
        assert!(coverage[7].doc_ids.is_empty());
    }

    #[test]
    fn dependency_coverage_allows_source_and_target_docs_to_differ() {
        let entries = vec![
            DocIndexEntry {
                path: "docs/architecture/as-is/runtime.md".to_string(),
                doc_id: "ARCH-ASIS-RUNTIME".to_string(),
                doc_type: "architecture".to_string(),
                status: "active".to_string(),
                owner: vec!["runtime".to_string()],
                version: "2026-03".to_string(),
                source_of_truth: "docs".to_string(),
                applies_to: vec![
                    "libraryOS/common/src/**".to_string(),
                    "libraryOS/kagiroi_rt/src/**".to_string(),
                ],
                related_tests: vec![],
                supersedes: vec![],
                validated_at: ValidatedAt {
                    commit: "abc".to_string(),
                    ci_job: "manual".to_string(),
                },
                replaced_by: None,
                generated_from: None,
            },
            DocIndexEntry {
                path: "docs/specs/abi.md".to_string(),
                doc_id: "SPEC-ABI-V1".to_string(),
                doc_type: "spec".to_string(),
                status: "active".to_string(),
                owner: vec!["abi".to_string()],
                version: "2026-03".to_string(),
                source_of_truth: "docs".to_string(),
                applies_to: vec!["abi/src/**".to_string()],
                related_tests: vec![],
                supersedes: vec![],
                validated_at: ValidatedAt {
                    commit: "abc".to_string(),
                    ci_job: "manual".to_string(),
                },
                replaced_by: None,
                generated_from: None,
            },
            DocIndexEntry {
                path: "docs/reference/traceability/interface-governance-matrix.md".to_string(),
                doc_id: "DOCS-INTERFACE-GOVERNANCE-MATRIX".to_string(),
                doc_type: "reference".to_string(),
                status: "active".to_string(),
                owner: vec!["docs".to_string()],
                version: "2026-03".to_string(),
                source_of_truth: "docs".to_string(),
                applies_to: vec!["libraryOS/**".to_string()],
                related_tests: vec![],
                supersedes: vec![],
                validated_at: ValidatedAt {
                    commit: "generated".to_string(),
                    ci_job: "xtask".to_string(),
                },
                replaced_by: None,
                generated_from: Some("cargo run --package xtask -- docgen doc-index".to_string()),
            },
        ];
        let packages = vec![
            WorkspacePackage {
                name: "libos_common".to_string(),
                member_path: "libraryOS/common".to_string(),
                scope_paths: vec!["libraryOS/common/src".to_string()],
                dependency_member_paths: vec!["libraryOS/kagiroi_rt".to_string()],
            },
            WorkspacePackage {
                name: "kagiroi_rt".to_string(),
                member_path: "libraryOS/kagiroi_rt".to_string(),
                scope_paths: vec!["libraryOS/kagiroi_rt/src".to_string()],
                dependency_member_paths: vec![],
            },
            WorkspacePackage {
                name: "abi".to_string(),
                member_path: "abi".to_string(),
                scope_paths: vec!["abi/src".to_string()],
                dependency_member_paths: vec![],
            },
        ];
        let edges = vec![WorkspaceDependencyEdge {
            from_name: "libos_common".to_string(),
            from_member_path: "libraryOS/common".to_string(),
            to_name: "abi".to_string(),
            to_member_path: "abi".to_string(),
        }];

        let coverage: Vec<DependencyCoverage> =
            collect_dependency_coverage(&entries, &packages, &edges);
        assert_eq!(coverage.len(), 1);
        assert_eq!(
            coverage[0].doc_ids,
            vec!["ARCH-ASIS-RUNTIME".to_string(), "SPEC-ABI-V1".to_string()]
        );
    }
}
