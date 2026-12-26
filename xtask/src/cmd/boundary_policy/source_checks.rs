//! Shared source-only boundary checks for xtask and the trusted controller.
//! This module owns I/O and source parsing; autogenesis_core remains pure.
//! Full policy/runtime/Cargo-authority checks remain in boundary_policy.rs.
use super::{fs, glob};
use anyhow::{Context, Result, bail};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) const KERNEL_CARGO_RESOLVED_AUTHORITY_PATH_V2: &str =
    "xtask/support/boundary-policy/kernel_cargo_resolved_authority_v2.txt";

// Check the whole statement, including propagation of an I/O error, in the
// evaluator's outer block. Keep the module path for names such as "check".
pub(super) const BOUNDARY_WIRING_DEVELOPMENT_REQUIRED_CHECKS: &[&str] = &[
    "step_order::check(&mut failures, &mut pass_count)?;",
    "check_aarch64_descriptor_writer_boundary(&mut failures, &mut pass_count)?;",
    "check_x86_64_page_table_writer_boundary(&mut failures, &mut pass_count)?;",
    "check_with_state_mut_lock_boundary(&mut failures, &mut pass_count)?;",
    "check_networkos_direct_service_switch_contract_parity(
        &linux_bridge, &exit_fence, &aarch64_sched_syscall, &mut failures, &mut pass_count,
    );",
];

pub(super) const BOUNDARY_WIRING_TOTAL_CHECKS_TOKENS: &[&str] = &[
    "let",
    "report",
    "=",
    "BoundaryPolicyCheckReportV1",
    ":",
    ":",
    "from_observations",
    "(",
    "pass_count",
    ",",
    "failures",
    ")",
    "?",
    ";",
];

pub(super) const BOUNDARY_WIRING_TERMINAL_VERDICT_TOKENS: &[&str] = &["Ok", "(", "report", ")"];

pub(super) const BOUNDARY_WIRING_ALLOWED_FAILURE_METHODS: &[&str] =
    &["push", "len", "is_empty", "join"];

pub(super) const BOUNDARY_WIRING_FORBIDDEN_FAILURE_CONSUMERS: &[&str] = &[
    "take",
    "replace",
    "swap",
    "clear",
    "truncate",
    "drain",
    "retain",
    "retain_mut",
    "pop",
    "remove",
    "swap_remove",
    "split_off",
    "append",
    "resize",
    "resize_with",
    "set_len",
];

pub(super) const KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/kernel_linux_policy_backflow_counts.txt";

pub(super) const KERNEL_LINUX_POLICY_BACKFLOW_ROOTS: &[&str] = &["kernel/src"];

pub(super) const KERNEL_LINUX_POLICY_GENERATED_INCLUDE_OWNER: &str = "kernel/src/spec/mod.rs";

pub(super) const KERNEL_LINUX_POLICY_GENERATED_INCLUDE_EXPRESSION: &str =
    r#"concat!(env!("OUT_DIR"),"/kagiroi_generated.rs")"#;

pub(super) const KERNEL_BUILD_SCRIPT_PATH: &str = "kernel/build.rs";

pub(super) const KERNEL_GENERATED_OUTPUT_OWNER_V2: &str =
    "kernel/src/spec/__generated__/kagiroi_generated.rs";

pub(super) const KERNEL_GENERATED_OUTPUT_NAME_V2: &str = "kagiroi_generated.rs";

pub(super) const KERNEL_GENERATED_INPUTS_V2: &[(&str, &str)] = &[
    ("gen/kernel_spec_hash.rs", "crate_root"),
    ("gen/kernel_resource_quotas.rs", "resource_quotas"),
    ("gen/kernel_bindings.rs", "bindings"),
    ("gen/kernel_caps_init.rs", "caps_init"),
    ("gen/kernel_namespace_acl.rs", "namespace_acl"),
];

pub(crate) const KERNEL_CARGO_AUTHORITY_PATHS_V2: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    ".cargo/config.toml",
    "rust-toolchain.toml",
    "kernel/Cargo.toml",
    "abi/Cargo.toml",
    "kagiroi_test/Cargo.toml",
];

pub(super) const KERNEL_CARGO_METADATA_PENDING_BASELINE_V2: &str = "pending_baseline";

pub(super) const KERNEL_LINUX_POLICY_LEGACY_BACKFLOW_TOTAL_V2: usize = 76;

pub(super) const KERNEL_LINUX_POLICY_LEGACY_BACKFLOW_CEILINGS_V2: &[(&str, usize)] = &[
    ("kernel/src/arch/aarch64/irq.rs", 8),
    (
        "kernel/src/arch/aarch64/syscall/entry_resume_alloc_handoff.rs",
        6,
    ),
    // Proc stats owns the same two references after extraction; the old owner
    // has no remaining allowance. The total migration ceiling is unchanged.
    ("kernel/src/arch/aarch64/syscall/proc_stats.rs", 2),
    ("kernel/src/arch/aarch64/syscall/stats_cap_iommu.rs", 0),
    // The SVC selects the seccomp action. Its fatal action consumes one legacy
    // slot at the final EL0 return, which also covers preempted group peers.
    ("kernel/src/arch/aarch64/syscall/trap_entry.rs", 21),
    ("kernel/src/arch/aarch64/usermode/context.rs", 1),
    ("kernel/src/arch/aarch64/syscall/wait_memcpy_reclaim.rs", 7),
    (
        "kernel/src/arch/x86_64/syscall/handlers/linux_forward.rs",
        9,
    ),
    (
        "kernel/src/arch/x86_64/syscall/handlers/process_handoff.rs",
        1,
    ),
    (
        "kernel/src/arch/x86_64/syscall/handlers/user_copy_dma.rs",
        2,
    ),
    (
        "kernel/src/arch/x86_64/syscall/handlers/wait_kill_alloc.rs",
        6,
    ),
    ("kernel/src/sched/arch/aarch64.rs", 3),
    ("kernel/src/sched/waitset.rs", 10),
];

pub(super) const KERNEL_MACRO_ACTUAL_EDGE_CATEGORIES_V2: &[&str] = &[
    "builtin_attribute",
    "builtin_derive",
    "builtin_function_macro",
    "extern_crate",
    "glob_import",
    "local_macro_import",
    "local_macro_reexport",
    "macro_use",
];

pub(super) const KERNEL_LINUX_POLICY_BACKFLOW_IDENTIFIERS: &[&str] = &[
    "is_linux_user_pid",
    "linux_tgid",
    "futex",
    "epoll",
    "eventfd",
    "ppoll",
];

pub(super) fn line_number(source: &str, byte_offset: usize) -> usize {
    source[..byte_offset.min(source.len())]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1
}

pub(super) fn is_manifest_comment_line(line: &str) -> bool {
    line.starts_with('#') && !line.starts_with("#[")
}

pub(super) fn boundary_policy_non_symlink_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        let file_type = metadata.file_type();
        file_type.is_file() && !file_type.is_symlink()
    })
}

pub(super) fn boundary_policy_non_symlink_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        let file_type = metadata.file_type();
        file_type.is_dir() && !file_type.is_symlink()
    })
}

pub(super) fn boundary_policy_repo_layout_is_valid(root: &Path) -> bool {
    let git_marker = root.join(".git");
    let git_marker_valid = fs::symlink_metadata(&git_marker).is_ok_and(|metadata| {
        let file_type = metadata.file_type();
        (file_type.is_dir() || file_type.is_file()) && !file_type.is_symlink()
    });
    boundary_policy_non_symlink_regular_file(&root.join("Cargo.toml"))
        && boundary_policy_non_symlink_directory(&root.join("xtask"))
        && boundary_policy_non_symlink_regular_file(&root.join("xtask/Cargo.toml"))
        && git_marker_valid
}

pub(super) fn boundary_policy_git_path(
    current_dir: &Path,
    args: &[&str],
    label: &str,
) -> std::result::Result<Option<PathBuf>, String> {
    let output = Command::new("git")
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .current_dir(current_dir)
        .output()
        .map_err(|error| format!("failed to resolve {label} with git: {error}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    let raw = String::from_utf8(output.stdout)
        .map_err(|error| format!("git returned non-UTF-8 {label}: {error}"))?;
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(format!("git returned an empty {label}"));
    }
    let path = PathBuf::from(raw);
    let path = if path.is_absolute() {
        path
    } else {
        current_dir.join(path)
    };
    fs::canonicalize(&path)
        .map(Some)
        .map_err(|error| format!("failed to canonicalize {label} {}: {error}", path.display()))
}

pub(super) fn checked_boundary_root(root: &Path) -> std::result::Result<PathBuf, String> {
    if !boundary_policy_repo_layout_is_valid(root) {
        return Err(format!(
            "invalid boundary-policy checkout at {}",
            root.display()
        ));
    }
    // Confirm that the declared path is itself a worktree. Git never picks
    // a different source for this process, including a surrounding checkout.
    let observed =
        boundary_policy_git_path(root, &["rev-parse", "--show-toplevel"], "declared worktree")?;
    if observed.as_deref() != Some(root) {
        return Err(format!(
            "declared boundary-policy root is not its git worktree: {}",
            root.display()
        ));
    }
    Ok(root.to_owned())
}

pub(super) fn boundary_policy_repo_root() -> std::result::Result<PathBuf, String> {
    checked_boundary_root(&super::declared_boundary_root()?)
}

pub(super) fn boundary_policy_resolve_repo_path(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(boundary_policy_repo_root()
            .map_err(anyhow::Error::msg)?
            .join(path))
    }
}

pub(super) fn with_boundary_policy_source_root<T>(
    read: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    with_boundary_policy_source_root_probe(boundary_policy_repo_root, read)
}

pub(super) fn with_boundary_policy_source_root_probe<T>(
    mut resolve: impl FnMut() -> std::result::Result<PathBuf, String>,
    read: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    // Bind every path in this inventory to one validated active worktree.
    // Revalidate before publishing; retain no process-global discovery cache.
    let root = resolve().map_err(anyhow::Error::msg)?;
    let result = read(&root)?;
    let after = resolve().map_err(anyhow::Error::msg)?;
    if after != root {
        bail!(
            "boundary-policy source root changed during inventory: before={} after={}",
            root.display(),
            after.display()
        );
    }
    Ok(result)
}

pub(super) fn collect_rs_paths_from_root(workspace_root: &Path, root: &str) -> Result<Vec<String>> {
    let requested_root = Path::new(root);
    let scan_root = if requested_root.is_absolute() {
        requested_root.to_path_buf()
    } else {
        workspace_root.join(requested_root)
    };
    let scan_root_text = normalize_path(&scan_root);
    let mut paths = Vec::new();
    // `glob` treats `**/` as one-or-more directories on some supported hosts.
    // Inventory the root and descendants explicitly so top-level authority
    // owners cannot fall outside a repo-wide boundary scan.
    for pattern in [
        format!("{}/*.rs", scan_root_text),
        format!("{}/**/*.rs", scan_root_text),
    ] {
        for entry in glob(&pattern).with_context(|| format!("invalid glob {}", pattern))? {
            let path = entry.with_context(|| format!("glob walk failed for {}", pattern))?;
            if path.is_file() {
                let reported = if requested_root.is_absolute() {
                    path.as_path()
                } else {
                    path.strip_prefix(&workspace_root).with_context(|| {
                        format!(
                            "Rust inventory path {} escaped workspace {}",
                            path.display(),
                            workspace_root.display()
                        )
                    })?
                };
                paths.push(normalize_path(reported));
            }
        }
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

pub(crate) fn check_kernel_source_inventory_development() -> Result<()> {
    with_boundary_policy_source_root(check_kernel_source_inventory_development_at).with_context(
        || {
            format!(
                "KERNEL_SOURCE_INVENTORY_LEDGER_UPDATE_REQUIRED: kernel source no longer matches \
                 {KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH}; update it with \
                 `python3 -I -S scripts/kagiroi_kernel_ledger.py`, review the difference and \
                 commit it (docs/ops/runbooks/workflow-gates.md#kernel-native-check)"
            )
        },
    )
}

/// Source I/O with an explicit context (including a Gitless Cargo test copy).
/// Production admission remains in the wrapper's verified runtime Git root.
pub(super) fn check_kernel_source_inventory_development_at(root: &Path) -> Result<()> {
    let mut paths = BTreeSet::new();
    for source_root in KERNEL_LINUX_POLICY_BACKFLOW_ROOTS {
        paths.extend(collect_rs_paths_from_root(root, source_root)?);
    }
    let policy = load_kernel_linux_boundary_inventory_at(root)?;
    let expanded = collect_kernel_linux_policy_expanded_source_set_v2_at(root, &paths, &policy)?;
    let counts =
        collect_kernel_linux_policy_backflow_from_expanded_v2_at(root, &expanded, &policy)?;
    if expanded.rust_sources.is_empty() || counts.is_empty() {
        bail!("KERNEL_SOURCE_INVENTORY_EMPTY");
    }
    Ok(())
}

pub(super) fn compiler_registry_digest_v2(policy: &KernelLinuxBoundaryInventory) -> String {
    let mut records = Vec::new();
    records.extend(
        policy
            .builtin_attributes
            .iter()
            .map(|name| format!("attribute|{name}")),
    );
    records.extend(
        policy
            .builtin_derives
            .iter()
            .map(|name| format!("derive|{name}")),
    );
    records.extend(
        policy
            .builtin_function_macros
            .iter()
            .map(|name| format!("function_macro|{name}")),
    );
    records.extend(
        policy
            .builtin_macro_imports
            .iter()
            .map(|(binding, origin)| format!("import|{binding}|{origin}")),
    );
    digest_normalized_records_v2(records.iter().map(String::as_str))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum KernelSourceExpansionEdge {
    Static {
        kind: &'static str,
        path: String,
        inline_modules: Vec<String>,
    },
    Dynamic {
        expression: String,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ExpandedSourceSetV2 {
    pub(super) rust_sources: BTreeMap<PathBuf, String>,
    pub(super) source_edges: BTreeSet<(String, String, String)>,
    pub(super) exact_raw_digest: String,
}

pub(super) fn canonical_kernel_source_expansion_kind_v2(
    kind: &str,
) -> std::result::Result<&'static str, String> {
    match kind {
        "include!" => Ok("include"),
        "path" => Ok("path"),
        _ => Err(format!(
            "unsupported Rust source expansion kind for canonical inventory: {kind}"
        )),
    }
}

pub(super) fn kernel_generated_transform_digest_v2(
    source: &str,
) -> std::result::Result<String, String> {
    let tokens = rust_semantic_tokens_v2(source, KERNEL_BUILD_SCRIPT_PATH)?;
    let start = tokens
        .windows(2)
        .position(|window| window == ["fn", "generate_spec_codegen"])
        .ok_or_else(|| "kernel build script lost `generate_spec_codegen`".to_string())?;
    let open = tokens[start..]
        .iter()
        .position(|token| token == "{")
        .map(|offset| start + offset)
        .ok_or_else(|| "generate_spec_codegen has no function body".to_string())?;
    let end = matching_rust_token_delimiter_end(&tokens, open)?;
    Ok(rust_lexical_tokens_sha256(&tokens[start..end]))
}

pub(super) fn render_kernel_generated_output_v2(
    repo_root: &Path,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<String, String> {
    let transform = policy
        .generated_transform_v2
        .as_ref()
        .ok_or_else(|| "kernel generated transform V2 inventory is missing".to_string())?;
    if transform.owner != KERNEL_BUILD_SCRIPT_PATH || transform.function != "generate_spec_codegen"
    {
        return Err("kernel generated transform owner/function identity drifted".to_string());
    }
    let build_source = fs::read_to_string(repo_root.join(KERNEL_BUILD_SCRIPT_PATH))
        .map_err(|error| format!("failed to read {KERNEL_BUILD_SCRIPT_PATH}: {error}"))?;
    let owner_digest = sha256_bytes(build_source.as_bytes());
    if owner_digest != transform.owner_digest {
        return Err(format!(
            "kernel generated transform owner digest drifted: expected={} actual={owner_digest}",
            transform.owner_digest
        ));
    }
    let transform_digest = kernel_generated_transform_digest_v2(&build_source)?;
    if transform_digest != transform.normalized_transform_digest {
        return Err(format!(
            "kernel generate_spec_codegen normalized transform drifted: expected={} actual={transform_digest}",
            transform.normalized_transform_digest
        ));
    }

    let mut bodies = BTreeMap::new();
    for (path, expected_module) in KERNEL_GENERATED_INPUTS_V2 {
        let expected = policy
            .generated_inputs_v2
            .get(*path)
            .ok_or_else(|| format!("generated input `{path}` is absent from V2 inventory"))?;
        if expected.module != *expected_module {
            return Err(format!(
                "generated input `{path}` module drifted: expected={expected_module} actual={}",
                expected.module
            ));
        }
        let body = fs::read_to_string(repo_root.join(path))
            .map_err(|error| format!("failed to read generated input `{path}`: {error}"))?;
        let digest = sha256_bytes(body.as_bytes());
        if digest != expected.digest {
            return Err(format!(
                "generated input `{path}` digest drifted: expected={} actual={digest}",
                expected.digest
            ));
        }
        bodies.insert(*path, body);
    }

    let mut output = String::new();
    output.push_str("// @generated by kernel/build.rs — DO NOT EDIT\n");
    output.push_str("// This file embeds gen/* outputs (Phase 0.5) into the kernel crate.\n\n");
    let spec = bodies
        .get("gen/kernel_spec_hash.rs")
        .ok_or_else(|| "required generated spec input disappeared".to_string())?;
    output.push_str(spec);
    output.push('\n');
    for (path, module) in KERNEL_GENERATED_INPUTS_V2.iter().skip(1) {
        let body = bodies
            .get(path)
            .ok_or_else(|| format!("required generated module input `{path}` disappeared"))?;
        output.push('\n');
        output.push_str("#[allow(dead_code)]\n");
        output.push_str("pub mod ");
        output.push_str(module);
        output.push_str(" {\n");
        output.push_str(body);
        if !body.ends_with('\n') {
            output.push('\n');
        }
        output.push_str("}\n");
    }
    let output_digest = sha256_bytes(output.as_bytes());
    let normalized_output_digest =
        normalized_rust_semantic_digest_v2(&output, KERNEL_GENERATED_OUTPUT_OWNER_V2)?;
    if output_digest != transform.output_digest
        || normalized_output_digest != transform.normalized_output_digest
    {
        return Err(format!(
            "kernel generated output identity drifted: expected=({}, {}) actual=({output_digest}, {normalized_output_digest})",
            transform.output_digest, transform.normalized_output_digest
        ));
    }
    Ok(output)
}

pub(super) fn collect_kernel_linux_policy_expanded_source_set_v2(
    paths: &BTreeSet<String>,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<ExpandedSourceSetV2> {
    let root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    collect_kernel_linux_policy_expanded_source_set_v2_at(&root, paths, policy)
}

pub(super) fn collect_kernel_linux_policy_expanded_source_set_v2_at(
    root: &Path,
    paths: &BTreeSet<String>,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<ExpandedSourceSetV2> {
    let (source_root, expanded) =
        collect_kernel_linux_policy_expanded_inputs_v2_at(root, paths, policy)?;
    validate_kernel_linux_policy_expanded_inventory_v2(&expanded, &source_root, policy)?;
    Ok(expanded)
}

// Production callers pass their verified root to the `_at` form (8d0f7f707);
// only xtask's own tests still resolve the runtime root here.
#[cfg(test)]
pub(super) fn collect_kernel_linux_policy_expanded_inputs_v2(
    paths: &BTreeSet<String>,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<(PathBuf, ExpandedSourceSetV2)> {
    let root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    collect_kernel_linux_policy_expanded_inputs_v2_at(&root, paths, policy)
}

pub(super) fn collect_kernel_linux_policy_expanded_inputs_v2_at(
    root: &Path,
    paths: &BTreeSet<String>,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<(PathBuf, ExpandedSourceSetV2)> {
    let repo_root = fs::canonicalize(root).context("canonicalize boundary-policy repo root")?;
    let source_root = fs::canonicalize(repo_root.join("kernel/src"))
        .context("canonicalize kernel source root for ExpandedSourceSetV2")?;
    let compat_root = source_root.join("compat");
    for retired in [&compat_root, &source_root.join("compat.rs")] {
        match fs::symlink_metadata(retired) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("check retired kernel module"),
            Ok(_) => bail!(
                "retired compatibility source present: {}",
                retired.display()
            ),
        }
    }
    let generated_owner =
        fs::canonicalize(repo_root.join(KERNEL_LINUX_POLICY_GENERATED_INCLUDE_OWNER))
            .context("canonicalize canonical generated include owner for ExpandedSourceSetV2")?;
    let mut pending = paths
        .iter()
        .map(|path| fs::canonicalize(repo_root.join(path)))
        .collect::<std::io::Result<Vec<_>>>()
        .context("canonicalize ExpandedSourceSetV2 direct roots")?;
    let mut visited = BTreeSet::new();
    let mut expanded = ExpandedSourceSetV2::default();
    let mut generated_edge_seen = false;
    while let Some(path) = pending.pop() {
        let path = fs::canonicalize(&path).with_context(|| {
            format!("canonicalize ExpandedSourceSetV2 owner {}", path.display())
        })?;
        if !path.starts_with(&source_root) || path.starts_with(&compat_root) {
            bail!(
                "ExpandedSourceSetV2 production edge escapes noncompat kernel source: {}",
                path.display()
            );
        }
        if !visited.insert(path.clone()) {
            continue;
        }
        let source = fs::read_to_string(&path)
            .with_context(|| format!("read ExpandedSourceSetV2 owner {}", path.display()))?;
        let production = rust_code_without_test_necessary_cfg_items(&source)
            .map_err(|issue| anyhow::anyhow!("{}: {issue}", path.display()))?;
        let owner = normalize_path(path.strip_prefix(&repo_root).map_err(|_| {
            anyhow::anyhow!(
                "ExpandedSourceSetV2 owner escapes repo root: {}",
                path.display()
            )
        })?);
        rust_semantic_tokens_v2(&source, &owner).map_err(anyhow::Error::msg)?;
        for edge in
            collect_kernel_source_expansion_edges(&production).map_err(anyhow::Error::msg)?
        {
            match edge {
                KernelSourceExpansionEdge::Dynamic { expression } => {
                    let compact = expression
                        .chars()
                        .filter(|character| !character.is_whitespace())
                        .collect::<String>();
                    if path != generated_owner
                        || compact != KERNEL_LINUX_POLICY_GENERATED_INCLUDE_EXPRESSION
                        || generated_edge_seen
                    {
                        bail!(
                            "ExpandedSourceSetV2 rejects dynamic production source expansion in {owner}: {expression}"
                        );
                    }
                    generated_edge_seen = true;
                    expanded.source_edges.insert((
                        owner.clone(),
                        "include".to_string(),
                        KERNEL_GENERATED_OUTPUT_OWNER_V2.to_string(),
                    ));
                }
                KernelSourceExpansionEdge::Static {
                    kind,
                    path: edge,
                    inline_modules,
                } => {
                    let inventory_kind = canonical_kernel_source_expansion_kind_v2(kind)
                        .map_err(anyhow::Error::msg)?;
                    let edge = Path::new(&edge);
                    if edge.is_absolute() {
                        bail!("absolute `{kind}` source expansion is forbidden in {owner}");
                    }
                    let mut relative_root = path.parent().unwrap_or(&source_root).to_path_buf();
                    for module in inline_modules {
                        relative_root.push(module);
                    }
                    let target = fs::canonicalize(relative_root.join(edge)).with_context(|| {
                        format!(
                            "resolve ExpandedSourceSetV2 `{kind}` edge {} from {owner}",
                            edge.display()
                        )
                    })?;
                    if !target.starts_with(&source_root) || target.starts_with(&compat_root) {
                        bail!(
                            "ExpandedSourceSetV2 `{kind}` edge escapes noncompat kernel source: {owner} -> {}",
                            target.display()
                        );
                    }
                    let target_owner =
                        normalize_path(target.strip_prefix(&repo_root).map_err(|_| {
                            anyhow::anyhow!(
                                "expanded target escapes repo root: {}",
                                target.display()
                            )
                        })?);
                    expanded.source_edges.insert((
                        owner.clone(),
                        inventory_kind.to_string(),
                        target_owner,
                    ));
                    pending.push(target);
                }
            }
        }
        expanded.rust_sources.insert(path, source);
    }
    if !generated_edge_seen {
        bail!("ExpandedSourceSetV2 lost the one canonical generated include edge");
    }
    let generated_output =
        render_kernel_generated_output_v2(&repo_root, policy).map_err(anyhow::Error::msg)?;
    let generated_production = rust_code_without_test_necessary_cfg_items(&generated_output)
        .map_err(anyhow::Error::msg)?;
    let generated_nested_edges =
        collect_kernel_source_expansion_edges(&generated_production).map_err(anyhow::Error::msg)?;
    if !generated_nested_edges.is_empty() {
        bail!(
            "ExpandedSourceSetV2 generated output may not introduce an untracked nested source edge: {generated_nested_edges:?}"
        );
    }
    let generated_path = source_root.join("spec/__generated__/kagiroi_generated.rs");
    expanded
        .rust_sources
        .insert(generated_path, generated_output);
    let generated_edge = (
        KERNEL_LINUX_POLICY_GENERATED_INCLUDE_OWNER.to_string(),
        "include".to_string(),
        KERNEL_GENERATED_OUTPUT_OWNER_V2.to_string(),
    );
    if !expanded.source_edges.contains(&generated_edge) {
        bail!("ExpandedSourceSetV2 lost the one canonical generated include edge");
    }
    let mut source_records = Vec::new();
    for (path, source) in &expanded.rust_sources {
        let owner = normalize_path(path.strip_prefix(&repo_root).map_err(|_| {
            anyhow::anyhow!(
                "expanded source digest owner escapes repo root: {}",
                path.display()
            )
        })?);
        source_records.push(format!("{owner}|{}", sha256_bytes(source.as_bytes())));
    }
    expanded.exact_raw_digest =
        digest_normalized_records_v2(source_records.iter().map(String::as_str));
    Ok((source_root, expanded))
}

pub(super) fn validate_kernel_linux_policy_expanded_inventory_v2(
    expanded: &ExpandedSourceSetV2,
    source_root: &Path,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<()> {
    // Discovery must retain new static edges for a read-only candidate report.
    // Every production collector still enters this strict comparison before
    // raw-source and macro authority validation; observation cannot accept it.
    if policy.source_edges_v2 != expanded.source_edges {
        bail!(
            "ExpandedSourceSetV2 exact full source-edge inventory drifted: expected={:?} actual={:?}",
            policy.source_edges_v2,
            expanded.source_edges
        );
    }
    let expected_digest = policy
        .expanded_source_set_digest_v2
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("ExpandedSourceSetV2 digest baseline is missing"))?;
    if expanded.exact_raw_digest != expected_digest {
        bail!(
            "ExpandedSourceSetV2 exact raw source-set digest drifted: expected={expected_digest} actual={}",
            expanded.exact_raw_digest
        );
    }
    let actual = validate_kernel_rust_macro_closure(&expanded.rust_sources, source_root, policy)
        .map_err(anyhow::Error::msg)?;
    validate_kernel_rust_macro_inventory_exact(&actual, policy).map_err(anyhow::Error::msg)
}

pub(super) fn parse_rust_static_string_literal(
    source: &str,
    start: usize,
) -> std::result::Result<Option<(String, usize)>, String> {
    let bytes = source.as_bytes();
    if bytes.get(start) == Some(&b'r') {
        let mut quote = start + 1;
        while bytes.get(quote) == Some(&b'#') {
            quote += 1;
        }
        if bytes.get(quote) != Some(&b'"') {
            return Ok(None);
        }
        let hash_count = quote - start - 1;
        let content_start = quote + 1;
        let mut cursor = content_start;
        while cursor < bytes.len() {
            if bytes[cursor] == b'"'
                && bytes.get(cursor + 1..cursor + 1 + hash_count) == Some(&bytes[start + 1..quote])
            {
                return Ok(Some((
                    source[content_start..cursor].to_string(),
                    cursor + 1 + hash_count,
                )));
            }
            cursor += 1;
        }
        return Err("unterminated raw Rust string in source expansion".to_string());
    }
    if bytes.get(start) != Some(&b'"') {
        return Ok(None);
    }
    let mut value = String::new();
    let mut cursor = start + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'"' => return Ok(Some((value, cursor + 1))),
            b'\\' => {
                cursor += 1;
                let escaped = bytes
                    .get(cursor)
                    .copied()
                    .ok_or_else(|| "unterminated Rust string escape".to_string())?;
                match escaped {
                    b'\\' => value.push('\\'),
                    b'"' => value.push('"'),
                    b'\'' => value.push('\''),
                    b'0' => value.push('\0'),
                    b'n' => value.push('\n'),
                    b'r' => value.push('\r'),
                    b't' => value.push('\t'),
                    b'x' => {
                        let digits = bytes.get(cursor + 1..cursor + 3).ok_or_else(|| {
                            "short hexadecimal escape in Rust source path".to_string()
                        })?;
                        let digits = std::str::from_utf8(digits)
                            .map_err(|_| "non-UTF-8 hexadecimal escape".to_string())?;
                        let byte = u8::from_str_radix(digits, 16)
                            .map_err(|_| "invalid hexadecimal Rust string escape".to_string())?;
                        value.push(char::from(byte));
                        cursor += 2;
                    }
                    b'u' if bytes.get(cursor + 1) == Some(&b'{') => {
                        let digits_start = cursor + 2;
                        let mut end = digits_start;
                        while bytes.get(end).is_some_and(|byte| *byte != b'}') {
                            end += 1;
                        }
                        if bytes.get(end) != Some(&b'}') {
                            return Err("unterminated Unicode Rust string escape".to_string());
                        }
                        let digits = source[digits_start..end].replace('_', "");
                        let scalar = u32::from_str_radix(&digits, 16)
                            .map_err(|_| "invalid Unicode Rust string escape".to_string())?;
                        value.push(char::from_u32(scalar).ok_or_else(|| {
                            "invalid Unicode scalar in Rust string escape".to_string()
                        })?);
                        cursor = end;
                    }
                    _ => {
                        return Err(format!(
                            "unsupported Rust string escape `\\{}` in source path",
                            char::from(escaped)
                        ));
                    }
                }
                cursor += 1;
            }
            b'\n' | b'\r' => {
                return Err("newline in non-raw Rust source path literal".to_string());
            }
            _ => {
                let character = source[cursor..]
                    .chars()
                    .next()
                    .ok_or_else(|| "invalid UTF-8 cursor in Rust string".to_string())?;
                value.push(character);
                cursor += character.len_utf8();
            }
        }
    }
    Err("unterminated Rust string in source expansion".to_string())
}

pub(super) fn matching_rust_source_delimiter_end(
    source: &str,
    open_index: usize,
    open: u8,
    close: u8,
) -> std::result::Result<usize, String> {
    let bytes = source.as_bytes();
    if bytes.get(open_index) != Some(&open) {
        return Err("Rust source delimiter does not start at the requested byte".to_string());
    }
    let mut depth = 1usize;
    let mut cursor = open_index + 1;
    while cursor < bytes.len() {
        if let Some((_, end)) = parse_rust_static_string_literal(source, cursor)? {
            cursor = end;
            continue;
        }
        if bytes[cursor] == b'\'' {
            if let Some(end) = rust_char_literal_end(bytes, cursor) {
                cursor = end;
                continue;
            }
        }
        if bytes[cursor] == open {
            depth += 1;
        } else if bytes[cursor] == close {
            depth -= 1;
            if depth == 0 {
                return Ok(cursor + 1);
            }
        }
        cursor += 1;
    }
    Err(format!(
        "unterminated Rust source delimiter `{}`",
        char::from(open)
    ))
}

pub(super) fn collect_kernel_path_attribute_edges(
    attribute: &str,
    inline_modules: &[String],
) -> std::result::Result<Vec<KernelSourceExpansionEdge>, String> {
    let tokens = rust_lexical_tokens(attribute);
    let name_index = if tokens.starts_with(&["#".to_string(), "!".to_string(), "[".to_string()]) {
        3
    } else {
        2
    };
    let Some(name) = tokens.get(name_index).map(String::as_str) else {
        return Ok(Vec::new());
    };
    if !matches!(name, "path" | "cfg_attr") {
        return Ok(Vec::new());
    }
    let bytes = attribute.as_bytes();
    let mut edges = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if let Some((_, end)) = parse_rust_static_string_literal(attribute, cursor)? {
            cursor = end;
            continue;
        }
        if bytes[cursor] == b'\'' {
            if let Some(end) = rust_char_literal_end(bytes, cursor) {
                cursor = end;
                continue;
            }
        }
        if bytes[cursor] == b'_' || bytes[cursor].is_ascii_alphabetic() {
            let start = cursor;
            cursor += 1;
            while bytes
                .get(cursor)
                .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
            {
                cursor += 1;
            }
            if &attribute[start..cursor] != "path" {
                continue;
            }
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
            if bytes.get(cursor) != Some(&b'=') {
                continue;
            }
            cursor += 1;
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
            let Some((path, end)) = parse_rust_static_string_literal(attribute, cursor)? else {
                return Err("dynamic or malformed Rust `path` attribute is forbidden".to_string());
            };
            edges.push(KernelSourceExpansionEdge::Static {
                kind: "path",
                path,
                inline_modules: inline_modules.to_vec(),
            });
            cursor = end;
            continue;
        }
        cursor += 1;
    }
    if name == "path" && edges.len() != 1 {
        return Err("Rust `path` attribute must contain one exact string literal".to_string());
    }
    Ok(edges)
}

pub(super) fn rust_inline_module_openings(
    source: &str,
) -> std::result::Result<BTreeMap<usize, String>, String> {
    let bytes = source.as_bytes();
    let mut openings = BTreeMap::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if let Some((_, end)) = parse_rust_static_string_literal(source, cursor)? {
            cursor = end;
            continue;
        }
        if bytes[cursor] == b'\'' {
            if let Some(end) = rust_char_literal_end(bytes, cursor) {
                cursor = end;
                continue;
            }
        }
        if bytes[cursor] != b'_' && !bytes[cursor].is_ascii_alphabetic() {
            cursor += 1;
            continue;
        }
        let start = cursor;
        cursor += 1;
        while bytes
            .get(cursor)
            .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
        {
            cursor += 1;
        }
        if &source[start..cursor] != "mod" {
            continue;
        }
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        let raw_identifier = bytes.get(cursor..cursor + 2) == Some(b"r#");
        if raw_identifier {
            cursor += 2;
        }
        let name_start = cursor;
        if !bytes
            .get(cursor)
            .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphabetic())
        {
            continue;
        }
        cursor += 1;
        while bytes
            .get(cursor)
            .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
        {
            cursor += 1;
        }
        let name = source[name_start..cursor].to_string();
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if bytes.get(cursor) == Some(&b'{') && openings.insert(cursor, name).is_some() {
            return Err("multiple inline Rust modules share one opening brace".to_string());
        }
    }
    Ok(openings)
}

pub(super) fn collect_kernel_source_expansion_edges(
    source: &str,
) -> std::result::Result<Vec<KernelSourceExpansionEdge>, String> {
    let bytes = source.as_bytes();
    let inline_module_openings = rust_inline_module_openings(source)?;
    let mut brace_stack = Vec::new();
    let mut inline_modules = Vec::new();
    let mut edges = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if let Some((_, end)) = parse_rust_static_string_literal(source, cursor)? {
            cursor = end;
            continue;
        }
        if bytes[cursor] == b'\'' {
            if let Some(end) = rust_char_literal_end(bytes, cursor) {
                cursor = end;
                continue;
            }
        }
        if bytes[cursor] == b'{' {
            if let Some(module) = inline_module_openings.get(&cursor) {
                inline_modules.push(module.clone());
                brace_stack.push(true);
            } else {
                brace_stack.push(false);
            }
            cursor += 1;
            continue;
        }
        if bytes[cursor] == b'}' {
            let Some(closes_inline_module) = brace_stack.pop() else {
                return Err("unmatched closing brace in Rust source expansion owner".to_string());
            };
            if closes_inline_module {
                inline_modules.pop().ok_or_else(|| {
                    "inline module path stack underflow in Rust source expansion owner".to_string()
                })?;
            }
            cursor += 1;
            continue;
        }
        if bytes[cursor] == b'#' {
            let mut bracket = cursor + 1;
            while bytes.get(bracket).is_some_and(u8::is_ascii_whitespace) {
                bracket += 1;
            }
            if bytes.get(bracket) == Some(&b'!') {
                bracket += 1;
                while bytes.get(bracket).is_some_and(u8::is_ascii_whitespace) {
                    bracket += 1;
                }
            }
            if bytes.get(bracket) != Some(&b'[') {
                cursor += 1;
                continue;
            }
            let end = matching_rust_source_delimiter_end(source, bracket, b'[', b']')?;
            edges.extend(collect_kernel_path_attribute_edges(
                &source[cursor..end],
                &inline_modules,
            )?);
            cursor = end;
            continue;
        }
        if bytes[cursor] == b'_' || bytes[cursor].is_ascii_alphabetic() {
            let start = cursor;
            cursor += 1;
            while bytes
                .get(cursor)
                .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
            {
                cursor += 1;
            }
            if &source[start..cursor] != "include" {
                continue;
            }
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
            if bytes.get(cursor) != Some(&b'!') {
                continue;
            }
            cursor += 1;
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
            if bytes.get(cursor) != Some(&b'(') {
                return Err("production include! is missing its parenthesized source".to_string());
            }
            let end = matching_rust_source_delimiter_end(source, cursor, b'(', b')')?;
            let mut expression = source[cursor + 1..end - 1].trim();
            if let Some(without_comma) = expression.strip_suffix(',') {
                expression = without_comma.trim_end();
            }
            let edge = if let Some((path, literal_end)) =
                parse_rust_static_string_literal(expression, 0)?
            {
                if expression[literal_end..].trim().is_empty() {
                    KernelSourceExpansionEdge::Static {
                        kind: "include!",
                        path,
                        inline_modules: Vec::new(),
                    }
                } else {
                    KernelSourceExpansionEdge::Dynamic {
                        expression: expression.to_string(),
                    }
                }
            } else {
                KernelSourceExpansionEdge::Dynamic {
                    expression: expression.to_string(),
                }
            };
            edges.push(edge);
            cursor = end;
            continue;
        }
        cursor += 1;
    }
    if !brace_stack.is_empty() || !inline_modules.is_empty() {
        return Err("unclosed brace in Rust source expansion owner".to_string());
    }
    Ok(edges)
}

pub(super) type KernelExternalMacroSite = (String, String, String);

pub(super) type KernelLocalMacroSite = (String, String);

pub(super) type KernelLocalMacroDefinitionSemanticV2 = (String, String, String);

pub(super) type KernelLocalMacroInvocationSemanticV2 = (String, String, String, String);

pub(super) const KERNEL_LINUX_BOUNDARY_INVENTORY_SCHEMA: &str =
    "kernel_linux_boundary_inventory_v2";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum KernelBackflowEnforcementV2 {
    NoGrowth,
    CallerZero,
}

impl KernelBackflowEnforcementV2 {
    pub(super) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "no_growth" => Some(Self::NoGrowth),
            "caller_zero" => Some(Self::CallerZero),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct KernelBackflowContractV2 {
    pub(super) resolved_origin: String,
    pub(super) item: String,
    pub(super) exact_source_digest: String,
    pub(super) normalized_owner_digest: String,
    pub(super) enforcement: KernelBackflowEnforcementV2,
    pub(super) expected_count: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct KernelGeneratedTransformV2 {
    pub(super) owner: String,
    pub(super) function: String,
    pub(super) owner_digest: String,
    pub(super) normalized_transform_digest: String,
    pub(super) output_digest: String,
    pub(super) normalized_output_digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct KernelGeneratedInputV2 {
    pub(super) module: String,
    pub(super) digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct KernelActualEdgeDigestV2 {
    pub(super) count: usize,
    pub(super) digest: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct KernelLinuxBoundaryInventory {
    pub(super) direct_dependencies: BTreeMap<String, (String, usize)>,
    pub(super) backflow_counts: BTreeMap<String, usize>,
    pub(super) backflow_contracts_v2: BTreeMap<String, KernelBackflowContractV2>,
    pub(super) external_bare_macros: BTreeMap<KernelExternalMacroSite, usize>,
    pub(super) external_qualified_macros: BTreeMap<KernelExternalMacroSite, usize>,
    pub(super) external_macro_origins: BTreeMap<String, String>,
    pub(super) external_macro_bindings: BTreeMap<String, String>,
    pub(super) local_macro_definitions: BTreeMap<KernelLocalMacroSite, usize>,
    pub(super) local_macro_invocations: BTreeMap<KernelLocalMacroSite, usize>,
    pub(super) local_macro_definition_semantics_v2:
        BTreeMap<KernelLocalMacroDefinitionSemanticV2, usize>,
    pub(super) local_macro_invocation_semantics_v2:
        BTreeMap<KernelLocalMacroInvocationSemanticV2, usize>,
    pub(super) local_macro_forwarding_v2: BTreeSet<(String, String, String, String)>,
    pub(super) local_macro_imports: BTreeMap<String, String>,
    pub(super) local_macro_reexports: BTreeSet<(String, String, String)>,
    pub(super) builtin_attributes: BTreeSet<String>,
    pub(super) builtin_derives: BTreeSet<String>,
    pub(super) builtin_function_macros: BTreeSet<String>,
    pub(super) builtin_macro_imports: BTreeMap<String, String>,
    pub(super) builtin_macro_bindings: BTreeMap<String, String>,
    pub(super) unsafe_attributes: BTreeSet<String>,
    pub(super) macro_use_sites: BTreeSet<(String, String)>,
    pub(super) extern_crates: BTreeSet<String>,
    pub(super) local_glob_roots: BTreeSet<String>,
    pub(super) source_edges_v2: BTreeSet<(String, String, String)>,
    pub(super) expanded_source_set_digest_v2: Option<String>,
    pub(super) generated_inputs_v2: BTreeMap<String, KernelGeneratedInputV2>,
    pub(super) generated_transform_v2: Option<KernelGeneratedTransformV2>,
    pub(super) cargo_authority_digests_v2: BTreeMap<String, String>,
    pub(super) cargo_metadata_digest_v2: Option<String>,
    pub(super) rustc_identity_digest_v2: Option<String>,
    pub(super) compiler_registry_digest_v2: Option<String>,
    pub(super) actual_edge_digests_v2: BTreeMap<String, KernelActualEdgeDigestV2>,
}

pub(super) fn normalize_kernel_inventory_owner(
    raw: &str,
    label: &str,
    line: usize,
) -> std::result::Result<String, String> {
    let path = Path::new(raw);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(format!(
            "{label}:{line}: inventory path must remain relative and non-escaping: `{raw}`"
        ));
    }
    let normalized = normalize_path(&lexical_normalize_path(path));
    if normalized.is_empty() || normalized == "." {
        return Err(format!("{label}:{line}: inventory path is empty"));
    }
    Ok(normalized)
}

pub(super) fn parse_kernel_inventory_count(
    raw: &str,
    label: &str,
    line: usize,
) -> std::result::Result<usize, String> {
    let count = raw
        .parse::<usize>()
        .map_err(|error| format!("{label}:{line}: invalid inventory count `{raw}`: {error}"))?;
    if count == 0 {
        return Err(format!(
            "{label}:{line}: zero-count inventory ceilings are forbidden"
        ));
    }
    Ok(count)
}

pub(super) fn validate_kernel_inventory_rust_name(
    raw: &str,
    label: &str,
    line: usize,
) -> std::result::Result<(), String> {
    if !is_rust_identifier_token(raw) {
        return Err(format!(
            "{label}:{line}: invalid Rust inventory identifier `{raw}`"
        ));
    }
    Ok(())
}

pub(super) fn validate_kernel_inventory_rust_path(
    raw: &str,
    label: &str,
    line: usize,
) -> std::result::Result<(), String> {
    if raw.is_empty()
        || raw
            .split("::")
            .any(|segment| !is_rust_identifier_token(segment))
    {
        return Err(format!(
            "{label}:{line}: invalid Rust inventory path `{raw}`"
        ));
    }
    Ok(())
}

pub(super) fn validate_kernel_inventory_cargo_name(
    raw: &str,
    label: &str,
    line: usize,
) -> std::result::Result<(), String> {
    if raw.is_empty()
        || !raw
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'-'))
    {
        return Err(format!(
            "{label}:{line}: invalid Cargo package/dependency name `{raw}`"
        ));
    }
    Ok(())
}

pub(super) fn validate_kernel_inventory_sha256_v2(
    raw: &str,
    label: &str,
    line: usize,
) -> std::result::Result<(), String> {
    if raw.len() != 64
        || !raw
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_digit() || matches!(*byte, b'a'..=b'f'))
    {
        return Err(format!(
            "{label}:{line}: expected one lowercase SHA-256 digest, got `{raw}`"
        ));
    }
    Ok(())
}

pub(super) fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub(super) fn digest_normalized_records_v2<'a>(
    records: impl IntoIterator<Item = &'a str>,
) -> String {
    let mut records = records.into_iter().collect::<Vec<_>>();
    records.sort_unstable();
    let mut hasher = Sha256::new();
    for record in records {
        hasher.update((record.len() as u64).to_le_bytes());
        hasher.update(record.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

pub(super) fn insert_kernel_inventory_count<K>(
    map: &mut BTreeMap<K, usize>,
    key: K,
    count: usize,
    label: &str,
    line: usize,
) -> std::result::Result<(), String>
where
    K: Ord + std::fmt::Debug,
{
    if map.insert(key, count).is_some() {
        return Err(format!(
            "{label}:{line}: duplicate normalized typed inventory entry"
        ));
    }
    Ok(())
}

pub(super) fn insert_kernel_inventory_value<K, V>(
    map: &mut BTreeMap<K, V>,
    key: K,
    value: V,
    label: &str,
    line: usize,
) -> std::result::Result<(), String>
where
    K: Ord + std::fmt::Debug,
{
    if map.insert(key, value).is_some() {
        return Err(format!(
            "{label}:{line}: duplicate normalized typed inventory entry"
        ));
    }
    Ok(())
}

pub(super) fn insert_kernel_inventory_set(
    set: &mut BTreeSet<String>,
    value: String,
    label: &str,
    line: usize,
) -> std::result::Result<(), String> {
    if !set.insert(value) {
        return Err(format!(
            "{label}:{line}: duplicate normalized typed inventory entry"
        ));
    }
    Ok(())
}

pub(super) fn validate_kernel_macro_namespace_disjoint_v2(
    inventory: &KernelLinuxBoundaryInventory,
    label: &str,
) -> std::result::Result<(), String> {
    let local_names = inventory
        .local_macro_definitions
        .keys()
        .map(|(_, name)| name.as_str())
        .collect::<BTreeSet<_>>();
    let external_bindings = inventory
        .external_macro_origins
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let compiler_function_terminals = inventory
        .builtin_function_macros
        .iter()
        .filter_map(|path| path.rsplit("::").next())
        .collect::<BTreeSet<_>>();
    for (left_label, left, right_label, right) in [
        (
            "local macro",
            &local_names,
            "external macro binding",
            &external_bindings,
        ),
        (
            "local macro",
            &local_names,
            "compiler function macro",
            &compiler_function_terminals,
        ),
        (
            "external macro binding",
            &external_bindings,
            "compiler function macro",
            &compiler_function_terminals,
        ),
    ] {
        if let Some(collision) = left.intersection(right).next() {
            return Err(format!(
                "{label}: {left_label}/{right_label} namespace collision is forbidden: `{collision}`"
            ));
        }
    }
    let compiler_attribute_names = inventory
        .builtin_attributes
        .iter()
        .chain(&inventory.builtin_derives)
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    for (label_name, bindings) in [
        ("local macro", &local_names),
        ("external macro binding", &external_bindings),
    ] {
        if let Some(collision) = bindings.intersection(&compiler_attribute_names).next() {
            return Err(format!(
                "{label}: {label_name}/compiler attribute-or-derive namespace collision is forbidden: `{collision}`"
            ));
        }
    }
    let protected_external_roots = inventory
        .external_macro_origins
        .values()
        .filter_map(|origin| origin.split("::").next())
        .chain(
            inventory
                .builtin_function_macros
                .iter()
                .filter(|path| path.contains("::"))
                .filter_map(|path| path.split("::").next()),
        )
        .collect::<BTreeSet<_>>();
    if let Some(collision) = inventory
        .local_glob_roots
        .iter()
        .map(String::as_str)
        .filter_map(|root| root.split("::").next())
        .find(|root| protected_external_roots.contains(root))
    {
        return Err(format!(
            "{label}: local glob root collides with compiler/external macro root `{collision}`"
        ));
    }
    Ok(())
}

pub(super) fn parse_kernel_linux_boundary_inventory_source(
    source: &str,
    label: &str,
) -> std::result::Result<KernelLinuxBoundaryInventory, String> {
    let mut inventory = KernelLinuxBoundaryInventory::default();
    let mut schema_seen = false;
    for (index, line) in source.lines().enumerate() {
        let line_number = index + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || is_manifest_comment_line(trimmed) {
            continue;
        }
        let fields = trimmed.split('|').map(str::trim).collect::<Vec<_>>();
        if fields.iter().any(|field| field.is_empty()) {
            return Err(format!(
                "{label}:{line_number}: typed inventory fields must be non-empty"
            ));
        }
        if fields[0] == "schema" {
            if fields.len() != 2
                || fields[1] != KERNEL_LINUX_BOUNDARY_INVENTORY_SCHEMA
                || schema_seen
            {
                return Err(format!(
                    "{label}:{line_number}: schema must appear exactly once as `{KERNEL_LINUX_BOUNDARY_INVENTORY_SCHEMA}`"
                ));
            }
            schema_seen = true;
            continue;
        }
        if !schema_seen {
            return Err(format!(
                "{label}:{line_number}: typed inventory data precedes its schema"
            ));
        }
        match fields[0] {
            "direct_dependency" if fields.len() == 4 => {
                validate_kernel_inventory_cargo_name(fields[1], label, line_number)?;
                validate_kernel_inventory_cargo_name(fields[2], label, line_number)?;
                if fields[1] != fields[2] {
                    return Err(format!(
                        "{label}:{line_number}: direct dependency package aliases are forbidden: `{}` -> `{}`",
                        fields[1], fields[2]
                    ));
                }
                let count = parse_kernel_inventory_count(fields[3], label, line_number)?;
                insert_kernel_inventory_value(
                    &mut inventory.direct_dependencies,
                    fields[1].to_string(),
                    (fields[2].to_string(), count),
                    label,
                    line_number,
                )?;
            }
            "backflow" if fields.len() == 8 => {
                let owner = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                if !owner.starts_with("kernel/src/") || owner.starts_with("kernel/src/compat/") {
                    return Err(format!(
                        "{label}:{line_number}: backflow owner must remain noncompat kernel source: `{owner}`"
                    ));
                }
                let resolved_origin =
                    normalize_kernel_inventory_owner(fields[2], label, line_number)?;
                if resolved_origin != "kernel/src/compat" {
                    return Err(format!(
                        "{label}:{line_number}: backflow resolved origin must remain `kernel/src/compat`"
                    ));
                }
                validate_kernel_inventory_rust_name(fields[3], label, line_number)?;
                validate_kernel_inventory_sha256_v2(fields[4], label, line_number)?;
                validate_kernel_inventory_sha256_v2(fields[5], label, line_number)?;
                let enforcement = KernelBackflowEnforcementV2::parse(fields[6]).ok_or_else(|| {
                    format!(
                        "{label}:{line_number}: backflow enforcement must be `no_growth` or `caller_zero`"
                    )
                })?;
                let count = fields[7].parse::<usize>().map_err(|error| {
                    format!(
                        "{label}:{line_number}: invalid backflow count `{}`: {error}",
                        fields[7]
                    )
                })?;
                if enforcement == KernelBackflowEnforcementV2::NoGrowth && count == 0 {
                    return Err(format!(
                        "{label}:{line_number}: no_growth is migration-only and requires at least one existing caller"
                    ));
                }
                if enforcement == KernelBackflowEnforcementV2::CallerZero && count != 0 {
                    return Err(format!(
                        "{label}:{line_number}: caller_zero requires an exact zero caller count"
                    ));
                }
                insert_kernel_inventory_count(
                    &mut inventory.backflow_counts,
                    owner.clone(),
                    count,
                    label,
                    line_number,
                )?;
                insert_kernel_inventory_value(
                    &mut inventory.backflow_contracts_v2,
                    owner,
                    KernelBackflowContractV2 {
                        resolved_origin,
                        item: fields[3].to_string(),
                        exact_source_digest: fields[4].to_string(),
                        normalized_owner_digest: fields[5].to_string(),
                        enforcement,
                        expected_count: count,
                    },
                    label,
                    line_number,
                )?;
            }
            "external_bare" | "external_qualified" if fields.len() == 5 => {
                let owner = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_name(fields[2], label, line_number)?;
                validate_kernel_inventory_rust_path(fields[3], label, line_number)?;
                let count = parse_kernel_inventory_count(fields[4], label, line_number)?;
                let site = (owner, fields[2].to_string(), fields[3].to_string());
                let target = if fields[0] == "external_bare" {
                    &mut inventory.external_bare_macros
                } else {
                    &mut inventory.external_qualified_macros
                };
                insert_kernel_inventory_count(target, site, count, label, line_number)?;
            }
            "local_definition" if fields.len() == 5 => {
                let owner = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_name(fields[2], label, line_number)?;
                validate_kernel_inventory_sha256_v2(fields[3], label, line_number)?;
                let count = parse_kernel_inventory_count(fields[4], label, line_number)?;
                *inventory
                    .local_macro_definitions
                    .entry((owner.clone(), fields[2].to_string()))
                    .or_insert(0) += count;
                insert_kernel_inventory_count(
                    &mut inventory.local_macro_definition_semantics_v2,
                    (owner, fields[2].to_string(), fields[3].to_string()),
                    count,
                    label,
                    line_number,
                )?;
            }
            "local_invocation" if fields.len() == 7 => {
                let owner = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_name(fields[2], label, line_number)?;
                let resolved_origin =
                    normalize_kernel_inventory_owner(fields[3], label, line_number)?;
                validate_kernel_inventory_sha256_v2(fields[4], label, line_number)?;
                if fields[5] != "exact_normalized_args" {
                    return Err(format!(
                        "{label}:{line_number}: local invocation must bind `exact_normalized_args`"
                    ));
                }
                let count = parse_kernel_inventory_count(fields[6], label, line_number)?;
                insert_kernel_inventory_count(
                    &mut inventory.local_macro_invocations,
                    (owner.clone(), fields[2].to_string()),
                    count,
                    label,
                    line_number,
                )?;
                insert_kernel_inventory_count(
                    &mut inventory.local_macro_invocation_semantics_v2,
                    (
                        owner,
                        fields[2].to_string(),
                        resolved_origin,
                        fields[4].to_string(),
                    ),
                    count,
                    label,
                    line_number,
                )?;
            }
            "local_forwarding" if fields.len() == 6 => {
                let owner = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_name(fields[2], label, line_number)?;
                validate_kernel_inventory_sha256_v2(fields[3], label, line_number)?;
                validate_kernel_inventory_sha256_v2(fields[4], label, line_number)?;
                if fields[5] != "reviewed_exact_expansion" {
                    return Err(format!(
                        "{label}:{line_number}: risky macro forwarding requires `reviewed_exact_expansion`"
                    ));
                }
                if !inventory.local_macro_forwarding_v2.insert((
                    owner,
                    fields[2].to_string(),
                    fields[3].to_string(),
                    fields[4].to_string(),
                )) {
                    return Err(format!(
                        "{label}:{line_number}: duplicate normalized typed inventory entry"
                    ));
                }
            }
            "builtin_attribute" | "builtin_derive" | "unsafe_attribute" | "extern_crate"
                if fields.len() == 2 =>
            {
                validate_kernel_inventory_rust_name(fields[1], label, line_number)?;
                let target = match fields[0] {
                    "builtin_attribute" => &mut inventory.builtin_attributes,
                    "builtin_derive" => &mut inventory.builtin_derives,
                    "unsafe_attribute" => &mut inventory.unsafe_attributes,
                    "extern_crate" => &mut inventory.extern_crates,
                    _ => unreachable!(),
                };
                insert_kernel_inventory_set(target, fields[1].to_string(), label, line_number)?;
            }
            "builtin_function_macro" | "local_glob_root" if fields.len() == 2 => {
                validate_kernel_inventory_rust_path(fields[1], label, line_number)?;
                let target = if fields[0] == "builtin_function_macro" {
                    &mut inventory.builtin_function_macros
                } else {
                    &mut inventory.local_glob_roots
                };
                insert_kernel_inventory_set(target, fields[1].to_string(), label, line_number)?;
            }
            "builtin_macro_import" if fields.len() == 3 => {
                validate_kernel_inventory_rust_name(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_path(fields[2], label, line_number)?;
                insert_kernel_inventory_value(
                    &mut inventory.builtin_macro_imports,
                    fields[1].to_string(),
                    fields[2].to_string(),
                    label,
                    line_number,
                )?;
            }
            "local_macro_import" if fields.len() == 3 => {
                validate_kernel_inventory_rust_name(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_path(fields[2], label, line_number)?;
                insert_kernel_inventory_value(
                    &mut inventory.local_macro_imports,
                    fields[1].to_string(),
                    fields[2].to_string(),
                    label,
                    line_number,
                )?;
            }
            "local_macro_reexport" if fields.len() == 4 => {
                let owner = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_name(fields[2], label, line_number)?;
                validate_kernel_inventory_rust_path(fields[3], label, line_number)?;
                if !inventory.local_macro_reexports.insert((
                    owner,
                    fields[2].to_string(),
                    fields[3].to_string(),
                )) {
                    return Err(format!(
                        "{label}:{line_number}: duplicate normalized typed inventory entry"
                    ));
                }
            }
            "macro_use" if fields.len() == 3 => {
                let owner = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_name(fields[2], label, line_number)?;
                if !inventory
                    .macro_use_sites
                    .insert((owner, fields[2].to_string()))
                {
                    return Err(format!(
                        "{label}:{line_number}: duplicate normalized typed inventory entry"
                    ));
                }
            }
            "source_edge" if fields.len() == 4 => {
                let owner = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                if !matches!(fields[2], "include" | "path") {
                    return Err(format!(
                        "{label}:{line_number}: source edge kind must be `include` or `path`"
                    ));
                }
                let target = normalize_kernel_inventory_owner(fields[3], label, line_number)?;
                if !inventory
                    .source_edges_v2
                    .insert((owner, fields[2].to_string(), target))
                {
                    return Err(format!(
                        "{label}:{line_number}: duplicate normalized typed inventory entry"
                    ));
                }
            }
            "expanded_source_set" if fields.len() == 3 => {
                if fields[1] != "exact_raw_v2" || inventory.expanded_source_set_digest_v2.is_some()
                {
                    return Err(format!(
                        "{label}:{line_number}: expanded source set must appear once as `exact_raw_v2`"
                    ));
                }
                validate_kernel_inventory_sha256_v2(fields[2], label, line_number)?;
                inventory.expanded_source_set_digest_v2 = Some(fields[2].to_string());
            }
            "generated_input" if fields.len() == 4 => {
                let path = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_name(fields[2], label, line_number)?;
                validate_kernel_inventory_sha256_v2(fields[3], label, line_number)?;
                insert_kernel_inventory_value(
                    &mut inventory.generated_inputs_v2,
                    path,
                    KernelGeneratedInputV2 {
                        module: fields[2].to_string(),
                        digest: fields[3].to_string(),
                    },
                    label,
                    line_number,
                )?;
            }
            "generated_transform" if fields.len() == 8 => {
                let owner = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                validate_kernel_inventory_rust_name(fields[2], label, line_number)?;
                for digest in &fields[3..7] {
                    validate_kernel_inventory_sha256_v2(digest, label, line_number)?;
                }
                if fields[7] != KERNEL_GENERATED_OUTPUT_NAME_V2
                    || inventory.generated_transform_v2.is_some()
                {
                    return Err(format!(
                        "{label}:{line_number}: generated transform output identity is not canonical"
                    ));
                }
                inventory.generated_transform_v2 = Some(KernelGeneratedTransformV2 {
                    owner,
                    function: fields[2].to_string(),
                    owner_digest: fields[3].to_string(),
                    normalized_transform_digest: fields[4].to_string(),
                    output_digest: fields[5].to_string(),
                    normalized_output_digest: fields[6].to_string(),
                });
            }
            "cargo_authority" if fields.len() == 3 => {
                let path = normalize_kernel_inventory_owner(fields[1], label, line_number)?;
                validate_kernel_inventory_sha256_v2(fields[2], label, line_number)?;
                insert_kernel_inventory_value(
                    &mut inventory.cargo_authority_digests_v2,
                    path,
                    fields[2].to_string(),
                    label,
                    line_number,
                )?;
            }
            "cargo_metadata" if fields.len() == 2 => {
                if fields[1] != KERNEL_CARGO_METADATA_PENDING_BASELINE_V2 {
                    validate_kernel_inventory_sha256_v2(fields[1], label, line_number)?;
                }
                if inventory
                    .cargo_metadata_digest_v2
                    .replace(fields[1].to_string())
                    .is_some()
                {
                    return Err(format!(
                        "{label}:{line_number}: cargo metadata authority appears more than once"
                    ));
                }
            }
            "rustc_identity" | "compiler_registry" if fields.len() == 2 => {
                validate_kernel_inventory_sha256_v2(fields[1], label, line_number)?;
                let target = if fields[0] == "rustc_identity" {
                    &mut inventory.rustc_identity_digest_v2
                } else {
                    &mut inventory.compiler_registry_digest_v2
                };
                if target.replace(fields[1].to_string()).is_some() {
                    return Err(format!(
                        "{label}:{line_number}: {} appears more than once",
                        fields[0]
                    ));
                }
            }
            "actual_edge" if fields.len() == 4 => {
                if !KERNEL_MACRO_ACTUAL_EDGE_CATEGORIES_V2.contains(&fields[1]) {
                    return Err(format!(
                        "{label}:{line_number}: unknown actual edge category `{}`",
                        fields[1]
                    ));
                }
                let count = fields[2].parse::<usize>().map_err(|error| {
                    format!(
                        "{label}:{line_number}: invalid actual edge count `{}`: {error}",
                        fields[2]
                    )
                })?;
                validate_kernel_inventory_sha256_v2(fields[3], label, line_number)?;
                insert_kernel_inventory_value(
                    &mut inventory.actual_edge_digests_v2,
                    fields[1].to_string(),
                    KernelActualEdgeDigestV2 {
                        count,
                        digest: fields[3].to_string(),
                    },
                    label,
                    line_number,
                )?;
            }
            category => {
                return Err(format!(
                    "{label}:{line_number}: unknown or malformed typed inventory category `{category}`"
                ));
            }
        }
    }
    if !schema_seen {
        return Err(format!("{label}: typed inventory schema is missing"));
    }
    for (section, empty) in [
        (
            "direct_dependency",
            inventory.direct_dependencies.is_empty(),
        ),
        ("backflow", inventory.backflow_counts.is_empty()),
        ("external_bare", inventory.external_bare_macros.is_empty()),
        (
            "external_qualified",
            inventory.external_qualified_macros.is_empty(),
        ),
        (
            "local_definition",
            inventory.local_macro_definition_semantics_v2.is_empty(),
        ),
        (
            "local_invocation",
            inventory.local_macro_invocation_semantics_v2.is_empty(),
        ),
        (
            "local_forwarding",
            inventory.local_macro_forwarding_v2.is_empty(),
        ),
        ("builtin_attribute", inventory.builtin_attributes.is_empty()),
        ("builtin_derive", inventory.builtin_derives.is_empty()),
        (
            "builtin_function_macro",
            inventory.builtin_function_macros.is_empty(),
        ),
        (
            "builtin_macro_import",
            inventory.builtin_macro_imports.is_empty(),
        ),
        (
            "local_macro_import",
            inventory.local_macro_imports.is_empty(),
        ),
        (
            "local_macro_reexport",
            inventory.local_macro_reexports.is_empty(),
        ),
        ("unsafe_attribute", inventory.unsafe_attributes.is_empty()),
        ("macro_use", inventory.macro_use_sites.is_empty()),
        ("extern_crate", inventory.extern_crates.is_empty()),
        ("local_glob_root", inventory.local_glob_roots.is_empty()),
        ("source_edge", inventory.source_edges_v2.is_empty()),
        ("generated_input", inventory.generated_inputs_v2.is_empty()),
        (
            "cargo_authority",
            inventory.cargo_authority_digests_v2.is_empty(),
        ),
        ("actual_edge", inventory.actual_edge_digests_v2.is_empty()),
    ] {
        if empty {
            return Err(format!(
                "{label}: required typed inventory section `{section}` is empty"
            ));
        }
    }
    for (section, missing) in [
        (
            "expanded_source_set",
            inventory.expanded_source_set_digest_v2.is_none(),
        ),
        (
            "generated_transform",
            inventory.generated_transform_v2.is_none(),
        ),
        (
            "cargo_metadata",
            inventory.cargo_metadata_digest_v2.is_none(),
        ),
        (
            "rustc_identity",
            inventory.rustc_identity_digest_v2.is_none(),
        ),
        (
            "compiler_registry",
            inventory.compiler_registry_digest_v2.is_none(),
        ),
    ] {
        if missing {
            return Err(format!(
                "{label}: required typed inventory section `{section}` is missing"
            ));
        }
    }
    let legacy_backflow_ceilings = KERNEL_LINUX_POLICY_LEGACY_BACKFLOW_CEILINGS_V2
        .iter()
        .map(|(owner, ceiling)| ((*owner).to_string(), *ceiling))
        .collect::<BTreeMap<_, _>>();
    if legacy_backflow_ceilings.values().sum::<usize>()
        != KERNEL_LINUX_POLICY_LEGACY_BACKFLOW_TOTAL_V2
    {
        return Err(format!(
            "{label}: internal V2 legacy backflow ceilings no longer total exactly {KERNEL_LINUX_POLICY_LEGACY_BACKFLOW_TOTAL_V2}"
        ));
    }
    let actual_backflow_owners = inventory
        .backflow_contracts_v2
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    let legacy_backflow_owners = legacy_backflow_ceilings
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    if actual_backflow_owners != legacy_backflow_owners {
        return Err(format!(
            "{label}: no_growth/caller_zero is restricted to the reviewed {KERNEL_LINUX_POLICY_LEGACY_BACKFLOW_TOTAL_V2}-call legacy migration owners: expected={legacy_backflow_owners:?} actual={actual_backflow_owners:?}"
        ));
    }
    for (owner, contract) in &inventory.backflow_contracts_v2 {
        let ceiling = legacy_backflow_ceilings
            .get(owner)
            .expect("owner sets were proven equal");
        if contract.enforcement == KernelBackflowEnforcementV2::NoGrowth
            && contract.expected_count > *ceiling
        {
            return Err(format!(
                "{label}: no_growth legacy migration `{owner}` exceeds its immutable reviewed ceiling {ceiling}: actual={}",
                contract.expected_count
            ));
        }
    }
    let expected_generated_inputs = KERNEL_GENERATED_INPUTS_V2
        .iter()
        .map(|(path, module)| ((*path).to_string(), (*module).to_string()))
        .collect::<BTreeMap<_, _>>();
    let actual_generated_inputs = inventory
        .generated_inputs_v2
        .iter()
        .map(|(path, input)| (path.clone(), input.module.clone()))
        .collect::<BTreeMap<_, _>>();
    if actual_generated_inputs != expected_generated_inputs {
        return Err(format!(
            "{label}: generated input identity drifted: expected={expected_generated_inputs:?} actual={actual_generated_inputs:?}"
        ));
    }
    let actual_cargo_authority = inventory
        .cargo_authority_digests_v2
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let expected_cargo_authority = KERNEL_CARGO_AUTHORITY_PATHS_V2
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    if actual_cargo_authority != expected_cargo_authority {
        return Err(format!(
            "{label}: Cargo authority path set drifted: expected={expected_cargo_authority:?} actual={actual_cargo_authority:?}"
        ));
    }
    let actual_edge_categories = inventory
        .actual_edge_digests_v2
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let expected_edge_categories = KERNEL_MACRO_ACTUAL_EDGE_CATEGORIES_V2
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    if actual_edge_categories != expected_edge_categories {
        return Err(format!(
            "{label}: actual edge category set drifted: expected={expected_edge_categories:?} actual={actual_edge_categories:?}"
        ));
    }
    let external_sites = inventory
        .external_bare_macros
        .keys()
        .chain(inventory.external_qualified_macros.keys())
        .cloned()
        .collect::<Vec<_>>();
    for (_, binding, origin) in external_sites {
        match inventory.external_macro_origins.get(&binding) {
            Some(expected) if expected != &origin => {
                return Err(format!(
                    "{label}: external macro binding `{binding}` has conflicting origins `{expected}` and `{origin}`"
                ));
            }
            None => {
                inventory
                    .external_macro_origins
                    .insert(binding.clone(), origin.clone());
            }
            _ => {}
        }
        match inventory.external_macro_bindings.get(&origin) {
            Some(expected) if expected != &binding => {
                return Err(format!(
                    "{label}: external macro origin `{origin}` has conflicting bindings `{expected}` and `{binding}`"
                ));
            }
            None => {
                inventory
                    .external_macro_bindings
                    .insert(origin.clone(), binding.clone());
            }
            _ => {}
        }
    }
    for (binding, origin) in &inventory.builtin_macro_imports {
        if !inventory.builtin_function_macros.contains(binding)
            || !inventory.builtin_function_macros.contains(origin)
        {
            return Err(format!(
                "{label}: builtin macro import `{binding}` -> `{origin}` is outside the builtin function-macro inventory"
            ));
        }
        if inventory
            .builtin_macro_bindings
            .insert(origin.clone(), binding.clone())
            .is_some()
        {
            return Err(format!(
                "{label}: duplicate builtin macro origin `{origin}`"
            ));
        }
    }
    let defined_names = inventory
        .local_macro_definitions
        .keys()
        .map(|(_, name)| name.clone())
        .collect::<BTreeSet<_>>();
    for binding in inventory.local_macro_imports.keys().chain(
        inventory
            .local_macro_reexports
            .iter()
            .map(|(_, binding, _)| binding),
    ) {
        if !defined_names.contains(binding.as_str()) {
            return Err(format!(
                "{label}: local macro import binding `{binding}` has no inventoried definition"
            ));
        }
    }
    if let Some((owner, name)) = inventory
        .local_macro_invocations
        .keys()
        .find(|(_, name)| !defined_names.contains(name.as_str()))
    {
        return Err(format!(
            "{label}: local macro invocation `{owner}:{name}` has no inventoried definition"
        ));
    }
    let definition_origins = inventory
        .local_macro_definition_semantics_v2
        .keys()
        .map(|(owner, name, _)| (owner.clone(), name.clone()))
        .collect::<BTreeSet<_>>();
    for (owner, name, origin, _) in inventory.local_macro_invocation_semantics_v2.keys() {
        if !definition_origins.contains(&(origin.to_string(), name.to_string())) {
            return Err(format!(
                "{label}: local macro invocation `{owner}:{name}` resolves to non-definition owner `{origin}`"
            ));
        }
    }
    for (owner, name, body_digest, expansion_digest) in &inventory.local_macro_forwarding_v2 {
        if !inventory.local_macro_definition_semantics_v2.keys().any(
            |(definition_owner, definition_name, definition_digest)| {
                definition_owner == owner
                    && definition_name == name
                    && definition_digest == body_digest
            },
        ) {
            return Err(format!(
                "{label}: risky macro forwarding `{owner}:{name}` is not bound to an exact definition body"
            ));
        }
        if body_digest == expansion_digest {
            return Err(format!(
                "{label}: risky macro forwarding `{owner}:{name}` must separately bind body and expansion digests"
            ));
        }
    }
    validate_kernel_macro_namespace_disjoint_v2(&inventory, label)?;
    Ok(inventory)
}

pub(super) fn load_kernel_linux_boundary_inventory() -> Result<KernelLinuxBoundaryInventory> {
    let root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    load_kernel_linux_boundary_inventory_at(&root)
}

pub(super) fn load_kernel_linux_boundary_inventory_at(
    root: &Path,
) -> Result<KernelLinuxBoundaryInventory> {
    let resolved = root.join(KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH);
    let source = fs::read_to_string(&resolved)
        .with_context(|| format!("failed to read {}", resolved.display()))?;
    parse_kernel_linux_boundary_inventory_source(
        &source,
        KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH,
    )
    .map_err(anyhow::Error::msg)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct KernelRustMacroClosureInventory {
    pub(super) local_definitions: BTreeMap<KernelLocalMacroSite, usize>,
    pub(super) local_invocations: BTreeMap<KernelLocalMacroSite, usize>,
    pub(super) local_definition_semantics_v2: BTreeMap<KernelLocalMacroDefinitionSemanticV2, usize>,
    pub(super) local_invocation_semantics_v2: BTreeMap<KernelLocalMacroInvocationSemanticV2, usize>,
    pub(super) local_forwarding_v2: BTreeSet<(String, String, String, String)>,
    pub(super) external_imports: BTreeMap<KernelExternalMacroSite, usize>,
    pub(super) external_invocations: BTreeMap<KernelExternalMacroSite, usize>,
    pub(super) external_qualified_invocations: BTreeMap<KernelExternalMacroSite, usize>,
    pub(super) actual_edges_v2: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct KernelRustUseBinding {
    pub(super) import: RustUseImport,
    pub(super) reexported: bool,
}

pub(super) fn split_rust_meta_arguments(
    tokens: &[String],
) -> std::result::Result<Vec<&[String]>, String> {
    let mut arguments = Vec::new();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.as_str() {
            "(" => paren += 1,
            ")" => {
                paren = paren
                    .checked_sub(1)
                    .ok_or_else(|| "unbalanced parenthesis in Rust attribute meta".to_string())?
            }
            "[" => bracket += 1,
            "]" => {
                bracket = bracket
                    .checked_sub(1)
                    .ok_or_else(|| "unbalanced bracket in Rust attribute meta".to_string())?
            }
            "{" => brace += 1,
            "}" => {
                brace = brace
                    .checked_sub(1)
                    .ok_or_else(|| "unbalanced brace in Rust attribute meta".to_string())?
            }
            "," if paren == 0 && bracket == 0 && brace == 0 => {
                arguments.push(&tokens[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if paren != 0 || bracket != 0 || brace != 0 {
        return Err("unclosed delimiter in Rust attribute meta".to_string());
    }
    arguments.push(&tokens[start..]);
    Ok(arguments)
}

pub(super) fn parenthesized_rust_meta_arguments(
    attribute: &[String],
) -> std::result::Result<&[String], String> {
    if attribute.get(1).is_none_or(|token| token != "(")
        || attribute.last().is_none_or(|token| token != ")")
    {
        return Err(format!(
            "Rust attribute requires one exact parenthesized meta body: {}",
            attribute.concat()
        ));
    }
    let mut depth = 0usize;
    for (index, token) in attribute.iter().enumerate().skip(1) {
        match token.as_str() {
            "(" => depth += 1,
            ")" => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| "unbalanced parenthesis in Rust attribute".to_string())?;
                if depth == 0 && index + 1 != attribute.len() {
                    return Err(format!(
                        "Rust attribute has tokens after its meta body: {}",
                        attribute.concat()
                    ));
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err("unclosed Rust attribute meta body".to_string());
    }
    Ok(&attribute[2..attribute.len() - 1])
}

pub(super) fn kernel_rust_attribute_meta_is_allowlisted(
    attribute: &[String],
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<bool, String> {
    let Some(name) = attribute.first().map(String::as_str) else {
        return Ok(false);
    };
    if name == "derive" {
        if !policy.builtin_attributes.contains(name) {
            return Ok(false);
        }
        let arguments = parenthesized_rust_meta_arguments(attribute)?;
        let derives = split_rust_meta_arguments(arguments)?
            .into_iter()
            .filter(|derive| !derive.is_empty())
            .collect::<Vec<_>>();
        return Ok(!derives.is_empty()
            && derives.iter().all(|derive| {
                derive.len() == 1 && policy.builtin_derives.contains(derive[0].as_str())
            }));
    }
    if name == "cfg_attr" {
        if !policy.builtin_attributes.contains(name) {
            return Ok(false);
        }
        let arguments = split_rust_meta_arguments(parenthesized_rust_meta_arguments(attribute)?)?;
        if arguments.len() < 2 || arguments[0].is_empty() {
            return Err("cfg_attr requires a predicate and at least one attribute".to_string());
        }
        for nested in arguments
            .into_iter()
            .skip(1)
            .filter(|nested| !nested.is_empty())
        {
            if !kernel_rust_attribute_meta_is_allowlisted(nested, policy)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if name == "unsafe" {
        if !policy.builtin_attributes.contains(name) {
            return Ok(false);
        }
        let arguments = split_rust_meta_arguments(parenthesized_rust_meta_arguments(attribute)?)?;
        let Some(nested) = arguments.first().filter(|nested| !nested.is_empty()) else {
            return Err("unsafe attribute requires one built-in nested attribute".to_string());
        };
        return Ok(arguments.len() == 1
            && policy.unsafe_attributes.contains(nested[0].as_str())
            && !nested[1..].iter().any(|token| token == ":"));
    }
    if name == "macro_use" {
        return Ok(false);
    }
    Ok(!attribute.get(1).is_some_and(|token| token == ":")
        && policy.builtin_attributes.contains(name))
}

pub(super) fn matching_rust_token_delimiter_end(
    tokens: &[String],
    open_index: usize,
) -> std::result::Result<usize, String> {
    let (open, close) = match tokens.get(open_index).map(String::as_str) {
        Some("(") => ("(", ")"),
        Some("[") => ("[", "]"),
        Some("{") => ("{", "}"),
        _ => return Err("Rust token group does not start with a delimiter".to_string()),
    };
    let mut depth = 1usize;
    for (index, token) in tokens.iter().enumerate().skip(open_index + 1) {
        if token == open {
            depth += 1;
        } else if token == close {
            depth -= 1;
            if depth == 0 {
                return Ok(index + 1);
            }
        }
    }
    Err(format!("unclosed Rust token delimiter `{open}`"))
}

pub(super) fn validate_kernel_rust_attributes(
    tokens: &[String],
    owner: &str,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<(), String> {
    let mut index = 0usize;
    while index < tokens.len() {
        if tokens[index] != "#" {
            index += 1;
            continue;
        }
        let bracket = if tokens.get(index + 1).is_some_and(|token| token == "[") {
            index + 1
        } else if tokens.get(index + 1).is_some_and(|token| token == "!")
            && tokens.get(index + 2).is_some_and(|token| token == "[")
        {
            index + 2
        } else {
            index += 1;
            continue;
        };
        let end = matching_rust_token_delimiter_end(tokens, bracket)?;
        let attribute = &tokens[bracket + 1..end - 1];
        if attribute.first().is_some_and(|name| name == "macro_use") {
            let mut item = end;
            if tokens.get(item).is_some_and(|token| token == "pub") {
                item += 1;
            }
            if attribute.len() != 1
                || !policy.builtin_attributes.contains("macro_use")
                || tokens.get(item).is_none_or(|token| token != "mod")
                || tokens.get(item + 1).is_none()
                || !policy
                    .macro_use_sites
                    .contains(&(owner.to_string(), tokens[item + 1].clone()))
            {
                return Err(format!(
                    "unknown macro_use import surface in kernel source `{owner}`"
                ));
            }
        } else if !kernel_rust_attribute_meta_is_allowlisted(attribute, policy)? {
            return Err(format!(
                "unknown/custom Rust attribute can generate kernel source in `{owner}`: {}",
                attribute.concat()
            ));
        }
        index = end;
    }
    Ok(())
}

pub(super) fn validate_kernel_rust_extern_crates(
    tokens: &[String],
    owner: &str,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<(), String> {
    let mut index = 0usize;
    while index + 2 < tokens.len() {
        if tokens[index] != "extern" || tokens[index + 1] != "crate" {
            index += 1;
            continue;
        }
        let crate_name = tokens[index + 2].as_str();
        if !policy.extern_crates.contains(crate_name)
            || tokens.get(index + 3).is_some_and(|token| token == "as")
        {
            return Err(format!(
                "unreviewed or aliased extern crate can change the kernel macro namespace in `{owner}`: `{crate_name}`"
            ));
        }
        index += 3;
    }
    Ok(())
}

pub(super) fn rust_use_item_is_reexported(tokens: &[String], use_index: usize) -> bool {
    if use_index != 0 && tokens[use_index - 1] == "pub" {
        return true;
    }
    if use_index == 0 || tokens[use_index - 1] != ")" {
        return false;
    }
    let mut depth = 1usize;
    let mut cursor = use_index - 1;
    while cursor != 0 {
        cursor -= 1;
        match tokens[cursor].as_str() {
            ")" => depth += 1,
            "(" => {
                depth -= 1;
                if depth == 0 {
                    return cursor != 0 && tokens[cursor - 1] == "pub";
                }
            }
            _ => {}
        }
    }
    false
}

pub(super) fn collect_kernel_rust_use_bindings(
    tokens: &[String],
) -> std::result::Result<Vec<KernelRustUseBinding>, String> {
    let mut bindings = Vec::new();
    let mut cursor = 0usize;
    while cursor < tokens.len() {
        if !rust_use_declaration(tokens, cursor) {
            cursor += 1;
            continue;
        }
        let end = rust_use_item_end(tokens, cursor)?;
        let mut item_cursor = 0usize;
        let mut imports = Vec::new();
        parse_rust_use_tree(
            &tokens[cursor + 1..end],
            &mut item_cursor,
            &[],
            &mut imports,
        )?;
        if item_cursor != end - cursor - 1 {
            return Err(format!(
                "unparsed Rust use-tree suffix in macro closure: {:?}",
                &tokens[cursor + 1 + item_cursor..end]
            ));
        }
        let reexported = rust_use_item_is_reexported(tokens, cursor);
        bindings.extend(
            imports
                .into_iter()
                .map(|import| KernelRustUseBinding { import, reexported }),
        );
        cursor = end + 1;
    }
    Ok(bindings)
}

pub(super) fn kernel_external_function_macro_origin<'a>(
    binding: &str,
    policy: &'a KernelLinuxBoundaryInventory,
) -> Option<&'a str> {
    policy
        .external_macro_origins
        .get(binding)
        .map(String::as_str)
}

pub(super) fn kernel_external_function_macro_binding<'a>(
    origin: &str,
    policy: &'a KernelLinuxBoundaryInventory,
) -> Option<&'a str> {
    policy
        .external_macro_bindings
        .get(origin)
        .map(String::as_str)
}

pub(super) fn kernel_builtin_macro_import_origin<'a>(
    binding: &str,
    policy: &'a KernelLinuxBoundaryInventory,
) -> Option<&'a str> {
    policy
        .builtin_macro_imports
        .get(binding)
        .map(String::as_str)
}

pub(super) fn kernel_builtin_macro_import_binding<'a>(
    origin: &str,
    policy: &'a KernelLinuxBoundaryInventory,
) -> Option<&'a str> {
    policy
        .builtin_macro_bindings
        .get(origin)
        .map(String::as_str)
}

pub(super) fn kernel_glob_import_is_bounded_local(
    path: &[String],
    policy: &KernelLinuxBoundaryInventory,
) -> bool {
    let path = path.join("::");
    policy.local_glob_roots.iter().any(|root| {
        path == root.as_str()
            || path
                .strip_prefix(root)
                .is_some_and(|suffix| suffix.starts_with("::"))
    })
}

pub(super) fn protected_compiler_external_macro_roots_v2(
    policy: &KernelLinuxBoundaryInventory,
) -> BTreeSet<String> {
    policy
        .external_macro_origins
        .values()
        .filter_map(|origin| origin.split("::").next().map(str::to_string))
        .chain(
            policy
                .builtin_function_macros
                .iter()
                .filter(|path| path.contains("::"))
                .filter_map(|path| path.split("::").next().map(str::to_string)),
        )
        .collect()
}

pub(super) fn validate_kernel_macro_textual_namespace_roots_v2(
    tokens: &[String],
    owner: &str,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<(), String> {
    let protected_roots = protected_compiler_external_macro_roots_v2(policy);
    let mut index = 0usize;
    while index + 1 < tokens.len() {
        if tokens[index] == "mod"
            && is_rust_identifier_token(&tokens[index + 1])
            && protected_roots.contains(&tokens[index + 1])
        {
            return Err(format!(
                "module root `{}` shadows compiler/external macro authority in `{owner}`",
                tokens[index + 1]
            ));
        }
        index += 1;
    }
    for binding in collect_kernel_rust_use_bindings(tokens)? {
        let Some(binding_name) = binding
            .import
            .alias
            .as_deref()
            .or_else(|| binding.import.path.last().map(String::as_str))
        else {
            continue;
        };
        if !protected_roots.contains(binding_name) {
            continue;
        }
        let exact_root = binding.import.alias.is_none()
            && binding.import.path.len() == 1
            && binding.import.path[0] == binding_name;
        let exact_reviewed_external_macro_import = binding.import.alias.is_none()
            && !binding.reexported
            && kernel_external_function_macro_binding(
                binding.import.path.join("::").as_str(),
                policy,
            ) == Some(binding_name);
        if !exact_root && !exact_reviewed_external_macro_import {
            return Err(format!(
                "import binding `{binding_name}` textually shadows compiler/external macro root in `{owner}`: {:?}",
                binding.import.path
            ));
        }
    }
    Ok(())
}

pub(super) fn kernel_macro_path_at(tokens: &[String], identifier_index: usize) -> String {
    let mut start = identifier_index;
    while start >= 3
        && tokens[start - 1] == ":"
        && tokens[start - 2] == ":"
        && is_rust_identifier_token(&tokens[start - 3])
    {
        start -= 3;
    }
    let mut path = Vec::new();
    let mut cursor = start;
    while cursor <= identifier_index {
        path.push(tokens[cursor].clone());
        cursor += 3;
    }
    let path = path.join("::");
    if start >= 2 && tokens[start - 1] == ":" && tokens[start - 2] == ":" {
        format!("::{path}")
    } else {
        path
    }
}

pub(super) fn reject_raw_rust_macro_invocations(
    source: &str,
    owner: &str,
) -> std::result::Result<(), String> {
    let code = rust_code_without_comments_and_strings(source);
    let bytes = code.as_bytes();
    let mut cursor = 0usize;
    while cursor + 2 < bytes.len() {
        if bytes.get(cursor..cursor + 2) != Some(b"r#") {
            cursor += 1;
            continue;
        }
        let mut end = cursor + 2;
        if !bytes
            .get(end)
            .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphabetic())
        {
            cursor += 2;
            continue;
        }
        end += 1;
        while bytes
            .get(end)
            .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
        {
            end += 1;
        }
        while bytes.get(end).is_some_and(u8::is_ascii_whitespace) {
            end += 1;
        }
        if bytes.get(end) == Some(&b'!') {
            return Err(format!(
                "raw-identifier function-like macro is forbidden in `{owner}`"
            ));
        }
        cursor = end;
    }
    Ok(())
}

pub(super) fn rust_semantic_tokens_v2(
    source: &str,
    owner: &str,
) -> std::result::Result<Vec<String>, String> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index].is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if bytes.get(index..index + 2) == Some(b"//") {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes.get(index..index + 2) == Some(b"/*") {
            index += 2;
            let mut depth = 1usize;
            while index < bytes.len() && depth != 0 {
                if bytes.get(index..index + 2) == Some(b"/*") {
                    depth += 1;
                    index += 2;
                } else if bytes.get(index..index + 2) == Some(b"*/") {
                    depth -= 1;
                    index += 2;
                } else {
                    index += 1;
                }
            }
            if depth != 0 {
                return Err(format!("unterminated block comment in `{owner}`"));
            }
            continue;
        }
        if let Some(end) = rust_raw_string_end(bytes, index) {
            tokens.push(source[index..end].to_string());
            index = end;
            continue;
        }
        if matches!(bytes[index], b'b' | b'c') && bytes.get(index + 1) == Some(&b'"') {
            let end = rust_quoted_literal_end(bytes, index + 1, b'"');
            tokens.push(source[index..end].to_string());
            index = end;
            continue;
        }
        if bytes[index] == b'"' {
            let end = rust_quoted_literal_end(bytes, index, b'"');
            tokens.push(source[index..end].to_string());
            index = end;
            continue;
        }
        if bytes[index] == b'b' && bytes.get(index + 1) == Some(&b'\'') {
            let Some(end) = rust_char_literal_end(bytes, index + 1) else {
                return Err(format!("malformed byte character literal in `{owner}`"));
            };
            tokens.push(source[index..end].to_string());
            index = end;
            continue;
        }
        if bytes[index] == b'\'' {
            if let Some(end) = rust_char_literal_end(bytes, index) {
                tokens.push(source[index..end].to_string());
                index = end;
                continue;
            }
        }
        if bytes[index] == b'r'
            && bytes.get(index + 1) == Some(&b'#')
            && bytes
                .get(index + 2)
                .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphabetic())
        {
            let start = index + 2;
            index = start + 1;
            while bytes
                .get(index)
                .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
            {
                index += 1;
            }
            tokens.push(source[start..index].to_string());
            continue;
        }
        if bytes[index] == b'_' || bytes[index].is_ascii_alphabetic() {
            let start = index;
            index += 1;
            while bytes
                .get(index)
                .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
            {
                index += 1;
            }
            tokens.push(source[start..index].to_string());
            continue;
        }
        if bytes[index].is_ascii_digit() {
            let start = index;
            index += 1;
            while bytes
                .get(index)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'.'))
            {
                index += 1;
            }
            tokens.push(source[start..index].to_string());
            continue;
        }
        if !bytes[index].is_ascii() {
            let character = source[index..]
                .chars()
                .next()
                .ok_or_else(|| format!("invalid UTF-8 boundary while lexing `{owner}`"))?;
            return Err(format!(
                "unsupported Unicode Rust semantic token U+{:04X} in `{owner}`; V2 fails closed instead of skipping it",
                character as u32
            ));
        }
        tokens.push(char::from(bytes[index]).to_string());
        index += 1;
    }
    Ok(tokens)
}

pub(super) fn normalized_rust_semantic_digest_v2(
    source: &str,
    owner: &str,
) -> std::result::Result<String, String> {
    Ok(rust_lexical_tokens_sha256(&rust_semantic_tokens_v2(
        source, owner,
    )?))
}

pub(super) fn digest_ordered_semantic_token_groups_v2(groups: &[Vec<String>]) -> String {
    let mut hasher = Sha256::new();
    for tokens in groups {
        let digest = rust_lexical_tokens_sha256(tokens);
        hasher.update((digest.len() as u64).to_le_bytes());
        hasher.update(digest.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

pub(super) fn local_macro_definition_semantics_v2(
    tokens: &[String],
    owner: &str,
) -> std::result::Result<
    (
        BTreeMap<KernelLocalMacroDefinitionSemanticV2, usize>,
        BTreeSet<(String, String, String, String)>,
    ),
    String,
> {
    let mut definitions = BTreeMap::new();
    let mut forwarding = BTreeSet::new();
    let mut index = 0usize;
    while index + 3 < tokens.len() {
        if tokens[index] != "macro_rules" || tokens[index + 1] != "!" {
            index += 1;
            continue;
        }
        let name = tokens[index + 2].clone();
        if !is_rust_identifier_token(&name)
            || !matches!(tokens[index + 3].as_str(), "(" | "[" | "{")
        {
            return Err(format!("malformed macro_rules definition in `{owner}`"));
        }
        let end = matching_rust_token_delimiter_end(tokens, index + 3)?;
        let body = &tokens[index + 4..end - 1];
        let body_digest = rust_lexical_tokens_sha256(body);
        *definitions
            .entry((owner.to_string(), name.clone(), body_digest.clone()))
            .or_insert(0) += 1;
        let risky = body.windows(4).any(|window| {
            window[0] == "$"
                && is_rust_identifier_token(&window[1])
                && window[2] == ":"
                && matches!(
                    window[3].as_str(),
                    "ident" | "path" | "tt" | "item" | "meta"
                )
        });
        if risky {
            let expansion_tokens = body
                .windows(2)
                .position(|window| window == ["=", ">"])
                .map(|arrow| &body[arrow + 2..])
                .ok_or_else(|| {
                    format!("risky macro forwarding `{owner}:{name}` has no exact expansion arrow")
                })?;
            let expansion_digest = rust_lexical_tokens_sha256(expansion_tokens);
            forwarding.insert((owner.to_string(), name, body_digest, expansion_digest));
        }
        index = end;
    }
    Ok((definitions, forwarding))
}

pub(super) fn local_macro_definition_owner_from_path_v2(
    name: &str,
    path: &str,
    definition_owners: &BTreeMap<String, BTreeSet<String>>,
) -> Option<String> {
    let candidates = definition_owners.get(name)?;
    let mut normalized = path.trim_start_matches("::");
    if let Some(rest) = normalized.strip_prefix("crate::") {
        normalized = rest;
    }
    let module = normalized.strip_suffix(&format!("::{name}"))?;
    let matches = candidates
        .iter()
        .filter(|candidate| {
            let candidate_module = candidate
                .strip_suffix("/mod.rs")
                .or_else(|| candidate.strip_suffix(".rs"))
                .unwrap_or(candidate)
                .replace('/', "::");
            module == candidate_module || module.ends_with(&format!("::{candidate_module}"))
        })
        .cloned()
        .collect::<BTreeSet<_>>();
    (matches.len() == 1)
        .then(|| matches.into_iter().next())
        .flatten()
}

pub(super) fn local_macro_definition_owner_from_reviewed_reexport_v2(
    name: &str,
    path: &str,
    definition_owners: &BTreeMap<String, BTreeSet<String>>,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<Option<String>, String> {
    if !policy
        .local_macro_imports
        .get(name)
        .is_some_and(|expected| expected == path)
    {
        return Ok(None);
    }
    let mut normalized = path.trim_start_matches("::");
    if let Some(rest) = normalized.strip_prefix("crate::") {
        normalized = rest;
    }
    let Some(module) = normalized.strip_suffix(&format!("::{name}")) else {
        return Ok(None);
    };
    let Some(definition_owners) = definition_owners.get(name) else {
        return Ok(None);
    };
    let matches = policy
        .local_macro_reexports
        .iter()
        .filter(|(_, binding, origin)| {
            binding == name && origin.rsplit("::").next().is_some_and(|tail| tail == name)
        })
        .map(|(owner, _, _)| owner)
        .filter(|owner| definition_owners.contains(owner.as_str()))
        .filter(|owner| {
            let owner_module = owner
                .strip_suffix("/mod.rs")
                .or_else(|| owner.strip_suffix(".rs"))
                .unwrap_or(owner)
                .replace('/', "::");
            owner_module == module || owner_module.starts_with(&format!("{module}::"))
        })
        .cloned()
        .collect::<BTreeSet<_>>();
    if matches.len() > 1 {
        return Err(format!(
            "local macro `{name}` has multiple reviewed definition-owner reexports for `{path}`"
        ));
    }
    Ok(matches.into_iter().next())
}

pub(super) fn resolve_local_macro_origin_v2(
    owner: &str,
    name: &str,
    path: &str,
    local_in_owner: &BTreeSet<String>,
    observed_imports: &BTreeMap<String, String>,
    definition_owners: &BTreeMap<String, BTreeSet<String>>,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<String, String> {
    let observed = if local_in_owner.contains(name) {
        Some(owner.to_string())
    } else if let Some(origin) = observed_imports.get(name) {
        Some(origin.clone())
    } else if path.contains("::") {
        if let Some(owner) =
            local_macro_definition_owner_from_path_v2(name, path, definition_owners)
        {
            Some(owner)
        } else {
            local_macro_definition_owner_from_reviewed_reexport_v2(
                name,
                path,
                definition_owners,
                policy,
            )?
        }
    } else {
        definition_owners
            .get(name)
            .filter(|owners| owners.len() == 1)
            .and_then(|owners| owners.iter().next().cloned())
    };
    let inventoried = policy
        .local_macro_invocation_semantics_v2
        .keys()
        .filter(|(candidate_owner, candidate_name, _, _)| {
            candidate_owner == owner && candidate_name == name
        })
        .map(|(_, _, origin, _)| origin.to_string())
        .collect::<BTreeSet<_>>();
    if inventoried.len() > 1 {
        return Err(format!(
            "local macro `{owner}:{name}` has multiple resolved origins in the V2 inventory"
        ));
    }
    if let Some(observed) = observed {
        if inventoried
            .iter()
            .next()
            .is_some_and(|expected| expected != &observed)
        {
            return Err(format!(
                "local macro `{owner}:{name}` observed origin `{observed}` conflicts with inventoried origin `{}`",
                inventoried.iter().next().expect("one inventoried origin")
            ));
        }
        return Ok(observed);
    }
    if let Some(inventoried) = inventoried.into_iter().next()
        && definition_owners
            .get(name)
            .is_some_and(|owners| owners.contains(&inventoried))
    {
        return Ok(inventoried);
    }
    Err(format!(
        "local macro `{owner}:{name}` has no single resolved definition owner"
    ))
}

pub(super) fn collect_local_macro_invocation_semantics_v2(
    tokens: &[String],
    owner: &str,
    local_names: &BTreeSet<String>,
    local_in_owner: &BTreeSet<String>,
    observed_imports: &BTreeMap<String, String>,
    definition_owners: &BTreeMap<String, BTreeSet<String>>,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<BTreeMap<KernelLocalMacroInvocationSemanticV2, usize>, String> {
    let mut groups = BTreeMap::<(String, String, String), Vec<Vec<String>>>::new();
    let mut index = 0usize;
    while index + 2 < tokens.len() {
        if !is_rust_identifier_token(&tokens[index])
            || tokens[index + 1] != "!"
            || !matches!(tokens[index + 2].as_str(), "(" | "[" | "{")
        {
            index += 1;
            continue;
        }
        let path = kernel_macro_path_at(tokens, index);
        let name = path
            .rsplit("::")
            .next()
            .unwrap_or(path.as_str())
            .to_string();
        if !local_names.contains(name.as_str()) {
            index += 1;
            continue;
        }
        let end = matching_rust_token_delimiter_end(tokens, index + 2)?;
        let origin = resolve_local_macro_origin_v2(
            owner,
            &name,
            &path,
            local_in_owner,
            observed_imports,
            definition_owners,
            policy,
        )?;
        let mut normalized = vec![path];
        normalized.extend_from_slice(&tokens[index + 2..end]);
        groups
            .entry((owner.to_string(), name, origin))
            .or_default()
            .push(normalized);
        index += 1;
    }
    Ok(groups
        .into_iter()
        .map(|((owner, name, origin), groups)| {
            let count = groups.len();
            (
                (
                    owner,
                    name,
                    origin,
                    digest_ordered_semantic_token_groups_v2(&groups),
                ),
                count,
            )
        })
        .collect())
}

pub(super) fn push_kernel_actual_edge_v2(
    edges: &mut BTreeMap<String, Vec<String>>,
    category: &str,
    record: String,
) {
    edges.entry(category.to_string()).or_default().push(record);
}

pub(super) fn collect_kernel_macro_actual_edges_v2(
    tokens: &[String],
    owner: &str,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<BTreeMap<String, Vec<String>>, String> {
    let mut edges = KERNEL_MACRO_ACTUAL_EDGE_CATEGORIES_V2
        .iter()
        .map(|category| ((*category).to_string(), Vec::new()))
        .collect::<BTreeMap<_, _>>();
    let bindings = collect_kernel_rust_use_bindings(tokens)?;
    let local_names = policy
        .local_macro_definitions
        .keys()
        .map(|(_, name)| name.as_str())
        .collect::<BTreeSet<_>>();
    for binding in bindings {
        let path = binding.import.path.join("::");
        let binding_name = binding
            .import
            .alias
            .as_deref()
            .or_else(|| binding.import.path.last().map(String::as_str))
            .unwrap_or("");
        if binding.import.glob {
            push_kernel_actual_edge_v2(
                &mut edges,
                "glob_import",
                format!("{owner}|{path}|reexport={}", binding.reexported),
            );
        }
        if let Some(alias) = binding.import.alias.as_deref() {
            push_kernel_actual_edge_v2(
                &mut edges,
                "glob_import",
                format!(
                    "{owner}|namespace_alias|{alias}|{path}|reexport={}",
                    binding.reexported
                ),
            );
        }
        if local_names.contains(binding_name) {
            let category = if binding.reexported {
                "local_macro_reexport"
            } else {
                "local_macro_import"
            };
            push_kernel_actual_edge_v2(
                &mut edges,
                category,
                format!(
                    "{owner}|{binding_name}|{path}|alias={}|glob={}",
                    binding.import.alias.as_deref().unwrap_or("none"),
                    binding.import.glob
                ),
            );
        }
    }
    let mut index = 0usize;
    while index < tokens.len() {
        if tokens[index] == "extern"
            && tokens.get(index + 1).is_some_and(|token| token == "crate")
            && let Some(crate_name) = tokens.get(index + 2)
        {
            push_kernel_actual_edge_v2(&mut edges, "extern_crate", format!("{owner}|{crate_name}"));
        }
        if tokens[index] == "#" {
            let bracket = if tokens.get(index + 1).is_some_and(|token| token == "[") {
                Some(index + 1)
            } else if tokens.get(index + 1).is_some_and(|token| token == "!")
                && tokens.get(index + 2).is_some_and(|token| token == "[")
            {
                Some(index + 2)
            } else {
                None
            };
            if let Some(bracket) = bracket {
                let end = matching_rust_token_delimiter_end(tokens, bracket)?;
                let attribute = &tokens[bracket + 1..end - 1];
                if let Some(name) = attribute.first() {
                    push_kernel_actual_edge_v2(
                        &mut edges,
                        "builtin_attribute",
                        format!("{owner}|{name}|{}", rust_lexical_tokens_sha256(attribute)),
                    );
                    if name == "derive" {
                        for derive in split_rust_meta_arguments(parenthesized_rust_meta_arguments(
                            attribute,
                        )?)?
                        .into_iter()
                        .filter(|derive| !derive.is_empty())
                        {
                            push_kernel_actual_edge_v2(
                                &mut edges,
                                "builtin_derive",
                                format!("{owner}|{}", derive.concat()),
                            );
                        }
                    }
                    if name == "macro_use" {
                        let mut item = end;
                        if tokens.get(item).is_some_and(|token| token == "pub") {
                            item += 1;
                        }
                        if tokens.get(item).is_some_and(|token| token == "mod")
                            && let Some(module) = tokens.get(item + 1)
                        {
                            push_kernel_actual_edge_v2(
                                &mut edges,
                                "macro_use",
                                format!("{owner}|{module}"),
                            );
                        }
                    }
                }
                index = end;
                continue;
            }
        }
        if is_rust_identifier_token(&tokens[index])
            && tokens.get(index + 1).is_some_and(|token| token == "!")
            && tokens
                .get(index + 2)
                .is_some_and(|token| matches!(token.as_str(), "(" | "[" | "{"))
        {
            let path = kernel_macro_path_at(tokens, index);
            if policy.builtin_function_macros.contains(path.as_str()) {
                let end = matching_rust_token_delimiter_end(tokens, index + 2)?;
                push_kernel_actual_edge_v2(
                    &mut edges,
                    "builtin_function_macro",
                    format!(
                        "{owner}|{path}|{}",
                        rust_lexical_tokens_sha256(&tokens[index + 2..end])
                    ),
                );
            }
        }
        index += 1;
    }
    Ok(edges)
}

pub(super) fn collect_kernel_local_macro_definitions(
    tokens: &[String],
    owner: &str,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<BTreeMap<String, usize>, String> {
    let allowed = policy
        .local_macro_definitions
        .iter()
        .map(|((_, name), _)| name.as_str())
        .collect::<BTreeSet<_>>();
    let mut definitions = BTreeMap::new();
    let mut index = 0usize;
    while index + 3 < tokens.len() {
        if tokens[index] == "macro_rules" && tokens[index + 1] == "!" {
            let name = tokens[index + 2].as_str();
            if !is_rust_identifier_token(name)
                || !matches!(tokens[index + 3].as_str(), "(" | "[" | "{")
            {
                return Err(format!("malformed macro_rules definition in `{owner}`"));
            }
            if !allowed.contains(name) {
                return Err(format!(
                    "unknown local macro_rules definition `{name}` in `{owner}`"
                ));
            }
            let end = matching_rust_token_delimiter_end(tokens, index + 3)?;
            let body = &tokens[index + 4..end - 1];
            if body
                .windows(2)
                .any(|window| window[0] == "macro_rules" && window[1] == "!")
                || body
                    .windows(2)
                    .any(|window| window[0] == "macro" && is_rust_identifier_token(&window[1]))
            {
                return Err(format!(
                    "local macro body may not synthesize another macro definition in `{owner}`: `{name}`"
                ));
            }
            if body.iter().any(|token| {
                KERNEL_LINUX_POLICY_BACKFLOW_IDENTIFIERS.contains(&token.as_str())
                    || matches!(token.as_str(), "compat" | "linux" | "linux_bridge")
            }) {
                return Err(format!(
                    "local macro_rules body contains Linux-policy backflow in `{owner}`: `{name}`"
                ));
            }
            *definitions.entry(name.to_string()).or_insert(0) += 1;
            index = end;
            continue;
        }
        if tokens[index] == "macro"
            && tokens
                .get(index + 1)
                .is_some_and(|token| is_rust_identifier_token(token))
            && tokens
                .get(index + 2)
                .is_some_and(|token| matches!(token.as_str(), "(" | "[" | "{"))
        {
            return Err(format!(
                "unreviewed declarative macro 2.0 definition in `{owner}`"
            ));
        }
        index += 1;
    }
    Ok(definitions)
}

pub(super) fn validate_kernel_rust_macro_closure(
    sources: &BTreeMap<PathBuf, String>,
    source_root: &Path,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<KernelRustMacroClosureInventory, String> {
    let mut inventory = KernelRustMacroClosureInventory::default();
    let mut tokenized = BTreeMap::<String, Vec<String>>::new();
    let mut semantic_tokenized = BTreeMap::<String, Vec<String>>::new();
    let mut definitions_by_owner = BTreeMap::<String, BTreeSet<String>>::new();
    let mut test_only_owners = BTreeSet::<String>::new();
    for (path, source) in sources {
        let owner = normalize_path(path.strip_prefix(source_root).map_err(|_| {
            format!(
                "macro closure owner escapes source root: {}",
                path.display()
            )
        })?);
        // Raw macro auditing remains complete, including test source. Only the
        // standard-library TLS macro needs the additional host-test boundary.
        if rust_code_without_test_necessary_cfg_items(source)?
            .trim()
            .is_empty()
        {
            test_only_owners.insert(owner.clone());
        }
        reject_raw_rust_macro_invocations(source, &owner)?;
        let semantic_tokens = rust_semantic_tokens_v2(source, &owner)?;
        let tokens = rust_lexical_tokens(source);
        validate_kernel_rust_attributes(&tokens, &owner, policy)?;
        validate_kernel_rust_extern_crates(&tokens, &owner, policy)?;
        validate_kernel_macro_textual_namespace_roots_v2(&tokens, &owner, policy)?;
        let definitions = collect_kernel_local_macro_definitions(&tokens, &owner, policy)?;
        for (name, count) in &definitions {
            *inventory
                .local_definitions
                .entry((owner.clone(), name.clone()))
                .or_insert(0) += count;
        }
        let (definition_semantics, forwarding) =
            local_macro_definition_semantics_v2(&semantic_tokens, &owner)?;
        for (site, count) in definition_semantics {
            *inventory
                .local_definition_semantics_v2
                .entry(site)
                .or_insert(0) += count;
        }
        inventory.local_forwarding_v2.extend(forwarding);
        let actual_edges = collect_kernel_macro_actual_edges_v2(&semantic_tokens, &owner, policy)?;
        for (category, records) in actual_edges {
            inventory
                .actual_edges_v2
                .entry(category)
                .or_default()
                .extend(records);
        }
        definitions_by_owner.insert(owner.clone(), definitions.into_keys().collect());
        semantic_tokenized.insert(owner.clone(), semantic_tokens);
        tokenized.insert(owner, tokens);
    }
    let local_names = inventory
        .local_definitions
        .keys()
        .map(|(_, name)| name.clone())
        .collect::<BTreeSet<_>>();
    let mut definition_owners = BTreeMap::<String, BTreeSet<String>>::new();
    for (definition_owner, name) in inventory.local_definitions.keys() {
        definition_owners
            .entry(name.clone())
            .or_default()
            .insert(definition_owner.clone());
    }

    for (owner, tokens) in &tokenized {
        let local_in_owner = definitions_by_owner.get(owner).cloned().unwrap_or_default();
        let bindings = collect_kernel_rust_use_bindings(tokens)?;
        let module_aliases = bindings
            .iter()
            .filter_map(|binding| {
                binding
                    .import
                    .alias
                    .as_ref()
                    .map(|alias| (alias.clone(), binding.import.path.join("::")))
            })
            .collect::<BTreeMap<_, _>>();
        for binding in bindings.iter().filter(|binding| binding.import.glob) {
            if let Some(root) = binding.import.path.first()
                && let Some(origin) = module_aliases.get(root)
            {
                return Err(format!(
                    "glob import root is rebound through an alias in `{owner}`: root={root} origin={origin}"
                ));
            }
        }
        let mut external_bindings = BTreeMap::<String, String>::new();
        let mut observed_local_imports = BTreeMap::<String, String>::new();
        for binding in bindings {
            let import = binding.import;
            if import.glob {
                if !kernel_glob_import_is_bounded_local(&import.path, policy) {
                    return Err(format!(
                        "unbounded external glob import can shadow macros in `{owner}`: {:?}",
                        import.path
                    ));
                }
                continue;
            }
            let Some(binding_name) = import
                .alias
                .as_deref()
                .or_else(|| import.path.last().map(String::as_str))
            else {
                continue;
            };
            let origin = import.path.join("::");
            if import.alias.is_some()
                && import
                    .path
                    .last()
                    .is_some_and(|name| local_names.contains(name))
            {
                return Err(format!(
                    "local macro aliases are forbidden in `{owner}`: binding={binding_name} origin={origin}"
                ));
            }
            if let Some(expected_binding) = kernel_external_function_macro_binding(&origin, policy)
            {
                if import.alias.is_some() || binding.reexported || binding_name != expected_binding
                {
                    return Err(format!(
                        "external function-like macro alias/reexport/shadow is forbidden in `{owner}`: binding={binding_name} origin={origin}"
                    ));
                }
                if external_bindings
                    .insert(binding_name.to_string(), origin.clone())
                    .is_some()
                {
                    return Err(format!(
                        "duplicate external macro binding `{binding_name}` in `{owner}`"
                    ));
                }
                *inventory
                    .external_imports
                    .entry((owner.clone(), binding_name.to_string(), origin))
                    .or_insert(0) += 1;
                continue;
            }
            if let Some(expected_origin) =
                kernel_external_function_macro_origin(binding_name, policy)
            {
                return Err(format!(
                    "external function-like macro binding `{binding_name}` is shadowed in `{owner}`: expected={expected_origin} actual={origin}"
                ));
            }
            if policy.builtin_attributes.contains(binding_name) {
                return Err(format!(
                    "import may shadow compiler-owned attribute `{binding_name}` in `{owner}`: {origin}"
                ));
            }
            if policy.builtin_derives.contains(binding_name) {
                return Err(format!(
                    "custom derive may shadow built-in `{binding_name}` in `{owner}`"
                ));
            }
            if let Some(expected_binding) = kernel_builtin_macro_import_binding(&origin, policy) {
                if import.alias.is_some() || binding.reexported || binding_name != expected_binding
                {
                    return Err(format!(
                        "compiler-owned macro alias/reexport is forbidden in `{owner}`: binding={binding_name} origin={origin}"
                    ));
                }
                continue;
            }
            if let Some(expected_origin) = kernel_builtin_macro_import_origin(binding_name, policy)
            {
                let local_binding = local_names.contains(binding_name)
                    && (import.path.first().is_some_and(|segment| {
                        matches!(segment.as_str(), "crate" | "self" | "super")
                    }) || (import.path.len() == 1 && local_in_owner.contains(binding_name)));
                if !local_binding && (import.alias.is_some() || origin != expected_origin) {
                    return Err(format!(
                        "import shadows built-in macro `{binding_name}` in `{owner}`: {origin}"
                    ));
                }
            } else if policy.builtin_function_macros.contains(binding_name) {
                return Err(format!(
                    "import shadows built-in macro `{binding_name}` in `{owner}`: {origin}"
                ));
            }
            if local_names.contains(binding_name) {
                let exact_crate_root = import.path.len() == 2
                    && import.path[0] == "crate"
                    && import.path[1] == binding_name;
                let exact_local_definition = import.path.len() == 1
                    && import.path[0] == binding_name
                    && local_in_owner.contains(binding_name);
                let exact_reviewed_import = policy
                    .local_macro_imports
                    .get(binding_name)
                    .is_some_and(|expected| expected == &origin);
                let exact_reviewed_reexport = policy.local_macro_reexports.contains(&(
                    owner.clone(),
                    binding_name.to_string(),
                    origin.clone(),
                ));
                if import.alias.is_some()
                    || !(exact_crate_root || exact_local_definition || exact_reviewed_import)
                    || (binding.reexported && !exact_reviewed_reexport)
                {
                    return Err(format!(
                        "local macro import graph is not canonical in `{owner}`: binding={binding_name} origin={origin}"
                    ));
                }
                let observed_origin = resolve_local_macro_origin_v2(
                    owner,
                    binding_name,
                    &origin,
                    &local_in_owner,
                    &observed_local_imports,
                    &definition_owners,
                    policy,
                )?;
                if observed_local_imports
                    .insert(binding_name.to_string(), observed_origin.clone())
                    .is_some_and(|previous| previous != observed_origin)
                {
                    return Err(format!(
                        "local macro import `{binding_name}` resolves to conflicting observed owners in `{owner}`"
                    ));
                }
            }
        }

        let mut index = 0usize;
        while index + 2 < tokens.len() {
            if !is_rust_identifier_token(&tokens[index])
                || tokens[index + 1] != "!"
                || !matches!(tokens[index + 2].as_str(), "(" | "[" | "{")
            {
                index += 1;
                continue;
            }
            let path = kernel_macro_path_at(tokens, index);
            if matches!(path.as_str(), "if" | "return" | "while") {
                index += 1;
                continue;
            }
            let binding_name = path.rsplit("::").next().unwrap_or(path.as_str());
            if let Some(external_binding) = kernel_external_function_macro_binding(&path, policy) {
                *inventory
                    .external_qualified_invocations
                    .entry((owner.clone(), external_binding.to_string(), path.clone()))
                    .or_insert(0) += 1;
            } else if let Some(origin) = external_bindings.get(binding_name) {
                if path != binding_name {
                    return Err(format!(
                        "external macro must use its exact private binding in `{owner}`: {path}"
                    ));
                }
                *inventory
                    .external_invocations
                    .entry((owner.clone(), binding_name.to_string(), origin.clone()))
                    .or_insert(0) += 1;
            } else if policy.builtin_function_macros.contains(path.as_str()) {
                // Compiler/standard-library macro with pinned toolchain semantics.
                if path == "std::thread_local" && !test_only_owners.contains(owner) {
                    return Err(format!(
                        "standard thread-local macro requires provably test-only source in `{owner}`"
                    ));
                }
            } else if local_names.contains(binding_name)
                && (path == binding_name
                    || path.starts_with("crate::")
                    || path.starts_with("self::")
                    || path.starts_with("super::"))
            {
                *inventory
                    .local_invocations
                    .entry((owner.clone(), binding_name.to_string()))
                    .or_insert(0) += 1;
            } else {
                return Err(format!(
                    "unknown function-like macro invocation in `{owner}`: `{path}!`"
                ));
            }
            index += 1;
        }
        let semantic_tokens = semantic_tokenized
            .get(owner)
            .ok_or_else(|| format!("missing semantic token stream for `{owner}`"))?;
        for (site, count) in collect_local_macro_invocation_semantics_v2(
            semantic_tokens,
            owner,
            &local_names,
            &local_in_owner,
            &observed_local_imports,
            &definition_owners,
            policy,
        )? {
            *inventory
                .local_invocation_semantics_v2
                .entry(site)
                .or_insert(0) += count;
        }
    }
    Ok(inventory)
}

pub(super) fn validate_kernel_resolved_macro_inventory_exact(
    actual: &KernelRustMacroClosureInventory,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<(), String> {
    if actual.local_definitions != policy.local_macro_definitions {
        return Err(format!(
            "kernel local macro_rules definition inventory drifted: expected={:?} actual={:?}",
            policy.local_macro_definitions, actual.local_definitions
        ));
    }
    if actual.local_invocations != policy.local_macro_invocations {
        return Err(format!(
            "kernel local macro invocation inventory drifted: expected={:?} actual={:?}",
            policy.local_macro_invocations, actual.local_invocations
        ));
    }
    if actual.local_definition_semantics_v2 != policy.local_macro_definition_semantics_v2 {
        return Err(format!(
            "kernel local macro normalized-body inventory drifted: expected={:?} actual={:?}",
            policy.local_macro_definition_semantics_v2, actual.local_definition_semantics_v2
        ));
    }
    if actual.local_invocation_semantics_v2 != policy.local_macro_invocation_semantics_v2 {
        return Err(format!(
            "kernel local macro resolved-origin/argument inventory drifted: expected={:?} actual={:?}",
            policy.local_macro_invocation_semantics_v2, actual.local_invocation_semantics_v2
        ));
    }
    if actual.local_forwarding_v2 != policy.local_macro_forwarding_v2 {
        return Err(format!(
            "kernel risky macro forwarding expansion/safe-sink inventory drifted: expected={:?} actual={:?}",
            policy.local_macro_forwarding_v2, actual.local_forwarding_v2
        ));
    }
    if actual.external_imports != policy.external_bare_macros {
        return Err(format!(
            "kernel external function-like macro import inventory drifted: expected={:?} actual={:?}",
            policy.external_bare_macros, actual.external_imports
        ));
    }
    if actual.external_invocations != policy.external_bare_macros {
        return Err(format!(
            "kernel bare external function-like macro invocation inventory drifted: expected={:?} actual={:?}",
            policy.external_bare_macros, actual.external_invocations
        ));
    }
    if actual.external_qualified_invocations != policy.external_qualified_macros {
        return Err(format!(
            "kernel qualified external function-like macro invocation inventory drifted: expected={:?} actual={:?}",
            policy.external_qualified_macros, actual.external_qualified_invocations
        ));
    }
    Ok(())
}

pub(super) fn validate_kernel_rust_macro_inventory_exact(
    actual: &KernelRustMacroClosureInventory,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<(), String> {
    validate_kernel_resolved_macro_inventory_exact(actual, policy)?;
    let actual_edge_digests = actual
        .actual_edges_v2
        .iter()
        .map(|(category, records)| {
            (
                category.clone(),
                KernelActualEdgeDigestV2 {
                    count: records.len(),
                    digest: digest_normalized_records_v2(records.iter().map(String::as_str)),
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    if actual_edge_digests != policy.actual_edge_digests_v2 {
        return Err(format!(
            "kernel import/reexport/macro_use/extern/glob/builtin actual edge inventory drifted: expected={:?} actual={:?}",
            policy.actual_edge_digests_v2, actual_edge_digests
        ));
    }
    Ok(())
}

pub(super) fn collect_kernel_linux_policy_backflow_from_expanded_v2(
    expanded: &ExpandedSourceSetV2,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<BTreeMap<String, usize>> {
    let root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    collect_kernel_linux_policy_backflow_from_expanded_v2_at(&root, expanded, policy)
}

pub(super) fn collect_kernel_linux_policy_backflow_from_expanded_v2_at(
    root: &Path,
    expanded: &ExpandedSourceSetV2,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<BTreeMap<String, usize>> {
    let repo_root =
        fs::canonicalize(root).context("canonicalize repo root for V2 backflow inventory")?;
    let observed =
        collect_kernel_linux_policy_backflow_observations_v2(&repo_root, expanded, policy)?;
    validate_kernel_linux_policy_backflow_observations_v2(&observed, policy)?;
    Ok(observed
        .into_iter()
        .filter_map(|(owner, (count, _, _))| (count != 0).then_some((owner, count)))
        .collect())
}

pub(super) type KernelBackflowObservationsV2 = BTreeMap<String, (usize, String, String)>;

pub(super) fn collect_kernel_linux_policy_backflow_observations_v2(
    repo_root: &Path,
    expanded: &ExpandedSourceSetV2,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<KernelBackflowObservationsV2> {
    let mut observed = BTreeMap::new();
    for (path, source) in &expanded.rust_sources {
        let owner = normalize_path(path.strip_prefix(&repo_root).map_err(|_| {
            anyhow::anyhow!("V2 backflow owner escapes repo root: {}", path.display())
        })?);
        let count = count_kernel_linux_policy_backflow_production_occurrences(source)
            .map_err(|issue| anyhow::anyhow!("{owner}: {issue}"))?;
        if count != 0 || policy.backflow_contracts_v2.contains_key(&owner) {
            observed.insert(
                owner.clone(),
                (
                    count,
                    sha256_bytes(source.as_bytes()),
                    normalized_rust_semantic_digest_v2(source, &owner)
                        .map_err(anyhow::Error::msg)?,
                ),
            );
        }
    }
    Ok(observed)
}

pub(super) fn validate_kernel_linux_policy_backflow_observations_v2(
    observed: &KernelBackflowObservationsV2,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<()> {
    let expected_owners = policy
        .backflow_contracts_v2
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    let actual_owners = observed.keys().cloned().collect::<BTreeSet<_>>();
    if actual_owners != expected_owners {
        bail!(
            "V2 Linux backflow owner inventory drifted: expected={expected_owners:?} actual={actual_owners:?}"
        );
    }
    for (owner, contract) in &policy.backflow_contracts_v2 {
        if contract.resolved_origin != "kernel/src/compat" {
            bail!(
                "V2 backflow `{owner}` changed resolved origin to `{}`",
                contract.resolved_origin
            );
        }
        if contract.item != "kernel_compat_linux_policy" {
            bail!(
                "V2 backflow `{owner}` has unknown protected item `{}`",
                contract.item
            );
        }
        let (actual_count, actual_source_digest, actual_owner_digest) = observed
            .get(owner)
            .ok_or_else(|| anyhow::anyhow!("V2 backflow owner `{owner}` was not observed"))?;
        if actual_source_digest != &contract.exact_source_digest {
            bail!(
                "V2 backflow exact source digest drifted for `{owner}`: expected={} actual={actual_source_digest}",
                contract.exact_source_digest
            );
        }
        if actual_owner_digest != &contract.normalized_owner_digest {
            bail!(
                "V2 backflow normalized owner digest drifted for `{owner}`: expected={} actual={actual_owner_digest}",
                contract.normalized_owner_digest
            );
        }
        match contract.enforcement {
            KernelBackflowEnforcementV2::NoGrowth if *actual_count != contract.expected_count => {
                bail!(
                    "V2 no_growth migration inventory drifted for `{owner}`: expected={} actual={actual_count}",
                    contract.expected_count
                );
            }
            KernelBackflowEnforcementV2::CallerZero if *actual_count != 0 => {
                bail!(
                    "V2 caller_zero backflow contract regressed for `{owner}`: actual={actual_count}"
                );
            }
            _ => {}
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum KernelLinuxPolicyAliasKind {
    CrateRoot,
    Compat,
    Linux,
    LinuxBridge,
    Item,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct KernelLinuxPolicyAlias {
    pub(super) identifier: String,
    pub(super) kind: KernelLinuxPolicyAliasKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RustUseImport {
    pub(super) path: Vec<String>,
    pub(super) alias: Option<String>,
    pub(super) glob: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct KernelLinuxPolicyImportAnalysis {
    pub(super) aliases: Vec<KernelLinuxPolicyAlias>,
    pub(super) import_count: usize,
    pub(super) use_ranges: Vec<(usize, usize)>,
}

pub(super) fn count_kernel_linux_policy_backflow_production_occurrences(
    source: &str,
) -> std::result::Result<usize, String> {
    let production = rust_code_without_test_necessary_cfg_items(source)?;
    // rust_lexical_tokens canonicalizes valid Rust raw identifiers (`r#name`)
    // to their semantic identifier while keeping malformed spaced forms
    // distinct, so the canonical-path scanner can fail closed on them.
    let tokens = rust_lexical_tokens(&production);
    let imports = collect_kernel_linux_policy_aliases(&tokens)?;
    Ok(imports.import_count + count_kernel_linux_policy_token_occurrences(&tokens, &imports)?)
}

pub(super) fn collect_kernel_linux_policy_aliases(
    tokens: &[String],
) -> std::result::Result<KernelLinuxPolicyImportAnalysis, String> {
    let mut imports = Vec::new();
    let mut use_ranges = Vec::new();
    let mut cursor = 0usize;
    while cursor < tokens.len() {
        if !rust_use_declaration(tokens, cursor) {
            cursor += 1;
            continue;
        }
        let end = rust_use_item_end(tokens, cursor)?;
        let mut item_cursor = 0usize;
        parse_rust_use_tree(
            &tokens[cursor + 1..end],
            &mut item_cursor,
            &[],
            &mut imports,
        )?;
        if item_cursor != end - cursor - 1 {
            return Err(format!(
                "unparsed Rust use-tree suffix: {:?}",
                &tokens[cursor + 1 + item_cursor..end]
            ));
        }
        use_ranges.push((cursor, end + 1));
        cursor = end + 1;
    }

    let mut aliases = BTreeMap::<String, KernelLinuxPolicyAliasKind>::new();
    let mut resolved = vec![false; imports.len()];
    let import_count = 0usize;
    loop {
        let mut progressed = false;
        for (index, import) in imports.iter().enumerate() {
            if resolved[index] {
                continue;
            }
            let Some(kind) = resolve_kernel_linux_policy_import_kind(&import.path, &aliases) else {
                continue;
            };
            if import.glob {
                if kind != KernelLinuxPolicyAliasKind::CrateRoot {
                    return Err(format!(
                        "glob import from Linux policy path is not traceable: {:?}",
                        import.path
                    ));
                }
                // `use super::*` imports the parent module namespace, not the
                // Linux-policy namespace itself. The governed repo-wide path
                // binds the exact source/import graph before this token scan;
                // bare `compat` / `linux` paths remain rejected below.
                resolved[index] = true;
                progressed = true;
                continue;
            }
            if kind != KernelLinuxPolicyAliasKind::CrateRoot {
                return Err(format!(
                    "production Linux-policy use alias is forbidden outside compat: {:?}",
                    import.path
                ));
            }
            let binding = import
                .alias
                .as_deref()
                .or_else(|| import.path.last().map(String::as_str));
            if let Some(binding) = binding.filter(|binding| *binding != "_") {
                if let Some(existing) = aliases.get(binding) {
                    if existing != &kind {
                        return Err(format!(
                            "Linux policy alias `{binding}` resolves to conflicting kinds {existing:?} and {kind:?}"
                        ));
                    }
                } else {
                    aliases.insert(binding.to_string(), kind);
                }
            }
            resolved[index] = true;
            progressed = true;
        }
        if !progressed {
            break;
        }
    }

    for (index, import) in imports.iter().enumerate() {
        if resolved[index] {
            continue;
        }
        if import
            .path
            .iter()
            .any(|segment| matches!(segment.as_str(), "compat" | "linux" | "linux_bridge"))
        {
            return Err(format!(
                "unresolved Linux policy alias chain: {:?}",
                import.path
            ));
        }
    }

    Ok(KernelLinuxPolicyImportAnalysis {
        aliases: aliases
            .into_iter()
            .map(|(identifier, kind)| KernelLinuxPolicyAlias { identifier, kind })
            .collect(),
        import_count,
        use_ranges,
    })
}

fn rust_use_declaration(tokens: &[String], index: usize) -> bool {
    tokens[index] == "use"
        // Rust 2024 precise capture is a bound and introduces no imports.
        && !tokens.get(index + 1).is_some_and(|token| token == "<")
}

pub(super) fn rust_use_item_end(
    tokens: &[String],
    use_index: usize,
) -> std::result::Result<usize, String> {
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    for (offset, token) in tokens[use_index + 1..].iter().enumerate() {
        match token.as_str() {
            "{" => brace_depth += 1,
            "}" => {
                brace_depth = brace_depth
                    .checked_sub(1)
                    .ok_or_else(|| "unbalanced brace in Rust use item".to_string())?
            }
            "[" => bracket_depth += 1,
            "]" => {
                bracket_depth = bracket_depth
                    .checked_sub(1)
                    .ok_or_else(|| "unbalanced bracket in Rust use item".to_string())?
            }
            "(" => paren_depth += 1,
            ")" => {
                paren_depth = paren_depth
                    .checked_sub(1)
                    .ok_or_else(|| "unbalanced parenthesis in Rust use item".to_string())?
            }
            ";" if brace_depth == 0 && bracket_depth == 0 && paren_depth == 0 => {
                return Ok(use_index + 1 + offset);
            }
            _ => {}
        }
    }
    Err("unterminated Rust use item while tracing Linux policy aliases".to_string())
}

pub(super) fn parse_rust_use_tree(
    tokens: &[String],
    cursor: &mut usize,
    prefix: &[String],
    imports: &mut Vec<RustUseImport>,
) -> std::result::Result<(), String> {
    if tokens.get(*cursor).is_some_and(|token| token == "{") {
        *cursor += 1;
        while !tokens.get(*cursor).is_some_and(|token| token == "}") {
            parse_rust_use_tree(tokens, cursor, prefix, imports)?;
            match tokens.get(*cursor).map(String::as_str) {
                Some(",") => *cursor += 1,
                Some("}") => {}
                Some(token) => {
                    return Err(format!("unsupported grouped use-tree token `{token}`"));
                }
                None => return Err("unterminated grouped Rust use tree".to_string()),
            }
        }
        *cursor += 1;
        return Ok(());
    }

    let mut path = prefix.to_vec();
    if tokens.get(*cursor).is_some_and(|token| token == "*") {
        *cursor += 1;
        imports.push(RustUseImport {
            path,
            alias: None,
            glob: true,
        });
        return Ok(());
    }

    loop {
        let Some(segment) = tokens.get(*cursor) else {
            return Err("Rust use tree ended before a path segment".to_string());
        };
        if !is_rust_identifier_token(segment) {
            return Err(format!("unsupported Rust use-tree path token `{segment}`"));
        }
        if segment != "self" || path.is_empty() {
            path.push(segment.clone());
        }
        *cursor += 1;
        if tokens.get(*cursor).is_some_and(|token| token == ":")
            && tokens.get(*cursor + 1).is_some_and(|token| token == ":")
        {
            *cursor += 2;
            if tokens.get(*cursor).is_some_and(|token| token == "{") {
                return parse_rust_use_tree(tokens, cursor, &path, imports);
            }
            if tokens.get(*cursor).is_some_and(|token| token == "*") {
                *cursor += 1;
                imports.push(RustUseImport {
                    path,
                    alias: None,
                    glob: true,
                });
                return Ok(());
            }
            continue;
        }
        break;
    }

    let alias = if tokens.get(*cursor).is_some_and(|token| token == "as") {
        *cursor += 1;
        let alias = tokens
            .get(*cursor)
            .ok_or_else(|| "Rust use alias is missing its identifier".to_string())?;
        if !is_rust_identifier_token(alias) {
            return Err(format!("Rust use alias `{alias}` is not an identifier"));
        }
        *cursor += 1;
        Some(alias.clone())
    } else {
        None
    };
    imports.push(RustUseImport {
        path,
        alias,
        glob: false,
    });
    Ok(())
}

pub(super) fn resolve_kernel_linux_policy_import_kind(
    path: &[String],
    aliases: &BTreeMap<String, KernelLinuxPolicyAliasKind>,
) -> Option<KernelLinuxPolicyAliasKind> {
    let (root_kind, consumed) = if path.first().is_some_and(|segment| segment == "crate") {
        (KernelLinuxPolicyAliasKind::CrateRoot, 1)
    } else if path
        .first()
        .is_some_and(|segment| matches!(segment.as_str(), "self" | "super"))
    {
        let consumed = path
            .iter()
            .take_while(|segment| matches!(segment.as_str(), "self" | "super"))
            .count();
        (KernelLinuxPolicyAliasKind::CrateRoot, consumed)
    } else {
        (aliases.get(path.first()?)?.clone(), 1)
    };
    let suffix = &path[consumed..];
    match root_kind {
        KernelLinuxPolicyAliasKind::CrateRoot => match suffix {
            [] => Some(KernelLinuxPolicyAliasKind::CrateRoot),
            [compat] if compat == "compat" => Some(KernelLinuxPolicyAliasKind::Compat),
            [compat, module] if compat == "compat" && module == "linux" => {
                Some(KernelLinuxPolicyAliasKind::Linux)
            }
            [compat, module] if compat == "compat" && module == "linux_bridge" => {
                Some(KernelLinuxPolicyAliasKind::LinuxBridge)
            }
            [compat, module, ..]
                if compat == "compat" && matches!(module.as_str(), "linux" | "linux_bridge") =>
            {
                Some(KernelLinuxPolicyAliasKind::Item)
            }
            _ => None,
        },
        KernelLinuxPolicyAliasKind::Compat => match suffix {
            [] => Some(KernelLinuxPolicyAliasKind::Compat),
            [module] if module == "linux" => Some(KernelLinuxPolicyAliasKind::Linux),
            [module] if module == "linux_bridge" => Some(KernelLinuxPolicyAliasKind::LinuxBridge),
            [module, ..] if matches!(module.as_str(), "linux" | "linux_bridge") => {
                Some(KernelLinuxPolicyAliasKind::Item)
            }
            _ => None,
        },
        KernelLinuxPolicyAliasKind::Linux | KernelLinuxPolicyAliasKind::LinuxBridge => {
            if suffix.is_empty() {
                Some(root_kind)
            } else {
                Some(KernelLinuxPolicyAliasKind::Item)
            }
        }
        KernelLinuxPolicyAliasKind::Item => suffix.is_empty().then_some(root_kind),
    }
}

pub(super) fn count_kernel_linux_policy_token_occurrences(
    tokens: &[String],
    imports: &KernelLinuxPolicyImportAnalysis,
) -> std::result::Result<usize, String> {
    let direct_linux = ["crate", ":", ":", "compat", ":", ":", "linux"];
    let direct_bridge = ["crate", ":", ":", "compat", ":", ":", "linux_bridge"];
    let mut count = 0usize;
    let mut cursor = 0usize;
    // collect_kernel_linux_policy_aliases emits disjoint source-ordered ranges.
    // Both cursors advance monotonically, including when a path consumes tokens.
    let mut ranges = imports.use_ranges.iter().copied().peekable();
    while cursor < tokens.len() {
        while ranges.peek().is_some_and(|&(_, end)| end <= cursor) {
            ranges.next();
        }
        if let Some(&(start, end)) = ranges.peek()
            && start <= cursor
        {
            cursor = end;
            continue;
        }
        let mut consumed = 0usize;
        for path in [&direct_bridge[..], &direct_linux[..]] {
            if path.iter().enumerate().all(|(offset, expected)| {
                tokens
                    .get(cursor + offset)
                    .is_some_and(|token| token.as_str() == *expected)
            }) {
                consumed = path.len();
                break;
            }
        }
        if consumed != 0 {
            count += 1;
            cursor += consumed;
            if tokens.get(cursor).is_some_and(|token| token == ":")
                && tokens.get(cursor + 1).is_some_and(|token| token == ":")
                && tokens
                    .get(cursor + 2)
                    .is_some_and(|token| is_rust_identifier_token(token))
            {
                cursor += 3;
            }
            continue;
        }

        if matches!(tokens[cursor].as_str(), "self" | "super") {
            let mut relative_cursor = cursor;
            while tokens
                .get(relative_cursor)
                .is_some_and(|token| matches!(token.as_str(), "self" | "super"))
                && tokens
                    .get(relative_cursor + 1)
                    .is_some_and(|token| token == ":")
                && tokens
                    .get(relative_cursor + 2)
                    .is_some_and(|token| token == ":")
            {
                relative_cursor += 3;
            }
            if tokens
                .get(relative_cursor)
                .is_some_and(|token| token == "compat")
                && tokens
                    .get(relative_cursor + 1)
                    .is_some_and(|token| token == ":")
                && tokens
                    .get(relative_cursor + 2)
                    .is_some_and(|token| token == ":")
                && tokens
                    .get(relative_cursor + 3)
                    .is_some_and(|token| matches!(token.as_str(), "linux" | "linux_bridge"))
            {
                return Err(format!(
                    "relative production Linux-policy path is forbidden outside compat at token {cursor}"
                ));
            }
        }

        let alias_match = imports.aliases.iter().find(|alias| {
            tokens[cursor] == alias.identifier
                && match alias.kind {
                    KernelLinuxPolicyAliasKind::CrateRoot => {
                        tokens.get(cursor + 1).is_some_and(|token| token == ":")
                            && tokens.get(cursor + 2).is_some_and(|token| token == ":")
                            && tokens
                                .get(cursor + 3)
                                .is_some_and(|token| token == "compat")
                            && tokens.get(cursor + 4).is_some_and(|token| token == ":")
                            && tokens.get(cursor + 5).is_some_and(|token| token == ":")
                            && tokens.get(cursor + 6).is_some_and(|token| {
                                matches!(token.as_str(), "linux" | "linux_bridge")
                            })
                    }
                    KernelLinuxPolicyAliasKind::Compat => {
                        tokens.get(cursor + 1).is_some_and(|token| token == ":")
                            && tokens.get(cursor + 2).is_some_and(|token| token == ":")
                            && tokens.get(cursor + 3).is_some_and(|token| {
                                matches!(token.as_str(), "linux" | "linux_bridge")
                            })
                    }
                    KernelLinuxPolicyAliasKind::Linux | KernelLinuxPolicyAliasKind::LinuxBridge => {
                        tokens.get(cursor + 1).is_some_and(|token| token == ":")
                            && tokens.get(cursor + 2).is_some_and(|token| token == ":")
                    }
                    KernelLinuxPolicyAliasKind::Item => true,
                }
        });
        if let Some(alias) = alias_match {
            return Err(format!(
                "production Linux-policy path through alias `{}` is forbidden outside compat",
                alias.identifier
            ));
        }

        if tokens[cursor] == "compat"
            && tokens.get(cursor + 1).is_some_and(|token| token == ":")
            && tokens.get(cursor + 2).is_some_and(|token| token == ":")
            && tokens
                .get(cursor + 3)
                .is_some_and(|token| matches!(token.as_str(), "linux" | "linux_bridge"))
        {
            return Err(format!(
                "unqualified production Linux-policy path is forbidden outside compat at token {cursor}"
            ));
        }

        if matches!(tokens[cursor].as_str(), "linux" | "linux_bridge")
            && tokens.get(cursor + 1).is_some_and(|token| token == ":")
            && tokens.get(cursor + 2).is_some_and(|token| token == ":")
        {
            return Err(format!(
                "bare production Linux-policy path is forbidden outside compat at token {cursor}"
            ));
        }

        if KERNEL_LINUX_POLICY_BACKFLOW_IDENTIFIERS
            .iter()
            .any(|identifier| tokens[cursor] == *identifier)
        {
            count += 1;
        }
        cursor += 1;
    }
    Ok(count)
}

pub(super) fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub(super) fn lexical_normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

pub(super) fn boundary_wiring_token_pattern_matches(
    tokens: &[String],
    start: usize,
    pattern: &[&str],
) -> bool {
    start
        .checked_add(pattern.len())
        .and_then(|end| tokens.get(start..end))
        .is_some_and(|candidate| {
            candidate
                .iter()
                .map(String::as_str)
                .eq(pattern.iter().copied())
        })
}

pub(super) fn boundary_wiring_has_direct_statement_boundary(
    tokens: &[String],
    depths: &[RustLexicalDepthV1],
    start: usize,
    body_open: usize,
    direct_body_depth: RustLexicalDepthV1,
) -> bool {
    let Some(previous) = start.checked_sub(1) else {
        return false;
    };
    match tokens.get(previous).map(String::as_str) {
        Some("{") => previous == body_open,
        Some(";") => depths
            .get(previous)
            .is_some_and(|depth| *depth == direct_body_depth),
        _ => false,
    }
}

pub(super) fn boundary_wiring_let_pattern_binds(
    tokens: &[String],
    depths: &[RustLexicalDepthV1],
    let_index: usize,
    body_close: usize,
    binding: &str,
) -> bool {
    let Some(binding_depth) = depths.get(let_index).copied() else {
        return false;
    };
    for index in let_index + 1..body_close {
        if depths
            .get(index)
            .is_some_and(|depth| *depth == binding_depth)
            && matches!(tokens[index].as_str(), "=" | ";")
        {
            return false;
        }
        if tokens[index] == binding {
            return true;
        }
    }
    false
}

pub(super) fn boundary_wiring_let_statement_contains_mut_failures(
    tokens: &[String],
    depths: &[RustLexicalDepthV1],
    let_index: usize,
    body_close: usize,
) -> bool {
    let Some(statement_depth) = depths.get(let_index).copied() else {
        return false;
    };
    let Some(statement_end) = (let_index + 1..body_close).find(|index| {
        tokens[*index] == ";"
            && depths
                .get(*index)
                .is_some_and(|depth| *depth == statement_depth)
    }) else {
        return false;
    };
    (let_index + 1..statement_end).any(|index| {
        boundary_wiring_token_pattern_matches(tokens, index, &["&", "mut", "failures"])
    })
}

pub(super) fn boundary_wiring_forbidden_consumer_contains_mut_failures(
    tokens: &[String],
    depths: &[RustLexicalDepthV1],
    consumer_index: usize,
    body_close: usize,
) -> bool {
    let open = consumer_index + 1;
    if tokens.get(open).is_none_or(|token| token != "(") {
        return false;
    }
    let Some(call_depth) = depths.get(open).copied() else {
        return false;
    };
    let Some(close) = (open + 1..body_close).find(|index| {
        tokens[*index] == ")" && depths.get(*index).is_some_and(|depth| *depth == call_depth)
    }) else {
        return false;
    };
    (open + 1..close).any(|index| {
        boundary_wiring_token_pattern_matches(tokens, index, &["&", "mut", "failures"])
    })
}

pub(super) fn boundary_wiring_assignment_lhs_contains_failures(
    tokens: &[String],
    equals_index: usize,
    body_open: usize,
) -> bool {
    if tokens
        .get(equals_index.saturating_sub(1))
        .is_some_and(|token| matches!(token.as_str(), "=" | "!" | "<" | ">"))
        || tokens
            .get(equals_index + 1)
            .is_some_and(|token| matches!(token.as_str(), "=" | ">"))
    {
        return false;
    }
    let statement_start = (body_open + 1..equals_index)
        .rfind(|index| matches!(tokens[*index].as_str(), ";" | "{" | "}"))
        .map_or(body_open + 1, |index| index + 1);
    let lhs = &tokens[statement_start..equals_index];
    !lhs.iter().any(|token| token == "let") && lhs.iter().any(|token| token == "failures")
}

pub(super) fn collect_boundary_wiring_report_delegation_issues(source: &str) -> Vec<String> {
    // Compare each complete lexical item, never a global substring. Strings and
    // comments cannot supply calls, failure propagation or report aggregation.
    const EXPECTED_WRAPPER: &str = r#"pub fn check_boundary_policy() -> Result<()> {
        let report = evaluate_boundary_policy_v1(&NativeBoundaryPolicyProbesV1)?;
        if !report.passed() { bail!("", report.failures.join("")); }
        println!("", report.passed_checks, report.total_checks, BOUNDARY_POLICY_DIR);
        Ok(())
    }"#;
    const EXPECTED_REPORT_IMPL: &str = r#"impl BoundaryPolicyCheckReportV1 {
        fn from_observations(passed_checks: usize, failures: Vec<String>) -> Result<Self> {
            let total_checks = passed_checks.checked_add(failures.len()).context("")?;
            Ok(Self { passed_checks, total_checks, failures, })
        }
        pub fn passed(&self) -> bool { self.total_checks != 0 && self.passed_checks == self.total_checks && self.failures.is_empty() }
    }"#;
    let syntax = rust_code_without_comments_and_strings(source);
    let tokens = rust_lexical_tokens(&syntax);
    let depths = rust_lexical_depths(&tokens);
    let root_depth = RustLexicalDepthV1::default();
    let mut issues = Vec::new();
    for (signature, expected, label) in [
        (
            vec!["pub", "fn", "check_boundary_policy"],
            EXPECTED_WRAPPER,
            "wrapper delegation and failure propagation",
        ),
        (
            vec!["impl", "BoundaryPolicyCheckReportV1"],
            EXPECTED_REPORT_IMPL,
            "typed report aggregation and failure preservation",
        ),
    ] {
        let starts = (0..tokens.len())
            .filter(|index| {
                boundary_wiring_token_pattern_matches(&tokens, *index, &signature)
                    && depths.get(*index) == Some(&root_depth)
            })
            .collect::<Vec<_>>();
        let actual = (starts.len() == 1).then(|| starts[0]).and_then(|start| {
            let open = (start + signature.len()..tokens.len())
                .find(|index| tokens[*index] == "{" && depths.get(*index) == Some(&root_depth))?;
            let close = (open + 1..tokens.len())
                .find(|index| tokens[*index] == "}" && depths.get(*index) == Some(&root_depth))?;
            Some(&tokens[start..=close])
        });
        let expected = rust_lexical_tokens(&rust_code_without_comments_and_strings(expected));
        if actual.is_none_or(|item| item != expected) {
            issues.push(format!("boundary wiring requires canonical {label}"));
        }
    }
    issues
}

pub(super) fn collect_boundary_wiring_development_issues(source: &str) -> Vec<String> {
    let syntax = rust_code_without_comments_and_strings(source);
    let tokens = rust_lexical_tokens(&syntax);
    let depths = rust_lexical_depths(&tokens);
    let root_depth = RustLexicalDepthV1::default();
    let definitions = (0..tokens.len().saturating_sub(1))
        .filter(|index| {
            tokens[*index] == "fn"
                && tokens
                    .get(*index + 1)
                    .is_some_and(|token| token == "evaluate_boundary_policy_v1")
                && depths.get(*index).is_some_and(|depth| *depth == root_depth)
        })
        .collect::<Vec<_>>();
    if definitions.len() != 1 {
        return vec![format!(
            "boundary wiring requires exactly one top-level evaluate_boundary_policy_v1 definition: observed={}",
            definitions.len()
        )];
    }

    let definition = definitions[0];
    let Some(body_open) = (definition + 2..tokens.len()).find(|index| {
        tokens[*index] == "{" && depths.get(*index).is_some_and(|depth| *depth == root_depth)
    }) else {
        return vec!["evaluate_boundary_policy_v1 body opening brace is missing".to_string()];
    };
    let Some(body_close) = (body_open + 1..tokens.len()).find(|index| {
        tokens[*index] == "}" && depths.get(*index).is_some_and(|depth| *depth == root_depth)
    }) else {
        return vec!["evaluate_boundary_policy_v1 body closing brace is missing".to_string()];
    };
    let direct_body_depth = RustLexicalDepthV1 {
        brace: root_depth.brace + 1,
        ..root_depth
    };

    let mut issues = collect_boundary_wiring_report_delegation_issues(source);
    let total_checks_anchors = (body_open + 1..body_close)
        .filter(|index| {
            boundary_wiring_token_pattern_matches(
                &tokens,
                *index,
                BOUNDARY_WIRING_TOTAL_CHECKS_TOKENS,
            ) && depths
                .get(*index)
                .is_some_and(|depth| *depth == direct_body_depth)
                && boundary_wiring_has_direct_statement_boundary(
                    &tokens,
                    &depths,
                    *index,
                    body_open,
                    direct_body_depth,
                )
        })
        .collect::<Vec<_>>();
    if total_checks_anchors.len() != 1 {
        issues.push(format!(
            "evaluate_boundary_policy_v1 must have exactly one canonical total-checks anchor: observed={}",
            total_checks_anchors.len()
        ));
    }
    let total_checks_anchor = total_checks_anchors.first().copied();
    let terminal_verdicts = (body_open + 1..body_close)
        .filter(|index| {
            boundary_wiring_token_pattern_matches(
                &tokens,
                *index,
                BOUNDARY_WIRING_TERMINAL_VERDICT_TOKENS,
            ) && depths
                .get(*index)
                .is_some_and(|depth| *depth == direct_body_depth)
                && boundary_wiring_has_direct_statement_boundary(
                    &tokens,
                    &depths,
                    *index,
                    body_open,
                    direct_body_depth,
                )
        })
        .collect::<Vec<_>>();
    if terminal_verdicts.len() != 1 {
        issues.push(format!(
            "evaluate_boundary_policy_v1 must have exactly one canonical terminal verdict anchor: observed={}",
            terminal_verdicts.len()
        ));
    }
    let terminal_verdict = terminal_verdicts.first().copied();
    if terminal_verdict.is_some_and(|terminal| {
        terminal + BOUNDARY_WIRING_TERMINAL_VERDICT_TOKENS.len() != body_close
    }) {
        issues.push(
            "evaluate_boundary_policy_v1 must return its canonical report as its final body item"
                .to_string(),
        );
    }
    if !matches!(
        (total_checks_anchor, terminal_verdict),
        (Some(total_checks), Some(terminal))
            if total_checks + BOUNDARY_WIRING_TOTAL_CHECKS_TOKENS.len() == terminal
    ) {
        issues.push(
            "evaluate_boundary_policy_v1 total-checks anchor must directly precede its terminal verdict"
                .to_string(),
        );
    }
    let explicit_return_count = (body_open + 1..body_close)
        .filter(|index| tokens[*index] == "return")
        .count();
    if explicit_return_count != 0 {
        issues.push(format!(
            "evaluate_boundary_policy_v1 must not contain an explicit return before its terminal verdict: observed={explicit_return_count}"
        ));
    }
    for index in body_open + 1..body_close {
        if tokens[index] == "failures"
            && tokens.get(index + 1).is_some_and(|token| token == ".")
            && let Some(method) = tokens.get(index + 2)
            && !BOUNDARY_WIRING_ALLOWED_FAILURE_METHODS.contains(&method.as_str())
        {
            issues.push(format!(
                "evaluate_boundary_policy_v1 contains forbidden failure accumulator mutation: failures.{method}"
            ));
        }
        if tokens[index] == "="
            && boundary_wiring_assignment_lhs_contains_failures(&tokens, index, body_open)
        {
            issues.push(
                "evaluate_boundary_policy_v1 contains forbidden failure accumulator LHS assignment"
                    .to_string(),
            );
        }
        if tokens[index] == "let"
            && boundary_wiring_let_statement_contains_mut_failures(
                &tokens, &depths, index, body_close,
            )
        {
            issues.push(
                "evaluate_boundary_policy_v1 contains forbidden failure accumulator mutable alias"
                    .to_string(),
            );
        }
        if BOUNDARY_WIRING_FORBIDDEN_FAILURE_CONSUMERS.contains(&tokens[index].as_str())
            && boundary_wiring_forbidden_consumer_contains_mut_failures(
                &tokens, &depths, index, body_close,
            )
        {
            issues.push(format!(
                "evaluate_boundary_policy_v1 contains forbidden failure accumulator consumer: {}",
                tokens[index]
            ));
        }
    }
    for binding in ["failures", "pass_count"] {
        let declarations = (body_open + 1..body_close)
            .filter(|index| {
                tokens[*index] == "let"
                    && boundary_wiring_let_pattern_binds(
                        &tokens, &depths, *index, body_close, binding,
                    )
            })
            .collect::<Vec<_>>();
        let direct_declarations = declarations
            .iter()
            .filter(|index| {
                depths
                    .get(**index)
                    .is_some_and(|depth| *depth == direct_body_depth)
            })
            .count();
        if declarations.len() != 1 || direct_declarations != 1 {
            issues.push(format!(
                "evaluate_boundary_policy_v1 must bind {binding} exactly once at direct body depth: total_bindings={} direct_bindings={direct_declarations}",
                declarations.len()
            ));
        }
    }
    for statement in BOUNDARY_WIRING_DEVELOPMENT_REQUIRED_CHECKS {
        let (required, _) = statement.split_once('(').expect("required check statement");
        let call = rust_lexical_tokens(statement);
        let exact_tokens = call.iter().map(String::as_str).collect::<Vec<_>>();
        let open = exact_tokens.iter().position(|token| *token == "(").unwrap();
        let named_calls = (body_open + 1..body_close)
            .filter(|index| {
                boundary_wiring_token_pattern_matches(&tokens, *index, &exact_tokens[..=open])
            })
            .collect::<Vec<_>>();
        let direct_named_calls = named_calls
            .iter()
            .filter(|index| {
                depths
                    .get(**index)
                    .is_some_and(|depth| *depth == direct_body_depth)
            })
            .count();
        let exact_calls = (body_open + 1..body_close)
            .filter(|index| {
                boundary_wiring_token_pattern_matches(&tokens, *index, &exact_tokens)
                    && boundary_wiring_has_direct_statement_boundary(
                        &tokens,
                        &depths,
                        *index,
                        body_open,
                        direct_body_depth,
                    )
            })
            .collect::<Vec<_>>();
        let direct_exact_calls = exact_calls
            .iter()
            .filter(|index| {
                depths
                    .get(**index)
                    .is_some_and(|depth| *depth == direct_body_depth)
            })
            .count();
        let calls_precede_terminal_verdict = matches!(
            (total_checks_anchor, terminal_verdict),
            (Some(total_checks), Some(terminal))
                if exact_calls
                    .iter()
                    .all(|call| *call < total_checks && *call < terminal)
        );
        if named_calls.len() != 1
            || direct_named_calls != 1
            || exact_calls.len() != 1
            || direct_exact_calls != 1
            || !calls_precede_terminal_verdict
        {
            issues.push(format!(
                "evaluate_boundary_policy_v1 must call {required} with the canonical arguments and terminator exactly once at direct body depth before the terminal verdict: named_calls={} direct_named_calls={direct_named_calls} exact_calls={} direct_exact_calls={direct_exact_calls} precedes_terminal_verdict={calls_precede_terminal_verdict}",
                named_calls.len(),
                exact_calls.len()
            ));
        }
    }
    issues
}

pub(crate) fn check_boundary_wiring_development() -> Result<()> {
    const SOURCE_PATH: &str = "xtask/src/cmd/boundary_policy.rs";
    let source =
        fs::read_to_string(SOURCE_PATH).with_context(|| format!("failed to read {SOURCE_PATH}"))?;
    let issues = collect_boundary_wiring_development_issues(&source);
    if !issues.is_empty() {
        bail!(
            "boundary wiring development gate failed:\n{}",
            issues.join("\n")
        );
    }
    println!(
        "boundary wiring development gate passed: {} direct checks",
        BOUNDARY_WIRING_DEVELOPMENT_REQUIRED_CHECKS.len()
    );
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum CfgBooleanExpression {
    Test,
    Atom(String),
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
}

pub(super) const MAX_CFG_BOOLEAN_ATOMS: usize = 20;

pub(super) const MAX_CFG_BOOLEAN_NODES: usize = 256;

pub(super) const MAX_CFG_BOOLEAN_DEPTH: usize = 32;

impl CfgBooleanExpression {
    pub(super) fn collect_atoms(&self, atoms: &mut BTreeSet<String>) {
        match self {
            Self::Test => {}
            Self::Atom(atom) => {
                atoms.insert(atom.clone());
            }
            Self::All(values) | Self::Any(values) => {
                for value in values {
                    value.collect_atoms(atoms);
                }
            }
            Self::Not(value) => value.collect_atoms(atoms),
        }
    }

    pub(super) fn evaluate_partial(&self, assignment: &BTreeMap<String, bool>) -> Option<bool> {
        match self {
            Self::Test => Some(false),
            Self::Atom(atom) => assignment.get(atom).copied(),
            Self::All(values) => {
                let mut unresolved = false;
                for value in values {
                    match value.evaluate_partial(assignment) {
                        Some(false) => return Some(false),
                        Some(true) => {}
                        None => unresolved = true,
                    }
                }
                (!unresolved).then_some(true)
            }
            Self::Any(values) => {
                let mut unresolved = false;
                for value in values {
                    match value.evaluate_partial(assignment) {
                        Some(true) => return Some(true),
                        Some(false) => {}
                        None => unresolved = true,
                    }
                }
                (!unresolved).then_some(false)
            }
            Self::Not(value) => value.evaluate_partial(assignment).map(|value| !value),
        }
    }
}

pub(super) fn cfg_expression_can_be_true_without_test(
    expression: &CfgBooleanExpression,
) -> std::result::Result<bool, String> {
    fn search(
        expression: &CfgBooleanExpression,
        atoms: &[String],
        cursor: usize,
        assignment: &mut BTreeMap<String, bool>,
    ) -> bool {
        match expression.evaluate_partial(assignment) {
            Some(value) => return value,
            None if cursor == atoms.len() => return false,
            None => {}
        }
        let atom = &atoms[cursor];
        assignment.insert(atom.clone(), false);
        if search(expression, atoms, cursor + 1, assignment) {
            assignment.remove(atom);
            return true;
        }
        assignment.insert(atom.clone(), true);
        let result = search(expression, atoms, cursor + 1, assignment);
        assignment.remove(atom);
        result
    }

    validate_cfg_expression_complexity(expression)?;
    let mut atoms = BTreeSet::new();
    expression.collect_atoms(&mut atoms);
    if atoms.len() > MAX_CFG_BOOLEAN_ATOMS {
        return Err(format!(
            "cfg expression has {} unique atoms; bounded exact limit is {}",
            atoms.len(),
            MAX_CFG_BOOLEAN_ATOMS
        ));
    }
    Ok(search(
        expression,
        &atoms.into_iter().collect::<Vec<_>>(),
        0,
        &mut BTreeMap::new(),
    ))
}

pub(super) fn validate_cfg_expression_complexity(
    expression: &CfgBooleanExpression,
) -> std::result::Result<(usize, usize), String> {
    let mut nodes = 0usize;
    let mut maximum_depth = 0usize;
    let mut pending = vec![(expression, 1usize)];
    while let Some((expression, depth)) = pending.pop() {
        nodes += 1;
        maximum_depth = maximum_depth.max(depth);
        if nodes > MAX_CFG_BOOLEAN_NODES {
            return Err(format!(
                "cfg expression has more than {MAX_CFG_BOOLEAN_NODES} AST nodes"
            ));
        }
        if depth > MAX_CFG_BOOLEAN_DEPTH {
            return Err(format!(
                "cfg expression exceeds AST depth {MAX_CFG_BOOLEAN_DEPTH}"
            ));
        }
        match expression {
            CfgBooleanExpression::Test | CfgBooleanExpression::Atom(_) => {}
            CfgBooleanExpression::All(values) | CfgBooleanExpression::Any(values) => {
                pending.extend(values.iter().map(|value| (value, depth + 1)));
            }
            CfgBooleanExpression::Not(value) => pending.push((value, depth + 1)),
        }
    }
    Ok((nodes, maximum_depth))
}

pub(super) fn cfg_lexical_tokens(source: &str) -> std::result::Result<Vec<String>, String> {
    let characters = source.chars().collect::<Vec<_>>();
    let mut tokens = Vec::new();
    let mut cursor = 0usize;
    while cursor < characters.len() {
        let character = characters[cursor];
        if character.is_whitespace() {
            cursor += 1;
            continue;
        }
        if character.is_ascii_alphabetic() || character == '_' {
            let start = cursor;
            cursor += 1;
            while characters
                .get(cursor)
                .is_some_and(|character| character.is_ascii_alphanumeric() || *character == '_')
            {
                cursor += 1;
            }
            tokens.push(characters[start..cursor].iter().collect());
            continue;
        }
        if character == '"' {
            let start = cursor;
            cursor += 1;
            let mut escaped = false;
            let mut closed = false;
            while let Some(inner) = characters.get(cursor).copied() {
                cursor += 1;
                if escaped {
                    escaped = false;
                } else if inner == '\\' {
                    escaped = true;
                } else if inner == '"' {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return Err("unterminated string literal in cfg attribute".to_string());
            }
            tokens.push(characters[start..cursor].iter().collect());
            continue;
        }
        if matches!(character, '#' | '!' | '[' | ']' | '(' | ')' | ',' | '=') {
            tokens.push(character.to_string());
            cursor += 1;
            continue;
        }
        return Err(format!(
            "unsupported character `{character}` in cfg attribute"
        ));
    }
    Ok(tokens)
}

pub(super) struct CfgExpressionParser<'a> {
    pub(super) tokens: &'a [String],
    pub(super) cursor: usize,
    pub(super) nodes: usize,
}

impl CfgExpressionParser<'_> {
    pub(super) fn parse_expression(&mut self) -> std::result::Result<CfgBooleanExpression, String> {
        self.parse_expression_at_depth(1)
    }

    pub(super) fn parse_expression_at_depth(
        &mut self,
        depth: usize,
    ) -> std::result::Result<CfgBooleanExpression, String> {
        if depth > MAX_CFG_BOOLEAN_DEPTH {
            return Err(format!(
                "cfg parser exceeds AST depth {MAX_CFG_BOOLEAN_DEPTH}"
            ));
        }
        self.nodes += 1;
        if self.nodes > MAX_CFG_BOOLEAN_NODES {
            return Err(format!(
                "cfg parser has more than {MAX_CFG_BOOLEAN_NODES} AST nodes"
            ));
        }
        let Some(name) = self.tokens.get(self.cursor).map(String::as_str) else {
            return Err("cfg expression ended before an atom".to_string());
        };
        self.cursor += 1;
        if matches!(name, "all" | "any" | "not")
            && self
                .tokens
                .get(self.cursor)
                .is_some_and(|token| token == "(")
        {
            self.cursor += 1;
            let mut values = Vec::new();
            while !self
                .tokens
                .get(self.cursor)
                .is_some_and(|token| token == ")")
            {
                values.push(self.parse_expression_at_depth(depth + 1)?);
                match self.tokens.get(self.cursor).map(String::as_str) {
                    Some(",") => self.cursor += 1,
                    Some(")") => {}
                    Some(token) => {
                        return Err(format!(
                            "unsupported cfg token `{token}` after nested expression"
                        ));
                    }
                    None => return Err("unterminated nested cfg expression".to_string()),
                }
            }
            self.cursor += 1;
            return match name {
                "all" => Ok(CfgBooleanExpression::All(values)),
                "any" => Ok(CfgBooleanExpression::Any(values)),
                "not" if values.len() == 1 => {
                    Ok(CfgBooleanExpression::Not(Box::new(values.remove(0))))
                }
                "not" => Err("cfg not(...) must contain exactly one expression".to_string()),
                _ => unreachable!("known cfg combinator"),
            };
        }
        if self
            .tokens
            .get(self.cursor)
            .is_some_and(|token| token == "(")
        {
            return Err(format!("unsupported cfg predicate function `{name}(...)`"));
        }
        if self
            .tokens
            .get(self.cursor)
            .is_some_and(|token| token == "=")
        {
            self.cursor += 1;
            let value = self
                .tokens
                .get(self.cursor)
                .filter(|token| !matches!(token.as_str(), "," | ")"))
                .ok_or_else(|| format!("cfg key `{name}` is missing its value"))?;
            self.cursor += 1;
            return Ok(CfgBooleanExpression::Atom(format!("{name}={value}")));
        }
        Ok(if name == "test" {
            CfgBooleanExpression::Test
        } else {
            CfgBooleanExpression::Atom(name.to_string())
        })
    }
}

pub(super) fn cfg_attribute_expression(
    attribute: &str,
) -> std::result::Result<Option<CfgBooleanExpression>, String> {
    let lexical_prefix = rust_lexical_tokens(attribute);
    let is_inner = lexical_prefix.starts_with(&["#".to_string(), "!".to_string(), "[".to_string()]);
    let is_outer = lexical_prefix.starts_with(&["#".to_string(), "[".to_string()]);
    let name_index = if is_inner {
        3
    } else if is_outer {
        2
    } else {
        return Ok(None);
    };
    let Some(attribute_name) = lexical_prefix.get(name_index).map(String::as_str) else {
        return Ok(None);
    };
    if !matches!(attribute_name, "cfg" | "cfg_attr") {
        return Ok(None);
    }

    let tokens = cfg_lexical_tokens(attribute)?;
    if tokens.get(name_index).map(String::as_str) != Some(attribute_name)
        || !tokens.get(name_index + 1).is_some_and(|token| token == "(")
    {
        return Err(format!("malformed cfg attribute tokens: {tokens:?}"));
    }
    let expression_start = name_index + 2;
    let mut parser = CfgExpressionParser {
        tokens: &tokens,
        cursor: expression_start,
        nodes: 0,
    };
    let predicate = parser.parse_expression()?;

    let expression = if attribute_name == "cfg" {
        predicate
    } else {
        if !tokens.get(parser.cursor).is_some_and(|token| token == ",") {
            return Err("cfg_attr requires a predicate and at least one attribute".to_string());
        }
        parser.cursor += 1;
        let mut gating_expressions = Vec::new();
        loop {
            if tokens.get(parser.cursor).is_some_and(|token| token == ")") {
                break;
            }
            let Some(payload_name) = tokens.get(parser.cursor).map(String::as_str) else {
                return Err("unterminated cfg_attr payload".to_string());
            };
            if payload_name == "cfg_attr" {
                return Err("nested cfg_attr gating is unsupported".to_string());
            }
            if payload_name == "cfg" {
                if !tokens
                    .get(parser.cursor + 1)
                    .is_some_and(|token| token == "(")
                {
                    return Err("cfg_attr cfg payload is missing `(`".to_string());
                }
                parser.cursor += 2;
                let payload = parser.parse_expression()?;
                if !tokens.get(parser.cursor).is_some_and(|token| token == ")") {
                    return Err("cfg_attr cfg payload has trailing or ambiguous tokens".to_string());
                }
                gating_expressions.push(payload);
                parser.cursor += 1;
            } else {
                let payload_start = parser.cursor;
                let mut depth = 0usize;
                while let Some(token) = tokens.get(parser.cursor).map(String::as_str) {
                    if matches!(token, "cfg" | "cfg_attr") {
                        return Err(format!(
                            "nested `{token}` inside non-gating cfg_attr payload is ambiguous"
                        ));
                    }
                    match token {
                        "(" => depth += 1,
                        ")" if depth == 0 => break,
                        ")" => depth -= 1,
                        "," if depth == 0 => break,
                        _ => {}
                    }
                    parser.cursor += 1;
                }
                if parser.cursor == payload_start || depth != 0 {
                    return Err("malformed non-gating cfg_attr payload".to_string());
                }
            }
            match tokens.get(parser.cursor).map(String::as_str) {
                Some(",") => parser.cursor += 1,
                Some(")") => {}
                Some(token) => {
                    return Err(format!("unsupported cfg_attr payload separator `{token}`"));
                }
                None => return Err("unterminated cfg_attr payload".to_string()),
            }
        }
        if gating_expressions.is_empty() {
            if tokens.get(parser.cursor).is_some_and(|token| token == ")")
                && tokens
                    .get(parser.cursor + 1)
                    .is_some_and(|token| token == "]")
                && parser.cursor + 2 == tokens.len()
            {
                return Ok(None);
            }
            return Err(format!(
                "unsupported or trailing non-gating cfg_attr tokens: {tokens:?}"
            ));
        }
        CfgBooleanExpression::Any(vec![
            CfgBooleanExpression::Not(Box::new(predicate)),
            CfgBooleanExpression::All(gating_expressions),
        ])
    };

    if !tokens.get(parser.cursor).is_some_and(|token| token == ")")
        || !tokens
            .get(parser.cursor + 1)
            .is_some_and(|token| token == "]")
        || parser.cursor + 2 != tokens.len()
    {
        return Err(format!(
            "unsupported or trailing cfg attribute tokens: {tokens:?}"
        ));
    }
    Ok(Some(expression))
}

pub(super) fn cfg_conjunction_is_test_necessary(
    expressions: &[CfgBooleanExpression],
) -> std::result::Result<bool, String> {
    let mut aggregate_nodes = 1usize;
    for expression in expressions {
        let (nodes, depth) = validate_cfg_expression_complexity(expression)?;
        aggregate_nodes = aggregate_nodes.saturating_add(nodes);
        if aggregate_nodes > MAX_CFG_BOOLEAN_NODES {
            return Err(format!(
                "cfg conjunction has more than {MAX_CFG_BOOLEAN_NODES} AST nodes"
            ));
        }
        if depth + 1 > MAX_CFG_BOOLEAN_DEPTH {
            return Err(format!(
                "cfg conjunction exceeds AST depth {MAX_CFG_BOOLEAN_DEPTH}"
            ));
        }
    }
    Ok(!cfg_expression_can_be_true_without_test(
        &CfgBooleanExpression::All(expressions.to_vec()),
    )?)
}

pub(super) fn matching_square_bracket_end(
    bytes: &[u8],
    hash_start: usize,
) -> std::result::Result<usize, String> {
    if bytes.get(hash_start) != Some(&b'#') {
        return Err("Rust attribute does not start with `#`".to_string());
    }
    let bracket_offset = if bytes.get(hash_start + 1) == Some(&b'[') {
        1
    } else if bytes.get(hash_start + 1) == Some(&b'!') && bytes.get(hash_start + 2) == Some(&b'[') {
        2
    } else {
        return Err("Rust attribute does not start with `#[` or `#![`.".to_string());
    };
    let mut depth = 1usize;
    let mut cursor = hash_start + bracket_offset + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(cursor + 1);
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    Err("unterminated Rust attribute".to_string())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CfgAttachedItemBoundary {
    Semicolon,
    BracedOrSemicolon,
    Flexible,
}

pub(super) fn cfg_attached_item_boundary(source: &str) -> CfgAttachedItemBoundary {
    // `source` runs from the item to the end of the file, and only the item's
    // leading tokens decide: lex those on demand, not the rest of the file
    // once per cfg-gated item (#195).
    let mut tokens = LazyRustLexicalTokens::new(source);
    let mut cursor = 0usize;
    if tokens.get(cursor) == Some("pub") {
        cursor += 1;
        if tokens.get(cursor) == Some("(") {
            let mut depth = 1usize;
            cursor += 1;
            while depth != 0 {
                match tokens.get(cursor) {
                    Some("(") => depth += 1,
                    Some(")") => depth -= 1,
                    Some(_) => {}
                    None => break,
                }
                cursor += 1;
            }
        }
    }
    while matches!(tokens.get(cursor), Some("unsafe" | "async" | "default")) {
        cursor += 1;
    }
    if tokens.get(cursor) == Some("const") {
        let mut lookahead = cursor + 1;
        while matches!(tokens.get(lookahead), Some("unsafe" | "async")) {
            lookahead += 1;
        }
        if tokens.get(lookahead) == Some("fn") {
            return CfgAttachedItemBoundary::BracedOrSemicolon;
        }
    }
    match tokens.get(cursor) {
        Some("const" | "static" | "type" | "use" | "let") => CfgAttachedItemBoundary::Semicolon,
        Some(
            "fn" | "mod" | "impl" | "trait" | "struct" | "enum" | "union" | "extern" | "macro"
            | "macro_rules",
        ) => CfgAttachedItemBoundary::BracedOrSemicolon,
        _ => CfgAttachedItemBoundary::Flexible,
    }
}

pub(super) fn cfg_attached_item_end(
    source: &str,
    bytes: &[u8],
    mut cursor: usize,
) -> std::result::Result<usize, String> {
    let boundary = cfg_attached_item_boundary(&source[cursor..]);
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'{' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                brace_depth = 1;
                cursor += 1;
                while cursor < bytes.len() && brace_depth != 0 {
                    match bytes[cursor] {
                        b'{' => brace_depth += 1,
                        b'}' => brace_depth -= 1,
                        _ => {}
                    }
                    cursor += 1;
                }
                if brace_depth != 0 {
                    return Err("unterminated cfg-gated braced Rust item".to_string());
                }
                if boundary != CfgAttachedItemBoundary::Semicolon {
                    if bytes
                        .get(cursor)
                        .is_some_and(|byte| matches!(*byte, b';' | b','))
                    {
                        cursor += 1;
                    }
                    return Ok(cursor);
                }
                continue;
            }
            b';' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                return Ok(cursor + 1);
            }
            b',' if boundary == CfgAttachedItemBoundary::Flexible
                && paren_depth == 0
                && bracket_depth == 0
                && brace_depth == 0 =>
            {
                return Ok(cursor + 1);
            }
            _ => {}
        }
        cursor += 1;
    }
    Err("unterminated cfg-gated Rust item".to_string())
}

pub(super) fn rust_code_without_test_necessary_cfg_items(
    source: &str,
) -> std::result::Result<String, String> {
    let code = rust_code_without_comments_and_strings(source);
    let bytes = code.as_bytes();
    let mut output = rust_code_without_comments_preserving_literals(source).into_bytes();
    let mut cursor = 0usize;
    while bytes
        .get(cursor)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        cursor += 1;
    }
    let mut file_cfg_expressions = Vec::new();
    while bytes.get(cursor) == Some(&b'#') && bytes.get(cursor + 1) == Some(&b'!') {
        let attribute_end = matching_square_bracket_end(bytes, cursor)?;
        let attribute = &source[cursor..attribute_end];
        if let Some(expression) = cfg_attribute_expression(attribute)? {
            file_cfg_expressions.push(expression);
        }
        cursor = attribute_end;
        while bytes
            .get(cursor)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            cursor += 1;
        }
    }
    if !file_cfg_expressions.is_empty() && cfg_conjunction_is_test_necessary(&file_cfg_expressions)?
    {
        for byte in &mut output {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        return String::from_utf8(output)
            .map_err(|error| format!("cfg projection lost UTF-8: {error}"));
    }
    while cursor + 1 < bytes.len() {
        if bytes[cursor] == b'#' && bytes[cursor + 1] == b'!' {
            return Err("non-file-level inner cfg attribute is unsupported".to_string());
        }
        if bytes[cursor] != b'#' || bytes[cursor + 1] != b'[' {
            cursor += 1;
            continue;
        }
        let item_start = cursor;
        let mut item_cursor = cursor;
        let mut item_cfg_expressions = file_cfg_expressions.clone();
        let mut has_item_cfg = false;
        let mut has_builtin_test = false;
        loop {
            while bytes
                .get(item_cursor)
                .is_some_and(|byte| byte.is_ascii_whitespace())
            {
                item_cursor += 1;
            }
            if bytes.get(item_cursor) == Some(&b'#') && bytes.get(item_cursor + 1) == Some(&b'[') {
                let attribute_end = matching_square_bracket_end(bytes, item_cursor)?;
                if normalize_rust_source(&code[item_cursor..attribute_end]) == "#[test]" {
                    has_builtin_test = true;
                }
                if let Some(expression) =
                    cfg_attribute_expression(&source[item_cursor..attribute_end])?
                {
                    item_cfg_expressions.push(expression);
                    has_item_cfg = true;
                }
                item_cursor = attribute_end;
                continue;
            }
            break;
        }
        if !has_item_cfg && !has_builtin_test {
            cursor = item_cursor;
            continue;
        }
        if !has_builtin_test && !cfg_conjunction_is_test_necessary(&item_cfg_expressions)? {
            cursor = item_cursor;
            continue;
        }
        let item_end = cfg_attached_item_end(&code, bytes, item_cursor)?;
        if has_builtin_test
            && rust_top_level_named_items(&code[item_cursor..item_end], "fn").len() != 1
        {
            return Err("built-in test attribute must annotate exactly one function".to_string());
        }
        for byte in &mut output[item_start..item_end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        cursor = item_end;
    }
    String::from_utf8(output).map_err(|error| format!("cfg projection lost UTF-8: {error}"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct RustLexicalDepthV1 {
    pub(super) paren: usize,
    pub(super) bracket: usize,
    pub(super) brace: usize,
}

pub(super) fn rust_lexical_depths(tokens: &[String]) -> Vec<RustLexicalDepthV1> {
    let mut depth = RustLexicalDepthV1::default();
    let mut depths = Vec::with_capacity(tokens.len());
    for token in tokens {
        match token.as_str() {
            ")" => depth.paren = depth.paren.saturating_sub(1),
            "]" => depth.bracket = depth.bracket.saturating_sub(1),
            "}" => depth.brace = depth.brace.saturating_sub(1),
            _ => {}
        }
        depths.push(depth);
        match token.as_str() {
            "(" => depth.paren += 1,
            "[" => depth.bracket += 1,
            "{" => depth.brace += 1,
            _ => {}
        }
    }
    depths
}

pub(super) fn normalize_rust_source(source: &str) -> String {
    source
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect()
}

pub(super) fn rust_code_without_comments_preserving_literals(source: &str) -> String {
    project_rust_source::<true>(source)
}

pub(super) fn rust_char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'\'') {
        return None;
    }
    let content_start = start + 1;
    let content_end = if bytes.get(content_start) == Some(&b'\\') {
        match bytes.get(content_start + 1).copied()? {
            b'x' => {
                let digits = bytes.get(content_start + 2..content_start + 4)?;
                if !digits.iter().all(u8::is_ascii_hexdigit) {
                    return None;
                }
                content_start + 4
            }
            b'u' if bytes.get(content_start + 2) == Some(&b'{') => {
                let mut cursor = content_start + 3;
                let mut has_digit = false;
                while let Some(byte) = bytes.get(cursor).copied() {
                    if byte == b'}' {
                        break;
                    }
                    if byte.is_ascii_hexdigit() {
                        has_digit = true;
                    } else if byte != b'_' {
                        return None;
                    }
                    cursor += 1;
                }
                if !has_digit || bytes.get(cursor) != Some(&b'}') {
                    return None;
                }
                cursor + 1
            }
            b'\n' | b'\r' => return None,
            _ => content_start + 2,
        }
    } else {
        // Callers already hold UTF-8 source. Decode only this scalar: validating
        // the whole remaining file at each lifetime/apostrophe repeats suffix work.
        let width = match *bytes.get(content_start)? {
            0x00..=0x7f => 1,
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => return None,
        };
        let character = std::str::from_utf8(bytes.get(content_start..content_start + width)?)
            .ok()?
            .chars()
            .next()?;
        if matches!(character, '\'' | '\n' | '\r') {
            return None;
        }
        content_start + character.len_utf8()
    };
    (bytes.get(content_end) == Some(&b'\'')).then_some(content_end + 1)
}

pub(super) fn rust_code_without_comments_and_strings(source: &str) -> String {
    project_rust_source::<false>(source)
}

// Both projections walk the same literal boundaries. Only their treatment of
// bytes *inside* literals differs. Dispatch on the leading byte before probing
// lookahead so ordinary code never pays for raw-string or comment lookups.
fn project_rust_source<const KEEP_LITERALS: bool>(source: &str) -> String {
    let bytes = source.as_bytes();
    // Keep ordinary UTF-8 bytes verbatim. Only comments/literals need rewriting;
    // decoding and appending every ordinary character repeats avoidable work.
    let mut output = bytes.to_vec();
    let mut index = 0usize;
    while index < bytes.len() {
        let end = match bytes[index] {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                let mut cursor = index + 2;
                while cursor < bytes.len() && bytes[cursor] != b'\n' {
                    cursor += 1;
                }
                Some(cursor)
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let mut depth = 1usize;
                let mut cursor = index + 2;
                while cursor < bytes.len() && depth != 0 {
                    match bytes[cursor] {
                        b'/' if bytes.get(cursor + 1) == Some(&b'*') => {
                            depth += 1;
                            cursor += 2;
                        }
                        b'*' if bytes.get(cursor + 1) == Some(&b'/') => {
                            depth -= 1;
                            cursor += 2;
                        }
                        _ => cursor += 1,
                    }
                }
                Some(cursor)
            }
            b'r' => rust_raw_string_end(bytes, index),
            b'\'' => rust_char_literal_end(bytes, index),
            b'"' => Some(rust_quoted_literal_end(bytes, index, b'"')),
            _ => None,
        };
        if let Some(end) = end {
            if KEEP_LITERALS && bytes[index] != b'/' {
                index = end;
                continue;
            }
            for byte in &mut output[index..end] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
            index = end;
        } else {
            index += 1;
        }
    }
    String::from_utf8(output).expect("position-preserving Rust projection remains UTF-8")
}

pub(super) fn rust_top_level_named_items(source: &str, keyword: &str) -> Vec<String> {
    let tokens = rust_lexical_tokens(source);
    rust_top_level_named_items_from_tokens_v1(&tokens, keyword)
}

pub(super) fn rust_top_level_named_items_from_tokens_v1(
    tokens: &[String],
    keyword: &str,
) -> Vec<String> {
    let mut names = Vec::new();
    let mut brace_depth = 0usize;
    let mut index = 0usize;
    while index < tokens.len() {
        match tokens[index].as_str() {
            "{" => brace_depth += 1,
            "}" => brace_depth = brace_depth.saturating_sub(1),
            token if brace_depth == 0 && token == keyword => {
                if let Some(name) = tokens[index + 1..]
                    .iter()
                    .find(|token| is_rust_identifier_token(token))
                {
                    names.push(name.clone());
                }
            }
            _ => {}
        }
        index += 1;
    }
    names.sort();
    names
}

pub(super) fn rust_lexical_tokens_sha256(tokens: &[String]) -> String {
    let mut hasher = Sha256::new();
    for token in tokens {
        hasher.update((token.len() as u64).to_le_bytes());
        hasher.update(token.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

pub(super) fn is_rust_identifier_token(token: &str) -> bool {
    token
        .as_bytes()
        .first()
        .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphabetic())
        && token
            .as_bytes()
            .iter()
            .all(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
}

pub(super) fn rust_lexical_tokens(source: &str) -> Vec<String> {
    RustLexicalTokens { source, index: 0 }.collect()
}

pub(super) struct RustLexicalTokens<'a> {
    pub(super) source: &'a str,
    pub(super) index: usize,
}

pub(super) struct LazyRustLexicalTokens<'a> {
    pub(super) lexer: RustLexicalTokens<'a>,
    pub(super) tokens: Vec<String>,
}

impl<'a> LazyRustLexicalTokens<'a> {
    pub(super) fn new(source: &'a str) -> Self {
        Self {
            lexer: RustLexicalTokens { source, index: 0 },
            tokens: Vec::new(),
        }
    }

    pub(super) fn get(&mut self, index: usize) -> Option<&str> {
        while self.tokens.len() <= index {
            let token = self.lexer.next()?;
            self.tokens.push(token);
        }
        Some(self.tokens[index].as_str())
    }
}

impl Iterator for RustLexicalTokens<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        let source = self.source;
        let bytes = source.as_bytes();
        let mut index = self.index;
        let token = loop {
            if index >= bytes.len() {
                break None;
            }
            if bytes[index].is_ascii_whitespace() {
                index += 1;
                continue;
            }
            if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
                index += 2;
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                continue;
            }
            if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                index += 2;
                let mut depth = 1usize;
                while index < bytes.len() && depth != 0 {
                    if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                        depth += 1;
                        index += 2;
                    } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                        depth -= 1;
                        index += 2;
                    } else {
                        index += 1;
                    }
                }
                continue;
            }
            if matches!(bytes[index], b'r' | b'b') {
                if let Some(end) = rust_raw_string_end(bytes, index) {
                    index = end;
                    continue;
                }
            }
            if bytes[index] == b'"' {
                index = rust_quoted_literal_end(bytes, index, b'"');
                continue;
            }
            if bytes[index] == b'\'' {
                if let Some(end) = rust_char_literal_end(bytes, index) {
                    index = end;
                    continue;
                }
            }
            if bytes[index] == b'r'
                && bytes.get(index + 1) == Some(&b'#')
                && bytes
                    .get(index + 2)
                    .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphabetic())
            {
                let start = index + 2;
                index = start + 1;
                while index < bytes.len()
                    && (bytes[index] == b'_' || bytes[index].is_ascii_alphanumeric())
                {
                    index += 1;
                }
                break Some(source[start..index].to_owned());
            }
            if bytes[index] == b'_' || bytes[index].is_ascii_alphabetic() {
                let start = index;
                index += 1;
                while index < bytes.len()
                    && (bytes[index] == b'_' || bytes[index].is_ascii_alphanumeric())
                {
                    index += 1;
                }
                break Some(source[start..index].to_owned());
            }
            let token = char::from(bytes[index]).to_string();
            index += 1;
            break Some(token);
        };
        self.index = index;
        token
    }
}

pub(super) fn rust_raw_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut cursor = start;
    if bytes.get(cursor) == Some(&b'b') {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'r') {
        return None;
    }
    cursor += 1;
    let hash_start = cursor;
    while bytes.get(cursor) == Some(&b'#') {
        cursor += 1;
    }
    let hash_count = cursor - hash_start;
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    cursor += 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"'
            && bytes.get(cursor + 1..cursor + 1 + hash_count)
                == Some(&bytes[hash_start..hash_start + hash_count])
        {
            return Some(cursor + 1 + hash_count);
        }
        cursor += 1;
    }
    Some(bytes.len())
}

pub(super) fn rust_quoted_literal_end(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut cursor = start + 1;
    let mut escaped = false;
    while cursor < bytes.len() {
        if escaped {
            escaped = false;
        } else if bytes[cursor] == b'\\' {
            escaped = true;
        } else if bytes[cursor] == quote {
            return cursor + 1;
        }
        cursor += 1;
    }
    bytes.len()
}

pub(super) fn extract_braced_item<'a>(source: &'a str, signature: &str) -> Option<&'a str> {
    let start = source.find(signature)?;
    extract_braced_item_from_start(source, start)
}

pub(super) fn extract_braced_item_from_start(source: &str, start: usize) -> Option<&str> {
    let body_start = start + source[start..].find('{')?;
    let mut depth = 0usize;
    for (offset, byte) in source.as_bytes()[body_start..].iter().copied().enumerate() {
        match byte {
            b'{' => depth = depth.checked_add(1)?,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return source.get(start..=body_start + offset);
                }
            }
            _ => {}
        }
    }
    None
}
