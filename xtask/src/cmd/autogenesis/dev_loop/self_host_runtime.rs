//! Live coverage of the compiler, its AArch64 address space and its private build volume.
//! The original-image Task and a new compile on K1 run alongside the normal guest
//! operation and the native suites. Other Kernel and ABI changes keep their own routes.
use super::*;

fn self_build(impact: &Value) -> bool {
    let input = live_items(impact, "build-orchestration-regression");
    let pack = live_items(impact, "workspace-tool-tests");
    input.iter().any(|i| i.rule == "self-host-kernel-inputs")
        && pack.iter().any(|i| i.rule == "self-host-guest-image-pack")
}

pub(super) fn orchestrator(impact: &Value, items: &[LiveItem]) -> bool {
    self_build(impact)
        && !items.is_empty()
        && items
            .iter()
            .any(|i| i.path == "libraryOS/orchestratoros/display_kex/build.rs")
        && items.iter().all(|i| {
            i.rule == "orchestratoros"
                && matches!(
                    i.path.as_str(),
                    "libraryOS/orchestratoros/Cargo.toml"
                        | "libraryOS/orchestratoros/display_kex/Cargo.toml"
                        | "libraryOS/orchestratoros/display_kex/build.rs"
                        | "libraryOS/orchestratoros/display_kex/src/lib.rs"
                        | "libraryOS/orchestratoros/src/spawn_server/prelude_bootstrap.rs"
                )
        })
}

const RECOVERY_ENTRY: &str = "orchestratoros-recovery-entry";

pub(super) fn shared_orchestrator(impact: &Value, items: &[LiveItem]) -> bool {
    let build_inputs = live_items(impact, "build-orchestration-regression");
    if !build_inputs.iter().any(|i| {
        i.rule == "self-host-kernel-inputs"
            && i.path == "scripts/kagiroi_self_host_kernel_inputs.py"
    }) {
        return false;
    }
    let Some(rows) = impact["classifications"].as_array() else {
        return false;
    };
    let inputs = [
        "xtask/support/self_host/s3_guest.py",
        "xtask/src/storage/guest_boot_image.rs",
        "xtask/src/cmd/initial_export/stream/hello_window/s2a.rs",
    ];
    inputs.iter().all(|&path| {
        rows.iter()
            .any(|v| v["path"] == path && v["manifest_rule_id"] == "xtask-controller")
    }) && items.iter().any(|i| {
        i.rule == RECOVERY_ENTRY && i.path == "libraryOS/orchestratoros/src/recovery_main.rs"
    }) && items.iter().any(|i| {
        i.rule == "orchestratoros" && i.path == "libraryOS/orchestratoros/src/native_entry.rs"
    }) && items.iter().all(|i| match i.rule.as_str() {
        RECOVERY_ENTRY => i.path == "libraryOS/orchestratoros/src/recovery_main.rs",
        "orchestratoros" => matches!(
            i.path.as_str(),
            "libraryOS/orchestratoros/Cargo.toml"
                | "libraryOS/orchestratoros/src/lib.rs"
                | "libraryOS/orchestratoros/src/main.rs"
                | "libraryOS/orchestratoros/src/native_entry.rs"
                | "libraryOS/orchestratoros/src/spawn_server/prelude_bootstrap.rs"
                | "libraryOS/orchestratoros/src/spawn_server/request_v1.rs"
                | "libraryOS/orchestratoros/src/spawn_server/request_v2_inner.rs"
        ),
        _ => false,
    })
}

pub(super) fn shared_orchestrator_selection(
    items: &[LiveItem],
    gates: Option<(&Value, &Path)>,
    source: &str,
) -> LiveSelection {
    let rules = items.iter().map(|i| i.rule.clone()).collect();
    let proof = (|| -> Result<Value> {
        let receipt = storage_kernel_abi::completed_gate(
            gates,
            source,
            "cargo test --package orchestratoros --lib",
        )?;
        Ok(json!({"orchestrator_build_revision":2,"native_suite":receipt}))
    })();
    match proof {
        Ok(guest_linkage) => LiveSelection {
            path: DevLoopLivePath::SelfHostOrchestrator,
            rules,
            blocking: None,
            blocking_detail: None,
            guest_linkage,
        },
        Err(e) => LiveSelection {
            path: DevLoopLivePath::Missing,
            rules,
            blocking: Some("SELF_HOST_ORCHESTRATOR_HOST_GATE_MISSING"),
            blocking_detail: Some(format!("{e:#}")),
            guest_linkage: Value::Null,
        },
    }
}

pub(super) const REGISTERED_WAIT_TESTS: &str =
    "cargo test --package kagiroi_kernel --lib --features host-registered-wait-contract";

const WORKSPACE_FILE_TESTS: &str =
    "cargo test --package linux_compat --features linux-compat-server --lib --tests";
const WORKSPACE_FILE: &str = "libraryOS/linux_compat/src/server/private_workspace/file.rs";

fn workspace_file(item: &LiveItem) -> bool {
    item.rule == "private-workspace-file" && item.path == WORKSPACE_FILE
}

pub(super) fn registered_wait(item: &LiveItem) -> bool {
    matches!(
        (item.rule.as_str(), item.path.as_str()),
        ("kernel-registered-wait", "kernel/src/sched/waitset.rs")
            | (
                "kernel-selected-dispatch",
                "kernel/src/sched/arch/aarch64/selected_dispatch.rs"
            )
            | (
                "kernel-run-queue",
                "kernel/src/sched/arch/aarch64/run_queue_core.rs"
            )
            | (
                "kernel-blocked-dispatch",
                "kernel/src/sched/blocked_wait_dispatch_core.rs"
            )
            | (
                "kernel-notification-worklist",
                "kernel/src/sched/notification_wake_core.rs"
            )
            | (
                "kernel-registered-wait-tests",
                "kernel/src/sched/waitset_registered_completion_tests.rs"
            )
    )
}

// Enumerate the mechanisms covered by this profile. A new device, service or
// ABI must acquire an observation of its own before it may use this check.
fn compiler_runtime_subject(item: &LiveItem) -> bool {
    if registered_wait(item) || workspace_file(item) {
        return true;
    }
    let path = item.path.as_str();
    match item.rule.as_str() {
        "abi" => matches!(
            path,
            "abi/src/execution_rejection.rs"
                | "abi/src/fatal_page_fault_failure.rs"
                | "abi/src/image_fill_diagnostic.rs"
                | "abi/src/image_replacement.rs"
                | "abi/src/image_replacement_observer.rs"
                | "abi/src/image_replacement_timing.rs"
                | "abi/src/klog2.rs"
                | "abi/src/linux_workspace.rs"
                | "abi/src/storage.rs"
                | "abi/src/storage/build_volume.rs"
                | "abi/src/storage/workspace_image.rs"
                | "abi/src/storage/workspace_pages.rs"
                | "abi/src/storage_channel.rs"
        ),
        "cargo-authority-kernel-manifest" => matches!(path, "kernel/Cargo.toml"),
        "kernel-codegen-source" => matches!(path, "kernel/build.rs"),
        "kernel" => matches!(
            path,
            "kernel/build_support/guest_inputs.rs"
                | "kernel/build_support/guest_linux_compat.py"
                | "kernel/linker-aarch64.ld"
                | "kernel/tests/ephemeral_private_file.rs"
        ),
        "kernel-source" => matches!(
            path,
            "kernel/src/arch/aarch64/cache_range.rs"
                | "kernel/src/arch/aarch64/cpu.rs"
                | "kernel/src/arch/aarch64/entry.rs"
                | "kernel/src/arch/aarch64/fdt.rs"
                | "kernel/src/arch/aarch64/mod.rs"
                | "kernel/src/arch/aarch64/paging.rs"
                | "kernel/src/arch/aarch64/paging/kernel_alias_core.rs"
                | "kernel/src/arch/aarch64/paging/user_page_layout.rs"
                | "kernel/src/arch/aarch64/pci.rs"
                | "kernel/src/arch/aarch64/pci_discovery_core.rs"
                | "kernel/src/arch/aarch64/syscall/initial_image_create.rs"
                | "kernel/src/arch/aarch64/usermode/context.rs"
                | "kernel/src/arch/aarch64/usermode/context_image_replacement.rs"
                | "kernel/src/arch/aarch64/usermode/context_snapshot_core.rs"
                | "kernel/src/arch/aarch64/usermode/copy.rs"
                | "kernel/src/arch/aarch64/usermode/copy/route.rs"
                | "kernel/src/arch/aarch64/virt_ram.rs"
                | "kernel/src/compat/linux.rs"
                | "kernel/src/cap/image_grant.rs"
                // The old exact paths still occur in deletions. Broad
                // dispatchers alone cannot select a compiler campaign.
                | "kernel/src/proc/own_image_custody.rs"
                | "kernel/src/proc/resident_call.rs"
                | "kernel/src/proc/resident_task.rs"
                | "kernel/src/proc/clone_child.rs"
                | "kernel/src/proc/thread_exit.rs"
                | "kernel/src/proc/descriptor_io.rs"
                | "kernel/src/memory/descriptor_mapping.rs"
                | "kernel/src/compat/linux/exec_replacement_state.rs"
                | "kernel/src/compat/linux/image_replacement_transport.rs"
                | "kernel/src/compat/linux/namespace_path.rs"
                | "kernel/src/compat/linux/path_fd_io.rs"
                | "kernel/src/compat/linux/prelude_state.rs"
                | "kernel/src/compat/linux/stat_futex_dispatch/core.rs"
                | "kernel/src/compat/linux/stat_futex_dispatch/syscall_dispatch/process_mem.rs"
                | "kernel/src/compat/linux/workspace_io.rs"
                | "kernel/src/storage/workspace_runtime.rs"
                | "kernel/src/storage/service_file.rs"
                | "kernel/src/event/arch/aarch64.rs"
                | "kernel/src/mapping_lease_core_lib.rs"
                | "kernel/src/memory/allocator_provenance_core.rs"
                | "kernel/src/memory/arch/aarch64.rs"
                | "kernel/src/memory/arch/aarch64_image_fill_diagnostic.rs"
                | "kernel/src/memory/arch/aarch64_image_replacement.rs"
                | "kernel/src/memory/arch/aarch64_page_inventory.rs"
                | "kernel/src/memory/arch/aarch64_record.rs"
                | "kernel/src/memory/endpoint_mmio_admission.rs"
                | "kernel/src/memory/mapping_lease.rs"
                | "kernel/src/memory/mapping_lease/initial_image_create_tests.rs"
                | "kernel/src/memory/mapping_lease/registry.rs"
                | "kernel/src/memory/mapping_lease/tests.rs"
                | "kernel/src/memory/mapping_lease/types.rs"
                | "kernel/src/memory/physical_access.rs"
                | "kernel/src/memory/physical_access_core.rs"
                | "kernel/src/memory/proc_mem_group_exit_core.rs"
                | "kernel/src/proc/aarch_registration_core.rs"
                | "kernel/src/proc/arch/aarch64.rs"
                | "kernel/src/proc/arch/aarch64_image_replacement.rs"
                | "kernel/src/proc/arch/aarch64_image_replacement_frontier.rs"
                | "kernel/src/proc/image_replacement_observer.rs"
                | "kernel/src/proc/image_replacement_timing.rs"
                | "kernel/src/sched/arch/aarch64/selected_dispatch.rs"
                | "kernel/src/sched/blocked_wait_dispatch_core.rs"
                | "kernel/src/sched/execution_user_access_aarch64.rs"
                | "kernel/src/sched/execution_user_access_core.rs"
                | "kernel/src/sched/hint_core.rs"
                | "kernel/src/sched/notification_wake_core.rs"
        ),
        "libos-common" => matches!(
            path,
            "libraryOS/common/src/bootinfo.rs"
                | "libraryOS/common/src/dma.rs"
                | "libraryOS/common/src/dma/owned_ram.rs"
                | "libraryOS/common/src/trace/klog2.rs"
        ),
        "libraryos-broad" => matches!(
            path,
            "libraryOS/ioos/src/elf/linux_loader.rs"
                | "libraryOS/ioos/src/process_image_replacement.rs"
                | "libraryOS/ioos/src/process_image_replacement/tests.rs"
                | "libraryOS/linux_compat/src/server/mod.rs"
                | "libraryOS/linux_compat/src/server/private_workspace.rs"
                | "libraryOS/linux_compat/src/server/private_workspace/mount.rs"
                | "libraryOS/linux_compat/src/server/private_workspace/native.rs"
                | "libraryOS/linux_compat/tests/server_fail_closed.rs"
                | "libraryOS/memoryos/src/reclaim.rs"
        ),
        "autogenesis-dev-loop-controller" => matches!(
            path,
            "xtask/src/cmd/autogenesis/dev_loop/live_paths.rs"
                | "xtask/src/cmd/autogenesis/dev_loop/self_host_runtime.rs"
                | "xtask/src/cmd/autogenesis/dev_loop/storage_kernel_abi.rs"
        ),
        _ => false,
    }
}

// The full S3 installation also changes the packer and kernel build graph.
// Performance changes have a narrower input profile and independent host receipts.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum CompilerProfile {
    ImageBuild,
    RuntimePerformance(BTreeSet<&'static str>),
}

// Enumerate the mechanisms exercised by a real cold compile. The owning
// package's native suite supplies the source-bound negative and rollback cases.
const PRIVATE_LAYOUT: &str = "abi/src/aarch64_private_memory.rs";

// These four files together move the same guest mount identity constants
// across the Cargo build-script boundary. Cover the actual build from K1,
// both kernel targets and the ABI suite before accepting that route.
const NATIVE_WORKSPACE_INPUTS: [(&str, &str); 4] = [
    ("abi", "abi/src/linux_workspace.rs"),
    (
        "self-host-workspace-boot-abi",
        "abi/src/linux_workspace_boot.rs",
    ),
    ("cargo-authority-kernel-manifest", "kernel/Cargo.toml"),
    ("kernel", "kernel/build_support/guest_inputs.rs"),
];

fn native_workspace_inputs(items: &[LiveItem]) -> bool {
    NATIVE_WORKSPACE_INPUTS.iter().all(|&(rule, path)| {
        items
            .iter()
            .any(|item| item.rule == rule && item.path == path)
    })
}

// The shared clone mechanism is also used outside the compiler. Only
// claim the narrow observation contract when the writer, both ABI files,
// both clone owners and the actual S3 media are in the same campaign.
const CLONE_OBSERVATION: [(&str, &str); 6] = [
    ("abi", "abi/src/execution_rejection.rs"),
    ("abi", "abi/src/image_replacement_timing.rs"),
    ("abi", "abi/src/storage/workspace_image.rs"),
    ("kernel-source", "kernel/src/proc/clone_child.rs"),
    (
        "kernel-source",
        "kernel/src/proc/image_replacement_timing.rs",
    ),
    (
        "kernel-source",
        "kernel/src/sched/execution_clone_origin.rs",
    ),
];

fn clone_observation(items: &[LiveItem]) -> bool {
    CLONE_OBSERVATION.iter().all(|&(rule, path)| {
        items
            .iter()
            .any(|i| i.rule == rule && i.path == path && i.class == "kernel-abi-runtime")
    })
}

fn has_compiler_input(impact: &Value) -> bool {
    live_items(impact, "build-orchestration-regression")
        .iter()
        .any(|i| {
            i.rule == "self-host-kernel-inputs"
                && i.path == "scripts/kagiroi_self_host_kernel_inputs.py"
        })
}

fn private_geometry(items: &[LiveItem]) -> bool {
    [
        ("abi", PRIVATE_LAYOUT),
        ("kernel-source", "kernel/src/arch/aarch64/paging.rs"),
        ("kernel-source", "kernel/src/memory/arch/aarch64.rs"),
    ]
    .iter()
    .all(|&(rule, path)| {
        items
            .iter()
            .any(|item| item.rule == rule && item.path == path)
    })
}

fn performance_command(item: &LiveItem, geometry: bool) -> Option<&'static str> {
    match (item.rule.as_str(), item.path.as_str()) {
        ("abi", PRIVATE_LAYOUT | "abi/src/image_fill_diagnostic.rs" | "abi/src/lib.rs")
            if geometry =>
        {
            Some("cargo test --package abi --lib")
        }
        (
            "kernel-source",
            "kernel/src/compat/linux/stat_futex_dispatch/syscall_dispatch/process_mem.rs"
            | "kernel/src/memory/descriptor_mapping.rs"
            | "kernel/src/memory/allocator_provenance_core.rs"
            | "kernel/src/memory/mapping_lease/initial_image_create_tests.rs"
            | "kernel/src/memory/mapping_lease/types.rs"
            | "kernel/src/proc/aarch_registration_core.rs"
            | "kernel/src/proc/arch/aarch64.rs"
            | "kernel/src/sched/execution_user_access_core.rs",
        ) if geometry => Some("cargo test --package kagiroi_kernel --lib --tests"),
        ("abi", "abi/src/linux_workspace.rs" | "abi/src/storage/workspace_image.rs") => {
            Some("cargo test --package abi --lib")
        }
        (
            "autogenesis-dev-loop-controller",
            "xtask/src/cmd/autogenesis/dev_loop/live_paths.rs"
            | "xtask/src/cmd/autogenesis/dev_loop/self_host_runtime.rs",
        ) => Some("cargo test --package xtask"),
        ("kagiroi-rt", "libraryOS/kagiroi_rt/src/wait.rs") => {
            Some("cargo test --package kagiroi_rt")
        }
        ("kernel", "kernel/tests/rootfs_metadata_digest.rs") => {
            Some("cargo test --package kagiroi_kernel --lib --tests")
        }
        (
            "kernel-source",
            "kernel/src/arch/aarch64/entry.rs"
            | "kernel/src/arch/aarch64/exception.rs"
            | "kernel/src/arch/aarch64/memcmp.rs"
            | "kernel/src/arch/aarch64/memcpy.rs"
            | "kernel/src/arch/aarch64/mod.rs"
            | "kernel/src/arch/aarch64/paging.rs"
            | "kernel/src/arch/aarch64/paging/data_leaf_retirement.rs"
            | "kernel/src/arch/aarch64/paging/data_leaf_run.rs"
            | "kernel/src/arch/aarch64/paging/initial_image_export_mapping_core.rs"
            | "kernel/src/arch/aarch64/paging/user_page_layout.rs"
            | "kernel/src/arch/aarch64/syscall/trap_entry.rs"
            | "kernel/src/arch/aarch64/usermode/copy.rs"
            | "kernel/src/arch/aarch64/virt_ram.rs"
            | "kernel/src/proc/resident_call.rs"
            | "kernel/src/proc/resident_task.rs"
            | "kernel/src/proc/descriptor_io.rs"
            | "kernel/src/proc/thread_exit.rs"
            | "kernel/src/storage/rootfs_metadata_digest.rs"
            | "kernel/src/compat/exit_completion_policy.rs"
            | "kernel/src/compat/linux.rs"
            | "kernel/src/compat/linux/path_fd_io.rs"
            | "kernel/src/compat/linux/prelude_state.rs"
            | "kernel/src/compat/linux/rootfs_metadata_digest.rs"
            | "kernel/src/compat/linux/stat_futex_dispatch/io_and_signal.rs"
            | "kernel/src/compat/linux/stat_futex_dispatch/syscall_dispatch/io_legacy.rs"
            | "kernel/src/compat/linux/workspace_io.rs"
            | "kernel/src/storage/workspace_runtime.rs"
            | "kernel/src/storage/service_file.rs"
            | "kernel/src/mapping_lease_core_lib.rs"
            | "kernel/src/memory/arch/aarch64.rs"
            | "kernel/src/memory/arch/aarch64_el0_fault_window.rs"
            | "kernel/src/memory/arch/aarch64_image_replacement.rs"
            | "kernel/src/memory/arch/aarch64_page_inventory.rs"
            | "kernel/src/memory/arch/aarch64_record.rs"
            | "kernel/src/memory/chunked_records.rs"
            | "kernel/src/memory/image_copy.rs"
            | "kernel/src/memory/mapping_lease/fatal_page_fault_observation.rs"
            | "kernel/src/memory/mapping_lease/registry.rs"
            | "kernel/src/memory/mapping_lease/tests.rs"
            | "kernel/src/memory/physical_access.rs"
            | "kernel/src/memory/physical_access_core.rs"
            | "kernel/src/proc/image_replacement_observer.rs"
            | "kernel/src/proc/image_replacement_timing.rs"
            | "kernel/src/proc/unpublished_generation.rs"
            | "kernel/src/proc/unpublished_generation_v2_tests.rs"
            | "kernel/src/sched/arch/aarch64.rs"
            | "kernel/src/sched/arch/aarch64/run_queue_core.rs"
            | "kernel/src/sched/execution_user_access_aarch64.rs",
        ) => Some("cargo test --package kagiroi_kernel --lib --tests"),
        ("libraryos-broad", "libraryOS/ioos/src/elf/segment_loader.rs") => {
            Some("cargo test --package ioos")
        }
        (
            "libraryos-broad",
            "libraryOS/linux_compat/src/server/mod.rs"
            | "libraryOS/linux_compat/src/server/private_workspace.rs"
            | "libraryOS/linux_compat/src/server/private_workspace/mount.rs"
            | "libraryOS/linux_compat/src/server/private_workspace/native.rs",
        ) => Some("cargo test --package linux_compat"),
        _ => None,
    }
}
pub(super) fn runtime(impact: &Value, items: &[LiveItem]) -> Option<CompilerProfile> {
    // A compiler workload covers these scheduler owners only when the same
    // change set also exercises the real build and guest image paths.
    let geometry = private_geometry(items);
    let full_build = self_build(impact);
    if items
        .iter()
        .any(|item| registered_wait(item) || workspace_file(item))
        && !full_build
    {
        // A runtime-only campaign can rebuild the compiler's private address
        // space without changing the image packer. Require both actual paging
        // owners, the layout ABI and the independently checked build input.
        if !geometry || !has_compiler_input(impact) {
            return None;
        }
    }
    if full_build
        && [
            "kernel/build_support/guest_inputs.rs",
            "abi/src/storage/workspace_image.rs",
            "libraryOS/linux_compat/src/server/private_workspace.rs",
        ]
        .iter()
        .all(|path| items.iter().any(|item| item.path == *path))
        && items.iter().all(compiler_runtime_subject)
    {
        return Some(CompilerProfile::ImageBuild);
    }
    let mut commands = BTreeSet::new();
    let native_inputs = native_workspace_inputs(items);
    let clone_inputs = clone_observation(items) && has_compiler_input(impact);
    let mut has_runtime_subject = native_inputs || clone_inputs;
    if native_inputs || clone_inputs {
        commands.extend([
            "cargo test --package abi --lib",
            "cargo test --package kagiroi_kernel --lib --tests",
        ]);
    }
    for item in items {
        if clone_inputs && CLONE_OBSERVATION.contains(&(item.rule.as_str(), item.path.as_str())) {
            if item.class != "kernel-abi-runtime" {
                return None;
            }
            continue;
        }
        if native_inputs
            && NATIVE_WORKSPACE_INPUTS.contains(&(item.rule.as_str(), item.path.as_str()))
        {
            continue;
        }
        if workspace_file(item) {
            commands.insert(WORKSPACE_FILE_TESTS);
            has_runtime_subject = true;
            continue;
        }
        if registered_wait(item) {
            commands.insert("cargo test --package kagiroi_kernel --lib --tests");
            continue;
        }
        commands.insert(performance_command(item, geometry)?);
        // These general dispatchers and tests can accompany a compiler
        // subsystem. On their own they can change unrelated boot or ABI behavior.
        let companion = matches!(
            item.rule.as_str(),
            "kernel" | "autogenesis-dev-loop-controller"
        ) || matches!(
            item.path.as_str(),
            "kernel/src/arch/aarch64/entry.rs"
                | "kernel/src/arch/aarch64/exception.rs"
                | "kernel/src/arch/aarch64/mod.rs"
                | "kernel/src/arch/aarch64/paging.rs"
                | "kernel/src/arch/aarch64/syscall/trap_entry.rs"
                | "kernel/src/compat/linux.rs"
                | "kernel/src/compat/linux/prelude_state.rs"
                | "kernel/src/proc/resident_task.rs"
                | "kernel/src/proc/resident_call.rs"
                | "kernel/src/sched/arch/aarch64.rs"
                | "libraryOS/linux_compat/src/server/mod.rs"
        );
        has_runtime_subject |= !companion;
        if item.path.starts_with("kernel/src/memory/") {
            commands.insert("cargo test --package memoryos");
        }
    }
    has_runtime_subject.then_some(CompilerProfile::RuntimePerformance(commands))
}

pub(super) fn controller_rules(selection: &Value) -> Vec<String> {
    selection["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| TARGET_LIFECYCLE_RULES.contains(name))
        .map(str::to_owned)
        .collect()
}

/// The ABI crate root may accompany the layout only to expose its module.
fn only_layout_export(base: &str, current: &str) -> bool {
    const HEADER: &str = "#![no_std]\n\n";
    const EXPORT: &str = "pub mod aarch64_private_memory;\n";
    let Some(before) = base.strip_prefix(HEADER) else {
        return false;
    };
    !base.lines().any(|line| line == EXPORT.trim_end())
        && current
            .strip_prefix(HEADER)
            .and_then(|body| body.strip_prefix(EXPORT))
            == Some(before)
}

fn change_inputs(gates: Option<(&Value, &Path)>, path: &str) -> Result<(String, String, String)> {
    let base = gates
        .and_then(|(plan, _)| plan["base"].as_str())
        .context("SELF_HOST_BUILD_INPUT_BASE_MISSING")?;
    let revision = std::process::Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ])
        .output()?;
    let oid = std::str::from_utf8(&revision.stdout)?.trim();
    anyhow::ensure!(
        revision.status.success()
            && matches!(oid.len(), 40 | 64)
            && oid.bytes().all(|c| c.is_ascii_hexdigit()),
        "SELF_HOST_BUILD_INPUT_BASE_INVALID"
    );
    let previous = std::process::Command::new("git")
        .args(["cat-file", "blob", &format!("{oid}:{path}")])
        .output()?;
    anyhow::ensure!(previous.status.success(), "SELF_HOST_BUILD_INPUT_BASE_BLOB");
    Ok((
        oid.to_owned(),
        String::from_utf8(previous.stdout)?,
        std::fs::read_to_string(path)?,
    ))
}

fn layout_export_proof(gates: Option<(&Value, &Path)>) -> Result<Value> {
    let path = "abi/src/lib.rs";
    let (oid, previous, current) = change_inputs(gates, path)?;
    anyhow::ensure!(
        only_layout_export(&previous, &current),
        "SELF_HOST_PRIVATE_LAYOUT_OTHER_ABI_ROOT_CHANGE"
    );
    Ok(
        json!({"base_commit":oid,"path":path,"declared_module":PRIVATE_LAYOUT,
              "source_digest":format!("sha256:{}",sha256_text(&current))}),
    )
}

fn only_native_abi_removal(before: &str, after: &str) -> bool {
    const HOST_ABI: &str = "[build-dependencies]\nabi = { path = \"../abi\" }\n\n";
    before.matches(HOST_ABI).count() == 1 && before.replacen(HOST_ABI, "", 1) == after
}

fn workspace_manifest_proof(gates: Option<(&Value, &Path)>) -> Result<Value> {
    let path = "kernel/Cargo.toml";
    let (oid, before, after) = change_inputs(gates, path)?;
    anyhow::ensure!(
        only_native_abi_removal(&before, &after),
        "SELF_HOST_BUILD_INPUT_OTHER_MANIFEST_CHANGE"
    );
    Ok(
        json!({"base_commit":oid,"path":path,"source_digest":format!("sha256:{}",sha256_text(&after))}),
    )
}

pub(super) fn selection(
    profile: CompilerProfile,
    items: &[LiveItem],
    gates: Option<(&Value, &Path)>,
    source: &str,
) -> LiveSelection {
    let mut commands = match profile {
        CompilerProfile::ImageBuild => BTreeSet::from([
            "cargo test --package kagiroi_kernel --lib --tests",
            "cargo test --package libos_common",
            "cargo test --package ioos",
            "cargo test --package linux_compat",
            "cargo test --package memoryos",
        ]),
        CompilerProfile::RuntimePerformance(commands) => commands,
    };
    if items.iter().any(registered_wait) {
        commands.insert(REGISTERED_WAIT_TESTS);
    }
    if items.iter().any(workspace_file) {
        commands.insert(WORKSPACE_FILE_TESTS);
    }
    let proofs: Result<Value> = (|| {
        let tests = commands
            .into_iter()
            .map(|command| storage_kernel_abi::completed_gate(gates, source, command))
            .collect::<Result<Vec<_>>>()?;
        let mut linkage = json!({"native_package_tests":tests});
        if clone_observation(items) {
            linkage["compiler_clone_observation"] = json!(true);
        }
        if private_geometry(items) || native_workspace_inputs(items) || clone_observation(items) {
            let checks = [
                "cargo check --package kagiroi_kernel --bin kagiroi_kernel --features kernel-build --target aarch64-unknown-none",
                "cargo check --package kagiroi_kernel --bin kagiroi_kernel --features kernel-build --target x86_64-unknown-none",
            ].into_iter().map(|check| storage_kernel_abi::completed_gate(gates, source, check))
                .collect::<Result<Vec<_>>>()?;
            linkage["kernel_target_checks"] = json!(checks);
            if items
                .iter()
                .any(|item| item.rule == "abi" && item.path == "abi/src/lib.rs")
            {
                linkage["layout_export"] = layout_export_proof(gates)?;
            }
        }
        if native_workspace_inputs(items) {
            linkage["kernel_manifest"] = workspace_manifest_proof(gates)?;
        }
        Ok(linkage)
    })();
    let rules = items.iter().map(|i| i.rule.clone()).collect();
    match proofs {
        Ok(linkage) => LiveSelection {
            path: DevLoopLivePath::SelfHostCompilerRuntime,
            rules,
            blocking: None,
            blocking_detail: None,
            guest_linkage: linkage,
        },
        Err(error) => LiveSelection {
            path: DevLoopLivePath::Missing,
            rules,
            blocking: Some("SELF_HOST_COMPILER_RUNTIME_HOST_GATES_MISSING"),
            blocking_detail: Some(format!("{error:#}")),
            guest_linkage: Value::Null,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(rule: &str, path: &str) -> LiveItem {
        LiveItem {
            rule: rule.into(),
            path: path.into(),
            class: String::new(),
        }
    }
    fn campaign() -> Value {
        json!({"classifications":[
          {"scenario":"build-orchestration-regression","requires_live":true,"manifest_rule_id":"self-host-kernel-inputs"},
          {"scenario":"workspace-tool-tests","requires_live":true,"manifest_rule_id":"self-host-guest-image-pack"}]})
    }

    #[test]
    fn registered_wait_requires_its_feature_suite_and_a_real_compiler_subject() {
        let wait = item("kernel-registered-wait", "kernel/src/sched/waitset.rs");
        let tests = item(
            "kernel-registered-wait-tests",
            "kernel/src/sched/waitset_registered_completion_tests.rs",
        );
        let queue = item(
            "kernel-run-queue",
            "kernel/src/sched/arch/aarch64/run_queue_core.rs",
        );
        assert!(registered_wait(&wait) && registered_wait(&tests) && registered_wait(&queue));
        assert!(!compiler_runtime_subject(&item(
            "kernel-source",
            &wait.path
        )));
        let impact =
            crate::cmd::autogenesis::dev_loop_support::autogenesis_impact_report_from_paths(
                &json!({}),
                "test",
                vec![wait.path.clone(), tests.path.clone(), queue.path.clone()],
                json!({"acceptance_eligible": true}),
            );
        assert_eq!(impact["classifications"].as_array().unwrap().len(), 3);
        for (row, expected) in impact["classifications"]
            .as_array()
            .unwrap()
            .iter()
            .zip([&wait, &tests, &queue])
        {
            assert_eq!(row["manifest_rule_id"], expected.rule);
            assert_eq!(row["manifest_match"], "exact");
            assert_eq!(row["requires_live"], true);
            let commands: BTreeSet<_> = row["verification"].as_str().unwrap().split("; ").collect();
            assert!(commands.contains(REGISTERED_WAIT_TESTS));
            assert!(commands.contains("cargo test --package kagiroi_kernel --lib --tests"));
        }

        assert!(!registered_wait(&item(
            "kernel-registered-wait",
            "kernel/src/sched/other.rs"
        )));
        let mut items = vec![wait, tests];
        assert_eq!(runtime(&campaign(), &items), None);
        items.push(item("kernel-source", "kernel/src/memory/arch/aarch64.rs"));
        assert_eq!(runtime(&Value::Null, &items), None);
        let profile = runtime(&campaign(), &items).unwrap();
        let input = "scripts/kagiroi_self_host_kernel_inputs.py";
        let input_impact = |path: &str| {
            json!({"classifications":[{
            "path":path,"requires_live":true,"manifest_rule_id":"self-host-kernel-inputs",
            "scenario":"build-orchestration-regression"}]})
        };
        assert!(runtime(&input_impact(input), &items).is_none());
        items.push(item("abi", PRIVATE_LAYOUT));
        items.push(item("kernel-source", "kernel/src/arch/aarch64/paging.rs"));
        assert!(runtime(&input_impact("scripts/unrelated.py"), &items).is_none());
        let covered = runtime(&input_impact(input), &items).unwrap();
        assert_eq!(
            selection(covered, &items, None, "sha256:test").path,
            DevLoopLivePath::Missing
        );
        assert_eq!(
            selection(profile, &items, None, "sha256:test").path,
            DevLoopLivePath::Missing
        );
    }

    #[test]
    fn full_image_requires_its_inputs_and_every_changed_subject() {
        let impact = campaign();
        let mut runtime_items = vec![
            item("kernel", "kernel/build_support/guest_inputs.rs"),
            item("abi", "abi/src/storage/workspace_image.rs"),
            item(
                "libraryos-broad",
                "libraryOS/linux_compat/src/server/private_workspace.rs",
            ),
        ];
        assert_eq!(
            runtime(&impact, &runtime_items),
            Some(CompilerProfile::ImageBuild)
        );
        assert_eq!(runtime(&Value::Null, &runtime_items), None);
        assert_eq!(
            selection(
                CompilerProfile::ImageBuild,
                &runtime_items,
                None,
                "sha256:test"
            )
            .path,
            DevLoopLivePath::Missing
        );
        runtime_items.push(item("kernel-source", "kernel/src/net/unobserved.rs"));
        assert_eq!(runtime(&impact, &runtime_items), None);
        let mut init = vec![item(
            "orchestratoros",
            "libraryOS/orchestratoros/display_kex/build.rs",
        )];
        assert!(orchestrator(&impact, &init));
        assert!(!orchestrator(&Value::Null, &init));
        init.push(item(
            "orchestratoros",
            "libraryOS/orchestratoros/src/unknown.rs",
        ));
        assert!(!orchestrator(&impact, &init));
    }
}
