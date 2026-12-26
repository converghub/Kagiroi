use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;
#[cfg(unix)]
use std::{
    fs::OpenOptions,
    os::unix::fs::{MetadataExt as _, OpenOptionsExt as _},
};
use toml::Value as TomlValue;

#[path = "boundary_policy/personality_ownership.rs"]
mod personality_ownership;
#[path = "boundary_policy/source_io.rs"]
mod source_io;
use super::declared_boundary_root;
pub(crate) use source_io::run_timing;
use source_io::{fs, glob};
#[cfg(test)]
#[path = "boundary_policy/collector_sources.rs"]
mod collector_sources;
#[path = "boundary_policy/source_checks.rs"]
mod source_checks;
#[path = "boundary_policy/step_order.rs"]
mod step_order;
use source_checks::*;
pub(crate) use source_checks::{
    KERNEL_CARGO_AUTHORITY_PATHS_V2, check_boundary_wiring_development,
    check_kernel_source_inventory_development,
};

/// Read-only observations of the source's build environment. A contained
/// checker audits the producer's compiler, not a different compiler in its
/// Linux VM. The VM caller must bind these bytes to its sealed input/producer;
/// native callers use the actual canonical broker and tool queries below.
/// This port cannot change a policy, an inventory, or an acceptance flag.
pub trait BoundaryPolicyProbesV1 {
    fn source_generation(&self, repo_root: &Path) -> Result<String>;
    fn tool_version(&self, tool: &str, argument: &str) -> Result<Vec<u8>>;
    fn kernel_metadata(&self, repo_root: &Path) -> Result<Option<KernelCargoMetadataArtifactV2>>;
}

struct NativeBoundaryPolicyProbesV1;

#[path = "boundary_policy/build_inputs.rs"]
mod build_inputs;
pub use build_inputs::BoundaryPolicyBuildInputsV1;

/// Source bytes compiled into this checker, in the canonical digest order.
/// Both the host producer and the VM compare this with the tree they audit.
pub fn compiled_checker_source_digest() -> std::io::Result<String> {
    use kagiroi_broker::boundary_checker_sources::{PATHS, digest};
    const COMPILED: [&[u8]; PATHS.len()] = [
        include_bytes!("boundary_policy.rs"),
        include_bytes!("boundary_policy/build_inputs.rs"),
        include_bytes!("boundary_policy/personality_ownership.rs"),
        include_bytes!("boundary_policy/source_checks.rs"),
        include_bytes!("boundary_policy/source_io.rs"),
        include_bytes!("boundary_policy/step_order.rs"),
    ];
    digest(|index, _| Ok(COMPILED[index]))
}

impl BoundaryPolicyProbesV1 for NativeBoundaryPolicyProbesV1 {
    fn kernel_metadata(&self, repo_root: &Path) -> Result<Option<KernelCargoMetadataArtifactV2>> {
        read_kernel_cargo_metadata_broker_log_v2(repo_root, self)
    }

    fn source_generation(&self, repo_root: &Path) -> Result<String> {
        current_build_flight_broker_source_generation_v2(repo_root).map_err(anyhow::Error::msg)
    }

    fn tool_version(&self, tool: &str, argument: &str) -> Result<Vec<u8>> {
        if !matches!((tool, argument), ("cargo", "-V") | ("rustc", "-Vv")) {
            bail!("unsupported boundary-policy tool observation");
        }
        let output = Command::new(tool)
            .arg(argument)
            .output()
            .with_context(|| format!("query `{tool} {argument}` for boundary-policy"))?;
        if !output.status.success() {
            bail!("`{tool} {argument}` failed with {:?}", output.status.code());
        }
        Ok(output.stdout)
    }
}

// Type 0x08 is reserved for the immutable protected-endpoint registry. Keep a
// bounded caller-zero inventory and reject both retired generic callers and
// stale pre-freeze ABI spellings across production Rust sources.
const TYPE_08_NARROW_SOURCE_ROOTS_V1: &[&str] = &[
    "abi",
    "apps",
    "boot",
    "crates",
    "gen",
    "kernel",
    "libraryOS",
    "tools",
    "xtask/src",
];
const TYPE_08_NARROW_MAX_FILES_V1: usize = 4096;
const TYPE_08_NARROW_MAX_FILE_BYTES_V1: u64 = 8 * 1024 * 1024;
const TYPE_08_NARROW_MAX_AGGREGATE_BYTES_V1: u64 = 128 * 1024 * 1024;
const TYPE_08_NARROW_REINTRODUCTION_PATTERNS_V1: &[(&str, &str)] = &[
    ("resid::make(8,", "ResId::make decimal type 8"),
    ("resid::make(0x8,", "ResId::make hexadecimal type 8"),
    ("resid::make(0x08,", "ResId::make padded hexadecimal type 8"),
    ("resid::trymake(8,", "ResId::try_make decimal type 8"),
    ("resid::trymake(0x8,", "ResId::try_make hexadecimal type 8"),
    (
        "resid::trymake(0x08,",
        "ResId::try_make padded hexadecimal type 8",
    ),
    ("resid::new(0x8", "ResId::new hexadecimal type-8 literal"),
    ("0x80020001", "retired DisplayOS artifact ring resource ID"),
    (
        "0x80020002",
        "retired DisplayOS artifact doorbell resource ID",
    ),
    ("0x80020003", "retired DisplayOS artifact ACK resource ID"),
    ("0x80040001", "retired NetworkOS artifact ring resource ID"),
    (
        "0x80040002",
        "retired NetworkOS artifact doorbell resource ID",
    ),
    ("0x80040003", "retired NetworkOS artifact ACK resource ID"),
    ("0x88000000|", "retired payload-as-PID root resource ID"),
    (
        "exoabifeatureexecutionlifecyclev1",
        "retired execution-lifecycle feature alias",
    ),
    (
        "protectedendpointobjectkindspscregionv1",
        "retired SpscRegion object-kind alias",
    ),
    (
        "bootrecproducerisolatedspscv1",
        "retired shortened producer-isolated SPSC BootInfo alias",
    ),
];

const MCP_BRIDGE_PATH: &str = "tools/mcp_bridge/src/lib.rs";
const ARCHITECTURE_DOC_PATH: &str = "docs/architecture/as-is/architecture.md";
const CI_WORKFLOW_PATH: &str = ".github/workflows/xtask-ci.yml";
const RELEASE_030_DOC_PATH: &str = "docs/plans/releases/0.3.0-boundary-freeze-default.md";
const RELEASE_030_ACCEPTANCE_MATRIX_PATH: &str =
    "docs/reference/traceability/release-0.3.0-acceptance-matrix.md";
const RELEASE_040_DOC_PATH: &str = "docs/plans/releases/0.4.0-strict-sandbox-mainline.md";
const RELEASE_040_ACCEPTANCE_MATRIX_PATH: &str =
    "docs/reference/traceability/release-0.4.0-acceptance-matrix.md";
const RELEASE_050_DOC_PATH: &str = "docs/plans/releases/0.5.0-pid1-sovereignty.md";
const RELEASE_050_ACCEPTANCE_MATRIX_PATH: &str =
    "docs/reference/traceability/release-0.5.0-acceptance-matrix.md";
const RELEASE_060_DOC_PATH: &str = "docs/plans/releases/0.6.0-runtime-ipc-contract-closure.md";
const RELEASE_060_ACCEPTANCE_MATRIX_PATH: &str =
    "docs/reference/traceability/release-0.6.0-acceptance-matrix.md";
const RELEASE_070_DOC_PATH: &str = "docs/plans/releases/0.7.0-linux-personality-evidence-lane.md";
const RELEASE_070_ACCEPTANCE_MATRIX_PATH: &str =
    "docs/reference/traceability/release-0.7.0-acceptance-matrix.md";
const RELEASE_080_DOC_PATH: &str = "docs/plans/releases/0.8.0-wayland-session-contract.md";
const RELEASE_080_ACCEPTANCE_MATRIX_PATH: &str =
    "docs/reference/traceability/release-0.8.0-acceptance-matrix.md";
const COMMON_SPAWN_REQUEST_PATH: &str = "libraryOS/common/src/spawn_request.rs";
const ORCH_REQUEST_V2_PATH: &str = "libraryOS/orchestratoros/src/spawn_server/request_v2.rs";
const ORCH_REQUEST_V3_PATH: &str = "libraryOS/orchestratoros/src/spawn_server/request_v3.rs";
const DIAGNOSTICS_REMOTE_OPS_PATH: &str = "libraryOS/diagnosticsos/src/remote_ops.rs";
const XTASK_APP_PATH: &str = "xtask/src/cmd/app.rs";
const LINUX_COMPAT_ARCH_SYSCALL_PATH: &str = "libraryOS/linux_compat/src/arch/mod.rs";
const LINUX_COMPAT_SYSCALL_SOURCE_GLOB: &str = "libraryOS/linux_compat/src/**/*.rs";
const XTASK_AARCH64_EXCEPTION_RETURN_INVENTORY_PATH: &str =
    "xtask/src/cmd/aarch64_exception_return_inventory.rs";
const XTASK_VERIFY_PATH: &str = "xtask/src/cmd/verify.rs";
const XTASK_REMOTE_OPS_PATH: &str = "xtask/src/cmd/remote_ops.rs";
const REMOTE_OPS_SECRET_UTIL_PATH: &str = "xtask/src/util/remote_ops_secret.rs";
const REMOTE_OPS_EXECUTION_INPUT_CONTRACT_PATH: &str =
    "xtask/support/execution-input-contract-v1.json";
const REMOTE_OPS_AUTHORITY_HELPER_PATH: &str = "scripts/kagiroi_remote_ops_authority.py";
const REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH: &str =
    "xtask/support/boundary-policy/remoteops_authenticated_transport_legacy_inventory_v1.txt";
const REMOTE_OPS_AUTHENTICATED_TRANSPORT_SOURCE_GLOBS: &[&str] = &[
    "abi/**/*.rs",
    "apps/**/*.rs",
    "crates/**/*.rs",
    "kernel/**/*.rs",
    "libraryOS/**/*.rs",
    "tools/**/*.rs",
    "xtask/src/**/*.rs",
    "scripts/**/*.sh",
    "scripts/**/*.py",
];
const REMOTE_OPS_CREDENTIAL_RUST_SOURCE_GLOBS: &[&str] = &[
    "abi/**/*.rs",
    "apps/**/*.rs",
    "crates/**/*.rs",
    "kernel/**/*.rs",
    "libraryOS/**/*.rs",
    "tools/**/*.rs",
    "xtask/src/**/*.rs",
];
const REMOTE_OPS_CREDENTIAL_SCRIPT_GLOBS: &[&str] = &["scripts/**/*.sh", "scripts/**/*.py"];
const AARCH64_PAGING_PATH: &str = "kernel/src/arch/aarch64/paging.rs";
const AARCH64_PROC_PATH: &str = "kernel/src/proc/arch/aarch64.rs";
const AARCH64_ENTRY_PATH: &str = "kernel/src/arch/aarch64/entry.rs";
const AARCH64_EXCEPTION_PATH: &str = "kernel/src/arch/aarch64/exception.rs";
const AARCH64_PROC_MEM_PATH: &str = "kernel/src/memory/arch/aarch64.rs";
const MAPPING_LEASE_PATH: &str = "kernel/src/memory/mapping_lease.rs";
const PROTECTED_ENDPOINT_PATH: &str = "kernel/src/protected_endpoint.rs";
const AARCH64_STATS_CAP_IOMMU_PATH: &str = "kernel/src/arch/aarch64/syscall/stats_cap_iommu.rs";
const AARCH64_EXECUTION_LIFECYCLE_SYSCALL_PATH: &str =
    "kernel/src/arch/aarch64/syscall/execution_lifecycle.rs";
const X86_64_EXECUTION_LIFECYCLE_SYSCALL_PATH: &str =
    "kernel/src/arch/x86_64/syscall/handlers/execution_lifecycle.rs";
const LINUX_COMPAT_SYSCALL_PATH: &str = "libraryOS/linux_compat/src/syscall.rs";
const IOOS_PROC_PRELUDE_API_PATH: &str = "libraryOS/ioos/src/proc/prelude_api.rs";
#[cfg(test)]
const X86_64_PROC_MEM_PATH: &str = "kernel/src/memory/arch/x86_64.rs";
const EXECUTION_RETIREMENT_PATH: &str = "kernel/src/sched/execution_retirement.rs";
const ABI_LINUX_OPERATION_PATH: &str = "abi/src/linux_operation.rs";
const AARCH64_SCHED_PATH: &str = "kernel/src/sched/arch/aarch64.rs";
const AARCH64_SELECTED_DISPATCH_PATH: &str = "kernel/src/sched/arch/aarch64/selected_dispatch.rs";
const SCHED_HINT_CORE_PATH: &str = "kernel/src/sched/hint_core.rs";
const SCHED_HINT_ADAPTER_PATH: &str = "kernel/src/sched/hint.rs";
const SCHED_WAITSET_PATH: &str = "kernel/src/sched/waitset.rs";
const LEGACY_SCHED_HINT_PATH: &str = "kernel/src/sched_hint.rs";
const AARCH64_USERMODE_CONTEXT_PATH: &str = "kernel/src/arch/aarch64/usermode/context.rs";
const AARCH64_SCHED_SYSCALL_PATH: &str = "kernel/src/arch/aarch64/syscall/prelude_sched.rs";
const RESIDENT_CALL_PATH: &str = "kernel/src/proc/resident_call.rs";
const ABI_SYSCALL_PATH: &str = "abi/src/syscall.rs";
const X86_64_SYSCALL_TABLE_PATH: &str = "kernel/src/arch/x86_64/syscall/table.rs";
const COMMON_PRODUCER_ISOLATED_SPSC_PATH: &str = "libraryOS/common/src/producer_isolated_spsc.rs";
const X86_64_SYSCALL_PRELUDE_IO_PATH: &str =
    "kernel/src/arch/x86_64/syscall/handlers/prelude_io.rs";
const X86_64_CPU_PATH: &str = "kernel/src/arch/x86_64/cpu.rs";
const X86_64_CPUINFO_PATH: &str = "kernel/src/arch/x86_64/cpuinfo.rs";
const X86_64_AP_PATH: &str = "kernel/src/arch/x86_64/ap.rs";
const X86_64_AP_TRAMPOLINE_PATH: &str = "kernel/src/arch/x86_64/ap_trampoline.rs";
const X86_64_AP_TRAMPOLINE_ASM_PATH: &str = "kernel/src/arch/x86_64/ap_trampoline.asm";
const X86_64_ENTRY_PATH: &str = "kernel/src/arch/x86_64/entry.rs";
const X86_64_EXECUTION_PATH: &str = "kernel/src/arch/x86_64/execution.rs";
const SCHED_RESERVATION_PATH: &str = "kernel/src/sched/reservation.rs";
const RES_TABLE_PATH: &str = "kernel/src/cap/res_table.rs";
const STOP_PRIMITIVE_PATH: &str = "kernel/src/stop/mod.rs";
const X86_64_INTERRUPTS_PATH: &str = "kernel/src/arch/x86_64/interrupts.rs";
const AARCH64_IRQ_BIND_PATH: &str = "kernel/src/arch/aarch64/syscall/trap_entry.rs";

const X86_64_PAGE_TABLE_WRITER_OWNER_PATH: &str = "kernel/src/arch/x86_64/paging/map.rs";
const X86_64_PAGE_TABLE_WRITER_GLOBS: &[&str] =
    &["kernel/src/**/x86_64.rs", "kernel/src/**/x86_64/**/*.rs"];
const X86_64_PAGE_TABLE_DIRECT_WRITER_NEEDLES: &[&str] = &[
    ".map_to(",
    ".map_to_with_table_flags(",
    ".update_flags(",
    ".unmap(",
    ".set_addr(",
    ".set_frame(",
    ".set_flags(",
    ".set_unused(",
];
const AARCH64_DESCRIPTOR_PRIMITIVE_OWNER_PATH: &str = "kernel/src/arch/aarch64/paging.rs";
const AARCH64_DESCRIPTOR_TRANSACTION_OWNER_PATH: &str = "kernel/src/memory/arch/aarch64.rs";
const AARCH64_DESCRIPTOR_WRITER_GLOB: &str = "kernel/src/**/*.rs";
const AARCH64_EXACT_DESCRIPTOR_WRITER_NEEDLES: &[&str] = &[
    "replace_user_page_desc_4k_exact_guarded_in_context(",
    "replace_low_user_block_desc_2m_exact_guarded_in_context(",
];
const AARCH64_RAW_DESCRIPTOR_WRITER_NEEDLES: &[&str] = &[
    "write_userhi12_page_desc_4k_guarded_in_context(",
    "write_low_user_block_desc_guarded_in_context(",
    "map_userhi12_page_4k_guarded_in_context(",
    "unmap_userhi12_page_4k_guarded_in_context(",
];
const LINUX_NETOS_SOCKET_BRIDGE_PATH: &str =
    "kernel/src/compat/linux/stat_futex_dispatch/syscall_dispatch/socket_inet_netos.rs";
const EXACT_EXIT_FENCE_PATH: &str = "kernel/src/sched/exit_fence.rs";

const WORKSPACE_MANIFEST_PATH: &str = "Cargo.toml";
const BOUNDARY_POLICY_DIR: &str = "xtask/support/boundary-policy";
const RELEASE_BUDGETS_PATH: &str = "xtask/support/boundary-policy/release_budgets.yaml";
const SERVICE_LINUX_COMPAT_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/service_linux_compat_file_counts.txt";
const SERVICE_LINUX_COMPAT_CARGO_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/service_linux_compat_cargo_counts.txt";
const KERNEL_LINUX_PERSONALITY_LINE_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/kernel_linux_personality_line_counts.txt";

const ALLOW_UNSIGNED_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/allow_unsigned_file_counts.txt";
const ROOT_NAMESPACE_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/root_namespace_file_counts.txt";
const DISPLAYOS_STORAGE_SPECULATIVE_REGISTRATION_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/displayos_storage_speculative_registration_counts.txt";
const DISPLAYOS_WAYLAND_BOOTSTRAP_DEAD_PATHS_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/displayos_wayland_bootstrap_dead_paths_counts.txt";
const DISPLAYOS_DEAD_AUTOSPAWN_CALLERS_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/displayos_dead_autospawn_callers_counts.txt";
const DISPLAYOS_ORCH_EXECUTOR_LOCAL_AUTHORITY_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/displayos_orch_executor_local_authority_counts.txt";
const DISPLAYOS_BOOT_INIT_EXPLICIT_SHADOW_DISABLE_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/displayos_boot_init_explicit_shadow_disable_counts.txt";
const DISPLAYOS_SPAWN_ACK_COARSE_KICK_BASELINE_PATH: &str =
    "xtask/support/boundary-policy/displayos_spawn_ack_coarse_kick_counts.txt";
const INTERFACE_GOVERNANCE_EXCEPTION_REGISTER_PATH: &str =
    "xtask/support/boundary-policy/interface_governance_exceptions.yaml";
const DISPLAYOS_SHADOW_OWNER_FORBIDDEN_ROOTS: &[&str] = &["libraryOS/displayos/src"];
const DISPLAYOS_SHADOW_OWNER_FORBIDDEN_PATTERNS: &[&str] = &[
    "ORCH_SYS",
    "with_orch_system(",
    "mark_node_spawned(",
    "mark_node_spawned_if_missing(",
    "mark_node_spawned_with_pid(",
    "governor_grant_capability(",
    "governor_revoke_capability(",
    "governor_set_gate_override(",
];

const OBSERVE_PROPOSE_GUARD: &str = "if mode == \"observe_propose\"";
const OBSERVE_PROPOSE_DENY_WORDS: &[&str] = &["fs_put", "import", "commit", "delete", "write"];
const KERNEL_MINIMAL_ABSTRACTION_KEYWORDS: &[&str] =
    &["Exokernel原則", "カーネルは保護", "多重化", "libOS"];
const ARCHITECTURE_LINUX_COMPAT_MARKERS: &[&str] = &[
    "専用の exokernel-only レーンは `kernel-linux-personality-disabled` でビルドする。",
    "OrchestratorOS は保護されたハンドオフで LinuxCompat の PID を検証し、bind の成功後に ACK を送る。",
    "`SYS_EXO_LINUX_FWD_CFG` は読み取り専用の `GET_PID` だけを受け付ける。",
];
const RELEASE_030_DOC_MARKERS: &[&str] = &[
    "thesis of leap",
    "defaults flipped",
    "forbidden residual debt",
    "acceptance evidence",
    "rollback posture",
    "deferred items",
];
const RELEASE_030_ACCEPTANCE_MATRIX_MARKERS: &[&str] = &[
    "Roadmap 0.3.0 Acceptance Matrix",
    "boundary budget",
    "ForwardOnly default",
    "service -> linux_compat",
    "common",
];
const RELEASE_040_DOC_MARKERS: &[&str] = &[
    "thesis of leap",
    "defaults flipped",
    "acceptance evidence",
    "rollback posture",
    "deferred items",
];
const RELEASE_040_ACCEPTANCE_MATRIX_MARKERS: &[&str] = &[
    "Roadmap 0.4.0 Acceptance Matrix",
    "explicit namespace mainline",
    "RemoteOps zero-effect security floor",
    "sandbox profile manifest",
    "retired RemoteOps receipt acceptance",
];
const RELEASE_050_DOC_MARKERS: &[&str] = &[
    "thesis of leap",
    "defaults flipped",
    "display.interactive",
    "storage.mount_complete",
    "wayland.control_ready",
    "wayland.window_ready",
    "diagnostics.ready",
    "network.ready",
];
const RELEASE_050_ACCEPTANCE_MATRIX_MARKERS: &[&str] = &[
    "Roadmap 0.5.0 Acceptance Matrix",
    "per-service readiness evidence",
    "display.interactive",
    "storage.mount_complete",
    "wayland.control_ready",
    "wayland.window_ready",
    "diagnostics.ready",
    "network.ready",
];
const RELEASE_060_DOC_MARKERS: &[&str] = &[
    "thesis of leap",
    "defaults flipped",
    "forbidden residual debt",
    "acceptance evidence",
    "structured acceptance / retired diagnostic contract",
    "dedicated ArtifactStream",
    "digest-bound Contract VM verdict",
    "role=diagnostic_fallback",
    "acceptance_eligible=false",
    "release_proof=false",
    "rollback posture",
    "deferred items",
];
const RELEASE_060_ACCEPTANCE_MATRIX_MARKERS: &[&str] = &[
    "Roadmap 0.6.0 Acceptance Matrix",
    "task_permit and WaitSet major path coverage",
    "proc IPC shm ring integrity",
    "Status ABI plus extended response propagation",
    "cross-component trace correlation",
    "release contract and guard coverage",
    "dedicated ArtifactStream",
    "role=diagnostic_fallback",
    "acceptance_eligible=false",
    "release_proof=false",
    "text log の field match で代替しない",
];
const RELEASE_060_DOC_RETIRED_ACCEPTANCE_MARKERS: &[&str] = &[
    "### verify bundle / artifact contract",
    "same-run `serial.log`",
];
const RELEASE_060_ACCEPTANCE_MATRIX_RETIRED_MARKERS: &[&str] =
    &["remote_ops response req_id contract"];
const RELEASE_070_DOC_MARKERS: &[&str] = &[
    "retired historical record",
    "現行の operational runbook、support surface、acceptance contract、release proof ではない",
    "Replacement contract",
    "docs/plans/linux-process-lifecycle-transport-v1.md",
    "acceptance_eligible=false",
    "release_proof=false",
    "Forbidden regression",
];
const RELEASE_070_ACCEPTANCE_MATRIX_MARKERS: &[&str] = &[
    "0.7.0 Acceptance Matrix — retired historical lanes",
    "Former aarch64 serial scenarios",
    "retired / non-executable / non-acceptance",
    "Live lifecycle | blocked",
    "No former command is executable documentation",
    "acceptance_eligible=false",
    "release_proof=false",
];
const RELEASE_070_DOC_RETIRED_ACCEPTANCE_MARKERS: &[&str] =
    &["### evidence lane / artifact contract"];
const RELEASE_070_ACCEPTANCE_MATRIX_RETIRED_MARKERS: &[&str] = &[
    "hybrid mainline and evidence lane contract",
    "L0/L1 contract and retained same-run evidence",
    "kernel compat and service boundary budget",
    "fallback budget and recovery drill",
    "release contract and support surface coverage",
];
const RELEASE_080_DOC_MARKERS: &[&str] = &[
    "thesis of leap",
    "defaults flipped",
    "forbidden residual debt",
    "acceptance evidence",
    "compat mapping / release gate contract",
    "rollback posture",
    "deferred items",
];
const RELEASE_080_ACCEPTANCE_MATRIX_MARKERS: &[&str] = &[
    "Roadmap 0.8.0 Acceptance Matrix",
    "first-class milestone vocabulary and compatibility mapping",
    "generated topology and verify contract",
    "same-run wayland evidence and WPSC release gate",
    "release contract and docs portal coverage",
];
const COMMON_SPAWN_REQUEST_STRICT_MARKERS: &[&str] = &[
    "const STRICT_DEFAULT_INTEGRITY_POLICY: IntegrityPolicy = IntegrityPolicy::REQUIRE_HASH;",
    "const STRICT_DEFAULT_NAMESPACE_HINT: NamespaceId = NamespaceId::unbound();",
    "pub fn new_relaxed_dev() -> Self {",
];
const ORCH_REQUEST_V2_STRICT_MARKERS: &[&str] =
    &["reason=oci_import_unsigned", "reason=oci_import_namespace"];
const ORCH_REQUEST_V3_STRICT_MARKERS: &[&str] =
    &["reason=v3_policy_namespace", "reason=v3_policy_package"];
const DIAGNOSTICS_REMOTE_OPS_SECURITY_FLOOR_MARKERS: &[&str] =
    &["RemoteOpsSecurityFloorReportV1", "security_floor_report_v1"];
const XTASK_REMOTE_OPS_SECURITY_FLOOR_MARKERS: &[&str] = &[
    "RemoteOpsSecurityFloorReportV1::canonical()",
    "block_remoteops_security_floor",
    "remoteops_security_floor_report_json",
    "is_remoteops_security_floor_error",
];
const AARCH64_PAGING_PHYS_KVA_MARKERS: &[&str] = &[
    "pub(crate) struct PhysAddr(u64);",
    "pub(crate) struct KernelVirtAddr(u64);",
    "fn phys_addr_to_kva(phys: PhysAddr) -> KernelVirtAddr",
    "fn kernel_virt_to_phys_addr(kva: KernelVirtAddr) -> PhysAddr",
    "fn table_desc_from_phys(phys: PhysAddr) -> u64",
    "fn table_ptr_from_phys(phys: PhysAddr) -> *mut PageTable",
    "fn table_const_ptr_from_phys(phys: PhysAddr) -> *const PageTable",
    "fn set_table_phys(parent: *mut PageTable, idx: usize, child: PhysAddr)",
    "table_const_ptr_from_phys(l1_boot_phys)",
    "table_const_ptr_from_phys(l1_phys)",
    "table_const_ptr_from_phys(l2_phys)",
    "table_const_ptr_from_phys(l3_phys)",
    "table_ptr_from_phys(l3_phys)",
];
const XTASK_APP_STRICT_MARKERS: &[&str] = &[
    "AppCommand::Run { .. } => block_remoteops_security_floor()",
    "if !bundle.is_file()",
    "fs::copy(&bundle, &dest)",
    "sha256_file(&dest)",
    "save_registry(&out_dir, &registry)",
];
const XTASK_APP_RETIRED_ACCEPTANCE_MARKERS: &[&str] = &[
    "AppCommand::Verify {",
    "AppCommand::Reliability {",
    "AppCommand::WaylandProbe {",
    "WaylandProbeKind",
    "kagiroi_proof::ProofGraph",
    "token: Option<String>",
    "token: Option<&",
    "std::env::var(\"KAGIROI_REMOTE_OPS_TOKEN\")",
    "resolve_exec_token",
    "compiled_fixed_remote_ops_token",
    "remote_ops_token.txt",
    "serial_log_latest_ops_token",
    "serial_wayland_",
    "serial_diagnostic_fallback",
    "KAGIROI_APP_ALLOW_STABLE_SERIAL_READY",
    "KAGIROI_APP_REQUIRE_QUERY_LISTENER_READY",
    "KAGIROI_APP_WAYLAND_PROBE_MODE",
    "ready_epoch.unwrap_or(0) > 0",
    "baseline app_runtime_list timeout",
];
const RETIRED_TEXT_PROOF_PATHS: &[&str] = &[
    "crates/kagiroi_proof/src/proof_graph.rs",
    "crates/kagiroi_proof/src/entity.rs",
    "crates/kagiroi_proof/src/gate.rs",
    "crates/kagiroi_proof/src/trace_event.rs",
    "crates/kagiroi_proof/src/verdict.rs",
];
const RETIRED_KERNEL_PROC_CAP_LEGACY_PATHS: &[&str] =
    &["kernel/src/proc_tbl.rs", "kernel/src/cap_table.rs"];
const RETIRED_REMOTE_OPS_LEGACY_PATHS: &[&str] = &[
    "abi/src/quic.rs",
    "crates/kagiroi_proof/src/quic_transport.rs",
    "crates/kagiroi_proof/src/remoteops_quic.rs",
    "libraryOS/common/src/remote_ops_contract.rs",
    "libraryOS/diagnosticsos/src/remote_ops",
    "libraryOS/networkos/src/proto/quic.rs",
    "libraryOS/networkos/src/proto/tls.rs",
    "scripts/mcp_client.py",
    "scripts/udp_status.py",
    "tools/mcp/kagiroi_status_server.py",
    "tools/mcp_bridge/src/remote_ops_secret.rs",
    "xtask/src/cmd/quic_transport_matrix.rs",
    "xtask/src/cmd/remote_ops_quic.rs",
    "xtask/src/cmd/remoteops_governance.rs",
    "xtask/src/cmd/remoteops_legacy_demotion.rs",
    "xtask/src/net/reply_ip.rs",
    "xtask/src/util/remote_ops_secret.rs",
];
const LINUX_COMPAT_SYSCALL_LANE_MARKERS: &[&str] = &[
    "fn linux_abi_syscall0",
    "fn kagiroi_exo_syscall0",
    "if !is_linux_abi_number(nr)",
    "if !is_kagiroi_custom_number(nr)",
    "target_os = \"linux\"",
    "target_os = \"none\"",
];
const XTASK_VERIFY_080_MARKERS: &[&str] = &[
    "generated topology drift: missing `display.core@display.interactive` dependency",
    "generated topology drift: `display.interactive` release_on must be display.interactive",
    "generated topology drift: missing `wayland.session@wayland.window_ready` dependency",
];
const XTASK_VERIFY_060_MARKERS: &[&str] = &[
    ".observability-trace.json",
    "summarize_observability_trace_artifacts",
    "[OPS][TRACE] send_result_about_to_send",
    "const REMOTE_OPS_RESP_FIELDS: &[&str] = &[",
    "\"lane=\",",
    "\"req_id=\",",
    "\"trace_id=\",",
    "\"status=\",",
    "\"errno=\",",
    "\"flags=\",",
    "ensure_remote_ops_response_contract",
    "missing remote_ops request tuple",
    "missing remote_ops traced response tuple",
    "missing traced remote_ops send_result tuple",
    "observability trace correlation missing shared trace",
    ".causal-chain.json",
    "summarize_causal_chain_artifacts",
    "causal chain correlation missing spawn linkage",
    "common_trace_ids",
];
const MCP_BRIDGE_STRICT_MARKERS: &[&str] = &["const TOOL_REGISTRATIONS: &[ToolRegistration]"];
const CI_BOUNDARY_POLICY_STEP: &str = "out/broker/bin/kagiroi-broker --scope ci-boundary-policy-diagnostic --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- autogenesis host-gate --gate-id boundary-policy --artifact-dir out/review/boundary-policy-diagnostic";
const CI_BOUNDARY_POLICY_RECEIPT_CHECK: &str = r#"jq -e '.schema == "kagiroi.autogenesis.host_gate.v1" and .gate_id == "boundary-policy" and .requested_strict == false and .verdict == "pass" and .status == "done" and .blocked == false and .typed_schema_valid == true and .acceptance_eligible == true and .release_proof == false' out/review/boundary-policy-diagnostic/host-gate-boundary-policy.json"#;
const XTASK_MAIN_PATH: &str = "xtask/src/main.rs";
// The native owner-episode projection: the binary's single workload launch,
// the generic and DevelopmentCycle owner lanes and the guest lane.
const NATIVE_OWNER_EPISODE_FLIGHT_PATH_V1: &str = "tools/kagiroi_broker/src/flight.rs";
const NATIVE_OWNER_EPISODE_GUEST_PATH_V1: &str = "tools/kagiroi_broker/src/flight/guest.rs";
const NATIVE_OWNER_EPISODE_CONTEXT_PATH_V1: &str = "tools/kagiroi_broker/src/cycle_orphan.rs";
const NATIVE_OWNER_EPISODE_KEY_V1: &str = "\"KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST\"";
const NATIVE_OWNER_EPISODE_DERIVATION_V1: &str =
    "let episode = identity::owner_episode_digest(&action, self.lease_epoch, &self.owner_nonce);";
const NATIVE_OWNER_EPISODE_CONTEXT_CALL_V1: &str = "crate::cycle_orphan::child_environment(";
const NATIVE_OWNER_EPISODE_SPAWN_V1: &str = "supervise::Spawn {";
const NATIVE_OWNER_EPISODE_SPAWN_ENV_V1: &str = "let mut env = self.child_env.clone();";

const ROOT_AGENTS_PATH: &str = "AGENTS.md";
const GOAL_PATH: &str = "docs/goal.md";
const PROJECT_MEMORY_POINTER_PATH: &str = ".agents/obsidian-project-memory.md";
const PROJECT_MEMORY_LOCAL_ROOT: &str = ".agents/project_packets/Kagiroi";
const WEEKLY_REVIEW_BOUNDARY_MARKERS: &[&str] = &[
    "retired host-generated Linux/PE serial aliases remain fail-closed before QEMU start",
    "kernel-linux-personality-disabled probe reviewed",
    "boundary-policy gate reviewed",
    "service->linux_compat baseline reviewed",
    "service->linux_compat Cargo allowlist reviewed",
    "common growth baseline reviewed",
    "kagiroi_rt facade public surface reviewed",
    "kernel linux personality freeze reviewed",
    "ALLOW_UNSIGNED/root namespace baseline reviewed",
    "strict sandbox mainline release contract reviewed",
    "interface governance exception register reviewed",
];
const RETIRED_WEEKLY_REVIEW_BOUNDARY_MARKERS: &[&str] =
    &["linux personality evidence lane reviewed"];
const SERVICE_LINUX_COMPAT_MANIFESTS: &[&str] = &[
    "libraryOS/displayos/Cargo.toml",
    "libraryOS/storageos/Cargo.toml",
    "libraryOS/memoryos/Cargo.toml",
    "libraryOS/ioos/Cargo.toml",
    "libraryOS/orchestratoros/Cargo.toml",
    "libraryOS/diagnosticsos/Cargo.toml",
    "libraryOS/networkos/Cargo.toml",
];
const SERVICE_LINUX_COMPAT_ENTRYPOINTS: &[(&str, &str)] = &[
    (
        "libraryOS/displayos/Cargo.toml",
        "libraryOS/displayos/src/mod.rs",
    ),
    (
        "libraryOS/storageos/Cargo.toml",
        "libraryOS/storageos/src/lib.rs",
    ),
    (
        "libraryOS/memoryos/Cargo.toml",
        "libraryOS/memoryos/src/lib.rs",
    ),
    ("libraryOS/ioos/Cargo.toml", "libraryOS/ioos/src/lib.rs"),
    (
        "libraryOS/orchestratoros/Cargo.toml",
        "libraryOS/orchestratoros/src/lib.rs",
    ),
    (
        "libraryOS/diagnosticsos/Cargo.toml",
        "libraryOS/diagnosticsos/src/lib.rs",
    ),
    (
        "libraryOS/networkos/Cargo.toml",
        "libraryOS/networkos/src/lib.rs",
    ),
];
const STRICT_DEFAULT_ROOTS: &[&str] = &[
    "abi/src",
    "libraryOS/common/src",
    "libraryOS/displayos/src",
    "libraryOS/diagnosticsos/src",
    "libraryOS/orchestratoros/src",
    "libraryOS/ioos/src",
];
const KERNEL_MANIFEST_PATH: &str = "kernel/Cargo.toml";

const KERNEL_CARGO_METADATA_BROKER_LOG_PATH_V2: &str =
    "out/review/boundary-policy-v2/cargo-metadata-broker.log";
const KERNEL_CARGO_METADATA_CAPTURE_PATH_V2: &str =
    "out/review/boundary-policy-v2/cargo-metadata.json";
const KERNEL_CARGO_METADATA_BROKER_SCOPE_V2: &str = "boundary-policy-v2-cargo-metadata";
const KERNEL_CARGO_METADATA_COMMAND_V2: &[&str] = &[
    "cargo",
    "metadata",
    "--locked",
    "--offline",
    "--format-version",
    "1",
];

#[derive(Clone, Copy, Debug)]
struct CargoMetadataCaptureContractV2 {
    capture_path: &'static str,
    scope: &'static str,
    command: &'static [&'static str],
}

const KERNEL_CARGO_METADATA_CAPTURE_CONTRACT_V2: CargoMetadataCaptureContractV2 =
    CargoMetadataCaptureContractV2 {
        capture_path: KERNEL_CARGO_METADATA_CAPTURE_PATH_V2,
        scope: KERNEL_CARGO_METADATA_BROKER_SCOPE_V2,
        command: KERNEL_CARGO_METADATA_COMMAND_V2,
    };
const KERNEL_CARGO_RESOLVED_AUTHORITY_SCHEMA_V2: &str = "kernel_cargo_resolved_authority_v2";
const KERNEL_CARGO_RESOLVED_AUTHORITY_GENERATOR_V2: &str = "boundary_policy_kernel_cargo_resolver";
const KERNEL_CARGO_RESOLVED_AUTHORITY_GENERATOR_VERSION_V2: &str = "2";

const DISPLAYOS_STORAGE_BOOTSTRAP_ROOTS: &[&str] = &["libraryOS/displayos/src/storage/bootstrap"];
const DISPLAYOS_WAYLAND_RUNTIME_ROOTS: &[&str] =
    &["libraryOS/displayos/src/runtime/tasks/wayland_runtime"];
const DISPLAYOS_DEAD_AUTOSPAWN_CALLER_ROOTS: &[&str] = &["libraryOS/displayos/src"];
const DISPLAYOS_ORCH_EXECUTOR_ROOTS: &[&str] = &["libraryOS/displayos/src/runtime"];
const DISPLAYOS_BOOT_INIT_ROOTS: &[&str] = &["libraryOS/displayos/src/boot"];
const DISPLAYOS_ORCH_SPAWN_ROOTS: &[&str] = &["libraryOS/displayos/src/orchestrator"];
const DISPLAYOS_ORCHESTRATOR_BOUNDARY_ROOTS: &[&str] = &["libraryOS/displayos/src"];
const WITH_STATE_MUT_LOCK_BOUNDARY_GLOBS: &[&str] = &["kernel/src/**/*.rs"];
const WITH_STATE_MUT_FORBIDDEN_NEEDLES: &[&str] = &[
    "copy_bytes_to_user",
    "copy_bytes_from_user",
    "FS.lock(",
    "pipe.lock(",
    "socket.lock(",
    "serial_println",
    "arch_sys_read_uart",
];
#[derive(Debug, Deserialize)]
struct InterfaceGovernanceRegister {
    version: u32,
    entries: Vec<InterfaceGovernanceException>,
}

#[derive(Debug, Deserialize)]
struct InterfaceGovernanceException {
    edge: String,
    target: String,
    owner: String,
    reason: String,
    expires_on: String,
}

#[derive(Debug, Deserialize)]
struct ReleaseBudgetRegister {
    version: u32,
    release: String,
    categories: BTreeMap<String, ReleaseBudgetCategory>,
}

#[derive(Debug, Deserialize)]
struct ReleaseBudgetCategory {
    label: String,
    manifest_path: String,
    baseline_total: usize,
    target_total: usize,
    carry_over_version: String,
    residual_debt: String,
    #[serde(default)]
    ownership_reviews: Vec<personality_ownership::Review>,
    #[serde(default)]
    enforcement: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct BoundaryPolicyCheckReportV1 {
    passed_checks: usize,
    total_checks: usize,
    failures: Vec<String>,
}

impl BoundaryPolicyCheckReportV1 {
    fn from_observations(passed_checks: usize, failures: Vec<String>) -> Result<Self> {
        let total_checks = passed_checks
            .checked_add(failures.len())
            .context("boundary-policy check count overflow")?;
        Ok(Self {
            passed_checks,
            total_checks,
            failures,
        })
    }

    pub fn passed(&self) -> bool {
        self.total_checks != 0
            && self.passed_checks == self.total_checks
            && self.failures.is_empty()
    }
}

#[cfg(test)]
mod structured_report_tests {
    use super::BoundaryPolicyCheckReportV1;

    #[test]
    fn an_empty_boundary_check_cannot_pass() {
        assert!(
            !BoundaryPolicyCheckReportV1::from_observations(0, vec![])
                .unwrap()
                .passed()
        );
        assert!(
            BoundaryPolicyCheckReportV1::from_observations(1, vec![])
                .unwrap()
                .passed()
        );
    }

    #[test]
    fn observed_counts_and_failures_are_preserved() {
        let report = BoundaryPolicyCheckReportV1::from_observations(
            4,
            vec!["first failure".to_string(), "second failure".to_string()],
        )
        .unwrap();
        assert!(!report.passed());
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            serde_json::json!({
                "passed_checks": 4,
                "total_checks": 6,
                "failures": ["first failure", "second failure"],
            })
        );
    }

    #[test]
    fn completed_report_has_actual_total_and_overflow_has_no_report() {
        let report = BoundaryPolicyCheckReportV1::from_observations(7, Vec::new()).unwrap();
        assert!(report.passed());
        assert_eq!(report.total_checks, 7);
        assert!(BoundaryPolicyCheckReportV1::from_observations(
            usize::MAX, vec!["failure".to_string()],
        ).is_err());
    }
}

pub fn check_boundary_policy() -> Result<()> {
    let report = evaluate_boundary_policy_v1(&NativeBoundaryPolicyProbesV1)?;
    if !report.passed() {
        bail!(
            "boundary-policy check failed:\n{}",
            report.failures.join("\n")
        );
    }
    println!(
        "boundary-policy check passed: {}/{} ({})",
        report.passed_checks, report.total_checks, BOUNDARY_POLICY_DIR
    );
    Ok(())
}

pub fn evaluate_boundary_policy_v1(
    probes: &dyn BoundaryPolicyProbesV1,
) -> Result<BoundaryPolicyCheckReportV1> {
    let bridge_src = fs::read_to_string(MCP_BRIDGE_PATH)
        .with_context(|| format!("failed to read {}", MCP_BRIDGE_PATH))?;
    let architecture_doc = fs::read_to_string(ARCHITECTURE_DOC_PATH)
        .with_context(|| format!("failed to read {}", ARCHITECTURE_DOC_PATH))?;
    let workflow = fs::read_to_string(CI_WORKFLOW_PATH)
        .with_context(|| format!("failed to read {}", CI_WORKFLOW_PATH))?;
    let release_030_doc = fs::read_to_string(RELEASE_030_DOC_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_030_DOC_PATH))?;
    let release_030_acceptance_matrix = fs::read_to_string(RELEASE_030_ACCEPTANCE_MATRIX_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_030_ACCEPTANCE_MATRIX_PATH))?;
    let release_040_doc = fs::read_to_string(RELEASE_040_DOC_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_040_DOC_PATH))?;
    let release_040_acceptance_matrix = fs::read_to_string(RELEASE_040_ACCEPTANCE_MATRIX_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_040_ACCEPTANCE_MATRIX_PATH))?;
    let release_050_doc = fs::read_to_string(RELEASE_050_DOC_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_050_DOC_PATH))?;
    let release_050_acceptance_matrix = fs::read_to_string(RELEASE_050_ACCEPTANCE_MATRIX_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_050_ACCEPTANCE_MATRIX_PATH))?;
    let release_060_doc = fs::read_to_string(RELEASE_060_DOC_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_060_DOC_PATH))?;
    let release_060_acceptance_matrix = fs::read_to_string(RELEASE_060_ACCEPTANCE_MATRIX_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_060_ACCEPTANCE_MATRIX_PATH))?;
    let release_070_doc = fs::read_to_string(RELEASE_070_DOC_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_070_DOC_PATH))?;
    let release_070_acceptance_matrix = fs::read_to_string(RELEASE_070_ACCEPTANCE_MATRIX_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_070_ACCEPTANCE_MATRIX_PATH))?;
    let release_080_doc = fs::read_to_string(RELEASE_080_DOC_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_080_DOC_PATH))?;
    let release_080_acceptance_matrix = fs::read_to_string(RELEASE_080_ACCEPTANCE_MATRIX_PATH)
        .with_context(|| format!("failed to read {}", RELEASE_080_ACCEPTANCE_MATRIX_PATH))?;
    let common_spawn_request = fs::read_to_string(COMMON_SPAWN_REQUEST_PATH)
        .with_context(|| format!("failed to read {}", COMMON_SPAWN_REQUEST_PATH))?;
    let orch_request_v2 = fs::read_to_string(ORCH_REQUEST_V2_PATH)
        .with_context(|| format!("failed to read {}", ORCH_REQUEST_V2_PATH))?;
    let orch_request_v3 = fs::read_to_string(ORCH_REQUEST_V3_PATH)
        .with_context(|| format!("failed to read {}", ORCH_REQUEST_V3_PATH))?;
    let diagnostics_remote_ops = fs::read_to_string(DIAGNOSTICS_REMOTE_OPS_PATH)
        .with_context(|| format!("failed to read {}", DIAGNOSTICS_REMOTE_OPS_PATH))?;
    let xtask_app = fs::read_to_string(XTASK_APP_PATH)
        .with_context(|| format!("failed to read {}", XTASK_APP_PATH))?;
    let linux_compat_arch_syscall = fs::read_to_string(LINUX_COMPAT_ARCH_SYSCALL_PATH)
        .with_context(|| format!("failed to read {LINUX_COMPAT_ARCH_SYSCALL_PATH}"))?;
    let xtask_aarch64_exception_return_inventory =
        fs::read_to_string(XTASK_AARCH64_EXCEPTION_RETURN_INVENTORY_PATH).with_context(|| {
            format!("failed to read {XTASK_AARCH64_EXCEPTION_RETURN_INVENTORY_PATH}")
        })?;
    let xtask_verify = fs::read_to_string(XTASK_VERIFY_PATH)
        .with_context(|| format!("failed to read {}", XTASK_VERIFY_PATH))?;
    let xtask_remote_ops = fs::read_to_string(XTASK_REMOTE_OPS_PATH)
        .with_context(|| format!("failed to read {}", XTASK_REMOTE_OPS_PATH))?;
    let aarch64_paging = fs::read_to_string(AARCH64_PAGING_PATH)
        .with_context(|| format!("failed to read {}", AARCH64_PAGING_PATH))?;
    let aarch64_proc = fs::read_to_string(AARCH64_PROC_PATH)
        .with_context(|| format!("failed to read {}", AARCH64_PROC_PATH))?;
    let aarch64_entry = fs::read_to_string(AARCH64_ENTRY_PATH)
        .with_context(|| format!("failed to read {AARCH64_ENTRY_PATH}"))?;
    let aarch64_proc_mem = fs::read_to_string(AARCH64_PROC_MEM_PATH)
        .with_context(|| format!("failed to read {}", AARCH64_PROC_MEM_PATH))?;
    let mapping_lease = fs::read_to_string(MAPPING_LEASE_PATH)
        .with_context(|| format!("failed to read {}", MAPPING_LEASE_PATH))?;
    let linux_operation = fs::read_to_string(ABI_LINUX_OPERATION_PATH)
        .with_context(|| format!("failed to read {ABI_LINUX_OPERATION_PATH}"))?;
    let abi_syscall = fs::read_to_string(ABI_SYSCALL_PATH)
        .with_context(|| format!("failed to read {ABI_SYSCALL_PATH}"))?;
    let linux_bridge = fs::read_to_string(RESIDENT_CALL_PATH)
        .with_context(|| format!("failed to read {RESIDENT_CALL_PATH}"))?;
    let service_binding = fs::read_to_string("kernel/src/proc/compat_service_binding.rs")
        .context("read native LinuxCompat service binding")?;
    let x86_64_syscall_table = fs::read_to_string(X86_64_SYSCALL_TABLE_PATH)
        .with_context(|| format!("failed to read {X86_64_SYSCALL_TABLE_PATH}"))?;
    let sched_hint_core = fs::read_to_string(SCHED_HINT_CORE_PATH)
        .with_context(|| format!("failed to read {}", SCHED_HINT_CORE_PATH))?;
    let sched_hint_adapter = fs::read_to_string(SCHED_HINT_ADAPTER_PATH)
        .with_context(|| format!("failed to read {}", SCHED_HINT_ADAPTER_PATH))?;
    let sched_waitset = fs::read_to_string(SCHED_WAITSET_PATH)
        .with_context(|| format!("failed to read {}", SCHED_WAITSET_PATH))?;
    let aarch64_usermode_context = fs::read_to_string(AARCH64_USERMODE_CONTEXT_PATH)
        .with_context(|| format!("failed to read {}", AARCH64_USERMODE_CONTEXT_PATH))?;
    let aarch64_exception = fs::read_to_string(AARCH64_EXCEPTION_PATH)
        .with_context(|| format!("failed to read {}", AARCH64_EXCEPTION_PATH))?;
    let res_table = fs::read_to_string(RES_TABLE_PATH)
        .with_context(|| format!("failed to read {}", RES_TABLE_PATH))?;
    let stop_primitive = fs::read_to_string(STOP_PRIMITIVE_PATH)
        .with_context(|| format!("failed to read {}", STOP_PRIMITIVE_PATH))?;
    let aarch64_irq_bind = fs::read_to_string(AARCH64_IRQ_BIND_PATH)
        .with_context(|| format!("failed to read {}", AARCH64_IRQ_BIND_PATH))?;
    // Stage B4-4 retired the Kernel's INET NetworkOS bridge: it must stay gone
    // (an INET socket is the libOS's, over its own network connection).
    if std::path::Path::new(LINUX_NETOS_SOCKET_BRIDGE_PATH).exists() {
        anyhow::bail!("the retired Kernel INET bridge is back: {LINUX_NETOS_SOCKET_BRIDGE_PATH}");
    }
    let exit_fence = fs::read_to_string(EXACT_EXIT_FENCE_PATH)
        .with_context(|| format!("failed to read {}", EXACT_EXIT_FENCE_PATH))?;
    let aarch64_sched_syscall = fs::read_to_string(AARCH64_SCHED_SYSCALL_PATH)
        .with_context(|| format!("failed to read {}", AARCH64_SCHED_SYSCALL_PATH))?;
    let exception_register =
        parse_exception_register(INTERFACE_GOVERNANCE_EXCEPTION_REGISTER_PATH)?;
    let release_budgets = parse_release_budgets(RELEASE_BUDGETS_PATH)?;

    let mut failures = Vec::new();
    let mut pass_count = 0usize;
    run_timing::mark(
        "inputs: top-level reads and parses",
        pass_count,
        failures.len(),
    );
    check_windows_userland_ownership(&mut failures, &mut pass_count)?;

    let mut missing_deny_entries = Vec::new();
    run_timing::mark("let missing_deny_entries", pass_count, failures.len());
    if !bridge_src.contains(OBSERVE_PROPOSE_GUARD) {
        missing_deny_entries.push(format!("missing guard: {}", OBSERVE_PROPOSE_GUARD));
    }
    run_timing::mark(
        "if !bridge_src.contains(OBSERVE_PROPOSE_GUARD)",
        pass_count,
        failures.len(),
    );
    for word in OBSERVE_PROPOSE_DENY_WORDS {
        let needle = format!("action.contains(\"{}\")", word);
        if !bridge_src.contains(&needle) {
            missing_deny_entries.push(format!("missing deny word in observe_propose: {}", word));
        }
    }
    run_timing::mark(
        "for word in OBSERVE_PROPOSE_DENY_WORDS",
        pass_count,
        failures.len(),
    );
    if missing_deny_entries.is_empty() {
        pass_count += 1;
    } else {
        failures.push(format!(
            "{}:\n  {}",
            MCP_BRIDGE_PATH,
            missing_deny_entries.join("\n  ")
        ));
    }
    run_timing::mark(
        "if missing_deny_entries.is_empty()",
        pass_count,
        failures.len(),
    );

    let missing_arch_keywords: Vec<&str> = KERNEL_MINIMAL_ABSTRACTION_KEYWORDS
        .iter()
        .copied()
        .filter(|keyword| !architecture_doc.contains(keyword))
        .collect();
    run_timing::mark("let missing_arch_keywords", pass_count, failures.len());
    if missing_arch_keywords.is_empty() {
        pass_count += 1;
    } else {
        failures.push(format!(
            "{}:\n  missing keywords: {}",
            ARCHITECTURE_DOC_PATH,
            missing_arch_keywords.join(", ")
        ));
    }
    run_timing::mark(
        "if missing_arch_keywords.is_empty()",
        pass_count,
        failures.len(),
    );

    let missing_linux_compat_markers: Vec<&str> = ARCHITECTURE_LINUX_COMPAT_MARKERS
        .iter()
        .copied()
        .filter(|marker| !architecture_doc.contains(marker))
        .collect();
    run_timing::mark(
        "let missing_linux_compat_markers",
        pass_count,
        failures.len(),
    );
    if missing_linux_compat_markers.is_empty() {
        pass_count += 1;
    } else {
        failures.push(format!(
            "{}:\n  missing LinuxCompat markers: {}",
            ARCHITECTURE_DOC_PATH,
            missing_linux_compat_markers.join(", ")
        ));
    }
    run_timing::mark(
        "if missing_linux_compat_markers.is_empty()",
        pass_count,
        failures.len(),
    );

    let mut workflow_missing = Vec::new();
    run_timing::mark("let workflow_missing", pass_count, failures.len());
    if !workflow.contains(CI_BOUNDARY_POLICY_STEP) {
        workflow_missing.push(format!("missing CI step: {}", CI_BOUNDARY_POLICY_STEP));
    }
    run_timing::mark(
        "if !workflow.contains(CI_BOUNDARY_POLICY_STEP)",
        pass_count,
        failures.len(),
    );
    if !workflow.contains(CI_BOUNDARY_POLICY_RECEIPT_CHECK) {
        workflow_missing.push(format!(
            "missing CI receipt check: {}",
            CI_BOUNDARY_POLICY_RECEIPT_CHECK
        ));
    }
    run_timing::mark(
        "if !workflow.contains(CI_BOUNDARY_POLICY_RECEIPT_CHECK)",
        pass_count,
        failures.len(),
    );
    for marker in WEEKLY_REVIEW_BOUNDARY_MARKERS {
        if !workflow.contains(marker) {
            workflow_missing.push(format!("missing weekly review marker: {}", marker));
        }
    }
    run_timing::mark(
        "for marker in WEEKLY_REVIEW_BOUNDARY_MARKERS",
        pass_count,
        failures.len(),
    );
    for marker in RETIRED_WEEKLY_REVIEW_BOUNDARY_MARKERS {
        if workflow.contains(marker) {
            workflow_missing.push(format!("retired weekly review marker remains: {}", marker));
        }
    }
    run_timing::mark(
        "for marker in RETIRED_WEEKLY_REVIEW_BOUNDARY_MARKERS",
        pass_count,
        failures.len(),
    );
    if workflow_missing.is_empty() {
        pass_count += 1;
    } else {
        failures.push(format!(
            "{}:\n  {}",
            CI_WORKFLOW_PATH,
            workflow_missing.join("\n  ")
        ));
    }
    run_timing::mark("if workflow_missing.is_empty()", pass_count, failures.len());

    check_required_markers(
        RELEASE_030_DOC_PATH,
        &release_030_doc,
        RELEASE_030_DOC_MARKERS,
        "0.3.0 release contract markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.3.0 release contract markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_030_ACCEPTANCE_MATRIX_PATH,
        &release_030_acceptance_matrix,
        RELEASE_030_ACCEPTANCE_MATRIX_MARKERS,
        "0.3.0 acceptance matrix markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.3.0 acceptance matrix markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_040_DOC_PATH,
        &release_040_doc,
        RELEASE_040_DOC_MARKERS,
        "0.4.0 release contract markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.4.0 release contract markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_040_ACCEPTANCE_MATRIX_PATH,
        &release_040_acceptance_matrix,
        RELEASE_040_ACCEPTANCE_MATRIX_MARKERS,
        "0.4.0 acceptance matrix markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.4.0 acceptance matrix markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_050_DOC_PATH,
        &release_050_doc,
        RELEASE_050_DOC_MARKERS,
        "0.5.0 release contract markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.5.0 release contract markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_050_ACCEPTANCE_MATRIX_PATH,
        &release_050_acceptance_matrix,
        RELEASE_050_ACCEPTANCE_MATRIX_MARKERS,
        "0.5.0 acceptance matrix markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.5.0 acceptance matrix markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_060_DOC_PATH,
        &release_060_doc,
        RELEASE_060_DOC_MARKERS,
        "0.6.0 release contract markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.6.0 release contract markers",
        pass_count,
        failures.len(),
    );
    check_forbidden_markers(
        RELEASE_060_DOC_PATH,
        &release_060_doc,
        RELEASE_060_DOC_RETIRED_ACCEPTANCE_MARKERS,
        "retired 0.6.0 text-log acceptance markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_forbidden_markers: retired 0.6.0 text-log acceptance markers",
        pass_count,
        failures.len(),
    );
    check_release_nonacceptance_semantics(
        RELEASE_060_DOC_PATH,
        &release_060_doc,
        collect_release_060_nonacceptance_issues,
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_release_nonacceptance_semantics",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_060_ACCEPTANCE_MATRIX_PATH,
        &release_060_acceptance_matrix,
        RELEASE_060_ACCEPTANCE_MATRIX_MARKERS,
        "0.6.0 acceptance matrix markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.6.0 acceptance matrix markers",
        pass_count,
        failures.len(),
    );
    check_forbidden_markers(
        RELEASE_060_ACCEPTANCE_MATRIX_PATH,
        &release_060_acceptance_matrix,
        RELEASE_060_ACCEPTANCE_MATRIX_RETIRED_MARKERS,
        "retired 0.6.0 response acceptance markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_forbidden_markers: retired 0.6.0 response acceptance markers",
        pass_count,
        failures.len(),
    );
    check_release_nonacceptance_semantics(
        RELEASE_060_ACCEPTANCE_MATRIX_PATH,
        &release_060_acceptance_matrix,
        collect_release_060_nonacceptance_issues,
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_release_nonacceptance_semantics",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_070_DOC_PATH,
        &release_070_doc,
        RELEASE_070_DOC_MARKERS,
        "0.7.0 release contract markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.7.0 release contract markers",
        pass_count,
        failures.len(),
    );
    check_forbidden_markers(
        RELEASE_070_DOC_PATH,
        &release_070_doc,
        RELEASE_070_DOC_RETIRED_ACCEPTANCE_MARKERS,
        "retired 0.7.0 serial acceptance commands",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_forbidden_markers: retired 0.7.0 serial acceptance commands",
        pass_count,
        failures.len(),
    );
    check_release_nonacceptance_semantics(
        RELEASE_070_DOC_PATH,
        &release_070_doc,
        collect_release_070_nonacceptance_issues,
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_release_nonacceptance_semantics",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_070_ACCEPTANCE_MATRIX_PATH,
        &release_070_acceptance_matrix,
        RELEASE_070_ACCEPTANCE_MATRIX_MARKERS,
        "0.7.0 acceptance matrix markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.7.0 acceptance matrix markers",
        pass_count,
        failures.len(),
    );
    check_forbidden_markers(
        RELEASE_070_ACCEPTANCE_MATRIX_PATH,
        &release_070_acceptance_matrix,
        RELEASE_070_ACCEPTANCE_MATRIX_RETIRED_MARKERS,
        "retired 0.7.0 acceptance lanes",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_forbidden_markers: retired 0.7.0 acceptance lanes",
        pass_count,
        failures.len(),
    );
    check_release_nonacceptance_semantics(
        RELEASE_070_ACCEPTANCE_MATRIX_PATH,
        &release_070_acceptance_matrix,
        collect_release_070_nonacceptance_issues,
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_release_nonacceptance_semantics",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_080_DOC_PATH,
        &release_080_doc,
        RELEASE_080_DOC_MARKERS,
        "0.8.0 release contract markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.8.0 release contract markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        RELEASE_080_ACCEPTANCE_MATRIX_PATH,
        &release_080_acceptance_matrix,
        RELEASE_080_ACCEPTANCE_MATRIX_MARKERS,
        "0.8.0 acceptance matrix markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: 0.8.0 acceptance matrix markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        COMMON_SPAWN_REQUEST_PATH,
        &common_spawn_request,
        COMMON_SPAWN_REQUEST_STRICT_MARKERS,
        "strict spawn builder markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: strict spawn builder markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        ORCH_REQUEST_V2_PATH,
        &orch_request_v2,
        ORCH_REQUEST_V2_STRICT_MARKERS,
        "strict oci import posture markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: strict oci import posture markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        ORCH_REQUEST_V3_PATH,
        &orch_request_v3,
        ORCH_REQUEST_V3_STRICT_MARKERS,
        "strict v3 package posture markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: strict v3 package posture markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        DIAGNOSTICS_REMOTE_OPS_PATH,
        &diagnostics_remote_ops,
        DIAGNOSTICS_REMOTE_OPS_SECURITY_FLOOR_MARKERS,
        "diagnostics RemoteOps security-floor markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: diagnostics RemoteOps security-floor markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        XTASK_APP_PATH,
        &xtask_app,
        XTASK_APP_STRICT_MARKERS,
        "xtask app strict markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: xtask app strict markers",
        pass_count,
        failures.len(),
    );
    check_forbidden_markers(
        XTASK_APP_PATH,
        &xtask_app,
        XTASK_APP_RETIRED_ACCEPTANCE_MARKERS,
        "retired app acceptance/auth fallback surfaces",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_forbidden_markers: retired app acceptance/auth fallback surfaces",
        pass_count,
        failures.len(),
    );
    match extract_braced_item(&xtask_app, "pub enum AppCommand") {
        Some(app_command) => {
            let tokens = rust_lexical_tokens(app_command);
            if tokens
                .windows(2)
                .any(|window| window[0] == "token" && window[1] == ":")
            {
                failures.push(
                    "xtask app command surface must not accept a raw RemoteOps token field"
                        .to_string(),
                );
            } else {
                pass_count += 1;
            }
        }
        None => failures.push("xtask app command surface is not parseable".to_string()),
    }
    run_timing::mark(
        "match extract_braced_item(&xtask_app, \"pub enum AppCommand\")",
        pass_count,
        failures.len(),
    );
    check_remote_ops_credential_authority_boundary(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_remote_ops_credential_authority_boundary",
        pass_count,
        failures.len(),
    );
    check_remote_ops_authenticated_transport_legacy_inventory(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_remote_ops_authenticated_transport_legacy_inventory",
        pass_count,
        failures.len(),
    );
    let retired_remote_ops_legacy_paths_present =
        existing_files_or_nonempty_directories(RETIRED_REMOTE_OPS_LEGACY_PATHS);
    run_timing::mark(
        "let retired_remote_ops_legacy_paths_present",
        pass_count,
        failures.len(),
    );
    if retired_remote_ops_legacy_paths_present.is_empty() {
        pass_count += 1;
    } else {
        failures.push(format!(
            "retired RemoteOps UDP/MCP/QUIC compatibility paths must remain deleted: {}",
            retired_remote_ops_legacy_paths_present.join(", ")
        ));
    }
    run_timing::mark(
        "if retired_remote_ops_legacy_paths_present.is_empty()",
        pass_count,
        failures.len(),
    );
    let retired_text_proof_paths_present = RETIRED_TEXT_PROOF_PATHS
        .iter()
        .copied()
        .filter(|path| Path::new(path).exists())
        .collect::<Vec<_>>();
    run_timing::mark(
        "let retired_text_proof_paths_present",
        pass_count,
        failures.len(),
    );
    if retired_text_proof_paths_present.is_empty() {
        pass_count += 1;
    } else {
        failures.push(format!(
            "retired text proof modules must remain deleted: {}",
            retired_text_proof_paths_present.join(", ")
        ));
    }
    run_timing::mark(
        "if retired_text_proof_paths_present.is_empty()",
        pass_count,
        failures.len(),
    );
    let mut retired_kernel_proc_cap_paths_present = Vec::new();
    run_timing::mark(
        "let retired_kernel_proc_cap_paths_present",
        pass_count,
        failures.len(),
    );
    for path in RETIRED_KERNEL_PROC_CAP_LEGACY_PATHS {
        if boundary_policy_resolve_repo_path(Path::new(path))?.exists() {
            retired_kernel_proc_cap_paths_present.push(*path);
        }
    }
    run_timing::mark(
        "for path in RETIRED_KERNEL_PROC_CAP_LEGACY_PATHS",
        pass_count,
        failures.len(),
    );
    if retired_kernel_proc_cap_paths_present.is_empty() {
        pass_count += 1;
    } else {
        failures.push(format!(
            "retired kernel Proc/Cap compatibility sources must remain deleted: {}",
            retired_kernel_proc_cap_paths_present.join(", ")
        ));
    }
    run_timing::mark(
        "if retired_kernel_proc_cap_paths_present.is_empty()",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        LINUX_COMPAT_ARCH_SYSCALL_PATH,
        &linux_compat_arch_syscall,
        LINUX_COMPAT_SYSCALL_LANE_MARKERS,
        "explicit Linux ABI and Kagiroi Exo syscall lanes",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: explicit Linux ABI and Kagiroi Exo syscall lanes",
        pass_count,
        failures.len(),
    );
    let mut ambiguous_syscall_surfaces = Vec::new();
    run_timing::mark("let ambiguous_syscall_surfaces", pass_count, failures.len());
    for entry in glob(LINUX_COMPAT_SYSCALL_SOURCE_GLOB)
        .with_context(|| format!("invalid glob: {LINUX_COMPAT_SYSCALL_SOURCE_GLOB}"))?
    {
        let path = entry
            .with_context(|| format!("failed to enumerate {LINUX_COMPAT_SYSCALL_SOURCE_GLOB}"))?;
        let contents = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        for marker in ambiguous_raw_syscall_identifiers(contents.as_str()) {
            ambiguous_syscall_surfaces.push(format!("{}:{marker}", path.display()));
        }
    }
    run_timing::mark(
        "for entry in glob(LINUX_COMPAT_SYSCALL_SOURCE_GLOB)",
        pass_count,
        failures.len(),
    );
    if ambiguous_syscall_surfaces.is_empty() {
        pass_count += 1;
    } else {
        failures.push(format!(
            "linux_compat must not restore ABI-ambiguous raw syscall entrypoints: {}",
            ambiguous_syscall_surfaces.join(", ")
        ));
    }
    run_timing::mark(
        "if ambiguous_syscall_surfaces.is_empty()",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        XTASK_VERIFY_PATH,
        &xtask_verify,
        XTASK_VERIFY_080_MARKERS,
        "xtask verify 0.8.0 topology markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: xtask verify 0.8.0 topology markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        XTASK_VERIFY_PATH,
        &xtask_verify,
        XTASK_VERIFY_060_MARKERS,
        "xtask verify 0.6.0 causal chain markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: xtask verify 0.6.0 causal chain markers",
        pass_count,
        failures.len(),
    );
    check_required_markers(
        XTASK_REMOTE_OPS_PATH,
        &xtask_remote_ops,
        XTASK_REMOTE_OPS_SECURITY_FLOOR_MARKERS,
        "xtask RemoteOps security-floor markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: xtask RemoteOps security-floor markers",
        pass_count,
        failures.len(),
    );
    check_aarch64_paging_phys_kva_guard(&aarch64_paging, &mut failures, &mut pass_count);
    run_timing::mark(
        "check_aarch64_paging_phys_kva_guard",
        pass_count,
        failures.len(),
    );
    check_aarch64_return_frontiers(
        &xtask_aarch64_exception_return_inventory,
        &aarch64_entry,
        &aarch64_exception,
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark("check_aarch64_return_frontiers", pass_count, failures.len());
    let kernel_files = read_boundary_rust_sources("kernel/src")?;
    let abi_files = read_boundary_rust_sources("abi/src")?;
    let library_files = read_boundary_rust_sources("libraryOS")?;
    let kernel_sources = kernel_files.iter().map(borrow_source).collect::<Vec<_>>();
    check_linux_nr94_residual_contract(
        &linux_operation,
        &linux_bridge,
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_linux_nr94_residual_contract",
        pass_count,
        failures.len(),
    );
    check_linux_terminal_control_endpoint_contract(
        LinuxTerminalControlEndpointSources {
            abi_syscall: &abi_syscall,
            aarch64_trap: &aarch64_irq_bind,
            x86_64_syscall_table: &x86_64_syscall_table,
            linux_bridge: &linux_bridge,
            service_binding: &service_binding,
        },
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_linux_terminal_control_endpoint_contract",
        pass_count,
        failures.len(),
    );
    let endpoint_sources = kernel_sources
        .iter()
        .copied()
        .chain(library_files.iter().map(borrow_source))
        .collect::<Vec<_>>();
    record_source_inventory(
        "Linux terminal control endpoint repo-wide production inventory",
        collect_linux_terminal_control_endpoint_repo_wide_issues(&endpoint_sources),
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_linux_terminal_control_endpoint_repo_wide_boundary",
        pass_count,
        failures.len(),
    );
    drop(abi_files);
    drop(library_files);
    check_terminal_production_origin_callsite_inventory(
        &kernel_sources,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_terminal_production_origin_callsite_inventory",
        pass_count,
        failures.len(),
    );
    record_source_inventory(
        "Kernel terminal park source inventory",
        collect_kernel_terminal_park_source_issues(&kernel_sources),
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_kernel_terminal_park_source_inventory",
        pass_count,
        failures.len(),
    );
    check_fail_stop_convergence(
        &aarch64_proc,
        &aarch64_proc_mem,
        &aarch64_usermode_context,
        &mapping_lease,
        &sched_hint_adapter,
        &sched_waitset,
        &sched_hint_core,
        &res_table,
        &stop_primitive,
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark("check_fail_stop_convergence", pass_count, failures.len());
    check_versioned_hint_contract(
        &sched_hint_core,
        &sched_hint_adapter,
        Path::new(LEGACY_SCHED_HINT_PATH).exists(),
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark("check_versioned_hint_contract", pass_count, failures.len());
    // These inventories have historically used absolute paths, anchored
    // at the declared root rather than at the current working directory.
    let inventory_root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    let rooted_files =
        read_boundary_rust_sources(inventory_root.join("kernel/src").to_string_lossy().as_ref())?;
    let rooted_sources = rooted_files.iter().map(borrow_source).collect::<Vec<_>>();
    record_source_inventory(
        "versioned scheduler hint repo-wide consumer boundary",
        collect_versioned_hint_repo_wide_issues(&rooted_sources),
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_versioned_hint_repo_wide_boundary",
        pass_count,
        failures.len(),
    );
    drop(kernel_files);
    record_source_inventory(
        "execution introduction publication inventory",
        collect_execution_introduction_publication_inventory_issues(
            &inventory_root,
            &rooted_sources,
        ),
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_execution_introduction_publication_inventory",
        pass_count,
        failures.len(),
    );
    drop(rooted_files);
    check_required_markers(
        MCP_BRIDGE_PATH,
        &bridge_src,
        MCP_BRIDGE_STRICT_MARKERS,
        "mcp bridge strict markers",
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_required_markers: mcp bridge strict markers",
        pass_count,
        failures.len(),
    );
    check_release_budget_category(
        &release_budgets,
        "service_linux_compat",
        SERVICE_LINUX_COMPAT_BASELINE_PATH,
        collect_service_linux_compat_file_counts()?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_release_budget_category: service_linux_compat",
        pass_count,
        failures.len(),
    );
    check_release_budget_category(
        &release_budgets,
        "allow_unsigned",
        ALLOW_UNSIGNED_BASELINE_PATH,
        collect_pattern_counts(STRICT_DEFAULT_ROOTS, "ALLOW_UNSIGNED")?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_release_budget_category: allow_unsigned",
        pass_count,
        failures.len(),
    );
    check_release_budget_category(
        &release_budgets,
        "root_namespace",
        ROOT_NAMESPACE_BASELINE_PATH,
        collect_pattern_counts(STRICT_DEFAULT_ROOTS, "NamespaceId::root()")?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_release_budget_category: root_namespace",
        pass_count,
        failures.len(),
    );
    check_release_budget_category(
        &release_budgets,
        "kernel_linux_personality",
        KERNEL_LINUX_PERSONALITY_LINE_BASELINE_PATH,
        collect_kernel_linux_personality_line_counts()?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_release_budget_category: kernel_linux_personality",
        pass_count,
        failures.len(),
    );

    check_count_baseline(
        "service->linux_compat direct refs",
        SERVICE_LINUX_COMPAT_BASELINE_PATH,
        collect_service_linux_compat_file_counts()?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: service->linux_compat direct refs",
        pass_count,
        failures.len(),
    );
    check_count_baseline(
        "service->linux_compat Cargo deps",
        SERVICE_LINUX_COMPAT_CARGO_BASELINE_PATH,
        collect_linux_compat_manifest_dep_counts(SERVICE_LINUX_COMPAT_MANIFESTS)?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: service->linux_compat Cargo deps",
        pass_count,
        failures.len(),
    );
    check_exception_register(&exception_register, &mut failures, &mut pass_count)?;
    run_timing::mark("check_exception_register", pass_count, failures.len());
    check_service_manifest_direct_linux_compat(
        &exception_register,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_service_manifest_direct_linux_compat",
        pass_count,
        failures.len(),
    );
    check_displayos_orchestrator_boundary(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_displayos_orchestrator_boundary",
        pass_count,
        failures.len(),
    );
    check_displayos_shadow_owner_regressions(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_displayos_shadow_owner_regressions",
        pass_count,
        failures.len(),
    );
    check_dma_registration_surface_boundary(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_dma_registration_surface_boundary",
        pass_count,
        failures.len(),
    );
    step_order::check(&mut failures, &mut pass_count)?;
    run_timing::mark("step_order", pass_count, failures.len());
    check_x86_64_logical_topology_boundary(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_x86_64_logical_topology_boundary",
        pass_count,
        failures.len(),
    );
    check_x86_64_page_table_writer_boundary(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_x86_64_page_table_writer_boundary",
        pass_count,
        failures.len(),
    );
    check_aarch64_descriptor_writer_boundary(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_aarch64_descriptor_writer_boundary",
        pass_count,
        failures.len(),
    );
    check_with_state_mut_lock_boundary(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_with_state_mut_lock_boundary",
        pass_count,
        failures.len(),
    );
    check_networkos_direct_service_switch_contract_parity(
        &linux_bridge,
        &exit_fence,
        &aarch64_sched_syscall,
        &mut failures,
        &mut pass_count,
    );
    run_timing::mark(
        "check_networkos_direct_service_switch_contract_parity",
        pass_count,
        failures.len(),
    );
    let actual = collect_kernel_linux_personality_line_counts()?;
    let category = release_budgets
        .categories
        .get("kernel_linux_personality")
        .context("missing kernel Linux personality category")?;
    match personality_ownership::check(&actual, &category.ownership_reviews) {
        Ok(()) => pass_count += 1,
        Err(err) => failures.push(format!("kernel Linux personality ownership\n  {err}")),
    }
    run_timing::mark(
        "kernel Linux personality ownership",
        pass_count,
        failures.len(),
    );
    check_kernel_linux_boundary_inventory(&mut failures, &mut pass_count, probes)?;
    run_timing::mark(
        "check_kernel_linux_boundary_inventory",
        pass_count,
        failures.len(),
    );
    check_count_baseline(
        "ALLOW_UNSIGNED hotspots",
        ALLOW_UNSIGNED_BASELINE_PATH,
        collect_pattern_counts(STRICT_DEFAULT_ROOTS, "ALLOW_UNSIGNED")?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: ALLOW_UNSIGNED hotspots",
        pass_count,
        failures.len(),
    );
    check_count_baseline(
        "NamespaceId::root() hotspots",
        ROOT_NAMESPACE_BASELINE_PATH,
        collect_pattern_counts(STRICT_DEFAULT_ROOTS, "NamespaceId::root()")?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: NamespaceId::root() hotspots",
        pass_count,
        failures.len(),
    );
    check_count_baseline(
        "DisplayOS storage speculative registration regressions",
        DISPLAYOS_STORAGE_SPECULATIVE_REGISTRATION_BASELINE_PATH,
        collect_pattern_counts_any(
            DISPLAYOS_STORAGE_BOOTSTRAP_ROOTS,
            &[
                "spawn_post_hint",
                "assume_alive",
                "preseed_storage_pid_cache(",
            ],
        )?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: DisplayOS storage speculative registration regressions",
        pass_count,
        failures.len(),
    );
    check_count_baseline(
        "DisplayOS Wayland dead bootstrap scheduler regressions",
        DISPLAYOS_WAYLAND_BOOTSTRAP_DEAD_PATHS_BASELINE_PATH,
        collect_pattern_counts_any(
            DISPLAYOS_WAYLAND_RUNTIME_ROOTS,
            &[
                "wayland_runtime_bootstrap_tick",
                "runtime_active_after_bootstrap",
                "bootstrap_progress_handoff_enter",
                "bootstrap_drive_enter",
            ],
        )?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: DisplayOS Wayland dead bootstrap scheduler regressions",
        pass_count,
        failures.len(),
    );
    check_count_baseline(
        "DisplayOS dead autospawn caller regressions",
        DISPLAYOS_DEAD_AUTOSPAWN_CALLERS_BASELINE_PATH,
        collect_dead_autospawn_caller_counts(DISPLAYOS_DEAD_AUTOSPAWN_CALLER_ROOTS)?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: DisplayOS dead autospawn caller regressions",
        pass_count,
        failures.len(),
    );
    check_count_baseline(
        "DisplayOS orch_executor local authority regressions",
        DISPLAYOS_ORCH_EXECUTOR_LOCAL_AUTHORITY_BASELINE_PATH,
        collect_pattern_counts_any(
            DISPLAYOS_ORCH_EXECUTOR_ROOTS,
            &[
                "orchestrator_drive_recovery(",
                "orchestrator_gate_tick(",
                "orchestrator_auto_fail(",
            ],
        )?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: DisplayOS orch_executor local authority regressions",
        pass_count,
        failures.len(),
    );
    check_count_baseline(
        "DisplayOS boot init explicit shadow disable regressions",
        DISPLAYOS_BOOT_INIT_EXPLICIT_SHADOW_DISABLE_BASELINE_PATH,
        collect_pattern_counts(DISPLAYOS_BOOT_INIT_ROOTS, "set_orchestrator_enabled(false)")?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: DisplayOS boot init explicit shadow disable regressions",
        pass_count,
        failures.len(),
    );
    check_count_baseline(
        "DisplayOS spawn_ack coarse kick regressions",
        DISPLAYOS_SPAWN_ACK_COARSE_KICK_BASELINE_PATH,
        collect_pattern_counts_any(
            DISPLAYOS_ORCH_SPAWN_ROOTS,
            &["spawn_ack_network", "spawn_ack_net", "spawn_ack_user"],
        )?,
        &mut failures,
        &mut pass_count,
    )?;
    run_timing::mark(
        "check_count_baseline: DisplayOS spawn_ack coarse kick regressions",
        pass_count,
        failures.len(),
    );
    check_process_custody_validator_caller_inventory(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_process_custody_validator_caller_inventory",
        pass_count,
        failures.len(),
    );
    check_type_08_caller_zero_source_guard(&mut failures, &mut pass_count)?;
    run_timing::mark(
        "check_type_08_caller_zero_source_guard",
        pass_count,
        failures.len(),
    );
    check_workspace_entry_boundary(&mut failures, &mut pass_count)?;
    run_timing::mark("check_workspace_entry_boundary", pass_count, failures.len());

    let report = BoundaryPolicyCheckReportV1::from_observations(pass_count, failures)?;
    Ok(report)
}

fn existing_files_or_nonempty_directories<'a>(paths: &[&'a str]) -> Vec<&'a str> {
    paths
        .iter()
        .copied()
        .filter(|path| {
            let path = Path::new(path);
            path.is_file()
                || path
                    .read_dir()
                    .is_ok_and(|mut entries| entries.next().is_some())
        })
        .collect()
}

/// Terminal parks the Kernel may keep: the stop primitive's own park, the
/// idle entries and the asm parks that run before any stop record can be
/// written. (path, owning `fn` or asm label, why). Every other terminal wait
/// or spin must enter `crate::stop::kernel_stop`.
const KERNEL_TERMINAL_PARK_SOURCE_ALLOWLIST: &[(&str, &str, &str)] = &[
    (STOP_PRIMITIVE_PATH, "fn park", "single stop primitive park"),
    (
        "kernel/src/arch/aarch64/entry.rs",
        "_start",
        "boot entry after the non-returning Kernel entry",
    ),
    (
        "kernel/src/arch/aarch64/entry.rs",
        "__aarch64_secondary_entry",
        "secondary entry park before a stack exists",
    ),
    (
        "kernel/src/arch/aarch64/entry.rs",
        "__kagiroi_secondary_idle_loop",
        "fixed AArch64 idle entry",
    ),
    (
        AARCH64_EXCEPTION_PATH,
        "__kagiroi_el1_fatal_unavailable_v1",
        "EL1 fatal vector park before a stack or slot exists",
    ),
    (
        "kernel/src/arch/x86_64/ap.rs",
        "fn ap_main",
        "x86_64 AP idle entry",
    ),
    (
        "kernel/src/shell/mod.rs",
        "fn run_shell",
        "x86_64 BSP diagnostic-shell idle entry",
    ),
];

/// Exact count of wait-instruction tokens per Kernel production source. Each
/// non-allowlisted use is a bounded wait that returns to its caller; a changed
/// count must be classified again (bounded wait or `kernel_stop`).
const KERNEL_WAIT_INSTRUCTION_SOURCE_INVENTORY: &[(&str, usize)] = &[
    // idle entry, secondary entry park, secondary accept wait (`wfe`)
    ("kernel/src/arch/aarch64/entry.rs", 3),
    // EL1 fatal vector park before a stack or slot exists
    (AARCH64_EXCEPTION_PATH, 1),
    // one masked-frontier wait, then exception return
    // The registered waiter also accepts an event and always rechecks its registration.
    // A published-wake wait also admits one masked WFI site. It rechecks the
    // sequence and interrupt count after each WFI, at most eight times per probe.
    ("kernel/src/arch/aarch64/usermode/context.rs", 3),
    // `use` + AP idle entry
    ("kernel/src/arch/x86_64/ap.rs", 2),
    // The shared WaitSet rechecks readiness. Native exit no longer parks here.
    (
        "kernel/src/arch/x86_64/syscall/handlers/wait_kill_alloc.rs",
        1,
    ),
    // scancode waits that return input
    ("kernel/src/drivers/arch/x86_64/keyboard.rs", 1),
    // `halt_cpu` wrapper and its single `hlt`
    ("kernel/src/shell/arch/x86_64.rs", 2),
    // diagnostic-shell idle entry
    ("kernel/src/shell/mod.rs", 1),
    // stop primitive park, one per architecture
    (STOP_PRIMITIVE_PATH, 2),
];

const KERNEL_WAIT_INSTRUCTION_TOKENS: [&str; 5] =
    ["wfi", "wfe", "hlt", "enable_and_hlt", "halt_cpu"];

/// Production code with comments and cfg(test) items blanked but string
/// literals kept (asm text). Positions match `source`.
fn rust_production_code_preserving_literals(source: &str) -> String {
    let literals = rust_code_without_comments_preserving_literals(source);
    let stripped = rust_code_without_comments_and_strings(source);
    let production = rust_production_code(source);
    if production.len() != literals.len() || stripped.len() != literals.len() {
        return literals;
    }
    let (production, stripped) = (production.as_bytes(), stripped.as_bytes());
    let mut output = literals.into_bytes();
    let mut index = 0;
    while index < production.len() {
        if !production[index].is_ascii_whitespace() {
            index += 1;
            continue;
        }
        let start = index;
        while index < production.len() && production[index].is_ascii_whitespace() {
            index += 1;
        }
        if stripped[start..index]
            .iter()
            .any(|byte| !byte.is_ascii_whitespace())
        {
            for byte in &mut output[start..index] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        }
    }
    String::from_utf8(output).unwrap_or_default()
}

fn kernel_source_token_offsets(code: &str, token: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let is_identifier = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    code.match_indices(token)
        .map(|(offset, _)| offset)
        .filter(|offset| {
            (*offset == 0 || !is_identifier(bytes[offset - 1]))
                && bytes
                    .get(offset + token.len())
                    .is_none_or(|byte| !is_identifier(*byte))
        })
        .collect()
}

fn kernel_enclosing_fn_name(code: &str, offset: usize) -> Option<String> {
    let start = kernel_source_token_offsets(&code[..offset], "fn")
        .into_iter()
        .next_back()?;
    let name: String = code[start + 2..]
        .trim_start()
        .chars()
        .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
        .collect();
    (!name.is_empty()).then(|| format!("fn {name}"))
}

/// Terminal parks of one production source: `loop` bodies with no exit that
/// only wait or spin, asm waits closed by an unconditional branch, and asm
/// self-branches. Returns (owner, line) per site.
fn collect_kernel_terminal_park_sites(literals: &str) -> Vec<(String, usize)> {
    let code = rust_code_without_comments_and_strings(literals);
    let line_of = |offset: usize| literals[..offset].matches('\n').count() + 1;
    let mut sites = Vec::new();
    for offset in kernel_source_token_offsets(&code, "loop") {
        if !code[offset + 4..].trim_start().starts_with('{') {
            continue;
        }
        let Some(body) = extract_braced_item_from_start(literals, offset) else {
            continue;
        };
        let body_code = rust_code_without_comments_and_strings(body);
        let exits = ["break", "return"]
            .iter()
            .any(|token| !kernel_source_token_offsets(&body_code, token).is_empty())
            || body_code.contains('?');
        let open = body.find('{').unwrap_or(0);
        let inner = normalize_rust_source(&body[open + 1..body.len().saturating_sub(1)]);
        let waits = inner.is_empty()
            || inner.contains("spin_loop()")
            || KERNEL_WAIT_INSTRUCTION_TOKENS
                .iter()
                .any(|token| !kernel_source_token_offsets(body, token).is_empty());
        if !exits && waits {
            let owner =
                kernel_enclosing_fn_name(&code, offset).unwrap_or_else(|| "<item>".to_string());
            sites.push((owner, line_of(offset)));
        }
    }
    let mut owner_label = String::from("<asm>");
    let lines: Vec<(usize, &str)> = literals.lines().enumerate().collect();
    for (index, (line, text)) in lines.iter().enumerate() {
        let trimmed = text.trim();
        let Some(literal) = trimmed
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix("\",").or_else(|| rest.strip_suffix('"')))
        else {
            continue;
        };
        let literal = literal.trim();
        if let Some(label) = literal.strip_suffix(':')
            && label
                .chars()
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && label
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            owner_label = label.to_string();
            continue;
        }
        let instruction = literal.rsplit(':').next().unwrap_or(literal).trim();
        let next_branch = lines
            .get(index + 1)
            .map(|(_, next)| next.trim().trim_start_matches('"').trim_start())
            .is_some_and(|next| next.starts_with("b ") || next.starts_with("jmp "));
        let parks =
            instruction == "b ." || (["wfi", "wfe", "hlt"].contains(&instruction) && next_branch);
        if parks {
            sites.push((owner_label.clone(), line + 1));
        }
    }
    sites
}

fn collect_kernel_terminal_park_source_issues(sources: &[(&str, &str)]) -> Vec<String> {
    let mut issues = Vec::new();
    let mut allowed_seen = vec![false; KERNEL_TERMINAL_PARK_SOURCE_ALLOWLIST.len()];
    let mut inventory_seen = vec![false; KERNEL_WAIT_INSTRUCTION_SOURCE_INVENTORY.len()];
    for (path, source) in sources {
        let production = rust_production_code_preserving_literals(source);
        for (owner, line) in collect_kernel_terminal_park_sites(&production) {
            let allowed = KERNEL_TERMINAL_PARK_SOURCE_ALLOWLIST.iter().position(
                |(allowed_path, allowed_owner, _)| {
                    // Rust owners match exactly; an asm label also covers
                    // its own `_begin`/`_end` sub-labels.
                    allowed_path == path
                        && (owner == *allowed_owner
                            || (!allowed_owner.starts_with("fn ")
                                && owner.starts_with(&format!("{allowed_owner}_"))))
                },
            );
            match allowed {
                Some(index) => allowed_seen[index] = true,
                None => issues.push(format!(
                    "{path}:{line}: terminal park in `{owner}` outside the stop primitive and idle entries; enter crate::stop::kernel_stop"
                )),
            }
        }
        let count: usize = KERNEL_WAIT_INSTRUCTION_TOKENS
            .iter()
            .map(|token| kernel_source_token_offsets(&production, token).len())
            .sum();
        let expected = KERNEL_WAIT_INSTRUCTION_SOURCE_INVENTORY
            .iter()
            .position(|(inventory_path, _)| inventory_path == path);
        match expected {
            Some(index) => {
                inventory_seen[index] = true;
                let expected = KERNEL_WAIT_INSTRUCTION_SOURCE_INVENTORY[index].1;
                if count != expected {
                    issues.push(format!(
                        "{path}: wait-instruction count {count} != inventory {expected}; classify each new wait as bounded or route it through crate::stop::kernel_stop"
                    ));
                }
            }
            None if count != 0 => issues.push(format!(
                "{path}: {count} wait instruction(s) missing from the Kernel wait inventory"
            )),
            None => {}
        }
    }
    for (index, seen) in allowed_seen.iter().enumerate() {
        if !seen {
            let (path, owner, _) = KERNEL_TERMINAL_PARK_SOURCE_ALLOWLIST[index];
            issues.push(format!(
                "stale terminal-park allowlist entry {path} `{owner}`"
            ));
        }
    }
    for (index, seen) in inventory_seen.iter().enumerate() {
        if !seen {
            let (path, _) = KERNEL_WAIT_INSTRUCTION_SOURCE_INVENTORY[index];
            issues.push(format!("stale Kernel wait inventory entry {path}"));
        }
    }
    issues
}

// One read per file in each inventory. Keep the three roots distinct:
// only the first two audits cover the ABI, and the endpoint audit also
// needs libraryOS. The remaining inventories inspect the Kernel alone.
fn read_boundary_rust_sources(root: &str) -> Result<Vec<(String, String)>> {
    collect_rs_paths(root)?
        .into_iter()
        .map(|path| {
            let source = fs::read_to_string(&path)
                .with_context(|| format!("failed to read boundary source {path}"))?;
            Ok((path, source))
        })
        .collect()
}

fn borrow_source((path, source): &(String, String)) -> (&str, &str) {
    (path.as_str(), source.as_str())
}

fn record_source_inventory(
    label: &str,
    issues: Vec<String>,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!("{label}\n  {}", issues.join("\n  ")));
    }
}

fn check_terminal_production_origin_callsite_inventory(
    sources: &[(&str, &str)],
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let mut assembly_paths = Vec::new();
    for extension in ["S", "s", "asm"] {
        let pattern = format!("kernel/src/**/*.{extension}");
        for entry in glob(&pattern).with_context(|| format!("invalid glob {pattern}"))? {
            let path = entry.with_context(|| format!("glob walk failed for {pattern}"))?;
            if path.is_file() {
                assembly_paths.push(normalize_path(path.as_path()));
            }
        }
    }
    assembly_paths.sort();
    assembly_paths.dedup();
    let mut owned_assembly_sources = Vec::with_capacity(assembly_paths.len());
    for path in assembly_paths {
        let source = fs::read_to_string(&path)
            .with_context(|| format!("failed to read terminal external assembly {path}"))?;
        owned_assembly_sources.push((path, source));
    }
    let assembly_sources = owned_assembly_sources
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect::<Vec<_>>();
    let issues = collect_terminal_production_origin_callsite_issues(sources, &assembly_sources);
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "Terminal compositor repo-wide production-origin callsite inventory\n  {}",
            issues.join("\n  ")
        ));
    }
    Ok(())
}

fn collect_terminal_production_origin_callsite_issues(
    sources: &[(&str, &str)],
    assembly_sources: &[(&str, &str)],
) -> Vec<String> {
    let symbols = [
        "__kagiroi_production_execution_set_terminal_cleanup_entry",
        "__kagiroi_production_execution_set_terminal_prefrontier_recovery_entry",
        "__kagiroi_caller_park_terminal_handoff_once",
    ];
    let mut issues = Vec::new();
    for (path, source) in sources {
        let production = rust_code_without_cfg_test_items_exact(source);
        for symbol in symbols {
            if production.contains(symbol) && rust_identifier_count(&production, symbol) != 0 {
                issues.push(format!(
                    "retired terminal entry `{symbol}` referenced in {path}"
                ));
            }
        }
        for block in collect_rust_executable_asm_blocks(source) {
            for symbol in symbols {
                if block
                    .projections()
                    .any(|body| asm_exact_identifier_count(body, symbol, false) != 0)
                {
                    issues.push(format!(
                        "unauthorized executable Rust `{}!` reference to retired terminal entry `{symbol}` in {path}",
                        block.macro_name,
                    ));
                }
            }
        }
    }
    for (path, source) in assembly_sources {
        for symbol in symbols {
            if asm_exact_identifier_count(source, symbol, path.ends_with(".asm")) != 0 {
                issues.push(format!("external assembly must not reference retired terminal entry `{symbol}` in {path}"));
            }
        }
    }
    issues
}

/// Extract only string literals that are arguments to executable `asm!` or
/// `global_asm!` invocations. The position-preserving sanitized source keeps
/// comments and ordinary strings from masquerading as macro invocations.
struct RustExecutableAsmBlock {
    macro_name: String,
    canonical_body: String,
    concatenated_body: Option<String>,
}

impl RustExecutableAsmBlock {
    fn projections(&self) -> impl Iterator<Item = &str> {
        core::iter::once(self.canonical_body.as_str()).chain(self.concatenated_body.as_deref())
    }
}

fn collect_rust_executable_asm_blocks(source: &str) -> Vec<RustExecutableAsmBlock> {
    let sanitized = rust_code_without_comments_and_strings(source);
    let code = sanitized.as_bytes();
    let mut blocks = Vec::new();
    let mut index = 0usize;
    while index < code.len() {
        if code[index] != b'_' && !code[index].is_ascii_alphabetic() {
            index += 1;
            continue;
        }
        let identifier_start = index;
        index += 1;
        while index < code.len() && (code[index] == b'_' || code[index].is_ascii_alphanumeric()) {
            index += 1;
        }
        let identifier = &sanitized[identifier_start..index];
        if identifier != "asm" && identifier != "global_asm" {
            continue;
        }
        let mut cursor = index;
        while code
            .get(cursor)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            cursor += 1;
        }
        if code.get(cursor) != Some(&b'!') {
            continue;
        }
        cursor += 1;
        while code
            .get(cursor)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            cursor += 1;
        }
        if code.get(cursor) != Some(&b'(') {
            continue;
        }
        let open = cursor;
        cursor += 1;
        let mut depth = 1usize;
        while cursor < code.len() && depth != 0 {
            match code[cursor] {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            cursor += 1;
        }
        if depth != 0 {
            break;
        }
        let close = cursor - 1;
        let literals = collect_rust_string_literal_contents(&source[open + 1..close]);
        let canonical_body = literals.join("\n");
        let concatenated_body = (literals.len() > 1).then(|| literals.concat());
        blocks.push(RustExecutableAsmBlock {
            macro_name: identifier.to_string(),
            canonical_body,
            concatenated_body,
        });
        index = cursor;
    }
    blocks
}

fn collect_rust_string_literal_contents(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut literals = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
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
                    depth = depth.saturating_sub(1);
                    index += 2;
                } else {
                    index += 1;
                }
            }
            continue;
        }
        let raw_start = if bytes.get(index) == Some(&b'r') {
            Some(index)
        } else if bytes.get(index..index + 2) == Some(b"br") {
            Some(index)
        } else {
            None
        };
        if let Some(raw_start) = raw_start {
            if let Some(end) = rust_raw_string_end(bytes, raw_start) {
                let mut quote = raw_start + usize::from(bytes[raw_start] == b'b') + 1;
                while bytes.get(quote) == Some(&b'#') {
                    quote += 1;
                }
                if bytes.get(quote) == Some(&b'"') {
                    let hash_count = quote - raw_start - usize::from(bytes[raw_start] == b'b') - 1;
                    let content_end = end.saturating_sub(hash_count + 1);
                    literals.push(source[quote + 1..content_end].to_string());
                    index = end;
                    continue;
                }
            }
        }
        let quote = if bytes[index] == b'"' {
            Some(index)
        } else if bytes.get(index..index + 2) == Some(b"b\"") {
            Some(index + 1)
        } else {
            None
        };
        if let Some(quote) = quote {
            let end = rust_quoted_literal_end(bytes, quote, b'"');
            let content_end = end.saturating_sub(1);
            let content = decode_rust_string_fragment(&source[quote + 1..content_end]);
            literals.push(content);
            index = end;
            continue;
        }
        if bytes[index] == b'\'' {
            index = rust_quoted_literal_end(bytes, index, b'\'');
            continue;
        }
        index += 1;
    }
    literals
}

fn decode_rust_string_fragment(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut characters = source.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        let Some(escaped) = characters.next() else {
            output.push('\\');
            break;
        };
        match escaped {
            'n' => output.push('\n'),
            'r' => output.push('\r'),
            't' => output.push('\t'),
            '0' => output.push('\0'),
            '\\' => output.push('\\'),
            '"' => output.push('"'),
            '\'' => output.push('\''),
            '\n' => {
                while characters
                    .peek()
                    .is_some_and(|next| next.is_ascii_whitespace())
                {
                    characters.next();
                }
            }
            'x' => {
                let high = characters.next().and_then(|digit| digit.to_digit(16));
                let low = characters.next().and_then(|digit| digit.to_digit(16));
                if let (Some(high), Some(low)) = (high, low) {
                    output.push(char::from((high * 16 + low) as u8));
                }
            }
            'u' if characters.next_if_eq(&'{').is_some() => {
                let mut value = 0u32;
                let mut valid = false;
                for digit in characters.by_ref() {
                    if digit == '}' {
                        break;
                    }
                    if digit == '_' {
                        continue;
                    }
                    let Some(digit) = digit.to_digit(16) else {
                        valid = false;
                        break;
                    };
                    valid = true;
                    value = value.saturating_mul(16).saturating_add(digit);
                }
                if valid {
                    if let Some(character) = char::from_u32(value) {
                        output.push(character);
                    }
                }
            }
            other => output.push(other),
        }
    }
    output
}

fn asm_exact_identifier_count(source: &str, symbol: &str, semicolon_is_comment: bool) -> usize {
    let source = asm_without_block_comments(source);
    source
        .lines()
        .map(|line| asm_line_without_comments(line, semicolon_is_comment))
        .map(asm_without_quoted_strings)
        .map(|line| count_exact_asm_identifier(&line, symbol))
        .sum()
}

fn count_exact_asm_identifier(source: &str, symbol: &str) -> usize {
    source
        .match_indices(symbol)
        .filter(|(position, _)| {
            let before = source[..*position].chars().next_back();
            let after = source[*position + symbol.len()..].chars().next();
            let identifier_neighbor = |character: char| {
                character == '_'
                    || character == '.'
                    || character == '$'
                    || character == '?'
                    || character.is_ascii_alphanumeric()
            };
            before.is_none_or(|character| !identifier_neighbor(character))
                && after.is_none_or(|character| !identifier_neighbor(character))
        })
        .count()
}

fn asm_line_without_comments(line: &str, semicolon_is_comment: bool) -> &str {
    let mut end = line.len();
    if let Some(comment) = line.find("//") {
        end = end.min(comment);
    }
    if semicolon_is_comment {
        if let Some(comment) = line.find(';') {
            end = end.min(comment);
        }
    }
    let line = &line[..end];
    let trimmed = line.trim_start();
    if let Some(after_hash) = trimmed.strip_prefix('#') {
        let directive = after_hash
            .split(|character: char| character.is_whitespace() || character == '(')
            .next()
            .unwrap_or_default();
        if matches!(
            directive,
            "define"
                | "undef"
                | "if"
                | "ifdef"
                | "ifndef"
                | "elif"
                | "else"
                | "endif"
                | "include"
                | "error"
                | "warning"
                | "pragma"
                | "line"
        ) {
            return line;
        }
        return "";
    }
    for (position, _) in line.match_indices('#') {
        let after = line[position + 1..].chars().next();
        if after.is_some_and(|character| character.is_ascii_whitespace()) {
            return &line[..position];
        }
    }
    line
}

fn asm_without_quoted_strings(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut quote = None;
    let mut escaped = false;
    for character in source.chars() {
        if let Some(active_quote) = quote {
            output.push(' ');
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == active_quote {
                quote = None;
            }
        } else if matches!(character, '"' | '\'') {
            quote = Some(character);
            output.push(' ');
        } else {
            output.push(character);
        }
    }
    output
}

fn asm_without_block_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = String::with_capacity(source.len());
    let mut index = 0usize;
    let mut depth = 0usize;
    while index < bytes.len() {
        if bytes.get(index..index + 2) == Some(b"/*") {
            depth += 1;
            output.push_str("  ");
            index += 2;
        } else if depth != 0 && bytes.get(index..index + 2) == Some(b"*/") {
            depth = depth.saturating_sub(1);
            output.push_str("  ");
            index += 2;
        } else if depth != 0 {
            output.push(if bytes[index] == b'\n' { '\n' } else { ' ' });
            index += 1;
        } else {
            let character = source[index..]
                .chars()
                .next()
                .expect("valid assembly source has a character at every byte boundary");
            output.push(character);
            index += character.len_utf8();
        }
    }
    output
}

fn check_exception_register(
    register: &InterfaceGovernanceRegister,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let today = today_utc_ymd();
    let mut mismatches = Vec::new();

    if register.version == 0 {
        mismatches.push("version must be >= 1".to_string());
    }

    for entry in &register.entries {
        if entry.owner.trim().is_empty() {
            mismatches.push(format!("{} owner must not be empty", entry.target));
        }
        if entry.reason.trim().is_empty() {
            mismatches.push(format!("{} reason must not be empty", entry.target));
        }
        if !is_valid_ymd(&entry.expires_on) {
            mismatches.push(format!(
                "{} expires_on must use YYYY-MM-DD: {}",
                entry.target, entry.expires_on
            ));
            continue;
        }
        if entry.expires_on < today {
            mismatches.push(format!(
                "{} exception expired on {} (today={})",
                entry.target, entry.expires_on, today
            ));
        }
    }

    if mismatches.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "{} (interface governance exception register)\n  {}",
            INTERFACE_GOVERNANCE_EXCEPTION_REGISTER_PATH,
            mismatches.join("\n  ")
        ));
    }

    Ok(())
}

fn check_service_manifest_direct_linux_compat(
    register: &InterfaceGovernanceRegister,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let actual = collect_linux_compat_manifest_dep_counts(SERVICE_LINUX_COMPAT_MANIFESTS)?;
    let allowed = exception_targets_for(register, "service_manifest_direct_linux_compat");
    let mut mismatches = Vec::new();

    for path in actual.keys() {
        if !allowed.contains_key(path) {
            mismatches.push(format!(
                "{} has direct linux_compat dependency without exception register entry",
                path
            ));
        }
    }

    for path in allowed.keys() {
        if !actual.contains_key(path) {
            mismatches.push(format!(
                "{} exception is stale because direct linux_compat dependency is absent",
                path
            ));
        }
    }

    if mismatches.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "{} (service manifest direct linux_compat forbidden edge)\n  {}",
            INTERFACE_GOVERNANCE_EXCEPTION_REGISTER_PATH,
            mismatches.join("\n  ")
        ));
    }

    Ok(())
}

fn check_displayos_orchestrator_boundary(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let mut mismatches = Vec::new();
    for root in DISPLAYOS_ORCHESTRATOR_BOUNDARY_ROOTS {
        let pattern = format!("{}/**/*.rs", root);
        for entry in glob(&pattern).with_context(|| format!("invalid glob {}", pattern))? {
            let path = entry.with_context(|| format!("glob walk failed for {}", pattern))?;
            if !path.is_file() {
                continue;
            }
            let src = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            for (idx, line) in src.lines().enumerate() {
                let code = strip_line_comment(line);
                if code.contains("orchestratoros::") && !code.contains("orchestratoros::client::") {
                    mismatches.push(format!(
                        "{}:{} contains non-client orchestrator boundary: {}",
                        normalize_path(path.as_path()),
                        idx + 1,
                        code.trim()
                    ));
                }
            }
        }
    }

    if mismatches.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "libraryOS/displayos/src (DisplayOS orchestrator boundary)\n  {}",
            mismatches.join("\n  ")
        ));
    }

    Ok(())
}

fn check_dma_registration_surface_boundary(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    const COMMON_LIB: &str = "libraryOS/common/src/lib.rs";
    const COMMON_DMA: &str = "libraryOS/common/src/dma.rs";
    const COMPAT_API: &str = "libraryOS/linux_compat/src/api.rs";
    const DISPLAY_PROBE: &str = "libraryOS/displayos/src/runtime/tasks/commit_selftest_ipv6.rs";

    let common_lib =
        fs::read_to_string(COMMON_LIB).with_context(|| format!("failed to read {COMMON_LIB}"))?;
    let compat_api =
        fs::read_to_string(COMPAT_API).with_context(|| format!("failed to read {COMPAT_API}"))?;
    let display_probe = fs::read_to_string(DISPLAY_PROBE)
        .with_context(|| format!("failed to read {DISPLAY_PROBE}"))?;
    let mut violations = Vec::new();

    for forbidden in ["pub fn register_dma(", "pub fn register_dma_cap("] {
        if common_lib.contains(forbidden) {
            violations.push(format!("{COMMON_LIB} exposes raw `{forbidden}`"));
        }
    }
    for forbidden in [
        "pub fn sys_exo_register_dma(",
        "pub fn exo_register_dma(",
        "pub fn sys_exo_register_dma_v2(",
        "pub fn sys_exo_register_dma_missing_binding(",
    ] {
        if compat_api.contains(forbidden) {
            violations.push(format!("{COMPAT_API} exposes raw `{forbidden}`"));
        }
    }
    if !compat_api.contains("pub fn diagnostic_probe_missing_dma_binding_rejection() -> Result<()>")
    {
        violations.push(format!(
            "{COMPAT_API} must expose only the sealed missing-binding rejection probe"
        ));
    }
    if !display_probe.contains("diagnostic_probe_missing_dma_binding_rejection()")
        || display_probe.contains("sys_exo_register_dma(")
    {
        violations.push(format!(
            "{DISPLAY_PROBE} must use the sealed negative probe and never the raw adapter"
        ));
    }

    for entry in glob("libraryOS/**/*.rs").context("invalid libraryOS DMA surface glob")? {
        let path = entry.context("libraryOS DMA surface glob walk failed")?;
        if !path.is_file() {
            continue;
        }
        let normalized = normalize_path(path.as_path());
        let source = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        for (index, line) in source.lines().enumerate() {
            let code = strip_line_comment(line);
            if code.contains("register_dma_cap(")
                && normalized != COMMON_LIB
                && normalized != COMMON_DMA
            {
                violations.push(format!(
                    "{}:{} bypasses DmaManager role-lease custody via register_dma_cap",
                    normalized,
                    index + 1
                ));
            }
            if code.contains("sys_exo_register_dma(") && normalized != COMPAT_API {
                violations.push(format!(
                    "{}:{} calls the private raw DMA syscall adapter",
                    normalized,
                    index + 1
                ));
            }
        }
    }

    if violations.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "DMA registration public surface / role-lease bypass\n  {}",
            violations.join("\n  ")
        ));
    }
    Ok(())
}

fn check_displayos_shadow_owner_regressions(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let mut mismatches = Vec::new();
    for root in DISPLAYOS_SHADOW_OWNER_FORBIDDEN_ROOTS {
        let pattern = format!("{}/**/*.rs", root);
        for entry in glob(&pattern).with_context(|| format!("invalid glob {}", pattern))? {
            let path = entry.with_context(|| format!("glob walk failed for {}", pattern))?;
            if !path.is_file() {
                continue;
            }
            let src = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            for (idx, line) in src.lines().enumerate() {
                let code = strip_line_comment(line);
                for needle in DISPLAYOS_SHADOW_OWNER_FORBIDDEN_PATTERNS {
                    if code.contains(needle) {
                        mismatches.push(format!(
                            "{}:{} contains forbidden shadow-owner marker: {}",
                            normalize_path(path.as_path()),
                            idx + 1,
                            needle
                        ));
                    }
                }
            }
        }
    }

    if mismatches.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "libraryOS/displayos/src (DisplayOS shadow-owner regression markers)\n  {}",
            mismatches.join("\n  ")
        ));
    }

    Ok(())
}

fn check_x86_64_logical_topology_boundary(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let cpu = fs::read_to_string(X86_64_CPU_PATH)
        .with_context(|| format!("failed to read {X86_64_CPU_PATH}"))?;
    let cpuinfo = fs::read_to_string(X86_64_CPUINFO_PATH)
        .with_context(|| format!("failed to read {X86_64_CPUINFO_PATH}"))?;
    let ap = fs::read_to_string(X86_64_AP_PATH)
        .with_context(|| format!("failed to read {X86_64_AP_PATH}"))?;
    let trampoline = fs::read_to_string(X86_64_AP_TRAMPOLINE_PATH)
        .with_context(|| format!("failed to read {X86_64_AP_TRAMPOLINE_PATH}"))?;
    let trampoline_asm = fs::read_to_string(X86_64_AP_TRAMPOLINE_ASM_PATH)
        .with_context(|| format!("failed to read {X86_64_AP_TRAMPOLINE_ASM_PATH}"))?;
    let entry = fs::read_to_string(X86_64_ENTRY_PATH)
        .with_context(|| format!("failed to read {X86_64_ENTRY_PATH}"))?;
    let issues = collect_x86_64_logical_topology_issues(
        &cpu,
        &cpuinfo,
        &ap,
        &trampoline,
        &trampoline_asm,
        &entry,
    );
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "x86_64 logical topology boundary (raw APIC IDs must never alias logical per-core slots)\n  {}",
            issues.join("\n  ")
        ));
    }
    Ok(())
}

fn collect_x86_64_logical_topology_issues(
    cpu: &str,
    cpuinfo: &str,
    ap: &str,
    trampoline: &str,
    trampoline_asm: &str,
    entry: &str,
) -> Vec<String> {
    let mut issues = Vec::new();
    for required in [
        "pub struct ApBootDescriptorV1",
        "AP_SLOT_PREPARING",
        "AP_SLOT_ONLINE",
        "AP_SLOT_INVALIDATED",
        "pub fn reserve_ap_boot_v1(",
        "pub fn claim_ap_boot_descriptor_v1(",
        "pub fn online_cpu_topology_read_v1()",
        "pub fn current_apic_id_v1()",
        "pub fn current_topology_slot_v1()",
        "fn invalidate_descriptor_or_fail_stop(",
        "fn topology_lifecycle_fail_stop() -> !",
        ".find(|slot| CPU_SLOT_STATES[*slot].load(Ordering::Acquire) == AP_SLOT_EMPTY)",
    ] {
        if !cpu.contains(required) {
            issues.push(format!("x86_64 topology mechanism missing `{required}`"));
        }
    }
    if cpu.contains("pub fn clear_online_except_bsp()") {
        issues.push(
            "x86_64 topology must not retire online APs without an all-core quiescence receipt"
                .to_string(),
        );
    }
    if cpu.contains("invalidate_descriptor_from_owner(self.descriptor")
        && cpu.contains("unwrap_or(false)")
    {
        issues
            .push("x86_64 AP boot RAII cleanup must not discard invalidation failure".to_string());
    }
    for required in [
        "pub fn enumerate_cpus() -> Vec<u32>",
        "ids.push(proc_info.boot_processor.local_apic_id)",
        "ids.push(p.local_apic_id)",
    ] {
        if !cpuinfo.contains(required) {
            issues.push(format!("x86_64 MADT enumeration missing `{required}`"));
        }
    }
    if cpuinfo.contains("local_apic_id as u8") {
        issues.push("x86_64 MADT APIC IDs must not be truncated to u8".to_string());
    }
    for required in [
        "claim_ap_boot_descriptor_v1(descriptor)",
        "let core_id = boot_claim.logical_slot()",
        ".publish_online(|slot, generation|",
        "publish_preparing_current_execution_online_v1(",
        "invalidate_preparing_current_execution_v1(",
    ] {
        if !ap.contains(required) {
            issues.push(format!("x86_64 AP claim path missing `{required}`"));
        }
    }
    let jump = trampoline_asm.find("jmp short ap_trampoline_start");
    let shared = trampoline_asm.find("AP_SHARE:");
    if !matches!((jump, shared), (Some(jump), Some(shared)) if jump < shared)
        || !trampoline_asm.contains("times 8-($-$$) db 0")
    {
        issues.push(
            "x86_64 SIPI vector must begin with executable entry bytes before AP_SHARE".to_string(),
        );
    }
    for required in [
        "pub const AP_SHARE_OFFSET: u32 = 8",
        "dst.add(AP_SHARE_OFFSET as usize) as *mut ApShare",
        "TRAMPOLINE_PHYS + AP_SHARE_OFFSET",
        "offset_of!(ApShare, pml4_phys)",
        "offset_of!(ApShare, stack_top)",
        "offset_of!(ApShare, entry64)",
        "offset_of!(ApShare, descriptor)",
        "offset_of!(ApBootDescriptorV1, apic_id)",
        "offset_of!(ApBootDescriptorV1, logical_slot)",
        "offset_of!(ApBootDescriptorV1, nonce)",
    ] {
        if !trampoline.contains(required) {
            issues.push(format!(
                "x86_64 AP share offset binding missing `{required}`"
            ));
        }
    }
    for required in [
        "cmp edi, dword [r8 + 24]",
        "mov esi, dword [r8 + 28]",
        "mov rdx, qword [r8 + 32]",
        "call rax",
    ] {
        if !trampoline_asm.contains(required) {
            issues.push(format!(
                "x86_64 AP descriptor/call ABI binding missing `{required}`"
            ));
        }
    }
    for required in [
        "reserve_ap_boot_v1(id)",
        "set_ap_boot_descriptor(descriptor, stack_top)",
        "reservation.is_online()",
        ".invalidate_timeout()",
        "trampoline transport invalidated",
        "CORES[logical_slot].state",
    ] {
        if !entry.contains(required) {
            issues.push(format!(
                "x86_64 BSP/AP reservation path missing `{required}`"
            ));
        }
    }
    issues
}

/// No caller may supply an unversioned PID or invent one for an idle core.
/// Check the same x86_64 sources as the page table writers, including map.rs.
fn x86_64_uses_unversioned_pid(source: &str) -> bool {
    let code: String = source.split_whitespace().collect();
    code.contains("set_current_pid(")
        || code.contains("clear_current_pid(")
        || code.contains("current_pid().or_else(")
        || code.contains("current_pid().unwrap_or_else(")
        || code
            .split("current_pid().unwrap_or(")
            .skip(1)
            .any(|tail| !tail.starts_with("0)"))
}

fn check_x86_64_page_table_writer_boundary(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let mut paths = BTreeSet::new();
    for pattern in X86_64_PAGE_TABLE_WRITER_GLOBS {
        for entry in glob(pattern).with_context(|| format!("invalid glob {}", pattern))? {
            let path = entry.with_context(|| format!("glob walk failed for {}", pattern))?;
            if path.is_file() {
                paths.insert(path);
            }
        }
    }

    let mut violations = Vec::new();
    for path in paths {
        let normalized = normalize_path(path.as_path());
        let source = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        if x86_64_uses_unversioned_pid(&source) {
            violations.push(format!(
                "{normalized} bypasses the current PID publication or invents a PID"
            ));
        }
        violations.extend(collect_x86_64_page_table_writer_boundary_violations(
            normalized.as_str(),
            &source,
        ));
    }

    if violations.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "x86_64 page-table writer boundary (direct writers require typed mutation custody)\n  {}",
            violations.join("\n  ")
        ));
    }

    Ok(())
}

fn collect_x86_64_page_table_writer_boundary_violations(path: &str, source: &str) -> Vec<String> {
    if path == X86_64_PAGE_TABLE_WRITER_OWNER_PATH {
        return Vec::new();
    }

    let mut violations = Vec::new();
    let mutable_page_table_bindings = collect_mutable_page_table_bindings(source);
    let mut line_start = 0usize;
    for (idx, line) in source.lines().enumerate() {
        let code = strip_line_comment(line);
        for needle in X86_64_PAGE_TABLE_DIRECT_WRITER_NEEDLES {
            let mut search_from = 0usize;
            while let Some(rel) = code[search_from..].find(needle) {
                let column = search_from + rel;
                let absolute_offset = line_start + column;
                if !inside_string_literal(code, column)
                    && !x86_64_page_table_writer_context_is_authorized(
                        path,
                        source,
                        absolute_offset,
                        needle,
                    )
                {
                    violations.push(format!(
                        "{}:{} contains unauthorized direct page-table writer `{}`; route mutation through {}",
                        path,
                        idx + 1,
                        needle,
                        X86_64_PAGE_TABLE_WRITER_OWNER_PATH
                    ));
                }
                search_from = column + needle.len();
            }
        }
        for binding in &mutable_page_table_bindings {
            let binding_index = format!("{binding}[");
            let mut search_from = 0usize;
            while let Some(rel) = code[search_from..].find(&binding_index) {
                let column = search_from + rel;
                let Some(close_rel) = code[column + binding_index.len()..].find(']') else {
                    break;
                };
                let after_index = column + binding_index.len() + close_rel + 1;
                let is_assignment = code[after_index..].trim_start().starts_with("=")
                    && !code[after_index..].trim_start().starts_with("==");
                let absolute_offset = line_start + column;
                if is_assignment
                    && !inside_string_literal(code, column)
                    && !x86_64_page_table_writer_context_is_authorized(
                        path,
                        source,
                        absolute_offset,
                        "PageTable[index] =",
                    )
                {
                    violations.push(format!(
                        "{}:{} contains unauthorized direct page-table writer `{}[index] =`; route mutation through {}",
                        path,
                        idx + 1,
                        binding,
                        X86_64_PAGE_TABLE_WRITER_OWNER_PATH
                    ));
                }
                search_from = after_index;
            }
        }
        line_start = line_start.saturating_add(line.len()).saturating_add(1);
    }
    violations
}

fn check_aarch64_descriptor_writer_boundary(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let mut violations = Vec::new();
    for entry in glob(AARCH64_DESCRIPTOR_WRITER_GLOB)
        .with_context(|| format!("invalid glob {AARCH64_DESCRIPTOR_WRITER_GLOB}"))?
    {
        let path = entry
            .with_context(|| format!("glob walk failed for {AARCH64_DESCRIPTOR_WRITER_GLOB}"))?;
        if !path.is_file() {
            continue;
        }
        let normalized = normalize_path(path.as_path());
        let source = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        violations.extend(collect_aarch64_descriptor_writer_boundary_violations(
            normalized.as_str(),
            &source,
        ));
    }
    if violations.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "AArch64 descriptor writer boundary (exact writers belong to move-only transactions)\n  {}",
            violations.join("\n  ")
        ));
    }
    Ok(())
}

fn collect_aarch64_descriptor_writer_boundary_violations(path: &str, source: &str) -> Vec<String> {
    let production = rust_production_code(source);
    let mut violations = Vec::new();
    for needle in AARCH64_RAW_DESCRIPTOR_WRITER_NEEDLES {
        for (offset, _) in production.match_indices(needle) {
            let line = production[..offset].matches('\n').count() + 1;
            violations.push(format!(
                "{path}:{line} restores raw descriptor writer `{needle}`; use the exact transaction owner"
            ));
        }
    }
    for needle in AARCH64_EXACT_DESCRIPTOR_WRITER_NEEDLES {
        for (offset, _) in production.match_indices(needle) {
            if path == AARCH64_DESCRIPTOR_PRIMITIVE_OWNER_PATH {
                continue;
            }
            let authorized_transaction = path == AARCH64_DESCRIPTOR_TRANSACTION_OWNER_PATH
                && [
                    "impl<'authority> AddressSpaceMappingTransactionV1<'authority>",
                    "impl Drop for AddressSpaceMappingTransactionV1<'_>",
                    "impl<'a> AddressSpaceTeardownDescriptorTransactionV1<'a>",
                    "impl Drop for AddressSpaceTeardownDescriptorTransactionV1<'_>",
                ]
                .iter()
                .any(|signature| {
                    braced_item_authorizes_position(&production, signature, offset, &[])
                });
            if !authorized_transaction {
                let line = production[..offset].matches('\n').count() + 1;
                violations.push(format!(
                    "{path}:{line} calls exact descriptor primitive `{needle}` outside AddressSpaceMappingTransactionV1/AddressSpaceTeardownDescriptorTransactionV1"
                ));
            }
        }
    }
    violations
}

fn collect_mutable_page_table_bindings(source: &str) -> BTreeSet<String> {
    let mut bindings = BTreeSet::new();
    for line in source.lines() {
        let code = strip_line_comment(line);
        let Some(let_start) = code.find("let ") else {
            continue;
        };
        let declaration = &code[let_start + "let ".len()..];
        let declaration = declaration.strip_prefix("mut ").unwrap_or(declaration);
        let Some(type_start) = declaration.find(": &mut PageTable") else {
            continue;
        };
        let binding = declaration[..type_start].trim();
        if !binding.is_empty() && binding.chars().all(|ch| is_ident_char(ch)) {
            bindings.insert(binding.to_string());
        }
    }
    bindings
}

fn x86_64_page_table_writer_context_is_authorized(
    path: &str,
    source: &str,
    writer_offset: usize,
    needle: &str,
) -> bool {
    if needle == ".unmap("
        && path == "kernel/src/memory/arch/x86_64.rs"
        && ([
            (
                "fn rollback_map(",
                &[
                    "authority: &paging::PageTableMutationAuthorityV1",
                    "authority.shootdown_page(",
                ][..],
            ),
            (
                "pub fn munmap(",
                &[
                    "live_page_table_mutation_authority_v1(",
                    "authority.shootdown_page(",
                ][..],
            ),
            (
                "pub fn brk(",
                &[
                    "live_page_table_mutation_authority_v1(",
                    "authority.shootdown_page(",
                ][..],
            ),
            (
                "pub fn teardown(",
                &[
                    "live_page_table_mutation_authority_v1(",
                    "authority.shootdown_page(",
                ][..],
            ),
        ]
        .iter()
        .any(|(signature, markers)| {
            braced_item_authorizes_position(source, signature, writer_offset, markers)
        }))
    {
        return true;
    }

    if matches!(needle, ".set_unused(" | "PageTable[index] =")
        && path == "kernel/src/arch/x86_64/usermode/tests.rs"
    {
        return braced_item_authorizes_ordered_markers(
            source,
            "unsafe fn load_fresh_x86_initial_image_exact_v1(",
            writer_offset,
            &[
                "allocate_unpublished_page_table_root_v1(",
                "let root_phys = root.root();",
                "acquire_unpublished_page_table_mutation_authority_v1(&root)",
                "let root_kva = phys_to_virt(physical_memory_offset, root_phys);",
            ],
        ) || braced_item_authorizes_ordered_markers(
            source,
            "pub fn start_user_mode_test(",
            writer_offset,
            &[
                "allocate_unpublished_page_table_root_v1(",
                "acquire_unpublished_page_table_mutation_authority_v1(",
            ],
        );
    }

    false
}

fn braced_item_authorizes_position(
    source: &str,
    signature: &str,
    position: usize,
    required_markers: &[&str],
) -> bool {
    let Some(start) = source.find(signature) else {
        return false;
    };
    let Some(item) = extract_braced_item(source, signature) else {
        return false;
    };
    let end = start.saturating_add(item.len());
    start <= position
        && position < end
        && required_markers.iter().all(|marker| item.contains(marker))
}

fn braced_item_authorizes_ordered_markers(
    source: &str,
    signature: &str,
    position: usize,
    required_markers: &[&str],
) -> bool {
    let Some(start) = source.find(signature) else {
        return false;
    };
    let Some(item) = extract_braced_item(source, signature) else {
        return false;
    };
    let end = start.saturating_add(item.len());
    if position < start || position >= end {
        return false;
    }

    let relative_position = position - start;
    let mut previous = 0usize;
    required_markers.iter().all(|marker| {
        let Some(relative) = item[previous..relative_position].find(marker) else {
            return false;
        };
        previous = previous
            .saturating_add(relative)
            .saturating_add(marker.len());
        true
    })
}

fn check_with_state_mut_lock_boundary(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let mut paths = BTreeSet::new();
    for pattern in WITH_STATE_MUT_LOCK_BOUNDARY_GLOBS {
        for entry in glob(pattern).with_context(|| format!("invalid glob {}", pattern))? {
            let path = entry.with_context(|| format!("glob walk failed for {}", pattern))?;
            if path.is_file() {
                paths.insert(path);
            }
        }
    }

    let mut violations = Vec::new();
    for path in paths {
        let src = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        violations.extend(collect_with_state_mut_lock_boundary_violations(
            normalize_path(path.as_path()).as_str(),
            &src,
        ));
    }

    if violations.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "kernel/src (with_state_mut lock-boundary forbidden operations)\n  {}",
            violations.join("\n  ")
        ));
    }

    Ok(())
}

fn collect_with_state_mut_lock_boundary_violations(path: &str, source: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = source[search_from..].find("with_state_mut") {
        let call_start = search_from + rel;
        let Some(open_rel) = source[call_start..].find('(') else {
            break;
        };
        let open = call_start + open_rel;
        let Some(close) = find_matching_paren(source, open) else {
            break;
        };
        let call = &source[call_start..=close];
        if call.contains('|') {
            for needle in WITH_STATE_MUT_FORBIDDEN_NEEDLES {
                if let Some(needle_pos) = call.find(needle) {
                    let line = line_number(source, call_start + needle_pos);
                    violations.push(format!(
                        "{}:{} with_state_mut closure contains forbidden `{}`",
                        path, line, needle
                    ));
                }
            }
        }
        search_from = close.saturating_add(1);
    }
    violations
}

fn check_networkos_direct_service_switch_contract_parity(
    bridge: &str,
    exit_fence: &str,
    sched_syscall: &str,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    let issues = collect_networkos_direct_service_switch_contract_parity_issues(
        bridge,
        exit_fence,
        sched_syscall,
    );
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "NetworkOS registered notification completion and historical proof boundary\n  {}",
            issues.join("\n  ")
        ));
    }
}

fn collect_networkos_direct_service_switch_contract_parity_issues(
    bridge: &str,
    exit_fence: &str,
    sched_syscall: &str,
) -> Vec<String> {
    let mut issues = Vec::new();

    // This gate retains its historical selector but now guards caller-zero
    // for the old direct-switch route: the dispatch and the return paths that
    // can still run. The retired socket adapter is separately rejected if it
    // reappears.
    for forbidden in [
        "linux_netos_try_service_switch(",
        "handoff_arm_handoff_lease(",
        "switch_to_pid(",
        "LINUX_NETOS_RESPONSE_WAIT_MAX_TURNS",
        "handoff_set_resume_pid_for_generation",
    ] {
        for (path, source) in [
            (RESIDENT_CALL_PATH, bridge),
            (EXACT_EXIT_FENCE_PATH, exit_fence),
        ] {
            if source.contains(forbidden) {
                issues.push(format!(
                    "{path}: retired network direct-switch route: {forbidden}"
                ));
            }
        }
    }
    if sched_syscall.contains("handoff_set_resume_pid_for_generation") {
        issues.push("retired late resume-token setter".to_string());
    }
    issues
}

fn find_matching_paren(source: &str, open: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut idx = open;
    while idx < bytes.len() {
        match bytes[idx] {
            b'(' => depth = depth.saturating_add(1),
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
        idx = idx.saturating_add(1);
    }
    None
}

fn parse_exception_register(path: &str) -> Result<InterfaceGovernanceRegister> {
    let raw = fs::read_to_string(path).with_context(|| format!("failed to read {}", path))?;
    serde_yaml::from_str(&raw).with_context(|| format!("failed to parse {}", path))
}

fn parse_release_budgets(path: &str) -> Result<ReleaseBudgetRegister> {
    let raw = fs::read_to_string(path).with_context(|| format!("failed to read {}", path))?;
    let register: ReleaseBudgetRegister =
        serde_yaml::from_str(&raw).with_context(|| format!("failed to parse {}", path))?;
    if register.version == 0 {
        bail!("{}: version must be >= 1", path);
    }
    if register.release.trim() != "0.3.0" {
        bail!(
            "{}: expected release=0.3.0, got {}",
            path,
            register.release.trim()
        );
    }
    Ok(register)
}

fn exception_targets_for<'a>(
    register: &'a InterfaceGovernanceRegister,
    edge: &str,
) -> BTreeMap<String, &'a InterfaceGovernanceException> {
    register
        .entries
        .iter()
        .filter(|entry| entry.edge == edge)
        .map(|entry| (entry.target.clone(), entry))
        .collect()
}

fn is_valid_ymd(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(idx, b)| matches!(idx, 4 | 7) || b.is_ascii_digit())
}

fn check_release_budget_category(
    register: &ReleaseBudgetRegister,
    category_id: &str,
    expected_manifest_path: &str,
    actual: BTreeMap<String, usize>,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let Some(category) = register.categories.get(category_id) else {
        failures.push(format!(
            "{} (release budget category)\n  missing category: {}",
            RELEASE_BUDGETS_PATH, category_id
        ));
        return Ok(());
    };

    let mut mismatches = Vec::new();
    if category.label.trim().is_empty() {
        mismatches.push("label must not be empty".to_string());
    }
    if category.residual_debt.trim().is_empty() {
        mismatches.push("residual_debt must not be empty".to_string());
    }
    if category.carry_over_version.trim().is_empty() {
        mismatches.push("carry_over_version must not be empty".to_string());
    }
    if category.manifest_path != expected_manifest_path {
        mismatches.push(format_boundary_drift(
            category_id,
            &category.label,
            RELEASE_BUDGETS_PATH,
            "manifest_path_mismatch",
            format!(
                "expected manifest_path {}, got {}",
                expected_manifest_path, category.manifest_path
            ),
            "restore the category manifest_path to the checked manifest or add a reviewed budget migration plan",
            None,
            None,
            None,
            None,
        ));
    }

    let baseline = parse_count_manifest(&category.manifest_path)?;
    let total_actual: usize = actual.values().sum();
    let total_baseline: usize = baseline.values().sum();
    if total_baseline != category.baseline_total {
        mismatches.push(format_boundary_drift(
            category_id,
            &category.label,
            &category.manifest_path,
            "manifest_total_mismatch",
            format!(
                "manifest total {} did not match baseline_total {}",
                total_baseline, category.baseline_total
            ),
            "regenerate the manifest from the checker input and update baseline_total in the same reviewed budget change",
            Some(total_baseline),
            Some(category.baseline_total),
            Some(total_baseline),
            Some(total_actual),
        ));
    }
    let ownership_checked = category_id == "kernel_linux_personality";
    if ownership_checked {
        if category.enforcement.as_deref() != Some("reviewed_mechanisms")
            || category.target_total != 0
            || !actual.is_empty()
        {
            mismatches.push("the retired compatibility tree requires reviewed mechanisms, a zero target and no surviving files".into());
        }
        eprintln!(
            "kernel Linux personality: {total_actual} measured lines; {total_baseline} historical lines"
        );
    } else if category.enforcement.is_some() || !category.ownership_reviews.is_empty() {
        mismatches.push("mechanism reviews apply only to the kernel Linux personality".into());
    }
    if !ownership_checked && total_actual != category.target_total {
        mismatches.push(format_boundary_drift(
            category_id,
            &category.label,
            &category.manifest_path,
            "actual_total_mismatch",
            format!(
                "actual total {} did not match target_total {}",
                total_actual, category.target_total
            ),
            boundary_migration_action(category_id),
            Some(total_actual),
            Some(category.target_total),
            Some(total_baseline),
            Some(total_actual),
        ));
    }

    if mismatches.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "{} ({})\n  {}",
            RELEASE_BUDGETS_PATH,
            category_id,
            mismatches.join("\n  ")
        ));
    }

    Ok(())
}

fn format_boundary_drift(
    category_id: &str,
    label: &str,
    path: &str,
    reason_code: &str,
    reason: impl Into<String>,
    required_migration: &str,
    actual_count: Option<usize>,
    budget_count: Option<usize>,
    manifest_total: Option<usize>,
    current_total: Option<usize>,
) -> String {
    let payload = json!({
        "schema": "kagiroi.boundary_policy.drift.v1",
        "category": category_id,
        "label": label,
        "owner": boundary_owner(category_id, label),
        "path": path,
        "reason_code": reason_code,
        "reason": reason.into(),
        "required_migration": required_migration,
        "actual_count": actual_count,
        "budget_count": budget_count,
        "manifest_total": manifest_total,
        "current_total": current_total,
    });
    format!(
        "boundary_drift={}",
        serde_json::to_string(&payload).expect("boundary drift json serialization is infallible")
    )
}

fn boundary_owner(category_id: &str, label: &str) -> &'static str {
    match category_id {
        "service_linux_compat" => "service libOS owners",
        "allow_unsigned" => "sandbox import policy owners",
        "root_namespace" => "namespace authority owners",
        "kernel_linux_personality" => "kernel compat freeze owners",
        _ if label.contains("kernel linux") => "kernel compat freeze owners",
        _ if label.contains("DisplayOS") => "DisplayOS owners",
        _ if label.contains("common") || label.contains("kagiroi_rt") => {
            "libOS runtime surface owners"
        }
        _ => "boundary policy owners",
    }
}

fn boundary_migration_action(category_id: &str) -> &'static str {
    match category_id {
        "service_linux_compat" => {
            "remove the direct linux_compat edge from the service surface or add a reviewed exception and budget migration"
        }
        "allow_unsigned" => {
            "migrate the import path to signed or explicitly reviewed strict posture before raising this budget"
        }
        "root_namespace" => {
            "migrate the caller to explicit namespace authority or add a reviewed boundary budget change with regenerated manifest and release budget totals"
        }
        "kernel_linux_personality" => {
            "move policy/state-machine behavior out of kernel compat or add a reviewed freeze update with owner and burn-down plan"
        }
        _ => {
            "remove the boundary growth or add a reviewed budget migration plan with regenerated manifest"
        }
    }
}

fn check_required_markers(
    path: &str,
    contents: &str,
    markers: &[&str],
    label: &str,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    let missing: Vec<&str> = markers
        .iter()
        .copied()
        .filter(|marker| !contents.contains(marker))
        .collect();
    if missing.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "{} ({})\n  missing markers: {}",
            path,
            label,
            missing.join(", ")
        ));
    }
}

fn check_forbidden_markers(
    path: &str,
    contents: &str,
    markers: &[&str],
    label: &str,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    let present = markers
        .iter()
        .copied()
        .filter(|marker| contents.contains(marker))
        .collect::<Vec<_>>();
    if present.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "{} ({})\n  forbidden markers: {}",
            path,
            label,
            present.join(", ")
        ));
    }
}

/// Production text before the first test module of a Rust source.
fn native_production_text_v1(source: &str) -> &str {
    source.split("\n#[cfg(test)]").next().unwrap_or(source)
}

/// The binary's owner-episode projection (replacing the Bash per-branch
/// check): the generic owner lane derives the episode from the reserved
/// lease epoch and owner nonce and projects it through the shared child
/// context, DevelopmentCycle projects its own context's episode, the guest
/// lane rebuilds the same context, and the only workload launch takes its
/// environment from that owner context after both lanes.
fn collect_native_owner_episode_issues_v1(flight: &str, guest: &str, context: &str) -> Vec<String> {
    let mut issues = Vec::new();
    let flight = native_production_text_v1(flight);
    let guest = native_production_text_v1(guest);
    let context = native_production_text_v1(context);
    let projection =
        format!("{NATIVE_OWNER_EPISODE_KEY_V1},\n            owner_episode_digest.to_string(),");
    require_marker_count(
        context,
        &projection,
        1,
        "native child context owner episode",
        &mut issues,
    );
    require_marker_count(
        context,
        NATIVE_OWNER_EPISODE_KEY_V1,
        1,
        "native child context owner-episode key",
        &mut issues,
    );
    if !markers_appear_in_order(
        context,
        &[
            "pub fn child_environment(",
            "owner_episode_digest: &str,",
            &projection,
        ],
    ) {
        issues.push(
            "native child context must project its owner_episode_digest argument".to_string(),
        );
    }
    let generic = format!(
        "{NATIVE_OWNER_EPISODE_DERIVATION_V1}\n        for (name, value) in {NATIVE_OWNER_EPISODE_CONTEXT_CALL_V1}"
    );
    require_marker_count(
        flight,
        &generic,
        1,
        "native generic owner-episode projection",
        &mut issues,
    );
    require_marker_count(
        flight,
        NATIVE_OWNER_EPISODE_CONTEXT_CALL_V1,
        1,
        "native generic child context call",
        &mut issues,
    );
    let devcycle = format!(
        "{NATIVE_OWNER_EPISODE_KEY_V1},\n                    context.owner_episode_digest.clone(),"
    );
    require_marker_count(
        flight,
        &devcycle,
        1,
        "native DevelopmentCycle owner-episode projection",
        &mut issues,
    );
    require_marker_count(
        flight,
        NATIVE_OWNER_EPISODE_KEY_V1,
        1,
        "native flight owner-episode key",
        &mut issues,
    );
    require_marker_count(
        guest,
        NATIVE_OWNER_EPISODE_DERIVATION_V1,
        1,
        "native guest owner-episode derivation",
        &mut issues,
    );
    require_marker_count(
        guest,
        NATIVE_OWNER_EPISODE_CONTEXT_CALL_V1,
        1,
        "native guest child context call",
        &mut issues,
    );
    if !markers_appear_in_order(
        guest,
        &[
            "fn guest_child_environment(&mut self)",
            NATIVE_OWNER_EPISODE_DERIVATION_V1,
            NATIVE_OWNER_EPISODE_CONTEXT_CALL_V1,
            "self.child_env = env;",
        ],
    ) {
        issues.push(
            "native guest lane must rebuild the owner context with the reserved owner episode"
                .to_string(),
        );
    }
    require_marker_count(
        flight,
        NATIVE_OWNER_EPISODE_SPAWN_V1,
        1,
        "native workload launch",
        &mut issues,
    );
    require_marker_count(
        flight,
        NATIVE_OWNER_EPISODE_SPAWN_ENV_V1,
        1,
        "native workload launch environment",
        &mut issues,
    );
    if !markers_appear_in_order(
        flight,
        &[
            "self.lease_epoch = scheduler::next_lease_epoch(roots)",
            &generic,
            &devcycle,
            "self.guest_child_environment();",
            NATIVE_OWNER_EPISODE_SPAWN_ENV_V1,
            NATIVE_OWNER_EPISODE_SPAWN_V1,
            "            env,\n",
        ],
    ) {
        issues.push(
            "native owner episode must be projected after the lease reservation and before the single workload launch takes its environment"
                .to_string(),
        );
    }
    issues
}

/// One immutable lexical view per semantic snapshot. It borrows the exact input
/// bytes; no cache, authority or verification result survives the caller.
struct RawRustSource<'a> {
    source: &'a str,
    tokens: Vec<String>,
    spans: Option<Vec<(usize, usize)>>,
    depths: Vec<RustLexicalDepthV1>,
}

impl<'a> RawRustSource<'a> {
    fn new(source: &'a str) -> Self {
        let tokens = rust_scoped_lexical_tokens(source);
        let spans = rust_scoped_lexical_token_spans(source, &tokens);
        let depths = rust_lexical_depths(&tokens);
        Self {
            source,
            tokens,
            spans,
            depths,
        }
    }

    /// Extract one unique root-level item; nested or duplicate declarations
    /// retain the existing fail-closed query semantics.
    fn top_level_item(&self, signature: &str) -> Option<&'a str> {
        let tokens = &self.tokens;
        let signature_tokens = rust_scoped_lexical_tokens(signature);
        if signature_tokens.is_empty() || signature_tokens.len() > tokens.len() {
            return None;
        }
        let spans = self.spans.as_ref()?;
        let depths = &self.depths;
        let root = RustLexicalDepthV1::default();
        let mut matches = Vec::new();
        for start in 0..=tokens.len() - signature_tokens.len() {
            if depths.get(start) != Some(&root)
                || tokens[start..start + signature_tokens.len()] != signature_tokens[..]
            {
                continue;
            }
            let mut angle_depth = 0usize;
            let Some(body_open) =
                (start + signature_tokens.len()..tokens.len()).find(|candidate| {
                    if depths.get(*candidate) != Some(&root) {
                        return false;
                    }
                    match tokens[*candidate].as_str() {
                        "<" => {
                            angle_depth += 1;
                            false
                        }
                        ">" => {
                            angle_depth = angle_depth.saturating_sub(1);
                            false
                        }
                        "{" if angle_depth == 0 => true,
                        ";" if angle_depth == 0 => false,
                        _ => false,
                    }
                })
            else {
                continue;
            };
            let Some(body_close) = (body_open + 1..tokens.len()).find(|candidate| {
                tokens[*candidate] == "}" && depths.get(*candidate) == Some(&root)
            }) else {
                continue;
            };
            matches.push((spans[start].0, spans[body_close].1));
        }
        if matches.len() != 1 {
            return None;
        }
        self.source.get(matches[0].0..matches[0].1)
    }
}

fn raw_outer_attribute_start(
    source: &str,
    tokens: &[String],
    depths: &[RustLexicalDepthV1],
    spans: &[(usize, usize)],
    item_start: usize,
) -> Option<usize> {
    let root = RustLexicalDepthV1::default();
    let mut cursor = item_start;
    let mut first_attribute = None;
    loop {
        let Some(attribute_close) = cursor.checked_sub(1) else {
            break;
        };
        if tokens.get(attribute_close).map(String::as_str) != Some("]")
            || !rust_same_lexical_depth(depths, attribute_close, root)
        {
            break;
        }
        let mut bracket_depth = 0usize;
        let mut attribute_open = None;
        for index in (0..=attribute_close).rev() {
            match tokens[index].as_str() {
                "]" => bracket_depth += 1,
                "[" => {
                    bracket_depth = bracket_depth.checked_sub(1)?;
                    if bracket_depth == 0 {
                        attribute_open = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        let attribute_open = attribute_open?;
        let hash = attribute_open.checked_sub(1)?;
        if tokens.get(hash).map(String::as_str) != Some("#")
            || !rust_same_lexical_depth(depths, hash, root)
        {
            break;
        }
        first_attribute = Some(hash);
        cursor = hash;
    }
    let attribute_start = first_attribute
        .map(|index| spans[index].0)
        .unwrap_or(spans[item_start].0);
    let mut outer_start = attribute_start;
    loop {
        let before = source.get(..outer_start)?;
        let trimmed_end = before.trim_end_matches(char::is_whitespace).len();
        if trimmed_end == 0 {
            break;
        }
        let prefix = before.get(..trimmed_end)?;
        if prefix.ends_with("*/") {
            let Some(candidate) = prefix.rfind("/**") else {
                break;
            };
            let comment = prefix.get(candidate..)?;
            if comment.starts_with("/***")
                || comment.starts_with("/*!")
                || comment
                    .get(3..comment.len().saturating_sub(2))?
                    .contains("/*")
                || comment
                    .get(3..comment.len().saturating_sub(2))?
                    .contains("*/")
            {
                break;
            }
            outer_start = candidate;
            continue;
        }
        let line_start = prefix.rfind('\n').map_or(0, |index| index + 1);
        let line = prefix.get(line_start..)?.trim_start_matches([' ', '\t']);
        if line.starts_with("///") && !line.starts_with("////") {
            outer_start = line_start;
            continue;
        }
        break;
    }
    Some(outer_start)
}

fn raw_root_item_range(
    source: &str,
    signature: &str,
    include_outer_attributes: bool,
) -> Option<(usize, usize)> {
    let tokens = rust_scoped_lexical_tokens(source);
    let spans = rust_scoped_lexical_token_spans(source, &tokens)?;
    let depths = rust_lexical_depths(&tokens);
    let signature_tokens = rust_scoped_lexical_tokens(signature);
    if signature_tokens.is_empty() || signature_tokens.len() > tokens.len() {
        return None;
    }
    let root = RustLexicalDepthV1::default();
    let starts = (0..=tokens.len() - signature_tokens.len())
        .filter(|start| {
            rust_same_lexical_depth(&depths, *start, root)
                && tokens[*start..*start + signature_tokens.len()] == signature_tokens[..]
        })
        .collect::<Vec<_>>();
    if starts.len() != 1 {
        return None;
    }
    let signature_start = starts[0];
    let mut body_open = None;
    let mut item_end = None;
    for index in (signature_start + signature_tokens.len())..tokens.len() {
        if !rust_same_lexical_depth(&depths, index, root) {
            continue;
        }
        match tokens[index].as_str() {
            "{" => {
                body_open = Some(index);
                break;
            }
            ";" => {
                item_end = Some(index);
                break;
            }
            _ => {}
        }
    }
    let Some(body_open) = body_open else {
        let item_end = item_end?;
        let start = if include_outer_attributes {
            raw_outer_attribute_start(source, &tokens, &depths, &spans, signature_start)
                .unwrap_or(spans[signature_start].0)
        } else {
            spans[signature_start].0
        };
        return Some((start, spans[item_end].1));
    };
    let mut body_depth = 0usize;
    let mut body_close = None;
    for index in body_open..tokens.len() {
        match tokens[index].as_str() {
            "{" => body_depth = body_depth.checked_add(1)?,
            "}" => {
                body_depth = body_depth.checked_sub(1)?;
                if body_depth == 0 {
                    body_close = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let body_close = body_close?;
    let start = if include_outer_attributes {
        raw_outer_attribute_start(source, &tokens, &depths, &spans, signature_start)
            .unwrap_or(spans[signature_start].0)
    } else {
        spans[signature_start].0
    };
    source.get(start..spans[body_close].1)?;
    Some((start, spans[body_close].1))
}

fn collect_workspace_local_path_policy_issues(
    agents: &str,
    goal: &str,
    project_memory_pointer: Option<&str>,
    expected_local_packet_root: &str,
) -> Vec<String> {
    let mut issues = Vec::new();
    for (label, source) in [(ROOT_AGENTS_PATH, agents), (GOAL_PATH, goal)]
        .into_iter()
        .chain(project_memory_pointer.map(|source| (PROJECT_MEMORY_POINTER_PATH, source)))
    {
        for forbidden in [
            "Library/Mobile Documents",
            "Library/CloudStorage",
            "iCloud~",
        ] {
            if source.contains(forbidden) {
                issues.push(format!(
                    "{label} retained forbidden cloud-backed path component {forbidden:?}"
                ));
            }
        }
    }
    for required in [
        "resolved directory must remain under this checkout's `.agents/project_packets/`",
        "`Mobile Documents`, `CloudStorage`, network mounts, and other cloud-backed locations are forbidden",
        "do not follow an external fallback",
    ] {
        if !agents.contains(required) {
            issues.push(format!(
                "{ROOT_AGENTS_PATH} lost workspace-local continuity guard {required:?}"
            ));
        }
    }
    if !goal.contains("external cloud-backed fallback is forbidden") {
        issues.push(format!("{GOAL_PATH} lost the no-cloud continuity boundary"));
    }
    if let Some(pointer) = project_memory_pointer {
        let expected = format!("`{expected_local_packet_root}/`");
        if pointer
            .lines()
            .filter(|line| line.trim() == expected)
            .count()
            != 1
        {
            issues.push(format!(
                "{PROJECT_MEMORY_POINTER_PATH} must name the exact workspace-local packet root {expected:?}"
            ));
        }
    }
    issues
}

fn require_marker_count(
    source: &str,
    marker: &str,
    expected: usize,
    label: &str,
    issues: &mut Vec<String>,
) {
    let actual = source.matches(marker).count();
    if actual != expected {
        issues.push(format!(
            "{label} marker count drifted: marker={marker:?} expected={expected} actual={actual}"
        ));
    }
}

/// Rules about this checkout and its entry points that no other check states:
/// project memory stays inside the workspace, RemoteOps is dispatched before
/// the local environment is touched, and every owned child gets its episode.
fn check_workspace_entry_boundary(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let repo_root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    let read = |path: &str| {
        fs::read_to_string(repo_root.join(path)).with_context(|| format!("failed to read {path}"))
    };
    let root_agents = read(ROOT_AGENTS_PATH)?;
    let goal = read(GOAL_PATH)?;
    let project_memory_pointer_path = repo_root.join(PROJECT_MEMORY_POINTER_PATH);
    let mut local_path_issues = Vec::new();
    let project_memory_pointer = match fs::symlink_metadata(&project_memory_pointer_path) {
        Ok(metadata) if metadata.file_type().is_file() => Some(
            fs::read_to_string(&project_memory_pointer_path)
                .with_context(|| format!("failed to read {PROJECT_MEMORY_POINTER_PATH}"))?,
        ),
        Ok(_) => {
            local_path_issues.push(format!(
                "{PROJECT_MEMORY_POINTER_PATH} must be a regular file when present"
            ));
            None
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            local_path_issues.push(format!(
                "failed to inspect {PROJECT_MEMORY_POINTER_PATH}: {error}"
            ));
            None
        }
    };
    let expected_local_packet_root = repo_root.join(PROJECT_MEMORY_LOCAL_ROOT);
    local_path_issues.extend(collect_workspace_local_path_policy_issues(
        &root_agents,
        &goal,
        project_memory_pointer.as_deref(),
        PROJECT_MEMORY_LOCAL_ROOT,
    ));
    if project_memory_pointer.is_some() {
        let local_agents_root = repo_root.join(".agents");
        let local_packet_boundary = repo_root.join(".agents/project_packets");
        for (label, path) in [
            ("local agents root", &local_agents_root),
            ("local packet boundary", &local_packet_boundary),
            ("local packet root", &expected_local_packet_root),
        ] {
            if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir()) {
                local_path_issues.push(format!(
                    "{label} must be a real workspace-local directory: {}",
                    path.display()
                ));
            }
        }
        match (
            fs::canonicalize(&repo_root),
            fs::canonicalize(&local_packet_boundary),
            fs::canonicalize(&expected_local_packet_root),
        ) {
            (Ok(root), Ok(boundary), Ok(packet))
                if boundary.starts_with(&root) && packet.starts_with(&boundary) => {}
            (Ok(root), Ok(boundary), Ok(packet)) => local_path_issues.push(format!(
                "project memory packet escaped workspace-local boundary: root={} boundary={} packet={}",
                root.display(),
                boundary.display(),
                packet.display()
            )),
            (Err(error), _, _) => local_path_issues.push(format!(
                "failed to resolve workspace root {}: {error}",
                repo_root.display()
            )),
            (_, Err(error), _) => local_path_issues.push(format!(
                "failed to resolve workspace-local packet boundary {}: {error}",
                local_packet_boundary.display()
            )),
            (_, _, Err(error)) => local_path_issues.push(format!(
                "failed to resolve workspace-local packet root {}: {error}",
                expected_local_packet_root.display()
            )),
        }
    }
    record_issues(
        "workspace-local input and continuity path boundary",
        local_path_issues,
        failures,
        pass_count,
    );
    record_issues(
        "RemoteOps dispatch before local environment changes",
        collect_remote_ops_dispatch_issues(&read(XTASK_MAIN_PATH)?),
        failures,
        pass_count,
    );
    // Checked on the broker's sources: every owned workload child gets the owner episode
    // derived from the reserved epoch and nonce, through its single launch.
    let native_flight = fs::read_to_string(repo_root.join(NATIVE_OWNER_EPISODE_FLIGHT_PATH_V1))
        .with_context(|| format!("failed to read {NATIVE_OWNER_EPISODE_FLIGHT_PATH_V1}"))?;
    let native_guest = fs::read_to_string(repo_root.join(NATIVE_OWNER_EPISODE_GUEST_PATH_V1))
        .with_context(|| format!("failed to read {NATIVE_OWNER_EPISODE_GUEST_PATH_V1}"))?;
    let native_context =
        fs::read_to_string(repo_root.join(NATIVE_OWNER_EPISODE_CONTEXT_PATH_V1))
            .with_context(|| format!("failed to read {NATIVE_OWNER_EPISODE_CONTEXT_PATH_V1}"))?;
    record_issues(
        "exact native broker owner-episode projection",
        collect_native_owner_episode_issues_v1(&native_flight, &native_guest, &native_context),
        failures,
        pass_count,
    );
    Ok(())
}

fn collect_remote_ops_dispatch_issues(source: &str) -> Vec<String> {
    let production = match rust_code_without_test_necessary_cfg_items(source) {
        Ok(production) => rust_code_without_comments_and_strings(&production),
        Err(issue) => return vec![format!("xtask main could not be read: {issue}")],
    };
    let Some(run_main) =
        extract_braced_item(&production, "async fn run_main(cli: Cli) -> Result<()>")
    else {
        return vec!["missing async run_main".to_string()];
    };
    if markers_appear_in_order(
        run_main,
        &[
            "if let Commands::RemoteOps { command } = &cli.command",
            "ensure_local_cargo_home();",
            "apply_kernel_feature_override(&cli.kernel_features);",
            "apply_displayos_feature_override(&cli.displayos_features);",
        ],
    ) {
        Vec::new()
    } else {
        vec![
            "RemoteOps dispatch must remain before Cargo home and feature environment mutation"
                .to_string(),
        ]
    }
}

fn record_issues(
    label: &str,
    issues: Vec<String>,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!("{label}\n  {}", issues.join("\n  ")));
    }
}

fn check_release_nonacceptance_semantics(
    path: &str,
    contents: &str,
    collect_issues: fn(&str) -> std::result::Result<Vec<String>, String>,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    match collect_issues(contents) {
        Ok(issues) if issues.is_empty() => *pass_count += 1,
        Ok(issues) => failures.push(format!(
            "{} (retired release nonacceptance semantics)\n  {}",
            path,
            issues.join("\n  ")
        )),
        Err(issue) => failures.push(format!(
            "{} (retired release nonacceptance semantics)\n  semantic parser failed closed: {}",
            path, issue
        )),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct MarkdownFenceBlock {
    language: String,
    body: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum MarkdownContainerMarker {
    BlockQuote,
    List { marker: String, width: usize },
    Task { marker: String },
}

fn markdown_container_prefix(mut line: &str) -> (Vec<MarkdownContainerMarker>, &str) {
    let mut markers = Vec::new();
    loop {
        line = line.trim_start();
        if let Some(rest) = line.strip_prefix('>') {
            line = rest.strip_prefix(' ').unwrap_or(rest);
            markers.push(MarkdownContainerMarker::BlockQuote);
            continue;
        }
        if let Some((marker, rest)) = ["- ", "* ", "+ "]
            .into_iter()
            .find_map(|marker| line.strip_prefix(marker).map(|rest| (marker, rest)))
        {
            markers.push(MarkdownContainerMarker::List {
                marker: marker.to_string(),
                width: marker.len(),
            });
            line = rest;
            continue;
        }
        if line.len() >= 4
            && line.starts_with('[')
            && line.as_bytes().get(2) == Some(&b']')
            && line.as_bytes().get(3) == Some(&b' ')
            && matches!(line.as_bytes()[1], b' ' | b'x' | b'X')
        {
            let marker = &line[..4];
            markers.push(MarkdownContainerMarker::Task {
                marker: marker.to_string(),
            });
            line = &line[4..];
            continue;
        }
        let digit_count = line
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digit_count != 0
            && line
                .as_bytes()
                .get(digit_count)
                .is_some_and(|byte| matches!(*byte, b'.' | b')'))
            && line.as_bytes().get(digit_count + 1) == Some(&b' ')
        {
            let marker_end = digit_count + 2;
            let marker = &line[..marker_end];
            markers.push(MarkdownContainerMarker::List {
                marker: marker.to_string(),
                width: marker.len(),
            });
            line = &line[marker_end..];
            continue;
        }
        return (markers, line);
    }
}

fn markdown_line_in_container<'a>(
    mut line: &'a str,
    markers: &[MarkdownContainerMarker],
) -> Option<&'a str> {
    for marker in markers {
        match marker {
            MarkdownContainerMarker::BlockQuote => {
                line = line.trim_start();
                let rest = line.strip_prefix('>')?;
                line = rest.strip_prefix(' ').unwrap_or(rest);
            }
            MarkdownContainerMarker::List { marker, width } => {
                if let Some(rest) = line.strip_prefix(marker.as_str()) {
                    line = rest;
                    continue;
                }
                if line.trim().is_empty() {
                    line = "";
                    continue;
                }
                if !line
                    .as_bytes()
                    .get(..*width)
                    .is_some_and(|prefix| prefix.iter().all(u8::is_ascii_whitespace))
                {
                    return None;
                }
                line = &line[*width..];
            }
            MarkdownContainerMarker::Task { marker } => {
                if let Some(rest) = line.strip_prefix(marker.as_str()) {
                    line = rest;
                }
            }
        }
    }
    Some(line)
}

fn markdown_fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let length = trimmed
        .chars()
        .take_while(|character| *character == marker)
        .count();
    (length >= 3).then_some((marker, length, &trimmed[length..]))
}

fn markdown_fence_blocks(source: &str) -> std::result::Result<Vec<MarkdownFenceBlock>, String> {
    let mut blocks = Vec::new();
    let mut open: Option<(
        char,
        usize,
        String,
        Vec<String>,
        Vec<MarkdownContainerMarker>,
    )> = None;
    for line in source.lines() {
        if let Some((marker, length, language, body, container)) = &mut open {
            let normalized = markdown_line_in_container(line, container);
            let closes = normalized.and_then(markdown_fence_marker).is_some_and(
                |(candidate_marker, candidate_length, suffix)| {
                    candidate_marker == *marker
                        && candidate_length >= *length
                        && suffix.trim().is_empty()
                },
            );
            if closes {
                blocks.push(MarkdownFenceBlock {
                    language: std::mem::take(language),
                    body: body.join("\n"),
                });
                open = None;
            } else {
                body.push(normalized.unwrap_or(line).to_string());
            }
            continue;
        }
        let (container, normalized) = markdown_container_prefix(line);
        if let Some((marker, length, info)) = markdown_fence_marker(normalized) {
            let language = info
                .trim()
                .split_ascii_whitespace()
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            open = Some((marker, length, language, Vec::new(), container));
        }
    }
    if let Some((marker, length, language, _, _)) = open {
        return Err(format!(
            "unterminated Markdown fence `{}` (language `{language}`)",
            marker.to_string().repeat(length)
        ));
    }
    Ok(blocks)
}

fn markdown_outside_fences(source: &str) -> std::result::Result<String, String> {
    let mut output = String::new();
    let mut open: Option<(char, usize, Vec<MarkdownContainerMarker>)> = None;
    for line in source.lines() {
        if let Some((marker, length, container)) = &open {
            let closes = markdown_line_in_container(line, container)
                .and_then(markdown_fence_marker)
                .is_some_and(|(candidate_marker, candidate_length, suffix)| {
                    candidate_marker == *marker
                        && candidate_length >= *length
                        && suffix.trim().is_empty()
                });
            if closes {
                open = None;
            }
            output.push('\n');
            continue;
        }
        let (container, normalized) = markdown_container_prefix(line);
        if let Some((marker, length, _)) = markdown_fence_marker(normalized) {
            open = Some((marker, length, container));
            output.push('\n');
            continue;
        }
        output.push_str(normalized);
        output.push('\n');
    }
    if open.is_some() {
        return Err("unterminated Markdown fence while extracting shell commands".to_string());
    }
    Ok(output)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ShellWord {
    value: String,
    unresolved: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ShellCommand {
    words: Vec<ShellWord>,
    has_control: bool,
    has_redirection: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct UniqueStructuredValue(serde_json::Value);

impl<'de> Deserialize<'de> for UniqueStructuredValue {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct UniqueStructuredValueVisitor;

        impl<'de> serde::de::Visitor<'de> for UniqueStructuredValueVisitor {
            type Value = UniqueStructuredValue;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a structured JSON/YAML value with unique mapping keys")
            }

            fn visit_bool<E>(self, value: bool) -> std::result::Result<Self::Value, E> {
                Ok(UniqueStructuredValue(serde_json::Value::Bool(value)))
            }

            fn visit_i64<E>(self, value: i64) -> std::result::Result<Self::Value, E> {
                Ok(UniqueStructuredValue(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> std::result::Result<Self::Value, E> {
                Ok(UniqueStructuredValue(value.into()))
            }

            fn visit_f64<E>(self, value: f64) -> std::result::Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                serde_json::Number::from_f64(value)
                    .map(serde_json::Value::Number)
                    .map(UniqueStructuredValue)
                    .ok_or_else(|| E::custom("non-finite number in structured proof block"))
            }

            fn visit_str<E>(self, value: &str) -> std::result::Result<Self::Value, E> {
                Ok(UniqueStructuredValue(serde_json::Value::String(
                    value.to_string(),
                )))
            }

            fn visit_string<E>(self, value: String) -> std::result::Result<Self::Value, E> {
                Ok(UniqueStructuredValue(serde_json::Value::String(value)))
            }

            fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(UniqueStructuredValue(serde_json::Value::Null))
            }

            fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(UniqueStructuredValue(serde_json::Value::Null))
            }

            fn visit_some<D>(self, deserializer: D) -> std::result::Result<Self::Value, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                UniqueStructuredValue::deserialize(deserializer)
            }

            fn visit_seq<A>(self, mut sequence: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element::<UniqueStructuredValue>()? {
                    values.push(value.0);
                }
                Ok(UniqueStructuredValue(serde_json::Value::Array(values)))
            }

            fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut values = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if values.contains_key(&key) {
                        return Err(<A::Error as serde::de::Error>::custom(format!(
                            "duplicate structured proof key `{key}`"
                        )));
                    }
                    let value = map.next_value::<UniqueStructuredValue>()?;
                    values.insert(key, value.0);
                }
                Ok(UniqueStructuredValue(serde_json::Value::Object(values)))
            }
        }

        deserializer.deserialize_any(UniqueStructuredValueVisitor)
    }
}

fn finish_shell_word(words: &mut Vec<ShellWord>, word: &mut Option<ShellWord>) {
    if let Some(word) = word.take() {
        words.push(word);
    }
}

fn finish_shell_command(
    commands: &mut Vec<ShellCommand>,
    words: &mut Vec<ShellWord>,
    word: &mut Option<ShellWord>,
    has_control_before: &mut bool,
    has_control_after: bool,
    has_redirection: &mut bool,
) {
    finish_shell_word(words, word);
    if !words.is_empty() {
        commands.push(ShellCommand {
            words: std::mem::take(words),
            has_control: *has_control_before || has_control_after,
            has_redirection: std::mem::take(has_redirection),
        });
        *has_control_before = has_control_after;
    } else if has_control_after {
        *has_control_before = true;
    }
}

fn consume_shell_substitution(
    characters: &[char],
    cursor: &mut usize,
    word: &mut ShellWord,
) -> std::result::Result<(), String> {
    word.unresolved = true;
    word.value.push('$');
    *cursor += 1;
    match characters.get(*cursor).copied() {
        Some('{') => {
            let mut depth = 1usize;
            word.value.push('{');
            *cursor += 1;
            while let Some(character) = characters.get(*cursor).copied() {
                word.value.push(character);
                *cursor += 1;
                match character {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return Ok(());
                        }
                    }
                    _ => {}
                }
            }
            Err("unterminated shell parameter expansion".to_string())
        }
        Some('(') => {
            let mut depth = 1usize;
            let mut quote = None;
            word.value.push('(');
            *cursor += 1;
            while let Some(character) = characters.get(*cursor).copied() {
                word.value.push(character);
                *cursor += 1;
                if let Some(active) = quote {
                    if character == active {
                        quote = None;
                    } else if active == '"' && character == '\\' {
                        let Some(escaped) = characters.get(*cursor).copied() else {
                            return Err("unterminated escape in command substitution".to_string());
                        };
                        word.value.push(escaped);
                        *cursor += 1;
                    }
                    continue;
                }
                match character {
                    '\'' | '"' => quote = Some(character),
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            return Ok(());
                        }
                    }
                    _ => {}
                }
            }
            Err("unterminated shell command substitution".to_string())
        }
        Some(character) if character.is_ascii_alphanumeric() || character == '_' => {
            while let Some(character) = characters.get(*cursor).copied() {
                if !(character.is_ascii_alphanumeric() || character == '_') {
                    break;
                }
                word.value.push(character);
                *cursor += 1;
            }
            Ok(())
        }
        Some(character) if matches!(character, '?' | '!' | '#' | '$' | '*' | '@' | '-') => {
            word.value.push(character);
            *cursor += 1;
            Ok(())
        }
        _ => Ok(()),
    }
}

fn shell_commands(source: &str) -> std::result::Result<Vec<ShellCommand>, String> {
    let characters = source.chars().collect::<Vec<_>>();
    let mut commands = Vec::new();
    let mut words = Vec::new();
    let mut word: Option<ShellWord> = None;
    let mut has_control_before = false;
    let mut has_redirection = false;
    let mut cursor = 0usize;
    while cursor < characters.len() {
        let character = characters[cursor];
        match character {
            ' ' | '\t' | '\r' => {
                finish_shell_word(&mut words, &mut word);
                cursor += 1;
            }
            '\n' | ';' | '|' | '&' | '(' | ')' | '{' | '}' => {
                let has_control_after = !matches!(character, '\n');
                finish_shell_command(
                    &mut commands,
                    &mut words,
                    &mut word,
                    &mut has_control_before,
                    has_control_after,
                    &mut has_redirection,
                );
                cursor += 1;
                if matches!(character, '|' | '&') && characters.get(cursor) == Some(&character) {
                    cursor += 1;
                }
            }
            '<' | '>' => {
                finish_shell_word(&mut words, &mut word);
                has_redirection = true;
                cursor += 1;
                while characters.get(cursor) == Some(&character) {
                    cursor += 1;
                }
                if characters.get(cursor) == Some(&'&') {
                    cursor += 1;
                }
            }
            '#' if word.is_none() => {
                while characters
                    .get(cursor)
                    .is_some_and(|character| *character != '\n')
                {
                    cursor += 1;
                }
            }
            '\\' => {
                cursor += 1;
                let Some(escaped) = characters.get(cursor).copied() else {
                    return Err("unterminated shell escape".to_string());
                };
                if escaped == '\n' {
                    cursor += 1;
                    continue;
                }
                word.get_or_insert_with(ShellWord::default)
                    .value
                    .push(escaped);
                cursor += 1;
            }
            '\'' => {
                let target = word.get_or_insert_with(ShellWord::default);
                cursor += 1;
                loop {
                    let Some(quoted) = characters.get(cursor).copied() else {
                        return Err("unterminated single-quoted shell word".to_string());
                    };
                    cursor += 1;
                    if quoted == '\'' {
                        break;
                    }
                    target.value.push(quoted);
                }
            }
            '"' => {
                let target = word.get_or_insert_with(ShellWord::default);
                cursor += 1;
                loop {
                    let Some(quoted) = characters.get(cursor).copied() else {
                        return Err("unterminated double-quoted shell word".to_string());
                    };
                    if quoted == '"' {
                        cursor += 1;
                        break;
                    }
                    if quoted == '$' {
                        consume_shell_substitution(&characters, &mut cursor, target)?;
                        continue;
                    }
                    if quoted == '`' {
                        target.unresolved = true;
                        target.value.push(quoted);
                        cursor += 1;
                        let mut closed = false;
                        while let Some(inner) = characters.get(cursor).copied() {
                            target.value.push(inner);
                            cursor += 1;
                            if inner == '`' {
                                closed = true;
                                break;
                            }
                        }
                        if !closed {
                            return Err("unterminated backtick command substitution".to_string());
                        }
                        continue;
                    }
                    if quoted == '\\' {
                        cursor += 1;
                        let Some(escaped) = characters.get(cursor).copied() else {
                            return Err("unterminated escape in double-quoted word".to_string());
                        };
                        if escaped != '\n' {
                            if !matches!(escaped, '$' | '`' | '"' | '\\') {
                                target.value.push('\\');
                            }
                            target.value.push(escaped);
                        }
                        cursor += 1;
                        continue;
                    }
                    target.value.push(quoted);
                    cursor += 1;
                }
            }
            '$' => {
                let target = word.get_or_insert_with(ShellWord::default);
                consume_shell_substitution(&characters, &mut cursor, target)?;
            }
            '`' => {
                let target = word.get_or_insert_with(ShellWord::default);
                target.unresolved = true;
                target.value.push('`');
                cursor += 1;
                loop {
                    let Some(inner) = characters.get(cursor).copied() else {
                        return Err("unterminated backtick command substitution".to_string());
                    };
                    target.value.push(inner);
                    cursor += 1;
                    if inner == '`' {
                        break;
                    }
                }
            }
            _ => {
                word.get_or_insert_with(ShellWord::default)
                    .value
                    .push(character);
                cursor += 1;
            }
        }
    }
    finish_shell_command(
        &mut commands,
        &mut words,
        &mut word,
        &mut has_control_before,
        false,
        &mut has_redirection,
    );
    Ok(commands)
}

fn shell_source_has_release_guard_anchor(source: &str) -> bool {
    let lowercase = source.to_ascii_lowercase();
    [
        "cargo",
        "xtask",
        "kagiroi_build_broker",
        "kagiroi-broker",
        "serial.log",
        "--verify-serial",
        "--verify-scenario",
    ]
    .iter()
    .any(|anchor| lowercase.contains(anchor))
}

fn shell_line_has_unquoted_continuation(source: &str) -> bool {
    let characters = source.chars().collect::<Vec<_>>();
    let mut quote = None;
    let mut cursor = 0usize;
    while cursor < characters.len() {
        let character = characters[cursor];
        if let Some(active) = quote {
            if character == active {
                quote = None;
                cursor += 1;
            } else if active == '"' && character == '\\' {
                cursor += 2;
            } else {
                cursor += 1;
            }
            continue;
        }
        match character {
            '\'' | '"' => {
                quote = Some(character);
                cursor += 1;
            }
            '\\' if cursor + 1 == characters.len() => return true,
            '\\' => cursor += 2,
            _ => cursor += 1,
        }
    }
    false
}

fn shell_source_has_unquoted_control(source: &str) -> bool {
    let mut quote = None;
    let mut escaped = false;
    for character in source.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            } else if active != '\'' && character == '\\' {
                escaped = true;
            }
            continue;
        }
        match character {
            '\'' | '"' | '`' => quote = Some(character),
            '\\' => escaped = true,
            ';' | '|' | '&' | '(' | ')' | '{' | '}' => return true,
            _ => {}
        }
    }
    false
}

fn plain_markdown_line_may_be_shell(source: &str) -> bool {
    let mut trimmed = source.trim_start();
    while let Some(rest) = trimmed.strip_prefix('(') {
        trimmed = rest.trim_start();
    }
    if let Some(rest) = trimmed.strip_prefix("! ") {
        trimmed = rest.trim_start();
    }
    let first = trimmed.split_ascii_whitespace().next().unwrap_or_default();
    let executable = shell_word_basename(first).to_ascii_lowercase();
    shell_word_is_assignment(first)
        || first.starts_with('$')
        || first.starts_with("\"$")
        || matches!(
            executable.as_str(),
            "cargo"
                | "xtask"
                | "kagiroi-broker"
                | "env"
                | "command"
                | "exec"
                | "sudo"
                | "time"
                | "nice"
                | "nohup"
                | "sh"
                | "bash"
                | "zsh"
                | "eval"
                | "echo"
                | "printf"
        )
}

fn markdown_shell_fragment_commands(
    source: &str,
) -> std::result::Result<Vec<ShellCommand>, String> {
    let command_like = plain_markdown_line_may_be_shell(source);
    if command_like {
        return shell_commands(source);
    }
    if markdown_fragment_is_explicitly_nonexecuting_prose(source) {
        return Ok(Vec::new());
    }
    let decode_candidate = source.contains(['\'', '"', '\\', '$'])
        || shell_source_has_semantic_guard_tokens(source)
        || (shell_source_has_unquoted_control(source)
            && shell_source_has_release_guard_anchor(source));
    if !decode_candidate {
        return Ok(Vec::new());
    }
    Ok(shell_commands(source)?
        .into_iter()
        .filter(decoded_shell_command_may_be_guard_routed)
        .collect())
}

fn markdown_fragment_is_explicitly_nonexecuting_prose(source: &str) -> bool {
    let lowercase = source.trim().to_ascii_lowercase();
    let historical_use_sentence = lowercase
        .strip_prefix("use ")
        .is_some_and(|body| body.ends_with(" as historical prose."));
    let explicitly_nonexecuting_prefix = [
        "historical prose:",
        "retired prose:",
        "diagnostic data:",
        "diagnostic-only:",
        "diagnostic fallback:",
        "do not run:",
        "must not run:",
        "削除済み:",
        "廃止済み:",
        "実行しない:",
        "実行不可:",
        "診断専用:",
    ]
    .iter()
    .any(|prefix| lowercase.starts_with(prefix));
    historical_use_sentence || explicitly_nonexecuting_prefix
}

fn shell_source_has_semantic_guard_tokens(source: &str) -> bool {
    let lowercase = source.to_ascii_lowercase();
    let has_target = lowercase.contains("cargo")
        || lowercase.contains("xtask")
        || lowercase.contains("--package")
        || lowercase.contains("--bin")
        || lowercase.contains("--manifest-path");
    let has_060 =
        lowercase.contains("verify") && lowercase.contains("serial") && lowercase.contains("log");
    let has_070 = lowercase.contains("verify")
        && lowercase.contains("serial")
        && lowercase.contains("scenario");
    has_target && (has_060 || has_070)
}

fn shell_command_targets_xtask_semantically(command: &ShellCommand) -> bool {
    let values = command
        .words
        .iter()
        .map(|word| word.value.as_str())
        .collect::<Vec<_>>();
    if values.iter().any(|value| {
        matches!(
            shell_word_basename(value).to_ascii_lowercase().as_str(),
            "cargo" | "xtask" | "kagiroi-broker"
        )
    }) {
        return true;
    }
    values.windows(2).any(|pair| {
        matches!(pair[0], "--package" | "-p" | "--bin") && pair[1] == "xtask"
            || pair[0] == "--manifest-path" && pair[1].ends_with("xtask/Cargo.toml")
    }) || values.iter().any(|value| {
        value == &"--package=xtask"
            || value == &"-pxtask"
            || value == &"--bin=xtask"
            || value
                .strip_prefix("--manifest-path=")
                .is_some_and(|path| path.ends_with("xtask/Cargo.toml"))
    })
}

fn shell_command_has_semantic_guard_anchors(command: &ShellCommand) -> bool {
    if !shell_command_targets_xtask_semantically(command) {
        return false;
    }
    let mut has_verify = false;
    let mut has_serial_log = false;
    let mut has_verify_serial = false;
    let mut has_verify_scenario = false;
    for word in &command.words {
        for fragment in word.value.split_ascii_whitespace() {
            let fragment = fragment.trim_matches(['(', ')', ';', '|', '&']);
            has_verify |= fragment == "verify";
            has_serial_log |= fragment == "serial.log" || fragment.ends_with("/serial.log");
            has_verify_serial |= fragment == "--verify-serial";
            has_verify_scenario |=
                fragment == "--verify-scenario" || fragment.starts_with("--verify-scenario=");
        }
    }
    (has_verify && has_serial_log) || (has_verify_serial && has_verify_scenario)
}

fn decoded_shell_command_may_be_guard_routed(command: &ShellCommand) -> bool {
    if command.words.iter().any(|word| word.unresolved)
        || shell_command_has_semantic_guard_anchors(command)
    {
        return true;
    }
    let mut executable_index = 0usize;
    while command
        .words
        .get(executable_index)
        .is_some_and(|word| word.value == "!" || shell_word_is_assignment(&word.value))
    {
        executable_index += 1;
    }
    let Some(executable) = command.words.get(executable_index) else {
        return false;
    };
    matches!(
        shell_word_basename(&executable.value)
            .to_ascii_lowercase()
            .as_str(),
        "cargo"
            | "xtask"
            | "kagiroi-broker"
            | "env"
            | "command"
            | "exec"
            | "sudo"
            | "time"
            | "nice"
            | "nohup"
            | "sh"
            | "bash"
            | "zsh"
            | "eval"
            | "echo"
            | "printf"
    )
}

fn markdown_inline_shell_commands(source: &str) -> std::result::Result<Vec<ShellCommand>, String> {
    Ok(shell_commands(source)?
        .into_iter()
        .filter(decoded_shell_command_may_be_guard_routed)
        .collect())
}

fn commonmark_inline_code_spans(source: &str) -> (String, Vec<String>) {
    let characters = source.chars().collect::<Vec<_>>();
    let mut outside = String::with_capacity(source.len());
    let mut spans = Vec::new();
    let mut cursor = 0usize;
    while cursor < characters.len() {
        if characters[cursor] != '`' {
            outside.push(characters[cursor]);
            cursor += 1;
            continue;
        }
        let opener_start = cursor;
        while characters.get(cursor) == Some(&'`') {
            cursor += 1;
        }
        let delimiter_len = cursor - opener_start;
        let content_start = cursor;
        let mut close = None;
        while cursor < characters.len() {
            if characters[cursor] != '`' {
                cursor += 1;
                continue;
            }
            let run_start = cursor;
            while characters.get(cursor) == Some(&'`') {
                cursor += 1;
            }
            if cursor - run_start == delimiter_len {
                close = Some((run_start, cursor));
                break;
            }
        }
        let Some((content_end, span_end)) = close else {
            outside.extend(characters[opener_start..content_start].iter().copied());
            cursor = content_start;
            continue;
        };
        spans.push(
            characters[content_start..content_end]
                .iter()
                .copied()
                .collect(),
        );
        for character in &characters[opener_start..span_end] {
            outside.push(if *character == '\n' { '\n' } else { ' ' });
        }
        cursor = span_end;
    }
    (outside, spans)
}

fn markdown_fence_language_is_explicitly_non_shell(language: &str) -> bool {
    matches!(
        language,
        "json"
            | "json5"
            | "yaml"
            | "yml"
            | "toml"
            | "rust"
            | "rs"
            | "text"
            | "markdown"
            | "md"
            | "mermaid"
            | "diff"
    )
}

fn markdown_shell_commands(source: &str) -> std::result::Result<Vec<ShellCommand>, String> {
    let blocks = markdown_fence_blocks(source)?;
    let mut commands = Vec::new();
    for block in blocks {
        if matches!(block.language.as_str(), "bash" | "sh" | "shell" | "zsh") {
            commands.extend(shell_commands(&block.body)?);
        } else if block.language.is_empty() {
            commands.extend(markdown_shell_fragment_commands(&block.body)?);
        } else if block.language == "console" {
            let lines = block.body.lines().collect::<Vec<_>>();
            let mut cursor = 0usize;
            while cursor < lines.len() {
                let line = lines[cursor];
                if let Some(command) = line.strip_prefix("$ ") {
                    let mut command = command.to_string();
                    while shell_line_has_unquoted_continuation(&command) {
                        cursor += 1;
                        let continuation = lines.get(cursor).ok_or_else(|| {
                            "console command continuation is missing its exact `> ` PS2 line"
                                .to_string()
                        })?;
                        let continuation = continuation.strip_prefix("> ").ok_or_else(|| {
                            "console command continuation must use the exact `> ` PS2 prefix"
                                .to_string()
                        })?;
                        command.push('\n');
                        command.push_str(continuation);
                    }
                    commands.extend(shell_commands(&command)?);
                } else if line.starts_with('$') {
                    return Err("console command prompt must use the exact `$ ` prefix".to_string());
                } else if let Some(command) = line.strip_prefix("% ") {
                    if !markdown_shell_fragment_commands(command)?.is_empty() {
                        return Err(
                            "console command prompt must use the exact `$ ` prefix".to_string()
                        );
                    }
                } else if line.starts_with('%') {
                    return Err("console command prompt must use the exact `$ ` prefix".to_string());
                } else if let Some(continuation) = line.strip_prefix("> ") {
                    if !markdown_shell_fragment_commands(continuation)?.is_empty() {
                        return Err(
                            "unexpected console PS2 continuation without `$ ` command".to_string()
                        );
                    }
                } else {
                    if markdown_shell_fragment_commands(line)?
                        .iter()
                        .any(shell_command_targets_xtask_semantically)
                    {
                        return Err(
                            "guard-relevant console command uses an unsupported prompt".to_string()
                        );
                    }
                }
                cursor += 1;
            }
        } else if !markdown_fence_language_is_explicitly_non_shell(&block.language) {
            for line in block.body.lines() {
                if !markdown_shell_fragment_commands(line)?.is_empty() {
                    return Err(format!(
                        "unsupported Markdown fence info `{}` contains a guard-relevant command",
                        block.language
                    ));
                }
            }
        }
    }

    let outside = markdown_outside_fences(source)?;
    let (outside_without_inline, inline_spans) = commonmark_inline_code_spans(&outside);
    for span in inline_spans {
        commands.extend(markdown_inline_shell_commands(&span)?);
    }
    let lines = outside_without_inline.lines().collect::<Vec<_>>();
    let raw_lines = source.lines().collect::<Vec<_>>();
    let mut cursor = 0usize;
    while cursor < lines.len() {
        let mut candidate = lines[cursor].to_string();
        while shell_line_has_unquoted_continuation(&candidate) && cursor + 1 < lines.len() {
            cursor += 1;
            candidate.push('\n');
            let raw_continuation = raw_lines.get(cursor).copied().unwrap_or_default();
            if raw_continuation.trim_start().starts_with('>') {
                // A leading `>` on a continued shell line may be redirection,
                // not a Markdown blockquote. Preserve it so the shell IR fails
                // closed instead of erasing an output-producing edge.
                candidate.push_str(raw_continuation.trim_start());
            } else {
                candidate.push_str(lines[cursor]);
            }
        }
        commands.extend(markdown_shell_fragment_commands(&candidate)?);
        cursor += 1;
    }

    Ok(commands)
}

fn shell_word_basename(value: &str) -> &str {
    value
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(value)
}

fn shell_word_is_assignment(value: &str) -> bool {
    let Some((name, _)) = value.split_once('=') else {
        return false;
    };
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic() || character == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn normalized_shell_value_has_guard_anchor(value: &str) -> bool {
    value.split_ascii_whitespace().any(|fragment| {
        let fragment = fragment.trim_matches(['(', ')', ';', '|', '&']);
        fragment == "verify"
            || fragment == "--verify-serial"
            || fragment == "--verify-scenario"
            || fragment.starts_with("--verify-scenario=")
            || fragment == "serial.log"
            || fragment.ends_with("/serial.log")
    })
}

fn shell_command_is_guard_relevant(command: &ShellCommand) -> bool {
    command
        .words
        .iter()
        .any(|word| normalized_shell_value_has_guard_anchor(&word.value))
}

fn canonical_xtask_argv(
    command: &ShellCommand,
) -> std::result::Result<Option<Vec<String>>, String> {
    let words = &command.words;
    if words.is_empty() {
        return Ok(None);
    }
    if words.iter().any(|word| word.unresolved) {
        return Err(format!(
            "unresolved shell indirection in command-like Markdown fragment: {:?}",
            words.iter().map(|word| &word.value).collect::<Vec<_>>()
        ));
    }
    if !shell_command_is_guard_relevant(command) {
        return Ok(None);
    }
    let mut executable_index = 0usize;
    loop {
        let before = executable_index;
        while words
            .get(executable_index)
            .is_some_and(|word| word.value == "!")
        {
            executable_index += 1;
        }
        while words
            .get(executable_index)
            .is_some_and(|word| shell_word_is_assignment(&word.value))
        {
            executable_index += 1;
        }
        if executable_index == before {
            break;
        }
    }
    let Some(executable_word) = words.get(executable_index) else {
        return Err("guard-relevant shell command has assignments but no executable".to_string());
    };
    let executable = shell_word_basename(&executable_word.value);
    if command.has_redirection {
        return Err("guard-relevant shell command uses unquoted redirection".to_string());
    }
    if matches!(executable, "echo" | "printf") {
        if command.has_control {
            return Err(format!(
                "non-executing `{executable}` release-guard text is coupled to another shell command"
            ));
        }
        return Ok(None);
    }
    let recognized = matches!(
        executable,
        "env" | "command" | "exec" | "kagiroi-broker" | "cargo" | "xtask"
    );
    if !recognized {
        return Err(format!(
            "unapproved shell wrapper `{}` obscures a release-guard target command",
            words[executable_index].value
        ));
    }
    let values = words
        .iter()
        .map(|word| word.value.clone())
        .collect::<Vec<_>>();
    canonical_xtask_argv_values(&values, !command.has_control)
}

fn canonical_xtask_argv_values(
    values: &[String],
    standalone_nonexecuting_text: bool,
) -> std::result::Result<Option<Vec<String>>, String> {
    let mut cursor = 0usize;
    loop {
        let before = cursor;
        while values.get(cursor).is_some_and(|value| value == "!") {
            cursor += 1;
        }
        while values
            .get(cursor)
            .is_some_and(|value| shell_word_is_assignment(value))
        {
            cursor += 1;
        }
        if cursor == before {
            break;
        }
    }
    let Some(executable) = values.get(cursor).map(|value| shell_word_basename(value)) else {
        return Err("guard-relevant wrapped shell command has no executable".to_string());
    };
    let executable = executable.to_string();
    cursor += 1;

    if executable == "env" {
        while let Some(value) = values.get(cursor) {
            if shell_word_is_assignment(value) {
                cursor += 1;
            } else if value == "--" {
                cursor += 1;
                break;
            } else if matches!(value.as_str(), "-u" | "--unset" | "-C" | "--chdir") {
                if values.get(cursor + 1).is_none() {
                    return Err(format!("wrapper option `{value}` is missing its value"));
                }
                cursor += 2;
            } else if value.starts_with("--unset=") || value.starts_with("--chdir=") {
                cursor += 1;
            } else if matches!(
                value.as_str(),
                "-i" | "--ignore-environment" | "-0" | "--null"
            ) {
                cursor += 1;
            } else if value.starts_with('-') {
                return Err(format!("unsupported env wrapper option `{value}`"));
            } else {
                break;
            }
        }
        return canonical_xtask_argv_values(&values[cursor..], standalone_nonexecuting_text);
    }
    if executable == "command" {
        while let Some(value) = values.get(cursor) {
            match value.as_str() {
                "--" => {
                    cursor += 1;
                    break;
                }
                "-p" => cursor += 1,
                "-v" | "-V" => return Ok(None),
                value if value.starts_with('-') => {
                    return Err(format!("unsupported command wrapper option `{value}`"));
                }
                _ => break,
            }
        }
        return canonical_xtask_argv_values(&values[cursor..], standalone_nonexecuting_text);
    }
    if executable == "exec" {
        while let Some(value) = values.get(cursor) {
            match value.as_str() {
                "--" => {
                    cursor += 1;
                    break;
                }
                "-c" | "-l" => cursor += 1,
                "-a" => {
                    if values.get(cursor + 1).is_none() {
                        return Err("exec wrapper option `-a` is missing its value".to_string());
                    }
                    cursor += 2;
                }
                value if value.starts_with('-') => {
                    return Err(format!("unsupported exec wrapper option `{value}`"));
                }
                _ => break,
            }
        }
        return canonical_xtask_argv_values(&values[cursor..], standalone_nonexecuting_text);
    }
    if executable == "kagiroi-broker" {
        let separator = values[cursor..]
            .iter()
            .position(|value| value == "--")
            .map(|offset| cursor + offset)
            .ok_or_else(|| {
                "kagiroi-broker target command is missing the literal `--` boundary".to_string()
            })?;
        return canonical_xtask_argv_values(&values[separator + 1..], standalone_nonexecuting_text);
    }
    if executable == "xtask" {
        return Ok(Some(values[cursor..].to_vec()));
    }
    if executable != "cargo" {
        if matches!(executable.as_str(), "echo" | "printf") {
            if !standalone_nonexecuting_text {
                return Err(format!(
                    "wrapped non-executing `{executable}` release-guard text is coupled to another shell command"
                ));
            }
            return Ok(None);
        }
        return Err(format!(
            "unapproved shell wrapper `{executable}` obscures a release-guard target command"
        ));
    }

    if values
        .get(cursor)
        .is_some_and(|value| value.starts_with('+'))
    {
        cursor += 1;
    }
    let run_index = loop {
        let Some(value) = values.get(cursor) else {
            return Ok(None);
        };
        match value.as_str() {
            "run" => break cursor,
            "-v"
            | "--verbose"
            | "-q"
            | "--quiet"
            | "--frozen"
            | "--locked"
            | "--offline"
            | "--unstable-features" => cursor += 1,
            "--color" | "--config" | "-Z" | "-C" => {
                if values.get(cursor + 1).is_none() {
                    return Err(format!(
                        "cargo global option `{value}` is missing its value"
                    ));
                }
                cursor += 2;
            }
            value
                if value.starts_with("--color=")
                    || value.starts_with("--config=")
                    || (value.starts_with("-Z") && value.len() > 2)
                    || (value.starts_with("-C") && value.len() > 2) =>
            {
                cursor += 1
            }
            value if value.starts_with('-') => {
                return Err(format!("unsupported cargo global option `{value}`"));
            }
            value
                if matches!(
                    value,
                    "build"
                        | "check"
                        | "test"
                        | "bench"
                        | "doc"
                        | "fmt"
                        | "clippy"
                        | "clean"
                        | "metadata"
                        | "tree"
                        | "fetch"
                        | "generate-lockfile"
                        | "update"
                        | "install"
                        | "uninstall"
                        | "version"
                        | "help"
                        | "new"
                        | "init"
                        | "add"
                        | "remove"
                        | "vendor"
                        | "package"
                        | "publish"
                        | "login"
                        | "logout"
                        | "owner"
                        | "search"
                ) =>
            {
                return Ok(None);
            }
            value => {
                return Err(format!(
                    "unknown cargo subcommand or alias `{value}` in release-guard command"
                ));
            }
        }
    };
    let separator = values[run_index + 1..]
        .iter()
        .position(|value| value == "--")
        .map(|offset| run_index + 1 + offset);
    let cargo_arguments_end = separator.unwrap_or(values.len());
    let cargo_arguments = &values[run_index + 1..cargo_arguments_end];
    let mut target_selector = false;
    let mut conflicting_selector = false;
    let mut index = 0usize;
    while index < cargo_arguments.len() {
        match cargo_arguments[index].as_str() {
            "--package" | "-p" => {
                let package = cargo_arguments
                    .get(index + 1)
                    .filter(|value| !value.is_empty() && !value.starts_with('-'))
                    .ok_or_else(|| {
                        format!(
                            "cargo `{}` option is missing its package",
                            cargo_arguments[index]
                        )
                    })?;
                target_selector |= package == "xtask";
                conflicting_selector |= package != "xtask";
                index += 2;
            }
            "--bin" => {
                let binary = cargo_arguments
                    .get(index + 1)
                    .filter(|value| !value.is_empty() && !value.starts_with('-'))
                    .ok_or_else(|| "cargo `--bin` option is missing its binary".to_string())?;
                target_selector |= binary == "xtask";
                conflicting_selector |= binary != "xtask";
                index += 2;
            }
            "--manifest-path" => {
                let manifest = cargo_arguments
                    .get(index + 1)
                    .filter(|value| !value.is_empty() && !value.starts_with('-'))
                    .ok_or_else(|| {
                        "cargo `--manifest-path` option is missing its path".to_string()
                    })?;
                let selects_xtask = cargo_manifest_path_selects_xtask(manifest)?;
                target_selector |= selects_xtask;
                conflicting_selector |= !selects_xtask;
                index += 2;
            }
            value if value.starts_with("--package=") => {
                let package = value.trim_start_matches("--package=");
                if package.is_empty() {
                    return Err("cargo `--package` option has an empty package".to_string());
                }
                target_selector |= package == "xtask";
                conflicting_selector |= package != "xtask";
                index += 1;
            }
            value if value.starts_with("-p") && value.len() > 2 => {
                let package = &value[2..];
                target_selector |= package == "xtask";
                conflicting_selector |= package != "xtask";
                index += 1;
            }
            value if value.starts_with("--bin=") => {
                let binary = value.trim_start_matches("--bin=");
                if binary.is_empty() {
                    return Err("cargo `--bin` option has an empty binary".to_string());
                }
                target_selector |= binary == "xtask";
                conflicting_selector |= binary != "xtask";
                index += 1;
            }
            value if value.starts_with("--manifest-path=") => {
                let manifest = value.trim_start_matches("--manifest-path=");
                if manifest.is_empty() {
                    return Err("cargo `--manifest-path` option has an empty path".to_string());
                }
                let selects_xtask = cargo_manifest_path_selects_xtask(manifest)?;
                target_selector |= selects_xtask;
                conflicting_selector |= !selects_xtask;
                index += 1;
            }
            "--example" | "--test" | "--bench" => {
                let option = &cargo_arguments[index];
                let target = cargo_arguments
                    .get(index + 1)
                    .filter(|value| !value.is_empty() && !value.starts_with('-'))
                    .ok_or_else(|| format!("cargo `{option}` option is missing its target"))?;
                return Err(format!(
                    "cargo `{option} {target}` selects a non-xtask executable target"
                ));
            }
            "--lib" => {
                return Err("cargo `--lib` selects a non-xtask target".to_string());
            }
            value
                if value.starts_with("--example=")
                    || value.starts_with("--test=")
                    || value.starts_with("--bench=") =>
            {
                return Err(format!(
                    "cargo run alternate target selector `{value}` is not xtask"
                ));
            }
            "--jobs" | "-j" | "--profile" | "--target" | "--target-dir" | "--features" | "-F"
            | "--message-format" | "--color" | "--config" | "-Z" => {
                let option = &cargo_arguments[index];
                cargo_arguments
                    .get(index + 1)
                    .filter(|value| !value.is_empty() && !value.starts_with('-'))
                    .ok_or_else(|| format!("cargo run option `{option}` is missing its value"))?;
                index += 2;
            }
            "--release"
            | "--all-features"
            | "--no-default-features"
            | "--ignore-rust-version"
            | "--frozen"
            | "--locked"
            | "--offline"
            | "--quiet"
            | "-q"
            | "--verbose"
            | "-v"
            | "--unit-graph"
            | "--future-incompat-report"
            | "--timings" => index += 1,
            value
                if value.starts_with("--jobs=")
                    || value.starts_with("--profile=")
                    || value.starts_with("--target=")
                    || value.starts_with("--target-dir=")
                    || value.starts_with("--features=")
                    || value.starts_with("--message-format=")
                    || value.starts_with("--color=")
                    || value.starts_with("--config=")
                    || value.starts_with("--timings=")
                    || (value.starts_with("-j") && value.len() > 2)
                    || (value.starts_with("-F") && value.len() > 2)
                    || (value.starts_with("-Z") && value.len() > 2) =>
            {
                index += 1;
            }
            value if value.starts_with('-') => {
                return Err(format!("unsupported cargo run option `{value}`"));
            }
            value => {
                return Err(format!(
                    "unexpected cargo run positional argument `{value}` before argv `--`"
                ));
            }
        }
    }
    let potential_target_arguments = separator
        .map(|separator| &values[separator + 1..])
        .unwrap_or(cargo_arguments);
    let carries_release_guard_arguments = potential_target_arguments.iter().any(|argument| {
        argument == "verify"
            || argument == "--verify-serial"
            || argument.starts_with("--verify-scenario")
            || argument == "serial.log"
            || argument.ends_with("/serial.log")
    });
    if (target_selector && conflicting_selector)
        || (!target_selector && carries_release_guard_arguments)
    {
        return Err(
            "cargo run release-guard command cannot be proven to execute the exact xtask target"
                .to_string(),
        );
    }
    if !target_selector {
        return Ok(None);
    }
    let separator = separator.ok_or_else(|| {
        "cargo run xtask target is missing the literal argv `--` boundary".to_string()
    })?;
    Ok(Some(values[separator + 1..].to_vec()))
}

fn cargo_manifest_path_selects_xtask(path: &str) -> std::result::Result<bool, String> {
    let repo_root = boundary_policy_repo_root()?;
    let requested = Path::new(path);
    let requested = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        repo_root.join(requested)
    };
    let requested = fs::canonicalize(&requested).map_err(|error| {
        format!(
            "failed to resolve cargo manifest selector {}: {error}",
            requested.display()
        )
    })?;
    let expected = fs::canonicalize(repo_root.join("xtask/Cargo.toml"))
        .map_err(|error| format!("failed to resolve canonical xtask manifest: {error}"))?;
    Ok(requested == expected)
}

fn shell_option_values<'a>(
    arguments: &'a [String],
    option: &str,
) -> std::result::Result<Vec<&'a str>, String> {
    let mut values = Vec::new();
    let mut cursor = 0usize;
    while cursor < arguments.len() {
        if arguments[cursor] == "--" {
            break;
        }
        if arguments[cursor] == option {
            let value = arguments
                .get(cursor + 1)
                .filter(|value| !value.starts_with('-'))
                .ok_or_else(|| format!("target option `{option}` is missing its adjacent value"))?;
            values.push(value.as_str());
            cursor += 2;
            continue;
        }
        if let Some(value) = arguments[cursor].strip_prefix(&format!("{option}=")) {
            if value.is_empty() {
                return Err(format!("target option `{option}` has an empty value"));
            }
            values.push(value);
        }
        cursor += 1;
    }
    Ok(values)
}

fn shell_has_flag(arguments: &[String], flag: &str) -> bool {
    arguments
        .iter()
        .take_while(|argument| argument.as_str() != "--")
        .any(|argument| argument == flag)
}

fn xtask_subcommand(arguments: &[String]) -> std::result::Result<Option<&str>, String> {
    let mut cursor = 0usize;
    while let Some(argument) = arguments.get(cursor) {
        match argument.as_str() {
            "--" => return Ok(arguments.get(cursor + 1).map(String::as_str)),
            "--config" | "--color" => {
                if arguments.get(cursor + 1).is_none() {
                    return Err(format!(
                        "xtask global option `{argument}` is missing its value"
                    ));
                }
                cursor += 2;
            }
            "--verbose" | "--quiet" => cursor += 1,
            value if value.starts_with("--config=") || value.starts_with("--color=") => cursor += 1,
            value if value.starts_with('-') => {
                return Err(format!("unsupported xtask global option `{value}`"));
            }
            value => return Ok(Some(value)),
        }
    }
    Ok(None)
}

fn collect_release_nonacceptance_truth_conflicts(
    source: &str,
) -> std::result::Result<Vec<String>, String> {
    fn visit_json(
        value: &serde_json::Value,
        issues: &mut Vec<String>,
    ) -> std::result::Result<(), String> {
        match value {
            serde_json::Value::Array(values) => {
                for value in values {
                    visit_json(value, issues)?;
                }
            }
            serde_json::Value::Object(values) => {
                for (key, value) in values {
                    if matches!(key.as_str(), "acceptance_eligible" | "release_proof") {
                        match value {
                            serde_json::Value::Bool(true) => {
                                issues.push(format!("forbidden truth conflict `{key}=true`"))
                            }
                            serde_json::Value::Bool(false) => {}
                            _ => {
                                return Err(format!(
                                    "structured proof key `{key}` must contain a boolean"
                                ));
                            }
                        }
                    }
                    visit_json(value, issues)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn visit_toml(value: &TomlValue, issues: &mut Vec<String>) -> std::result::Result<(), String> {
        match value {
            TomlValue::Array(values) => {
                for value in values {
                    visit_toml(value, issues)?;
                }
            }
            TomlValue::Table(values) => {
                for (key, value) in values {
                    if matches!(key.as_str(), "acceptance_eligible" | "release_proof") {
                        match value {
                            TomlValue::Boolean(true) => {
                                issues.push(format!("forbidden truth conflict `{key}=true`"))
                            }
                            TomlValue::Boolean(false) => {}
                            _ => {
                                return Err(format!(
                                    "structured proof key `{key}` must contain a boolean"
                                ));
                            }
                        }
                    }
                    visit_toml(value, issues)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    let mut issues = Vec::new();
    for block in markdown_fence_blocks(source)? {
        match block.language.as_str() {
            "json" => {
                let value: UniqueStructuredValue = serde_json::from_str(&block.body)
                    .map_err(|error| format!("invalid fenced JSON: {error}"))?;
                visit_json(&value.0, &mut issues)?;
            }
            "yaml" | "yml" => {
                let value: UniqueStructuredValue = serde_yaml::from_str(&block.body)
                    .map_err(|error| format!("invalid fenced YAML: {error}"))?;
                visit_json(&value.0, &mut issues)?;
            }
            "toml" => {
                let value: TomlValue = toml::from_str(&block.body)
                    .map_err(|error| format!("invalid fenced TOML: {error}"))?;
                visit_toml(&value, &mut issues)?;
            }
            language
                if language.starts_with("json")
                    || language.starts_with("yaml")
                    || language.starts_with("yml")
                    || language.starts_with("toml") =>
            {
                return Err(format!(
                    "unsupported structured fence language `{language}`"
                ));
            }
            _ => {}
        }
    }
    issues.sort();
    issues.dedup();
    Ok(issues)
}

fn collect_release_060_nonacceptance_issues(
    source: &str,
) -> std::result::Result<Vec<String>, String> {
    let mut issues = collect_release_nonacceptance_truth_conflicts(source)?;
    for command in markdown_shell_commands(source)? {
        let Some(arguments) = canonical_xtask_argv(&command)? else {
            continue;
        };
        if xtask_subcommand(&arguments)? != Some("verify") {
            continue;
        }
        if shell_option_values(&arguments, "--input")?
            .into_iter()
            .any(|value| value == "serial.log" || value.ends_with("/serial.log"))
        {
            issues.push(
                "retired executable `xtask verify` command consumes serial.log as acceptance input"
                    .to_string(),
            );
        }
    }
    issues.sort();
    issues.dedup();
    Ok(issues)
}

fn collect_release_070_nonacceptance_issues(
    source: &str,
) -> std::result::Result<Vec<String>, String> {
    let mut issues = collect_release_nonacceptance_truth_conflicts(source)?;
    for command in markdown_shell_commands(source)? {
        let Some(arguments) = canonical_xtask_argv(&command)? else {
            continue;
        };
        if xtask_subcommand(&arguments)? != Some("run") {
            continue;
        }
        if !shell_has_flag(&arguments, "--verify-serial") {
            continue;
        }
        let scenarios = shell_option_values(&arguments, "--verify-scenario")?;
        for scenario in ["linux-elf", "linux-rootfs", "linux-compat-crash"] {
            if scenarios.contains(&scenario) {
                issues.push(format!(
                    "retired executable serial acceptance scenario restored: {scenario}"
                ));
            }
        }
    }
    issues.sort();
    issues.dedup();
    Ok(issues)
}

// Parallelize only pure computation over already validated bytes. File access,
// path limits, errors and report publication stay on the caller's thread.
// Joining in slice order preserves duplicate observations and diagnostic order.
fn scan_source_batches<T: Sync, R: Send>(
    sources: &[T],
    scan: impl Fn(&[T]) -> Vec<R> + Sync,
) -> Vec<R> {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    if workers == 1 || sources.len() < 16 {
        return scan(sources);
    }
    std::thread::scope(|scope| {
        let mut batches = sources.chunks(sources.len().div_ceil(workers));
        let first = batches.next().unwrap();
        let scan = &scan;
        let handles = batches
            .map(|batch| {
                let handle = std::thread::Builder::new()
                    .stack_size(8 * 1024 * 1024)
                    .spawn_scoped(scope, move || scan(batch));
                (batch, handle)
            })
            .collect::<Vec<_>>();
        let mut results = scan(first);
        for (batch, handle) in handles {
            // A failed spawn has not started the scan. A panic from a running
            // worker, on the other hand, must stop the entire validation.
            match handle {
                Err(_) => results.extend(scan(batch)),
                Ok(handle) => match handle.join() {
                    Ok(output) => results.extend(output),
                    Err(error) => std::panic::resume_unwind(error),
                },
            }
        }
        results
    })
}

fn check_remote_ops_credential_authority_boundary(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let mut rust_paths = BTreeSet::new();
    for pattern in REMOTE_OPS_CREDENTIAL_RUST_SOURCE_GLOBS {
        for entry in glob(pattern).with_context(|| format!("invalid glob {pattern}"))? {
            let path = entry.with_context(|| format!("glob walk failed for {pattern}"))?;
            if path.is_file() {
                rust_paths.insert(path);
            }
        }
    }

    let mut rust_sources = Vec::new();
    for path in rust_paths {
        let normalized = normalize_path(path.as_path());
        if normalized == "xtask/src/cmd/boundary_policy.rs"
            || remote_ops_inventory_path_is_test_only(normalized.as_str())
        {
            continue;
        }
        let source = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        rust_sources.push((normalized, source));
    }
    let rust_refs = rust_sources
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect::<Vec<_>>();
    let mut issues = scan_source_batches(
        &rust_refs,
        collect_remote_ops_credential_rust_boundary_issues,
    );

    let mut script_paths = BTreeSet::new();
    for pattern in REMOTE_OPS_CREDENTIAL_SCRIPT_GLOBS {
        for entry in glob(pattern).with_context(|| format!("invalid glob {pattern}"))? {
            let path = entry.with_context(|| format!("glob walk failed for {pattern}"))?;
            if path.is_file() {
                script_paths.insert(path);
            }
        }
    }
    for path in script_paths {
        let normalized = normalize_path(path.as_path());
        if remote_ops_inventory_path_is_test_only(normalized.as_str()) {
            continue;
        }
        let source = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        issues.extend(collect_remote_ops_credential_script_boundary_issues(
            normalized.as_str(),
            source.as_str(),
        ));
    }

    let execution_input_contract = fs::read_to_string(REMOTE_OPS_EXECUTION_INPUT_CONTRACT_PATH)
        .with_context(|| format!("failed to read {REMOTE_OPS_EXECUTION_INPUT_CONTRACT_PATH}"))?;
    issues.extend(collect_remote_ops_execution_input_contract_issues(
        execution_input_contract.as_str(),
    ));

    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "RemoteOps credential authority must remain file-ingress -> anonymous read-only FD projection with caller-zero legacy surfaces\n  {}",
            issues.join("\n  ")
        ));
    }
    Ok(())
}

#[derive(Debug)]
struct RemoteOpsAuthenticatedTransportLegacyInventoryV1 {
    caller_zero: bool,
    static_subset_verified: bool,
    ceilings: BTreeMap<(String, String), usize>,
}

fn check_remote_ops_authenticated_transport_legacy_inventory(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let repo_root = fs::canonicalize(boundary_policy_repo_root().map_err(anyhow::Error::msg)?)
        .context("canonicalize RemoteOps authenticated transport repo root")?;
    let inventory_path = repo_root.join(REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH);
    let inventory_source = fs::read_to_string(&inventory_path)
        .with_context(|| format!("failed to read {}", inventory_path.display()))?;
    let inventory =
        parse_remote_ops_authenticated_transport_legacy_inventory(inventory_source.as_str())
            .map_err(|issue| anyhow::anyhow!(issue))?;

    let mut paths = BTreeSet::new();
    for pattern in REMOTE_OPS_AUTHENTICATED_TRANSPORT_SOURCE_GLOBS {
        let anchored_pattern = repo_root.join(pattern).to_string_lossy().into_owned();
        for entry in
            glob(&anchored_pattern).with_context(|| format!("invalid glob {anchored_pattern}"))?
        {
            let path = entry.with_context(|| format!("glob walk failed for {anchored_pattern}"))?;
            if path.is_file() {
                paths.insert(path);
            }
        }
    }
    let mut sources = Vec::new();
    for path in paths {
        let relative = path.strip_prefix(&repo_root).with_context(|| {
            format!(
                "RemoteOps inventory source {} escaped repo root {}",
                path.display(),
                repo_root.display()
            )
        })?;
        let normalized = normalize_path(relative);
        if normalized == "xtask/src/cmd/boundary_policy.rs"
            || remote_ops_inventory_path_is_test_only(normalized.as_str())
        {
            continue;
        }
        let source = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        sources.push((normalized, source));
    }
    let observed = scan_source_batches(&sources, |batch| {
        let mut observed = BTreeMap::new();
        for (path, source) in batch {
            let production;
            let text = if path.ends_with(".rs") {
                production = rust_source_without_cfg_test_items_preserving_literals(source);
                production.as_str()
            } else {
                source.as_str()
            };
            observed.extend(
                collect_remote_ops_authenticated_transport_legacy_occurrences(&[(
                    path.as_str(),
                    text,
                )]),
            );
        }
        observed.into_iter().collect()
    })
    .into_iter()
    .collect();
    let issues = compare_remote_ops_authenticated_transport_legacy_inventory(&inventory, &observed);
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        let enforcement = if inventory.static_subset_verified {
            "static-source negative guard (not semantic repo-wide caller-zero proof)"
        } else if inventory.caller_zero {
            "caller-zero"
        } else {
            "no-growth"
        };
        failures.push(format!(
            "RemoteOps authenticated transport legacy migration inventory must remain typed and satisfy its declared {enforcement} enforcement\n  {}",
            issues.join("\n  ")
        ));
    }
    Ok(())
}

fn parse_remote_ops_authenticated_transport_legacy_inventory(
    source: &str,
) -> std::result::Result<RemoteOpsAuthenticatedTransportLegacyInventoryV1, String> {
    let mut schema = None;
    let mut phase = None;
    let mut enforcement = None;
    let mut role = None;
    let mut acceptance_eligible = None;
    let mut release_proof = None;
    let mut ceilings = BTreeMap::new();

    for (index, raw_line) in source.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !line.contains('|') {
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!(
                    "{REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH}:{} malformed header",
                    index + 1
                ));
            };
            match key {
                "schema" => schema = Some(value),
                "phase" => phase = Some(value),
                "enforcement" => enforcement = Some(value),
                "role" => role = Some(value),
                "acceptance_eligible" => acceptance_eligible = Some(value),
                "release_proof" => release_proof = Some(value),
                _ => {
                    return Err(format!(
                        "{REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH}:{} unknown header {key}",
                        index + 1
                    ));
                }
            }
            continue;
        }

        let fields = line.split('|').collect::<Vec<_>>();
        if fields.len() != 6
            || fields[0].is_empty()
            || fields[1].is_empty()
            || fields[3] != "migration_only"
            || fields[4] != "false"
            || fields[5] != "false"
        {
            return Err(format!(
                "{REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH}:{} entry must be category|path|ceiling|migration_only|false|false",
                index + 1
            ));
        }
        let ceiling = fields[2].parse::<usize>().map_err(|_| {
            format!(
                "{REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH}:{} invalid ceiling",
                index + 1
            )
        })?;
        if ceiling == 0 {
            return Err(format!(
                "{REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH}:{} zero ceilings must be removed",
                index + 1
            ));
        }
        let key = (fields[0].to_string(), fields[1].to_string());
        if ceilings.insert(key, ceiling).is_some() {
            return Err(format!(
                "{REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH}:{} duplicate entry",
                index + 1
            ));
        }
    }

    if schema != Some("kagiroi.remoteops.authenticated_transport.legacy_inventory.v1")
        || !matches!(
            phase,
            Some("R1") | Some("R2") | Some("R3") | Some("R4") | Some("R5") | Some("R6")
        )
        || !matches!(
            enforcement,
            Some("no_growth") | Some("static_subset_verified") | Some("caller_zero")
        )
        || role != Some("migration_only")
        || acceptance_eligible != Some("false")
        || release_proof != Some("false")
    {
        return Err(format!(
            "{REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH}: header must retain schema, R1-R6 phase, no_growth/static_subset_verified/caller_zero enforcement, migration_only role, acceptance_eligible=false, release_proof=false"
        ));
    }
    let caller_zero = enforcement == Some("caller_zero");
    let static_subset_verified = enforcement == Some("static_subset_verified");
    if phase == Some("R6") && !caller_zero {
        return Err(format!(
            "{REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH}: R6 must use caller_zero enforcement"
        ));
    }
    if (caller_zero || static_subset_verified) && !ceilings.is_empty() {
        return Err(format!(
            "{REMOTE_OPS_AUTHENTICATED_TRANSPORT_LEGACY_INVENTORY_PATH}: zero-observation enforcement must not retain migration ceilings"
        ));
    }
    Ok(RemoteOpsAuthenticatedTransportLegacyInventoryV1 {
        caller_zero,
        static_subset_verified,
        ceilings,
    })
}

fn collect_remote_ops_authenticated_transport_legacy_occurrences(
    sources: &[(&str, &str)],
) -> BTreeMap<(String, String), usize> {
    const RETIRED_RUNTIME_MARKERS: &[(&str, &str)] = &[
        ("old_rops_alpn", "KAGIROI_ROPS_ALPN"),
        ("fixed_quic_dev_identity", "QUIC_DEV_TLS_"),
        ("old_quic_control_recv", "QuicControlRecv"),
        ("old_quic_control_send", "QuicControlSend"),
        ("old_quic_ingress_state", "QuicGuestIngressStateV1"),
        ("fixed_remote_ops_guest_port", "REMOTE_OPS_GUEST_PORT"),
        ("fixed_remote_ops_dev_token", "REMOTE_OPS_DEV_TOKEN"),
        (
            "synthetic_quic_preview_receipt",
            "NetworkQuicIngressPreviewReceipt",
        ),
        (
            "synthetic_remote_ops_readonly_preview",
            "NetworkRemoteOpsReadonlyQueryPreview",
        ),
        ("synthetic_udp_legacy_demotion", "NetworkUdpLegacyDemotion"),
        (
            "synthetic_remote_ops_mutation_reject",
            "NetworkRemoteOpsMutatingAdminReject",
        ),
        (
            "old_remote_ops_artifact_rpc_schema",
            "kagiroi.remote_ops.artifact_control.v1",
        ),
        ("old_quic_transport_contract", "quic.transport.v1"),
        (
            "old_remote_ops_quic_control_contract",
            "remoteops.quic_control.v1",
        ),
        ("old_remote_ops_klog_payload", "KlogRemoteOpsEdge"),
    ];

    let mut observed = BTreeMap::new();
    for (path, production) in sources {
        let mut add = |category: &str, count: usize| {
            if count != 0 {
                observed.insert((category.to_string(), (*path).to_string()), count);
            }
        };

        let remote_ops_surface = remote_ops_application_surface(path, production);
        if remote_ops_surface {
            add(
                "accept_all_tls_verifier",
                accept_all_tls_verifier_count(production),
            );
            add(
                "fixed_tls_identity",
                production
                    .lines()
                    .filter(|line| fixed_tls_identity_definition(line))
                    .count(),
            );
            add(
                "raw_authority_wire_field",
                raw_authority_wire_field_count(production),
            );
            add(
                "json_rpc_udp_remoteops",
                json_rpc_udp_remoteops_count(production),
            );
            if remote_ops_json_rpc_semantic_surface(production) {
                add(
                    "guest_identity_claim_promotion",
                    guest_identity_claim_promotion_count(production),
                );
            }
        }
        for &(category, marker) in RETIRED_RUNTIME_MARKERS {
            add(category, production.matches(marker).count());
        }
        if path.starts_with("xtask/src/cmd/run_parts/")
            || path.starts_with("xtask/src/qemu/run_parts/")
        {
            for (category, marker) in [
                ("raw_remote_ops_host_port", "remote_ops_host_port"),
                ("configured_remote_ops_port", "configured_remote_ops_port"),
            ] {
                add(category, production.matches(marker).count());
            }
        }
    }
    observed
}

fn remote_ops_application_surface(path: &str, source: &str) -> bool {
    let known_surface = path.starts_with("libraryOS/diagnosticsos/src/remote_ops/")
        || path.starts_with("tools/mcp_bridge/src/")
        || path.contains("/remote_ops")
        || path.contains("/remoteops")
        || path == XTASK_APP_PATH
        || (path.starts_with("xtask/src/cmd/autogenesis/")
            && (source.contains("RemoteOps")
                || source.contains("remote_ops")
                || source.contains("remoteops")
                || source.contains("\"jsonrpc\"")));
    if known_surface {
        return true;
    }

    if remote_ops_json_rpc_semantic_surface(source) {
        return true;
    }

    false
}

fn remote_ops_json_rpc_semantic_surface(source: &str) -> bool {
    if !source.contains("\"jsonrpc\"") {
        return false;
    }
    let remote_ops_method = [
        "\"query.",
        "\"status\"",
        "\"exec\"",
        "\"events.",
        "\"audit.",
        "\"artifact.",
        "cap_session",
        "RemoteOpsTransportMode",
    ]
    .iter()
    .any(|marker| source.contains(marker));
    let authority_or_reply_routing = source.contains("\"auth\"")
        || source.contains("reply_port")
        || source.contains("UdpLegacy");
    remote_ops_method && authority_or_reply_routing
}

fn accept_all_tls_verifier_count(source: &str) -> usize {
    let mut count = 0;
    let mut search_from = 0;
    while let Some(relative) = source[search_from..].find("fn verify_server_cert") {
        let start = search_from + relative;
        let suffix = &source[start..];
        let Some(item) = extract_braced_item(suffix, "fn verify_server_cert") else {
            break;
        };
        let direct_assertion = item.contains("ServerCertVerified::assertion()")
            && ![
                "certificate_der_sha256",
                "expected_certificate_der_sha256",
                "PinnedGuestCertificateVerifierV1",
                "constant_time_equal",
                ".ct_eq(",
            ]
            .iter()
            .any(|marker| item.contains(marker));
        if direct_assertion {
            count += 1;
        }
        search_from = start.saturating_add(item.len());
    }
    count
}

fn fixed_tls_identity_definition(line: &str) -> bool {
    let line = line.trim_start();
    let constant = line.starts_with("const ")
        || line.starts_with("static ")
        || line.starts_with("pub const ")
        || line.starts_with("pub static ");
    constant
        && line.contains('=')
        && [
            "CERTIFICATE_DER",
            "PRIVATE_KEY",
            "SIGNING_KEY",
            "SERVER_RANDOM",
        ]
        .iter()
        .any(|marker| line.contains(marker))
}

fn raw_authority_wire_field_count(source: &str) -> usize {
    [
        "\"token\":",
        "get_string(auth, \"token\")",
        "insert(\"token\"",
        "entry(\"token\"",
    ]
    .iter()
    .map(|marker| source.matches(marker).count())
    .sum()
}

fn json_rpc_udp_remoteops_count(source: &str) -> usize {
    let json_rpc_surface = source.contains("\"jsonrpc\"")
        || source.contains("serde_json")
        || source.contains("RemoteOpsTransportMode");
    if !json_rpc_surface {
        return 0;
    }
    let direct_transport_count = [
        "UdpLegacy",
        "reply_port",
        "socket.send_to(",
        "socket.recv_from(",
        "UdpSocket::send_to(",
        "UdpSocket::recv_from(",
        ".sendto(",
        ".recvfrom(",
        ".send(",
        ".recv(",
        "udp_send_v1(",
        "udp_recv_v1(",
    ]
    .iter()
    .map(|marker| source.matches(marker).count())
    .sum::<usize>();
    if direct_transport_count != 0 {
        return direct_transport_count;
    }

    usize::from(remote_ops_json_rpc_semantic_surface(source))
}

fn guest_identity_claim_promotion_count(source: &str) -> usize {
    [
        ".get(\"host_identity_verified\")",
        ".get(\"guest_identity_verified\")",
        ".get(\"same_run_binding\")",
    ]
    .iter()
    .map(|marker| source.matches(marker).count())
    .sum()
}

fn compare_remote_ops_authenticated_transport_legacy_inventory(
    inventory: &RemoteOpsAuthenticatedTransportLegacyInventoryV1,
    observed: &BTreeMap<(String, String), usize>,
) -> Vec<String> {
    if inventory.caller_zero || inventory.static_subset_verified {
        return observed
            .iter()
            .map(|((category, path), count)| {
                let enforcement = if inventory.caller_zero {
                    "caller_zero"
                } else {
                    "static_subset_verified"
                };
                format!("{enforcement} violation {category}|{path}: observed={count}")
            })
            .collect();
    }
    observed
        .iter()
        .filter_map(|((category, path), count)| {
            let ceiling = inventory
                .ceilings
                .get(&(category.clone(), path.clone()))
                .copied()
                .unwrap_or(0);
            (*count > ceiling).then(|| {
                format!(
                    "legacy occurrence grew {category}|{path}: observed={count} ceiling={ceiling}"
                )
            })
        })
        .collect()
}

fn remote_ops_inventory_path_is_test_only(path: &str) -> bool {
    let path = path.replace('\\', "/");
    let file_name = path.rsplit('/').next().unwrap_or(path.as_str());
    path.split('/')
        .any(|component| matches!(component, "test" | "tests" | "fixtures"))
        || file_name == "test.rs"
        || file_name == "tests.rs"
        || file_name.ends_with("_test.rs")
        || file_name.ends_with("_tests.rs")
}

// This byte-exact block rejects ambient authority and consumes no value.
// Exclude only its one occurrence in the debugger's shared fixed-workload prepare function. Changes
// to its lookup, predicate, body, multiplicity or location remain fail-closed;
// any additional origin elsewhere is still scanned normally. Pin the entire
// reviewed source too: an unchanged loop cannot hide a shadowed ensure!/std
// definition or import. Dependency identities remain the Cargo metadata gate.
const GDB_AMBIENT_REJECTION_SOURCE_SHA256_V1: &str =
    "69464606914530043e98aeb85965c71bf6072020f4cd0bb8d691c9940cac7d4e";
const GDB_AMBIENT_AUTHORITY_REJECTION_V1: &str = r#"for key in [
        "KAGIROI_CODEX_NATIVE_PACKAGE",
        "KAGIROI_REMOTE_OPS_TOKEN_FILE",
        "KAGIROI_DEV_SERVICE_HOTLOAD",
        "KAGIROI_QEMU_MONITOR",
    ] {
        ensure!(
            std::env::var_os(key).is_none(),
            "GDB_CAPTURE_AMBIENT_INPUT_FORBIDDEN: {key}"
        );
    }"#;

// The native broker is BuildFlightBrokerV1, the execution-input contract's
// sole file-ingress owner (agent-contracts.md#remoteops-authority-handoff).
// It implements no RemoteOps ingress or FD projection yet: preexec revokes
// RemoteOps inputs before the first helper, and its semantic projection names
// the reference key only to (1) pin the contract's single secret_fd_authorities
// entry, (2) classify a present reference as secret_reference_invalid with a
// constant digest placeholder (the path value is never read, opened or
// digested), (3) map that rejection to its blocking reason and (4) report
// present=false/validated=false. Exclude exactly those four occurrences in the
// one reviewed function of a byte-pinned source. Any change to that source,
// the function, multiplicity or location, and any origin elsewhere in the
// broker, remains fail-closed. Implementing the real ingress requires a new
// reviewed pin together with its exact-consumer contract.
const BROKER_SEMANTIC_PROJECTION_PATH_V1: &str = "tools/kagiroi_broker/src/identity.rs";
// Only broker tests changed since 01159815e. Production code, including
// all four rejection sites, is byte-identical. Pin the entire file.
const BROKER_SEMANTIC_PROJECTION_SOURCE_SHA256_V1: &str =
    "5613f5ad1f4dd9050c387412083784e80015a458822ddc4f16e8f50b25db690c";
const BROKER_SEMANTIC_PROJECTION_SIGNATURE_V1: &str = "pub fn semantic_projection(";
const BROKER_SEMANTIC_PROJECTION_REFERENCE_V1: &str = "\"KAGIROI_REMOTE_OPS_TOKEN_FILE\"";
const BROKER_SEMANTIC_PROJECTION_REFERENCE_OCCURRENCES_V1: usize = 4;

fn broker_projection_without_reviewed_rejection_v1(production: &str) -> Option<String> {
    let signature = BROKER_SEMANTIC_PROJECTION_SIGNATURE_V1;
    let reference = BROKER_SEMANTIC_PROJECTION_REFERENCE_V1;
    let expected = BROKER_SEMANTIC_PROJECTION_REFERENCE_OCCURRENCES_V1;
    let signatures = production.matches(signature).count();
    let references = production.matches(reference).count();
    if signatures != 1 || references != expected {
        return None;
    }
    let item = extract_braced_item(production, signature)?;
    if item.matches(reference).count() != expected {
        return None;
    }
    // Only the reference literal is neutralized; every other RemoteOps rule
    // below still scans the whole function body.
    let reviewed = item.replace(reference, "\"\"");
    Some(production.replacen(item, &reviewed, 1))
}

fn collect_remote_ops_credential_rust_boundary_issues(sources: &[(&str, &str)]) -> Vec<String> {
    const LEGACY_ENV_LITERALS: &[&str] = &[
        "\"KAGIROI_REMOTE_OPS_TOKEN\"",
        "\"KAGIROI_REMOTE_OPS_FIXED_TOKEN\"",
        "\"KAGIROI_REMOTE_OPS_TOKEN_FILE\"",
    ];
    const RETIRED_AUTHORITY_MARKERS: &[&str] = &[
        "RemoteOpsSecretFdAuthorityV1",
        "serial_log_latest_ops_token",
        "remote_ops_token.txt",
        "compiled_fixed_remote_ops_token",
        "token_from_depfile",
        "KAGIROI_REMOTE_OPS_REPLY_IP",
        "detect_reply_ip_v4",
    ];
    const RETIRED_SECRET_UTIL_MARKERS: &[&str] = &[
        "fn load_optional_from_env()",
        "fn reject_credential_reflection_bytes(",
        "fn reject_credential_reflection_json(",
    ];
    const DIAGNOSTIC_SECRET_OUTPUT_MARKERS: &[&str] = &[
        "token_logged",
        "token_prefix",
        "expect_prefix",
        "token_present",
        "token_len",
        "[OPS] token",
        "[OPS][AUTH] mismatch",
    ];

    let mut issues = Vec::new();
    for (path, source) in sources {
        let mut production = rust_source_without_cfg_test_items_preserving_literals(source);
        if *path == "xtask/src/qemu/gdb_capture.rs"
            && sha256_bytes(source.as_bytes()) == GDB_AMBIENT_REJECTION_SOURCE_SHA256_V1
            && production
                .matches(GDB_AMBIENT_AUTHORITY_REJECTION_V1)
                .count()
                == 1
            && extract_braced_item(&production, "fn prepare_for_workload(")
                .is_some_and(|body| body.contains(GDB_AMBIENT_AUTHORITY_REJECTION_V1))
        {
            production = production.replacen(GDB_AMBIENT_AUTHORITY_REJECTION_V1, "", 1);
        }
        if *path == BROKER_SEMANTIC_PROJECTION_PATH_V1
            && sha256_bytes(source.as_bytes()) == BROKER_SEMANTIC_PROJECTION_SOURCE_SHA256_V1
            && let Some(reviewed) = broker_projection_without_reviewed_rejection_v1(&production)
        {
            production = reviewed;
        }
        let retains_legacy_remote_ops_origin = LEGACY_ENV_LITERALS
            .iter()
            .any(|literal| production.contains(literal));
        for literal in LEGACY_ENV_LITERALS {
            if production.contains(literal) {
                issues.push(format!(
                    "{path}: production consumer retains legacy RemoteOps origin {literal}"
                ));
            }
        }

        let compact = rust_code_without_comments_and_strings(&production)
            .split_ascii_whitespace()
            .collect::<String>();
        for fail_open_loader in [
            "RemoteOpsSecretFdAuthorityV1::load_from_env().ok()",
            "RemoteOpsSecretFdAuthorityV1::load_optional_from_env().ok()",
        ] {
            if compact.contains(fail_open_loader) {
                issues.push(format!(
                    "{path}: RemoteOps FD authority validation result is collapsed with {fail_open_loader}"
                ));
            }
        }

        let remote_ops_client_surface = path.contains("remote_ops")
            || production.contains("RemoteOps")
            || production.contains("remote_ops")
            || retains_legacy_remote_ops_origin;
        if remote_ops_client_surface
            && (production.contains("\"--token\"") || clap_long_token_field_present(&production))
        {
            issues.push(format!(
                "{path}: production CLI retains raw `--token` authority input"
            ));
        }
        for marker in RETIRED_AUTHORITY_MARKERS {
            if production.contains(marker) {
                issues.push(format!(
                    "{path}: retired RemoteOps authority marker remains: {marker}"
                ));
            }
        }
        if *path == REMOTE_OPS_SECRET_UTIL_PATH {
            for marker in RETIRED_SECRET_UTIL_MARKERS {
                if production.contains(marker) {
                    issues.push(format!(
                        "{path}: retired RemoteOps secret utility marker remains: {marker}"
                    ));
                }
            }
        }

        if path.starts_with("libraryOS/diagnosticsos/src/remote_ops/") {
            for marker in DIAGNOSTIC_SECRET_OUTPUT_MARKERS {
                if production.contains(marker) {
                    issues.push(format!(
                        "{path}: credential-derived diagnostic output marker remains: {marker}"
                    ));
                }
            }
            issues.extend(collect_remote_ops_sensitive_output_invocation_issues(
                path,
                production.as_str(),
            ));
            if path.ends_with("prelude_server/query_dispatch.rs")
                && !production.contains("[OPS][AUTH] rejected reason=invalid_credential")
            {
                issues.push(format!(
                    "{path}: authentication rejection must expose only the typed invalid_credential reason"
                ));
            }
        }
    }
    issues
}

fn clap_long_token_field_present(source: &str) -> bool {
    let tokens = rust_lexical_tokens(source);
    tokens.iter().enumerate().any(|(index, token)| {
        token == "token"
            && tokens.get(index + 1).is_some_and(|next| next == ":")
            && tokens[index.saturating_sub(12)..index]
                .iter()
                .any(|previous| previous == "arg")
            && tokens[index.saturating_sub(12)..index]
                .iter()
                .any(|previous| previous == "long")
    })
}

fn collect_remote_ops_sensitive_output_invocation_issues(path: &str, source: &str) -> Vec<String> {
    const OUTPUT_CALLS: &[&str] = &[
        "serial_print",
        "serial_println",
        "print",
        "println",
        "eprint",
        "eprintln",
        "dbg",
        "format",
        "write",
        "writeln",
        "emit_pod",
        "remote_ops_klog2_emit_pod",
    ];
    const SECRET_IDENTIFIERS: &[&str] = &["auth_token", "token_hex"];

    let syntax = rust_code_without_comments_and_strings(source);
    let mut issues = Vec::new();
    for call_name in OUTPUT_CALLS {
        let mut search_from = 0usize;
        while let Some(relative) = syntax[search_from..].find(call_name) {
            let call_start = search_from + relative;
            let call_name_end = call_start + call_name.len();
            let before_is_identifier = call_start != 0
                && (syntax.as_bytes()[call_start - 1] == b'_'
                    || syntax.as_bytes()[call_start - 1].is_ascii_alphanumeric());
            let after_is_identifier = syntax
                .as_bytes()
                .get(call_name_end)
                .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric());
            if before_is_identifier || after_is_identifier {
                search_from = call_name_end;
                continue;
            }
            let Some(open_relative) = syntax[call_name_end..].find('(') else {
                break;
            };
            let open = call_name_end + open_relative;
            if syntax[call_name_end..open]
                .bytes()
                .any(|byte| !byte.is_ascii_whitespace() && byte != b'!')
            {
                search_from = call_name_end;
                continue;
            }
            let Some(close) = find_matching_paren(&syntax, open) else {
                break;
            };
            let arguments = &syntax[open + 1..close];
            for secret in SECRET_IDENTIFIERS {
                if rust_lexical_tokens(arguments)
                    .iter()
                    .any(|token| token == secret)
                {
                    issues.push(format!(
                        "{path}:{} output invocation {call_name} carries credential identifier {secret}",
                        line_number(source, call_start)
                    ));
                }
            }
            search_from = close.saturating_add(1);
        }
    }
    issues
}

fn collect_remote_ops_credential_script_boundary_issues(path: &str, source: &str) -> Vec<String> {
    let mut issues = Vec::new();
    // The retired bash broker, singleflight wrapper and Python custodian no
    // longer hold an ingress or scrub exemption: a reintroduced copy is an
    // ordinary script and fails closed below.
    let is_ingress_owner = path == REMOTE_OPS_AUTHORITY_HELPER_PATH;
    let is_shell_scrub_owner = matches!(
        path,
        "scripts/cargo_check.sh" | "scripts/setup_linux.sh" | "scripts/setup_macos.sh"
    );
    let parsed_shell = is_shell_scrub_owner
        .then(|| shell_commands(source))
        .transpose();
    if let Err(error) = &parsed_shell {
        issues.push(format!(
            "{path}: cannot validate RemoteOps environment scrubbing: {error}"
        ));
    }
    for key in [
        "KAGIROI_REMOTE_OPS_TOKEN",
        "KAGIROI_REMOTE_OPS_FIXED_TOKEN",
        "KAGIROI_REMOTE_OPS_TOKEN_FILE",
    ] {
        let exact_occurrences = source
            .match_indices(key)
            .filter(|(offset, _)| {
                let before = source[..*offset].chars().next_back();
                let after = source[*offset + key.len()..].chars().next();
                !before.is_some_and(is_ident_char) && !after.is_some_and(is_ident_char)
            })
            .count();
        let shell_unsets_exact_key = parsed_shell
            .as_ref()
            .ok()
            .and_then(|commands| commands.as_ref())
            .is_some_and(|commands| {
                commands.iter().any(|command| {
                    command
                        .words
                        .first()
                        .is_some_and(|word| word.value == "unset")
                        && command
                            .words
                            .iter()
                            .skip(1)
                            .any(|word| !word.unresolved && word.value == key)
                })
            });
        let scrub_only = is_shell_scrub_owner && exact_occurrences == 1 && shell_unsets_exact_key;
        if exact_occurrences != 0 && !is_ingress_owner && !scrub_only {
            issues.push(format!(
                "{path}: {key} may only be removed from ambient/child state; value observation or projection is forbidden"
            ));
        }
    }
    for marker in [
        "serial_log_latest_ops_token",
        "remote_ops_token.txt",
        "compiled_fixed_remote_ops_token",
        "token_from_depfile",
        "token_prefix",
        "expect_prefix",
    ] {
        if source.contains(marker) {
            issues.push(format!(
                "{path}: retired RemoteOps authority/output marker remains: {marker}"
            ));
        }
    }
    issues
}

fn collect_remote_ops_execution_input_contract_issues(source: &str) -> Vec<String> {
    let mut issues = Vec::new();
    let contract: serde_json::Value = match serde_json::from_str(source) {
        Ok(contract) => contract,
        Err(err) => {
            return vec![format!(
                "{REMOTE_OPS_EXECUTION_INPUT_CONTRACT_PATH}: invalid JSON: {err}"
            )];
        }
    };
    if contract
        .get("secret_file_mappings")
        .and_then(serde_json::Value::as_array)
        .is_none_or(|entries| !entries.is_empty())
    {
        issues.push(format!(
            "{REMOTE_OPS_EXECUTION_INPUT_CONTRACT_PATH}: secret_file_mappings must remain empty"
        ));
    }
    let authorities = contract
        .get("secret_fd_authorities")
        .and_then(serde_json::Value::as_array);
    let expected = authorities.is_some_and(|entries| {
        entries.len() == 1
            && entries[0]
                .get("reference_key")
                .and_then(serde_json::Value::as_str)
                == Some("KAGIROI_REMOTE_OPS_TOKEN_FILE")
            && entries[0]
                .get("ingress_owner")
                .and_then(serde_json::Value::as_str)
                == Some("BuildFlightBrokerV1")
            && entries[0]
                .get("projection_contract")
                .and_then(serde_json::Value::as_str)
                == Some("remoteops.secret_fd_projection.v1")
            && entries[0]
                .get("owner_projection")
                .and_then(serde_json::Value::as_str)
                == Some("unlinked_read_only_fd")
            && entries[0]
                .get("delegation_scope")
                .and_then(serde_json::Value::as_str)
                == Some("exact_runtime_consumer")
            && entries[0]
                .get("payload")
                .and_then(serde_json::Value::as_str)
                == Some("exact_32_ascii_hex_optional_single_lf_or_crlf")
    });
    if !expected {
        issues.push(format!(
            "{REMOTE_OPS_EXECUTION_INPUT_CONTRACT_PATH}: secret_fd_authorities must bind the sole external file ingress to BuildFlightBrokerV1, remoteops.secret_fd_projection.v1, and delegation_scope=exact_runtime_consumer"
        ));
    }
    if source.contains("\"target_key\": \"KAGIROI_REMOTE_OPS_TOKEN\"")
        || source.contains("\"target_key\": \"KAGIROI_REMOTE_OPS_FIXED_TOKEN\"")
    {
        issues.push(format!(
            "{REMOTE_OPS_EXECUTION_INPUT_CONTRACT_PATH}: legacy raw credential env projection remains"
        ));
    }
    issues
}

fn today_utc_ymd() -> String {
    humantime::format_rfc3339(SystemTime::now())
        .to_string()
        .chars()
        .take(10)
        .collect()
}

fn check_count_baseline(
    label: &str,
    manifest_path: &str,
    actual: BTreeMap<String, usize>,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let baseline = parse_count_manifest(manifest_path)?;
    let mut mismatches = Vec::new();

    for (path, count) in &actual {
        let category_id = count_baseline_category_id(label);
        match baseline.get(path) {
            Some(max_count) if count <= max_count => {}
            Some(max_count) => {
                mismatches.push(format_boundary_drift(
                    category_id,
                    label,
                    path,
                    "path_count_growth",
                    format!("{} grew from {} to {}", path, max_count, count),
                    count_baseline_migration_action(label),
                    Some(*count),
                    Some(*max_count),
                    None,
                    None,
                ));
            }
            None => mismatches.push(format_boundary_drift(
                category_id,
                label,
                path,
                "new_path_hotspot",
                format!("{} is a new hotspot (count={})", path, count),
                count_baseline_migration_action(label),
                Some(*count),
                Some(0),
                None,
                None,
            )),
        }
    }

    if mismatches.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "{} ({})\n  {}",
            manifest_path,
            label,
            mismatches.join("\n  ")
        ));
    }

    Ok(())
}

fn check_kernel_linux_boundary_inventory(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
    probes: &dyn BoundaryPolicyProbesV1,
) -> Result<()> {
    let inventory = load_kernel_linux_boundary_inventory()?;
    let actual = collect_kernel_linux_policy_backflow_counts(probes)?;
    let mismatches = exact_count_baseline_mismatches(
        "kernel linux policy backflow outside residual compat",
        &inventory.backflow_counts,
        &actual,
    );
    if mismatches.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "{} (kernel Linux typed boundary inventory)\n  {}",
            KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH,
            mismatches.join("\n  ")
        ));
    }
    Ok(())
}

fn exact_count_baseline_mismatches(
    label: &str,
    baseline: &BTreeMap<String, usize>,
    actual: &BTreeMap<String, usize>,
) -> Vec<String> {
    let category_id = count_baseline_category_id(label);
    let paths = baseline
        .keys()
        .chain(actual.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    paths
        .iter()
        .filter_map(|path| {
            let expected = baseline.get(path).copied().unwrap_or(0);
            let observed = actual.get(path).copied().unwrap_or(0);
            if expected == observed {
                return None;
            }
            let (reason_code, reason, required_migration) = if observed > expected {
                (
                    if baseline.contains_key(path) {
                        "path_count_growth"
                    } else {
                        "new_path_hotspot"
                    },
                    format!(
                        "{} exact production count grew from {} to {}",
                        path, expected, observed
                    ),
                    count_baseline_migration_action(label),
                )
            } else {
                (
                    if actual.contains_key(path) {
                        "stale_count_ceiling"
                    } else {
                        "stale_path_ceiling"
                    },
                    format!(
                        "{} exact production count decreased from {} to {}; inventory update required",
                        path, expected, observed
                    ),
                    "regenerate the exact production inventory in the same reviewed change; stale ceiling slack is forbidden",
                )
            };
            Some(format_boundary_drift(
                category_id,
                label,
                path,
                reason_code,
                reason,
                required_migration,
                Some(observed),
                Some(expected),
                None,
                None,
            ))
        })
        .collect()
}

fn count_baseline_category_id(label: &str) -> &'static str {
    if label.contains("NamespaceId::root()") {
        "root_namespace"
    } else if label.contains("ALLOW_UNSIGNED") {
        "allow_unsigned"
    } else if label.contains("linux_compat") {
        "service_linux_compat"
    } else if label.contains("kernel linux") {
        "kernel_linux_personality"
    } else if label.contains("DisplayOS") {
        "displayos_responsibility_budget"
    } else if label.contains("common") || label.contains("kagiroi_rt") {
        "libos_runtime_surface_budget"
    } else {
        "boundary_policy_budget"
    }
}

fn count_baseline_migration_action(label: &str) -> &'static str {
    if label.contains("NamespaceId::root()") {
        boundary_migration_action("root_namespace")
    } else if label.contains("ALLOW_UNSIGNED") {
        boundary_migration_action("allow_unsigned")
    } else if label.contains("linux_compat") {
        boundary_migration_action("service_linux_compat")
    } else if label.contains("kernel linux") {
        boundary_migration_action("kernel_linux_personality")
    } else {
        "remove the boundary growth or add a reviewed budget migration plan with regenerated manifest"
    }
}

fn parse_count_manifest(path: &str) -> Result<BTreeMap<String, usize>> {
    let resolved = boundary_policy_resolve_repo_path(Path::new(path))?;
    let raw = fs::read_to_string(&resolved)
        .with_context(|| format!("failed to read {}", resolved.display()))?;
    let mut counts = BTreeMap::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || is_manifest_comment_line(trimmed) {
            continue;
        }
        let (file, count) = trimmed
            .split_once('|')
            .with_context(|| format!("invalid manifest entry {}:{} -> {}", path, idx + 1, line))?;
        let count = count.trim().parse::<usize>().with_context(|| {
            format!("invalid count in manifest {}:{} -> {}", path, idx + 1, line)
        })?;
        let normalized_file = normalize_path(&lexical_normalize_path(Path::new(file.trim())));
        if counts.insert(normalized_file.clone(), count).is_some() {
            bail!(
                "duplicate normalized manifest key {}:{} -> {}",
                path,
                idx + 1,
                normalized_file
            );
        }
    }
    Ok(counts)
}

fn collect_linux_compat_manifest_dep_counts(paths: &[&str]) -> Result<BTreeMap<String, usize>> {
    let mut counts = BTreeMap::new();
    for path in paths {
        let dep_keys = collect_linux_compat_dependency_keys(path)?;
        if !dep_keys.is_empty() {
            counts.insert((*path).to_string(), dep_keys.len());
        }
    }
    Ok(counts)
}

fn collect_linux_compat_dependency_keys(path: &str) -> Result<BTreeSet<String>> {
    let raw = fs::read_to_string(path).with_context(|| format!("failed to read {}", path))?;
    let value: TomlValue =
        toml::from_str(&raw).with_context(|| format!("failed to parse {}", path))?;
    let workspace_dependencies = load_workspace_dependencies()?;
    let mut keys = BTreeSet::new();
    for (dep_key, dep_value) in iter_dependency_entries(&value) {
        if dependency_targets_linux_compat(
            path,
            &dep_key,
            &dep_value,
            workspace_dependencies.as_ref(),
        )? {
            keys.insert(dep_key);
        }
    }
    Ok(keys)
}

fn load_workspace_dependencies() -> Result<Option<toml::map::Map<String, TomlValue>>> {
    let raw = fs::read_to_string(WORKSPACE_MANIFEST_PATH)
        .with_context(|| format!("failed to read {}", WORKSPACE_MANIFEST_PATH))?;
    let value: TomlValue = toml::from_str(&raw)
        .with_context(|| format!("failed to parse {}", WORKSPACE_MANIFEST_PATH))?;
    Ok(value
        .get("workspace")
        .and_then(|entry| entry.as_table())
        .and_then(|table| table.get("dependencies"))
        .and_then(|entry| entry.as_table())
        .cloned())
}

fn iter_dependency_entries(value: &TomlValue) -> Vec<(String, TomlValue)> {
    let mut entries = Vec::new();
    collect_dependency_entries_from_sections(value, &mut entries);
    if let Some(targets) = value.get("target").and_then(|entry| entry.as_table()) {
        for target in targets.values() {
            collect_dependency_entries_from_sections(target, &mut entries);
        }
    }
    entries
}

fn collect_dependency_entries_from_sections(value: &TomlValue, out: &mut Vec<(String, TomlValue)>) {
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        let Some(table) = value.get(section).and_then(|entry| entry.as_table()) else {
            continue;
        };
        for (dep_key, dep_value) in table {
            out.push((dep_key.to_string(), dep_value.clone()));
        }
    }
}

fn dependency_targets_linux_compat(
    manifest_path: &str,
    dep_key: &str,
    dep_value: &TomlValue,
    workspace_dependencies: Option<&toml::map::Map<String, TomlValue>>,
) -> Result<bool> {
    dependency_targets_linux_compat_inner(
        manifest_path,
        dep_key,
        dep_value,
        workspace_dependencies,
        0,
    )
}

fn dependency_targets_linux_compat_inner(
    manifest_path: &str,
    dep_key: &str,
    dep_value: &TomlValue,
    workspace_dependencies: Option<&toml::map::Map<String, TomlValue>>,
    depth: usize,
) -> Result<bool> {
    if depth > 4 {
        bail!(
            "workspace dependency resolution exceeded max depth for {} in {}",
            dep_key,
            manifest_path
        );
    }
    if dep_key == "linux_compat" {
        return Ok(true);
    }
    let Some(table) = dep_value.as_table() else {
        return Ok(false);
    };
    if table.get("package").and_then(|entry| entry.as_str()) == Some("linux_compat") {
        return Ok(true);
    }
    if let Some(dep_path) = table.get("path").and_then(|entry| entry.as_str()) {
        let manifest_dir = Path::new(manifest_path)
            .parent()
            .unwrap_or_else(|| Path::new("."));
        let normalized = lexical_normalize_path(manifest_dir.join(dep_path).as_path());
        if normalize_path(&normalized) == "libraryOS/linux_compat" {
            return Ok(true);
        }
    }
    if table.get("workspace").and_then(|entry| entry.as_bool()) == Some(true) {
        let Some(workspace_dependencies) = workspace_dependencies else {
            return Ok(false);
        };
        let Some(workspace_dep_value) = workspace_dependencies.get(dep_key) else {
            return Ok(false);
        };
        return dependency_targets_linux_compat_inner(
            WORKSPACE_MANIFEST_PATH,
            dep_key,
            workspace_dep_value,
            Some(workspace_dependencies),
            depth + 1,
        );
    }
    Ok(false)
}

fn collect_service_linux_compat_file_counts() -> Result<BTreeMap<String, usize>> {
    let mut counts = BTreeMap::new();
    for (manifest_path, entrypoint_path) in SERVICE_LINUX_COMPAT_ENTRYPOINTS {
        let crate_names = collect_linux_compat_dependency_keys(manifest_path)?;
        if crate_names.is_empty() {
            continue;
        }
        for path in collect_reachable_module_files(Path::new(entrypoint_path))? {
            let src = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let count = count_linux_compat_direct_edge_lines(&src, &crate_names);
            if count != 0 {
                counts.insert(normalize_path(&path), count);
            }
        }
    }
    Ok(counts)
}

fn collect_pattern_counts(roots: &[&str], needle: &str) -> Result<BTreeMap<String, usize>> {
    let mut counts = BTreeMap::new();
    for root in roots {
        let pattern = format!("{}/**/*.rs", root);
        for entry in glob(&pattern).with_context(|| format!("invalid glob {}", pattern))? {
            let path = entry.with_context(|| format!("glob walk failed for {}", pattern))?;
            if !path.is_file() {
                continue;
            }
            let src = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let count = src.lines().filter(|line| line.contains(needle)).count();
            if count == 0 {
                continue;
            }
            counts.insert(normalize_path(path.as_path()), count);
        }
    }
    Ok(counts)
}

fn collect_pattern_counts_any(roots: &[&str], needles: &[&str]) -> Result<BTreeMap<String, usize>> {
    let mut counts = BTreeMap::new();
    for root in roots {
        let pattern = format!("{}/**/*.rs", root);
        for entry in glob(&pattern).with_context(|| format!("invalid glob {}", pattern))? {
            let path = entry.with_context(|| format!("glob walk failed for {}", pattern))?;
            if !path.is_file() {
                continue;
            }
            let src = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let count = src
                .lines()
                .filter(|line| needles.iter().any(|needle| line.contains(needle)))
                .count();
            if count == 0 {
                continue;
            }
            counts.insert(normalize_path(path.as_path()), count);
        }
    }
    Ok(counts)
}

fn collect_reachable_module_files(entrypoint: &Path) -> Result<Vec<PathBuf>> {
    let mut visited = BTreeSet::new();
    let mut ordered = Vec::new();
    visit_module_file(entrypoint, &mut visited, &mut ordered)?;
    Ok(ordered)
}

fn visit_module_file(
    path: &Path,
    visited: &mut BTreeSet<String>,
    ordered: &mut Vec<PathBuf>,
) -> Result<()> {
    let normalized = normalize_path(path);
    if !visited.insert(normalized) {
        return Ok(());
    }
    ordered.push(path.to_path_buf());
    let src =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut path_attr = None::<String>;
    for line in src.lines() {
        let code = strip_line_comment(line).trim();
        if code.starts_with("#[path") {
            path_attr = parse_path_attribute(code);
            continue;
        }
        if let Some(include_path) = parse_include_macro(code) {
            let include_file = path
                .parent()
                .with_context(|| format!("{} has no parent directory", path.display()))?
                .join(include_path);
            visit_module_file(&include_file, visited, ordered)?;
            continue;
        }
        let Some(module_name) = parse_module_declaration(code) else {
            continue;
        };
        let child = resolve_module_path(path, &module_name, path_attr.take().as_deref())?;
        visit_module_file(&child, visited, ordered)?;
    }
    Ok(())
}

fn parse_path_attribute(code: &str) -> Option<String> {
    let start = code.find('"')?;
    let rest = &code[start + 1..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn parse_include_macro(code: &str) -> Option<String> {
    let rest = code.trim().strip_prefix("include!(")?;
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn parse_module_declaration(code: &str) -> Option<String> {
    let trimmed = code.trim_start();
    if trimmed.contains('{') {
        return None;
    }
    let item = match trimmed.strip_prefix("pub") {
        Some(rest) if rest.starts_with('(') || rest.starts_with(char::is_whitespace) => {
            let rest = rest.trim_start();
            match rest.strip_prefix('(') {
                Some(restricted) => restricted.split_once(')')?.1.trim_start(),
                None => rest,
            }
        }
        _ => trimmed,
    };
    let rest = item
        .strip_prefix("mod")?
        .strip_prefix(char::is_whitespace)?;
    let name = rest
        .trim_start()
        .split(|ch: char| ch == ';' || ch.is_whitespace())
        .next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

fn resolve_module_path(
    parent: &Path,
    module_name: &str,
    path_attr: Option<&str>,
) -> Result<PathBuf> {
    let module_fs_name = module_name.strip_prefix("r#").unwrap_or(module_name);
    let parent_dir = parent
        .parent()
        .with_context(|| format!("{} has no parent directory", parent.display()))?;
    let default_base = match parent.file_stem().and_then(|stem| stem.to_str()) {
        Some("lib") | Some("mod") => parent_dir.to_path_buf(),
        Some(stem) => parent_dir.join(stem),
        None => parent_dir.to_path_buf(),
    };
    let candidate = if let Some(path_attr) = path_attr {
        parent_dir.join(path_attr)
    } else {
        let inline_file = default_base.join(format!("{module_fs_name}.rs"));
        if inline_file.exists() {
            inline_file
        } else {
            default_base.join(module_fs_name).join("mod.rs")
        }
    };
    if candidate.exists() {
        Ok(candidate)
    } else {
        bail!(
            "module declaration {} from {} resolved to missing path {}",
            module_name,
            parent.display(),
            candidate.display()
        )
    }
}

fn count_linux_compat_direct_edge_lines(src: &str, crate_names: &BTreeSet<String>) -> usize {
    let mut visible_names = crate_names.clone();
    let mut count = 0usize;
    for line in src.lines() {
        let code = strip_line_comment(line);
        if code.trim().is_empty() {
            continue;
        }
        if let Some(alias) = parse_crate_alias(code, &visible_names) {
            visible_names.insert(alias);
            count += 1;
            continue;
        }
        if visible_names
            .iter()
            .any(|name| contains_qualified_ident(code, name))
        {
            count += 1;
        }
    }
    count
}

fn parse_crate_alias(code: &str, visible_names: &BTreeSet<String>) -> Option<String> {
    let trimmed = code.trim();
    for prefix in ["use ", "extern crate "] {
        let Some(rest) = trimmed.strip_prefix(prefix) else {
            continue;
        };
        let (lhs, rhs) = rest.split_once(" as ")?;
        let lhs = lhs.trim().trim_end_matches(';');
        let rhs = rhs.trim().trim_end_matches(';');
        if visible_names.contains(lhs) && !rhs.is_empty() && rhs.chars().all(is_ident_char) {
            return Some(rhs.to_string());
        }
    }
    None
}

fn contains_qualified_ident(line: &str, ident: &str) -> bool {
    let needle = format!("{ident}::");
    let mut search_from = 0usize;
    while let Some(rel) = line[search_from..].find(&needle) {
        let idx = search_from + rel;
        let before = line[..idx].chars().next_back();
        let before_ok = before.is_none_or(|ch| !is_ident_char(ch));
        if before_ok && !inside_string_literal(line, idx) {
            return true;
        }
        search_from = idx + needle.len();
    }
    false
}

fn collect_dead_autospawn_caller_counts(roots: &[&str]) -> Result<BTreeMap<String, usize>> {
    let mut counts = BTreeMap::new();
    for root in roots {
        let pattern = format!("{}/**/*.rs", root);
        for entry in glob(&pattern).with_context(|| format!("invalid glob {}", pattern))? {
            let path = entry.with_context(|| format!("glob walk failed for {}", pattern))?;
            if !path.is_file() {
                continue;
            }
            let src = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let count = count_dead_autospawn_hits(&src);
            if count != 0 {
                counts.insert(normalize_path(path.as_path()), count);
            }
            let definition_count = count_dead_autospawn_shim_definitions(&src);
            if definition_count != 0 {
                counts.insert(
                    format!("{}::shim_definition", normalize_path(path.as_path())),
                    definition_count,
                );
            }
        }
    }
    Ok(counts)
}

fn count_dead_autospawn_hits(src: &str) -> usize {
    src.lines()
        .filter(|line| {
            let code = strip_line_comment(line);
            let trimmed = code.trim_start();
            !(trimmed.starts_with("fn orchestrator_spawn_tick(")
                || trimmed.starts_with("pub(crate) fn orchestrator_spawn_tick("))
        })
        .map(count_dead_autospawn_hits_in_line)
        .sum()
}

fn count_dead_autospawn_shim_definitions(src: &str) -> usize {
    src.lines()
        .filter(|line| {
            let code = strip_line_comment(line);
            let trimmed = code.trim_start();
            trimmed.starts_with("fn orchestrator_spawn_tick(")
                || trimmed.starts_with("pub(crate) fn orchestrator_spawn_tick(")
        })
        .count()
}

fn count_dead_autospawn_hits_in_line(line: &str) -> usize {
    const NEEDLE: &str = "orchestrator_spawn_tick";
    let mut count = 0usize;
    let mut search_from = 0usize;
    while let Some(rel) = line[search_from..].find(NEEDLE) {
        let idx = search_from + rel;
        let before = line[..idx].chars().next_back();
        let after = line[idx + NEEDLE.len()..].chars().next();
        let before_ok = before.is_none_or(|ch| !is_ident_char(ch));
        let after_ok = after.is_none_or(|ch| !is_ident_char(ch));
        if before_ok && after_ok && !inside_string_literal(line, idx) {
            count += 1;
        }
        search_from = idx + NEEDLE.len();
    }
    count
}

fn strip_line_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    let mut idx = 0usize;
    while idx + 1 < bytes.len() {
        let ch = bytes[idx] as char;
        if escaped {
            escaped = false;
            idx += 1;
            continue;
        }
        match ch {
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            '/' if !in_string && bytes[idx + 1] as char == '/' => return &line[..idx],
            _ => {}
        }
        idx += 1;
    }
    line
}

fn inside_string_literal(line: &str, idx: usize) -> bool {
    let mut in_string = false;
    let mut escaped = false;
    for (pos, ch) in line.char_indices() {
        if pos >= idx {
            break;
        }
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            _ => {}
        }
    }
    in_string
}

fn is_ident_char(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphanumeric()
}

fn collect_rs_paths(root: &str) -> Result<Vec<String>> {
    let workspace_root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    collect_rs_paths_from_root(&workspace_root, root)
}

// The guest package is opaque file data at the Kernel boundary. Parsing PE or
// hosting a Win32 dispatch table belongs to the userspace runner.
fn kernel_windows_implementation(path: &str, source: &str) -> Option<&'static str> {
    const MARKERS: &[&str] = &[
        "windows_compat",
        "win32",
        "winapi",
        "winrun",
        "browser86",
        "quickjs",
        "pe32",
        "pe_importer",
        "kernel32.dll",
        "user32.dll",
        "gdi32.dll",
        "ntdll.dll",
        "createwindowexw",
        "image_file_machine_i386",
    ];
    let path = path.to_ascii_lowercase();
    if path
        .split('/')
        .any(|part| matches!(part, "windows" | "windows.rs" | "winnt" | "winnt.rs"))
    {
        return Some("Windows personality module");
    }
    if let Some(marker) = MARKERS.iter().copied().find(|m| path.contains(m)) {
        return Some(marker);
    }
    let lowercase = source.to_ascii_lowercase();
    if !MARKERS.iter().any(|m| lowercase.contains(m)) {
        return None;
    }
    let code = rust_production_code_preserving_literals(source).to_ascii_lowercase();
    MARKERS.iter().copied().find(|m| code.contains(m))
}

fn check_windows_userland_ownership(failures: &mut Vec<String>, passed: &mut usize) -> Result<()> {
    let before = failures.len();
    let root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    let mut paths = collect_rs_paths_from_root(&root, "kernel/src")?;
    paths.push("kernel/build.rs".into());
    for path in paths {
        let source = fs::read_to_string(root.join(&path))?;
        if let Some(marker) = kernel_windows_implementation(&path, &source) {
            failures.push(format!(
                "{path}: Windows personality marker {marker:?} belongs in userland"
            ));
        }
    }
    if failures.len() == before {
        *passed += 1;
    }
    Ok(())
}

#[cfg(test)]
fn type_08_narrow_reintroduction_sites(source: &str) -> BTreeSet<&'static str> {
    type_08_narrow_sites_in_code(&rust_code_without_comments_and_strings(source))
}

fn type_08_narrow_sites_in_code(code: &str) -> BTreeSet<&'static str> {
    let canonical = normalize_rust_source(code)
        .replace('_', "")
        .to_ascii_lowercase();
    TYPE_08_NARROW_REINTRODUCTION_PATTERNS_V1
        .iter()
        .filter_map(|(pattern, label)| canonical.contains(pattern).then_some(*label))
        .collect()
}

fn rust_call_first_argument_v1(tokens: &[String], open_paren: usize) -> Option<&[String]> {
    (tokens.get(open_paren)?.as_str() == "(").then_some(())?;
    let start = open_paren.checked_add(1)?;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    for index in start..tokens.len() {
        match tokens[index].as_str() {
            "(" => paren_depth = paren_depth.checked_add(1)?,
            ")" if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                return Some(&tokens[start..index]);
            }
            ")" => paren_depth = paren_depth.checked_sub(1)?,
            "[" => bracket_depth = bracket_depth.checked_add(1)?,
            "]" => bracket_depth = bracket_depth.checked_sub(1)?,
            "{" => brace_depth = brace_depth.checked_add(1)?,
            "}" => brace_depth = brace_depth.checked_sub(1)?,
            "," if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                return Some(&tokens[start..index]);
            }
            _ => {}
        }
    }
    None
}

fn rust_assignment_expression_v1(tokens: &[String], start: usize) -> Option<&[String]> {
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    for index in start..tokens.len() {
        match tokens[index].as_str() {
            "(" => paren_depth = paren_depth.checked_add(1)?,
            ")" => paren_depth = paren_depth.checked_sub(1)?,
            "[" => bracket_depth = bracket_depth.checked_add(1)?,
            "]" => bracket_depth = bracket_depth.checked_sub(1)?,
            "{" => brace_depth = brace_depth.checked_add(1)?,
            "}" if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                return Some(&tokens[start..index]);
            }
            "}" => brace_depth = brace_depth.checked_sub(1)?,
            "," | ";" if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                return Some(&tokens[start..index]);
            }
            _ => {}
        }
    }
    (start < tokens.len()).then_some(&tokens[start..])
}

fn type_08_raw_res_id_v1(value: u128) -> bool {
    value <= u32::MAX as u128 && ((value as u32) >> 28) == 0x08
}

fn type_08_semantic_rust_reintroduction_sites(source: &str) -> BTreeSet<String> {
    type_08_semantic_sites_in_code(&rust_code_without_comments_and_strings(source))
}

const TYPE_08_FIELDS: &[&str] = &[
    "res_id",
    "raw_res_id",
    "resource_id",
    "type_tag",
    "resource_type",
];

fn type_08_semantic_sites_in_code(code: &str) -> BTreeSet<String> {
    // Every reported site requires one of these contiguous identifier tokens.
    // Check the same projection the tokenizer sees, after any owner edits.
    if !code.contains("ResId") && !TYPE_08_FIELDS.iter().any(|field| code.contains(field)) {
        return BTreeSet::new();
    }
    type_08_semantic_sites_in_tokens(&rust_integer_tokens_in_code_v1(code))
}

fn type_08_semantic_sites_in_tokens(tokens: &[String]) -> BTreeSet<String> {
    let seed = BTreeMap::from([
        ("PROTECTED_ENDPOINT_RESOURCE_TYPE_V1".to_string(), 0x08),
        ("EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1".to_string(), 1 << 15),
    ]);
    let constants = resolved_rust_integer_constants_from_tokens_v1(tokens, &seed);
    let mut sites = BTreeSet::new();

    for index in 0..tokens.len() {
        let method = tokens[index].as_str();
        if matches!(method, "make" | "try_make" | "new")
            && index >= 2
            && tokens[index - 1] == "::"
            && tokens[index - 2] == "ResId"
            && tokens.get(index + 1).is_some_and(|token| token == "(")
            && let Some(argument) = rust_call_first_argument_v1(tokens, index + 1)
            && let Some(value) = evaluate_rust_integer_expression_v1(argument, &constants)
        {
            let forbidden = if method == "new" {
                type_08_raw_res_id_v1(value)
            } else {
                value == 0x08
            };
            if forbidden {
                sites.insert(format!("ResId::{method} resolves to type 0x08"));
            }
        }

        if !TYPE_08_FIELDS.contains(&tokens[index].as_str()) {
            continue;
        }
        let Some(separator) = tokens.get(index + 1).map(String::as_str) else {
            continue;
        };
        let mut expression_start = index + 2;
        if separator == ":" {
            if let Some(equal) = (expression_start..tokens.len())
                .find(|cursor| matches!(tokens[*cursor].as_str(), "=" | "," | ";" | "}"))
                && tokens[equal] == "="
            {
                expression_start = equal + 1;
            }
        } else if separator != "=" {
            continue;
        }
        let Some(expression) = rust_assignment_expression_v1(tokens, expression_start) else {
            continue;
        };
        let Some(value) = evaluate_rust_integer_expression_v1(expression, &constants) else {
            continue;
        };
        let forbidden = if matches!(tokens[index].as_str(), "type_tag" | "resource_type") {
            value == 0x08
        } else {
            type_08_raw_res_id_v1(value)
        };
        if forbidden {
            sites.insert(format!(
                "raw `{}` expression resolves to protected type 0x08",
                tokens[index]
            ));
        }
    }
    sites
}

fn type_08_manifest_key_value_issue_v1(key: &str, value: u128) -> Option<String> {
    let key = key
        .chars()
        .filter(|character| !matches!(character, '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect::<String>();
    let forbidden = match key.as_str() {
        "resid" | "rawresid" | "resourceid" => type_08_raw_res_id_v1(value),
        "typetag" | "resourcetype" => value == 0x08,
        _ => false,
    };
    forbidden.then(|| format!("manifest `{key}` resolves to protected type 0x08"))
}

fn collect_type_08_json_value_issues_v1(value: &serde_json::Value, issues: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::Object(entries) => {
            for (key, value) in entries {
                let numeric = value
                    .as_u64()
                    .map(u128::from)
                    .or_else(|| value.as_str().and_then(parse_rust_integer_literal_v1));
                if let Some(issue) =
                    numeric.and_then(|value| type_08_manifest_key_value_issue_v1(key, value))
                {
                    issues.insert(issue);
                }
                collect_type_08_json_value_issues_v1(value, issues);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                collect_type_08_json_value_issues_v1(value, issues);
            }
        }
        _ => {}
    }
}

fn collect_type_08_toml_value_issues_v1(value: &TomlValue, issues: &mut BTreeSet<String>) {
    match value {
        TomlValue::Table(entries) => {
            for (key, value) in entries {
                let numeric = value
                    .as_integer()
                    .and_then(|value| u128::try_from(value).ok())
                    .or_else(|| value.as_str().and_then(parse_rust_integer_literal_v1));
                if let Some(issue) =
                    numeric.and_then(|value| type_08_manifest_key_value_issue_v1(key, value))
                {
                    issues.insert(issue);
                }
                collect_type_08_toml_value_issues_v1(value, issues);
            }
        }
        TomlValue::Array(values) => {
            for value in values {
                collect_type_08_toml_value_issues_v1(value, issues);
            }
        }
        _ => {}
    }
}

fn type_08_manifest_has_authority_key_v1(source: &str, separator: char) -> bool {
    let canonical = source
        .chars()
        .filter(|character| {
            !character.is_whitespace() && !matches!(character, '_' | '-' | '"' | '\'')
        })
        .flat_map(char::to_lowercase)
        .collect::<String>();
    ["resid", "rawresid", "resourceid", "typetag", "resourcetype"]
        .iter()
        .any(|key| canonical.contains(&format!("{key}{separator}")))
}

fn type_08_kex_manifest_reintroduction_sites_v1(bytes: &[u8]) -> Result<BTreeSet<String>> {
    const KEX_HEADER_MIN_V1: usize = 80;
    const KEX_CAP_MANIFEST_OFFSET_FIELD_V1: usize = 72;
    const KEX_CAP_COUNT_FIELD_V1: usize = 76;
    const KEX_CAP_MANIFEST_ENTRY_SIZE_V1: usize = 32;
    const KEX_CAP_TYPE_TAG_OFFSET_V1: usize = 4;

    if bytes.len() < KEX_HEADER_MIN_V1 || bytes.get(0..4) != Some(b"KEX1") {
        bail!("tracked KEX manifest has no valid KEX1 header");
    }
    let manifest_offset = u32::from_le_bytes(
        bytes[KEX_CAP_MANIFEST_OFFSET_FIELD_V1..KEX_CAP_MANIFEST_OFFSET_FIELD_V1 + 4]
            .try_into()
            .expect("fixed KEX manifest offset field"),
    ) as usize;
    let cap_count = u16::from_le_bytes(
        bytes[KEX_CAP_COUNT_FIELD_V1..KEX_CAP_COUNT_FIELD_V1 + 2]
            .try_into()
            .expect("fixed KEX cap-count field"),
    ) as usize;
    if cap_count == 0 {
        if manifest_offset != 0 {
            bail!("tracked KEX has zero cap_count with nonzero manifest offset");
        }
        return Ok(BTreeSet::new());
    }
    let manifest_bytes = cap_count
        .checked_mul(KEX_CAP_MANIFEST_ENTRY_SIZE_V1)
        .context("tracked KEX cap-manifest size overflow")?;
    let manifest_end = manifest_offset
        .checked_add(manifest_bytes)
        .context("tracked KEX cap-manifest range overflow")?;
    if manifest_offset < KEX_HEADER_MIN_V1 || manifest_end > bytes.len() {
        bail!("tracked KEX cap-manifest range is invalid");
    }

    let mut issues = BTreeSet::new();
    for index in 0..cap_count {
        let entry = manifest_offset + index * KEX_CAP_MANIFEST_ENTRY_SIZE_V1;
        let type_tag = u32::from_le_bytes(
            bytes[entry + KEX_CAP_TYPE_TAG_OFFSET_V1..entry + KEX_CAP_TYPE_TAG_OFFSET_V1 + 4]
                .try_into()
                .expect("bounded KEX cap type_tag"),
        );
        if type_tag == 0x08 {
            issues.insert(format!(
                "KEX cap manifest entry {index} requests generic protected type 0x08"
            ));
        }
    }
    Ok(issues)
}

fn type_08_tracked_manifest_paths_v1(workspace: &Path) -> Result<Vec<String>> {
    let output = Command::new("git")
        .args(["ls-files", "-z", "--", "*.json", "*.toml", "*.kex"])
        .current_dir(workspace)
        .output()
        .context("enumerate tracked JSON/TOML/KEX type-0x08 inputs")?;
    if !output.status.success() {
        bail!("git ls-files failed while enumerating type-0x08 manifest inputs");
    }
    let mut paths = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| {
            std::str::from_utf8(path)
                .context("tracked type-0x08 manifest path is not UTF-8")
                .map(str::to_string)
        })
        .collect::<Result<Vec<_>>>()?;
    paths.retain(|path| {
        path == "Cargo.toml"
            || path.starts_with(".cargo/")
            || TYPE_08_NARROW_SOURCE_ROOTS_V1
                .iter()
                .any(|root| path.starts_with(&format!("{root}/")))
    });
    paths.sort();
    paths.dedup();
    Ok(paths)
}

fn type_08_tracked_manifest_reintroduction_sites_v1(
    path: &str,
    bytes: &[u8],
) -> Result<BTreeSet<String>> {
    if path.ends_with(".kex") {
        return type_08_kex_manifest_reintroduction_sites_v1(bytes);
    }
    let source = std::str::from_utf8(bytes)
        .with_context(|| format!("tracked type-0x08 manifest is not UTF-8: {path}"))?;
    let canonical = source
        .chars()
        .filter(|character| !character.is_whitespace() && *character != '_')
        .flat_map(char::to_lowercase)
        .collect::<String>();
    let mut issues = TYPE_08_NARROW_REINTRODUCTION_PATTERNS_V1
        .iter()
        .filter_map(|(pattern, label)| canonical.contains(pattern).then(|| (*label).to_string()))
        .collect::<BTreeSet<_>>();
    if path.ends_with(".json") {
        match serde_json::from_str(source) {
            Ok(value) => collect_type_08_json_value_issues_v1(&value, &mut issues),
            Err(error) if type_08_manifest_has_authority_key_v1(source, ':') => {
                return Err(error)
                    .with_context(|| format!("parse tracked JSON type-0x08 input {path}"));
            }
            Err(_) => {}
        }
    } else if path.ends_with(".toml") {
        match toml::from_str(source) {
            Ok(value) => collect_type_08_toml_value_issues_v1(&value, &mut issues),
            Err(error) if type_08_manifest_has_authority_key_v1(source, '=') => {
                return Err(error)
                    .with_context(|| format!("parse tracked TOML type-0x08 input {path}"));
            }
            Err(_) => {}
        }
    }
    Ok(issues)
}

fn type_08_generic_origin_scan_source_v1(path: &str, source: &str) -> String {
    // Compound test cfg and built-in test functions have the same production
    // meaning even when a test child file is inventoried on its own. An
    // unsupported projection keeps the full source, never an empty allowlist.
    let mut production =
        rust_code_without_test_necessary_cfg_items(source).unwrap_or_else(|_| source.to_string());
    if path == "kernel/src/protected_endpoint/initial_export.rs" {
        let owner = extract_braced_item(
            &production,
            "impl InitialImageExportProjectionReservationV1",
        );
        if let Some(prepare) =
            owner.and_then(|owner| extract_braced_item(owner, "pub(crate) fn prepare("))
        {
            let normalized =
                normalize_rust_source(&rust_code_without_comments_and_strings(prepare));
            let required = [
                "binding:&CapTableUnpublishedGenerationBindingV1<'_>",
                "abort_claim:&ResClaimPublicationCustodyV1<'static,RES_TABLE_SIZE>",
                "letidentity=binding.identity();",
                "if!binding.remains_exact_unpublished()||creator_pid==identity.full_pid(){returnErr(());}",
                "newly_acquired_authority_exact(abort_res,creator_pid).ok_or(())?",
                "letmutregistry=super::PROTECTED_ENDPOINT_REGISTRY_V1.lock();",
                "ifregistry.initial_export.is_some(){returnErr(());}",
                "letpayload=registry.next_object_payload;",
                "checked_add(1).filter(|next|*next<(1<<28)).ok_or(())?",
                "ResId::try_make(abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,payload,).ok_or(())?",
                "claim_with_publication_custody(resource,identity.full_pid())",
                "newly_acquired_authority_exact(resource,identity.full_pid()).ok_or(())?",
                "registry.initial_export=Some(entry);",
                "registry.next_object_payload=next;",
                "Ok(Self{entry,claim:Some(claim),})",
            ];
            let sites = type_08_semantic_rust_reintroduction_sites(prepare);
            let positions = required
                .iter()
                .map(|marker| normalized.find(marker))
                .collect::<Option<Vec<_>>>();
            if positions.is_some_and(|positions| positions.windows(2).all(|pair| pair[0] < pair[1]))
                && rust_non_definition_call_count(prepare, "try_make") == 1
                && sites == BTreeSet::from(["ResId::try_make resolves to type 0x08".to_string()])
            {
                production = production.replacen(prepare, "", 1);
            }
        }
        return production;
    }
    if path != PROTECTED_ENDPOINT_PATH {
        return production;
    }
    // Type 0x08 has exactly two canonical Kernel-owned constructors. Their
    // kind/rights/owner syntax is checked by the Phase 6 Slice-A composite
    // guard below. Removing only those two parsed items keeps this generic
    // origin scan fail-closed without reviving the former whole-file digest
    // allowlist.
    for signature in [
        "fn prepare_fresh_execution_lifecycle_binding_with_identity_v1(",
        "fn reserve_registry<",
    ] {
        if let Some(item) = extract_braced_item(&production, signature) {
            production = production.replacen(item, "", 1);
        }
    }
    production
}

fn scan_type_08_sources(batch: &[(String, String)]) -> Vec<String> {
    let mut issues = Vec::new();
    for (relative, source) in batch {
        let generic_scan = type_08_generic_origin_scan_source_v1(relative, source);
        let code = rust_code_without_comments_and_strings(&generic_scan);
        for site in type_08_narrow_sites_in_code(&code) {
            issues.push(format!("{relative}: {site}"));
        }
        for site in type_08_semantic_sites_in_code(&code) {
            issues.push(format!("{relative}: {site}"));
        }
    }
    issues
}

fn collect_type_08_current_inventory_issues() -> Result<Vec<String>> {
    let workspace = fs::canonicalize(boundary_policy_repo_root().map_err(anyhow::Error::msg)?)
        .context("canonicalize type-0x08 current-inventory workspace")?;
    let mut source_paths = BTreeSet::new();
    for root in TYPE_08_NARROW_SOURCE_ROOTS_V1 {
        source_paths.extend(collect_rs_paths(root)?);
    }
    if source_paths.len() > TYPE_08_NARROW_MAX_FILES_V1 {
        bail!(
            "type-0x08 narrow inventory exceeds file bound: actual={} limit={TYPE_08_NARROW_MAX_FILES_V1}",
            source_paths.len()
        );
    }
    let rust_source_count = source_paths.len();

    let mut aggregate_bytes = 0u64;
    let mut issues = Vec::new();
    let mut batch = Vec::new();
    let mut batch_bytes = 0u64;
    for relative in source_paths {
        let path = workspace.join(&relative);
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("stat type-0x08 narrow source {relative}"))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            bail!("type-0x08 narrow source must be a regular non-symlink file: {relative}");
        }
        if metadata.len() > TYPE_08_NARROW_MAX_FILE_BYTES_V1 {
            bail!(
                "type-0x08 narrow source exceeds per-file bound: path={relative} bytes={} limit={TYPE_08_NARROW_MAX_FILE_BYTES_V1}",
                metadata.len()
            );
        }
        aggregate_bytes = aggregate_bytes
            .checked_add(metadata.len())
            .context("type-0x08 narrow source aggregate overflow")?;
        if aggregate_bytes > TYPE_08_NARROW_MAX_AGGREGATE_BYTES_V1 {
            bail!(
                "type-0x08 narrow source aggregate exceeds bound: bytes={aggregate_bytes} limit={TYPE_08_NARROW_MAX_AGGREGATE_BYTES_V1}"
            );
        }
        let canonical = fs::canonicalize(&path)
            .with_context(|| format!("canonicalize type-0x08 narrow source {relative}"))?;
        if !canonical.starts_with(&workspace) {
            bail!("type-0x08 narrow source escaped workspace: {relative}");
        }
        // Bound retained input by the existing single-file limit, including
        // on trees where several adjacent files are near the maximum.
        if batch_bytes + metadata.len() > TYPE_08_NARROW_MAX_FILE_BYTES_V1 {
            issues.extend(scan_source_batches(&batch, scan_type_08_sources));
            batch.clear();
            batch_bytes = 0;
        }
        let bytes =
            fs::read(&canonical).with_context(|| format!("read type-0x08 source {relative}"))?;
        if u64::try_from(bytes.len()).ok() != Some(metadata.len()) {
            bail!("type-0x08 narrow source changed during read: {relative}");
        }
        let source = String::from_utf8(bytes)
            .with_context(|| format!("type-0x08 Rust source is not UTF-8: {relative}"))?;
        batch_bytes += metadata.len();
        batch.push((relative, source));
    }
    issues.extend(scan_source_batches(&batch, scan_type_08_sources));
    drop(batch);
    let manifest_paths = type_08_tracked_manifest_paths_v1(&workspace)?;
    if rust_source_count + manifest_paths.len() > TYPE_08_NARROW_MAX_FILES_V1 {
        bail!(
            "type-0x08 source plus manifest inventory exceeds file bound: rust={} manifest={} limit={TYPE_08_NARROW_MAX_FILES_V1}",
            rust_source_count,
            manifest_paths.len()
        );
    }
    for relative in manifest_paths {
        let path = workspace.join(&relative);
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("stat tracked type-0x08 manifest {relative}"))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            bail!("tracked type-0x08 manifest must be a regular non-symlink file: {relative}");
        }
        if metadata.len() > TYPE_08_NARROW_MAX_FILE_BYTES_V1 {
            bail!(
                "tracked type-0x08 manifest exceeds per-file bound: path={relative} bytes={} limit={TYPE_08_NARROW_MAX_FILE_BYTES_V1}",
                metadata.len()
            );
        }
        aggregate_bytes = aggregate_bytes
            .checked_add(metadata.len())
            .context("type-0x08 source and manifest aggregate overflow")?;
        if aggregate_bytes > TYPE_08_NARROW_MAX_AGGREGATE_BYTES_V1 {
            bail!(
                "type-0x08 source and manifest aggregate exceeds bound: bytes={aggregate_bytes} limit={TYPE_08_NARROW_MAX_AGGREGATE_BYTES_V1}"
            );
        }
        let bytes = fs::read(&path)
            .with_context(|| format!("read tracked type-0x08 manifest {relative}"))?;
        for site in type_08_tracked_manifest_reintroduction_sites_v1(&relative, &bytes)? {
            issues.push(format!("{relative}: {site}"));
        }
    }
    Ok(issues)
}

fn check_type_08_caller_zero_source_guard(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let issues = collect_type_08_current_inventory_issues()?;
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "generic type-0x08 current production inventory must remain caller-zero\n  {}",
            issues.join("\n  ")
        ));
    }
    Ok(())
}

fn collect_kernel_linux_personality_line_counts() -> Result<BTreeMap<String, usize>> {
    let root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    retired_personality_files(&root)
}

/// Cover unreferenced sources as well as Rust modules. No directory or
/// symlink may revive a retired entry, even if it contributes zero lines.
fn retired_personality_files(root: &Path) -> Result<BTreeMap<String, usize>> {
    let mut counts = BTreeMap::new();
    let mut pending = Vec::new();
    for name in ["kernel/src/compat", "kernel/src/compat.rs"] {
        let entry = root.join(name);
        match fs::symlink_metadata(&entry) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            result => pending.push((entry, result?)),
        }
    }
    while let Some((entry, metadata)) = pending.pop() {
        if metadata.is_dir() {
            let before = pending.len();
            for child in fs::read_dir(&entry)? {
                let child = child?.path();
                pending.push((child.clone(), fs::symlink_metadata(child)?));
            }
            if pending.len() == before {
                bail!("retired compatibility directory: {}", entry.display());
            }
        } else if metadata.is_file() {
            counts.insert(
                normalize_path(entry.strip_prefix(root)?),
                fs::read_to_string(entry)?.lines().count(),
            );
        } else {
            bail!("indirect compatibility input: {}", entry.display());
        }
    }
    Ok(counts)
}

/// Source-only feedback. Cargo authority, production compile, runtime and the
/// complete boundary-policy gate remain independent closeout requirements.

fn collect_kernel_linux_policy_backflow_counts(
    probes: &dyn BoundaryPolicyProbesV1,
) -> Result<BTreeMap<String, usize>> {
    let mut paths = BTreeSet::new();
    for root in KERNEL_LINUX_POLICY_BACKFLOW_ROOTS {
        paths.extend(collect_rs_paths(root)?);
    }
    let policy = load_kernel_linux_boundary_inventory()?;
    validate_kernel_direct_macro_dependency_inventory(probes)?;
    let expanded = collect_kernel_linux_policy_expanded_source_set_v2(&paths, &policy)?;
    collect_kernel_linux_policy_backflow_from_expanded_v2(&expanded, &policy)
}

fn validate_kernel_direct_macro_dependency_manifest(
    source: &str,
    policy: &KernelLinuxBoundaryInventory,
) -> std::result::Result<(), String> {
    let value: TomlValue = toml::from_str(source)
        .map_err(|error| format!("failed to parse kernel dependency manifest: {error}"))?;
    let expected = &policy.direct_dependencies;
    let mut actual = BTreeMap::<String, (String, usize)>::new();
    for (key, dependency) in iter_dependency_entries(&value) {
        let table = dependency.as_table();
        if dependency.as_str().is_none() && table.is_none() {
            return Err(format!(
                "kernel direct dependency `{key}` has an unsupported declaration shape"
            ));
        }
        if table
            .and_then(|table| table.get("proc-macro"))
            .and_then(TomlValue::as_bool)
            == Some(true)
        {
            return Err(format!(
                "kernel direct dependency `{key}` declares proc-macro authority"
            ));
        }
        let package = table
            .and_then(|table| table.get("package"))
            .and_then(TomlValue::as_str)
            .unwrap_or(&key)
            .to_string();
        let expected_package = expected
            .get(&key)
            .map(|(package, _)| package.as_str())
            .ok_or_else(|| {
                format!(
                    "unknown kernel direct dependency `{key}` could introduce proc-macro code generation"
                )
            })?;
        if package != expected_package {
            return Err(format!(
                "kernel dependency `{key}` changed package identity from `{expected_package}` to `{package}`"
            ));
        }
        if table.and_then(|table| table.get("git")).is_some() {
            return Err(format!(
                "kernel dependency `{key}` must not acquire an unreviewed git source"
            ));
        }
        match key.as_str() {
            "abi" => {
                if table.is_none_or(|table| table.keys().any(|field| field != "path")) {
                    return Err(
                        "kernel `abi` dependency declaration fields must remain exact".to_string(),
                    );
                }
                if table
                    .and_then(|table| table.get("path"))
                    .and_then(TomlValue::as_str)
                    != Some("../abi")
                {
                    return Err("kernel `abi` dependency path must remain exact".to_string());
                }
            }
            "kagiroi_test" => {
                if table.is_none_or(|table| table.keys().any(|field| field != "path")) {
                    return Err(
                        "kernel `kagiroi_test` dependency declaration fields must remain exact"
                            .to_string(),
                    );
                }
                if table
                    .and_then(|table| table.get("path"))
                    .and_then(TomlValue::as_str)
                    != Some("../kagiroi_test")
                {
                    return Err(
                        "kernel `kagiroi_test` dependency path must remain exact".to_string()
                    );
                }
            }
            "x86_64" => {
                if table.is_none_or(|table| table.keys().any(|field| field != "workspace")) {
                    return Err(
                        "kernel `x86_64` dependency declaration fields must remain exact"
                            .to_string(),
                    );
                }
                if table
                    .and_then(|table| table.get("workspace"))
                    .and_then(TomlValue::as_bool)
                    != Some(true)
                {
                    return Err(
                        "kernel `x86_64` dependency must remain workspace-bound".to_string()
                    );
                }
            }
            // Only the aarch64-live-kernel feature brings it in.
            "ed25519-dalek" => {
                if table.is_none_or(|table| {
                    table.len() != 2
                        || ["workspace", "optional"].iter().any(|field| {
                            table.get(*field).and_then(TomlValue::as_bool) != Some(true)
                        })
                }) {
                    return Err(
                        "kernel `ed25519-dalek` dependency must remain optional and workspace-bound"
                            .to_string(),
                    );
                }
            }
            _ => {
                if table.is_some_and(|table| {
                    !table.contains_key("version")
                        || table.keys().any(|field| {
                            !matches!(field.as_str(), "version" | "default-features" | "features")
                        })
                }) {
                    return Err(format!(
                        "kernel dependency `{key}` changed its reviewed registry declaration fields"
                    ));
                }
                if table.and_then(|table| table.get("path")).is_some()
                    || table.and_then(|table| table.get("workspace")).is_some()
                    || table.and_then(|table| table.get("package")).is_some()
                    || table.and_then(|table| table.get("registry")).is_some()
                {
                    return Err(format!(
                        "kernel dependency `{key}` changed its exact registry identity"
                    ));
                }
            }
        }
        let entry = actual.entry(key).or_insert_with(|| (package.clone(), 0));
        if entry.0 != package {
            return Err("one dependency key resolves to multiple package identities".to_string());
        }
        entry.1 += 1;
    }
    if &actual != expected {
        return Err(format!(
            "kernel direct dependency inventory drifted: expected={expected:?} actual={actual:?}"
        ));
    }
    Ok(())
}

fn validate_kernel_workspace_macro_dependency_manifest(
    source: &str,
) -> std::result::Result<(), String> {
    let value: TomlValue = toml::from_str(source)
        .map_err(|error| format!("failed to parse workspace dependency manifest: {error}"))?;
    let dependency = value
        .get("workspace")
        .and_then(TomlValue::as_table)
        .and_then(|table| table.get("dependencies"))
        .and_then(TomlValue::as_table)
        .and_then(|table| table.get("x86_64"))
        .ok_or_else(|| "workspace x86_64 dependency is missing".to_string())?;
    if dependency.as_str() != Some("0.14.13") {
        return Err(format!(
            "workspace x86_64 dependency source drifted from reviewed non-proc-macro package: {dependency:?}"
        ));
    }
    Ok(())
}

fn validate_non_proc_macro_local_dependency_manifest(
    path: &Path,
    expected_package: &str,
    conventional_build_script_present: bool,
    exact_kernel_build_owner: bool,
) -> std::result::Result<(), String> {
    let source = fs::read_to_string(path)
        .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    validate_non_proc_macro_local_dependency_manifest_source(
        &source,
        &path.display().to_string(),
        expected_package,
        conventional_build_script_present,
        exact_kernel_build_owner,
    )
}

fn validate_non_proc_macro_local_dependency_manifest_source(
    source: &str,
    owner: &str,
    expected_package: &str,
    conventional_build_script_present: bool,
    exact_kernel_build_owner: bool,
) -> std::result::Result<(), String> {
    let value: TomlValue =
        toml::from_str(&source).map_err(|error| format!("failed to parse {owner}: {error}"))?;
    let package = value
        .get("package")
        .and_then(TomlValue::as_table)
        .and_then(|table| table.get("name"))
        .and_then(TomlValue::as_str);
    if package != Some(expected_package) {
        return Err(format!(
            "local kernel dependency {owner} changed package identity from `{expected_package}`"
        ));
    }
    let library = value.get("lib").and_then(TomlValue::as_table);
    let explicit_proc_macro = library
        .and_then(|table| table.get("proc-macro"))
        .and_then(TomlValue::as_bool)
        == Some(true);
    let proc_macro_crate_type = library
        .and_then(|table| table.get("crate-type"))
        .is_some_and(|crate_types| {
            crate_types.as_str() == Some("proc-macro")
                || crate_types.as_array().is_some_and(|crate_types| {
                    crate_types
                        .iter()
                        .any(|crate_type| crate_type.as_str() == Some("proc-macro"))
                })
        });
    if explicit_proc_macro || proc_macro_crate_type {
        return Err(format!(
            "local kernel dependency `{expected_package}` became a proc-macro crate"
        ));
    }
    let explicit_build = value
        .get("package")
        .and_then(TomlValue::as_table)
        .and_then(|table| table.get("build"));
    if exact_kernel_build_owner {
        if expected_package != "kagiroi_kernel" || !conventional_build_script_present {
            return Err(
                "the exact kernel build-script owner must be kagiroi_kernel/kernel/build.rs"
                    .to_string(),
            );
        }
        if explicit_build.is_some_and(|value| value.as_str() != Some("build.rs")) {
            return Err(
                "kernel custom-build authority may only name the exact conventional `build.rs`"
                    .to_string(),
            );
        }
    } else if explicit_build.is_some() || conventional_build_script_present {
        return Err(format!(
            "local kernel dependency `{expected_package}` must not own conventional or explicit custom-build authority"
        ));
    }
    Ok(())
}

fn validate_kernel_direct_macro_dependency_inventory(
    probes: &dyn BoundaryPolicyProbesV1,
) -> Result<()> {
    let repo_root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    let policy = load_kernel_linux_boundary_inventory()?;
    let manifest_path = repo_root.join(KERNEL_MANIFEST_PATH);
    let source = fs::read_to_string(&manifest_path)
        .with_context(|| format!("failed to read {}", manifest_path.display()))?;
    validate_kernel_direct_macro_dependency_manifest(&source, &policy)
        .map_err(anyhow::Error::msg)?;
    let workspace_manifest_path = repo_root.join(WORKSPACE_MANIFEST_PATH);
    let workspace_source = fs::read_to_string(&workspace_manifest_path)
        .with_context(|| format!("failed to read {}", workspace_manifest_path.display()))?;
    validate_kernel_workspace_macro_dependency_manifest(&workspace_source)
        .map_err(anyhow::Error::msg)?;
    for (path, package, build_path, exact_kernel_build_owner) in [
        (
            KERNEL_MANIFEST_PATH,
            "kagiroi_kernel",
            KERNEL_BUILD_SCRIPT_PATH,
            true,
        ),
        ("abi/Cargo.toml", "abi", "abi/build.rs", false),
        (
            "kagiroi_test/Cargo.toml",
            "kagiroi_test",
            "kagiroi_test/build.rs",
            false,
        ),
    ] {
        validate_non_proc_macro_local_dependency_manifest(
            &repo_root.join(path),
            package,
            repo_root.join(build_path).is_file(),
            exact_kernel_build_owner,
        )
        .map_err(anyhow::Error::msg)?;
    }
    validate_kernel_cargo_authority_v2(&repo_root, &policy, probes)?;
    Ok(())
}

// Skip allocation for ordinary package names and strings outside this root.
fn canonical_cargo_path_v2(text: &str, root: &str) -> Option<String> {
    if root.is_empty() {
        return None;
    }
    for prefix in ["path+file://", "file://"] {
        if let Some(uri_path) = text.strip_prefix(prefix)
            && let Some(suffix) = uri_path.strip_prefix(root)
            && (suffix.is_empty()
                || suffix.starts_with('/')
                || suffix.starts_with('#')
                || suffix.starts_with('?'))
        {
            return Some(format!("{prefix}$REPO{suffix}"));
        }
    }
    if let Some(suffix) = text.strip_prefix(root)
        && (suffix.is_empty() || suffix.starts_with('/'))
    {
        return Some(format!("$REPO{suffix}"));
    }
    None
}

fn canonicalize_cargo_metadata_json_v2(value: &mut serde_json::Value, root: &str) {
    match value {
        serde_json::Value::Object(map) => {
            for value in map.values_mut() {
                canonicalize_cargo_metadata_json_v2(value, root);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                canonicalize_cargo_metadata_json_v2(value, root);
            }
        }
        serde_json::Value::String(text) => {
            if let Some(path) = canonical_cargo_path_v2(text, root) {
                *text = path;
            }
        }
        _ => {}
    }
}

fn validate_cargo_metadata_reachable_authority_shape_v2(
    metadata: &serde_json::Value,
    repo_root: &Path,
) -> std::result::Result<(), String> {
    let version = metadata
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "cargo metadata format version is missing".to_string())?;
    if version != 1 {
        return Err(format!(
            "cargo metadata format version must remain exactly 1, got {version}"
        ));
    }
    let workspace_members = metadata
        .get("workspace_members")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "cargo metadata workspace_members array is missing".to_string())?;
    let packages = metadata
        .get("packages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "cargo metadata packages array is missing".to_string())?;
    let resolve = metadata
        .get("resolve")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "cargo metadata resolved graph is missing".to_string())?;
    let nodes = resolve
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "cargo metadata resolved nodes are missing".to_string())?;
    let package_by_id = packages
        .iter()
        .map(|package| {
            let id = package
                .get("id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "cargo metadata package id is missing".to_string())?;
            for required in [
                "name",
                "version",
                "source",
                "manifest_path",
                "features",
                "targets",
                "dependencies",
            ] {
                if package.get(required).is_none() {
                    return Err(format!(
                        "cargo metadata package `{id}` lacks exact authority field `{required}`"
                    ));
                }
            }
            Ok((id.to_string(), package))
        })
        .collect::<std::result::Result<BTreeMap<_, _>, String>>()?;
    if package_by_id.len() != packages.len() {
        return Err("cargo metadata contains duplicate package identities".to_string());
    }
    for member in workspace_members {
        let member = member.as_str().ok_or_else(|| {
            "cargo metadata workspace member identity is not a string".to_string()
        })?;
        if !package_by_id.contains_key(member) {
            return Err(format!(
                "cargo metadata workspace member `{member}` lacks package authority"
            ));
        }
    }
    let node_by_id = nodes
        .iter()
        .map(|node| {
            let id = node
                .get("id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "cargo metadata node id is missing".to_string())?;
            for required in ["deps", "features"] {
                if node.get(required).is_none() {
                    return Err(format!(
                        "cargo metadata node `{id}` lacks resolved authority field `{required}`"
                    ));
                }
            }
            Ok((id.to_string(), node))
        })
        .collect::<std::result::Result<BTreeMap<_, _>, String>>()?;
    if node_by_id.len() != nodes.len() {
        return Err("cargo metadata contains duplicate resolved node identities".to_string());
    }
    let kernel_packages = packages
        .iter()
        .filter(|package| {
            package.get("name").and_then(serde_json::Value::as_str) == Some("kagiroi_kernel")
        })
        .collect::<Vec<_>>();
    if kernel_packages.len() != 1 {
        return Err(format!(
            "cargo metadata must expose exactly one kagiroi_kernel package, got {}",
            kernel_packages.len()
        ));
    }
    let kernel_package = kernel_packages[0];
    if !kernel_package
        .get("source")
        .is_some_and(serde_json::Value::is_null)
    {
        return Err("cargo metadata kernel package must be repo-local".to_string());
    }
    let kernel_manifest_path = kernel_package
        .get("manifest_path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "cargo metadata kernel manifest path is malformed".to_string())?;
    if cargo_repo_relative_path_v2(kernel_manifest_path, repo_root, "kernel package manifest")?
        != KERNEL_MANIFEST_PATH
    {
        return Err(format!(
            "cargo metadata kernel manifest must be exact `{KERNEL_MANIFEST_PATH}`"
        ));
    }
    let kernel_id = kernel_package
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "cargo metadata kernel package id is malformed".to_string())?;
    if !workspace_members
        .iter()
        .any(|member| member.as_str() == Some(kernel_id))
    {
        return Err("cargo metadata kernel package is not a workspace member".to_string());
    }
    for (id, node) in &node_by_id {
        if !package_by_id.contains_key(id) {
            return Err(format!(
                "cargo metadata resolved node `{id}` lacks package authority"
            ));
        }
        for dependency in node
            .get("deps")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("resolved package `{id}` has malformed deps"))?
        {
            let package = dependency
                .get("pkg")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("resolved package `{id}` dependency lacks pkg identity"))?;
            if !package_by_id.contains_key(package) {
                return Err(format!(
                    "resolved package `{id}` dependency `{package}` lacks package authority"
                ));
            }
        }
    }
    let mut pending = vec![kernel_id.to_string()];
    let mut reachable = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !reachable.insert(id.clone()) {
            continue;
        }
        let node = node_by_id
            .get(&id)
            .ok_or_else(|| format!("resolved package `{id}` has no cargo metadata node"))?;
        let deps = node
            .get("deps")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("resolved package `{id}` has malformed deps"))?;
        for dependency in deps {
            let package = dependency
                .get("pkg")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("resolved package `{id}` dependency lacks pkg identity"))?;
            let dep_kinds = dependency
                .get("dep_kinds")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| {
                    format!("resolved package `{id}` dependency lacks target/section dep_kinds")
                })?;
            if dep_kinds
                .iter()
                .any(|kind| kind.get("kind").is_none() || kind.get("target").is_none())
            {
                return Err(format!(
                    "resolved package `{id}` dependency has incomplete target/section authority"
                ));
            }
            let dependency_is_reachable = dep_kinds.iter().any(|kind| {
                id == kernel_id
                    || kind.get("kind").and_then(serde_json::Value::as_str) != Some("dev")
            });
            if dependency_is_reachable {
                pending.push(package.to_string());
            }
        }
    }
    for id in reachable {
        let package = package_by_id
            .get(&id)
            .ok_or_else(|| format!("reachable resolved package `{id}` lacks package metadata"))?;
        let package_name = package
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("reachable package `{id}` name is malformed"))?;
        let package_source = package
            .get("source")
            .ok_or_else(|| format!("reachable package `{id}` source is missing"))?;
        let local_package = package_source.is_null();
        let manifest_path = package
            .get("manifest_path")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("reachable package `{id}` manifest path is malformed"))?;
        let local_manifest = if local_package {
            Some(cargo_repo_relative_path_v2(
                manifest_path,
                repo_root,
                &format!("reachable local package `{id}` manifest"),
            )?)
        } else {
            None
        };
        let targets = package
            .get("targets")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("reachable package `{id}` targets are malformed"))?;
        let mut local_custom_builds = 0usize;
        for target in targets {
            let kinds = target
                .get("kind")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| format!("reachable package `{id}` target kind is missing"))?;
            let crate_types = target
                .get("crate_types")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| format!("reachable package `{id}` crate_types are missing"))?;
            let src_path = target
                .get("src_path")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("reachable package `{id}` target src_path is missing"))?;
            let is_proc_macro = kinds
                .iter()
                .chain(crate_types)
                .any(|kind| kind.as_str() == Some("proc-macro"));
            let is_custom_build = kinds
                .iter()
                .any(|kind| kind.as_str() == Some("custom-build"));
            if local_package {
                let relative_src = cargo_repo_relative_path_v2(
                    src_path,
                    repo_root,
                    &format!("reachable local package `{id}` target source"),
                )?;
                let manifest_dir = Path::new(
                    local_manifest
                        .as_deref()
                        .expect("local manifest was established above"),
                )
                .parent()
                .unwrap_or_else(|| Path::new(""));
                if !Path::new(&relative_src).starts_with(manifest_dir) {
                    return Err(format!(
                        "reachable local package `{id}` target source escapes its package directory: `{relative_src}`"
                    ));
                }
                if is_proc_macro {
                    return Err(format!(
                        "reachable local package `{id}` must not acquire proc-macro authority"
                    ));
                }
                if is_custom_build {
                    local_custom_builds += 1;
                    if package_name != "kagiroi_kernel" || relative_src != KERNEL_BUILD_SCRIPT_PATH
                    {
                        return Err(format!(
                            "reachable local custom-build authority is forbidden outside exact `{KERNEL_BUILD_SCRIPT_PATH}`: package={id} source={relative_src}"
                        ));
                    }
                }
            }
        }
        if local_package {
            if package_name == "kagiroi_kernel" && local_custom_builds != 1 {
                return Err(format!(
                    "kernel metadata must expose exactly one `{KERNEL_BUILD_SCRIPT_PATH}` custom-build target, got {local_custom_builds}"
                ));
            }
            if package_name != "kagiroi_kernel" && local_custom_builds != 0 {
                return Err(format!(
                    "reachable local package `{id}` unexpectedly owns custom-build authority"
                ));
            }
            for dependency in package
                .get("dependencies")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| {
                    format!("reachable local package `{id}` dependencies are malformed")
                })?
            {
                let source = dependency.get("source").ok_or_else(|| {
                    format!("reachable local package `{id}` dependency source is missing")
                })?;
                match (source, dependency.get("path")) {
                    (serde_json::Value::Null, Some(serde_json::Value::String(path))) => {
                        cargo_repo_relative_path_v2(
                            path,
                            repo_root,
                            &format!("reachable local package `{id}` path dependency"),
                        )?;
                    }
                    (serde_json::Value::Null, Some(serde_json::Value::Null)) => {}
                    (serde_json::Value::Null, None) => {
                        return Err(format!(
                            "reachable local package `{id}` local dependency path is missing"
                        ));
                    }
                    (serde_json::Value::String(_), None | Some(serde_json::Value::Null)) => {}
                    _ => {
                        return Err(format!(
                            "reachable local package `{id}` dependency has inconsistent source/path authority"
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn cargo_repo_relative_path_v2(
    raw: &str,
    repo_root: &Path,
    label: &str,
) -> std::result::Result<String, String> {
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(format!(
            "{label} must be an absolute Cargo metadata path: `{raw}`"
        ));
    }
    let normalized_root = lexical_normalize_path(repo_root);
    let normalized_path = lexical_normalize_path(path);
    let relative = normalized_path
        .strip_prefix(&normalized_root)
        .map_err(|_| format!("{label} escapes the repository path authority: `{raw}`"))?;
    let relative = normalize_path(relative);
    if relative.is_empty() || relative == "." {
        return Err(format!("{label} resolves to the repository root"));
    }
    Ok(relative)
}

fn validate_kernel_reachable_local_codegen_files_v2(
    repo_root: &Path,
    metadata: &serde_json::Value,
) -> std::result::Result<(), String> {
    validate_cargo_metadata_reachable_authority_shape_v2(metadata, repo_root)?;
    let packages = metadata
        .get("packages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "cargo metadata packages disappeared during codegen closure".to_string())?;
    let mut exact_kernel_build_targets = 0usize;
    for package in packages {
        if !package
            .get("source")
            .is_some_and(serde_json::Value::is_null)
        {
            continue;
        }
        let package_name = package
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "local package name disappeared during codegen closure".to_string())?;
        if !matches!(package_name, "kagiroi_kernel" | "abi" | "kagiroi_test") {
            continue;
        }
        for target in package
            .get("targets")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("local package `{package_name}` targets are malformed"))?
        {
            let custom_build = target
                .get("kind")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|kinds| {
                    kinds
                        .iter()
                        .any(|kind| kind.as_str() == Some("custom-build"))
                });
            if !custom_build {
                continue;
            }
            let source = target
                .get("src_path")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("custom-build target `{package_name}` lacks src_path"))?;
            let relative = cargo_repo_relative_path_v2(
                source,
                repo_root,
                &format!("custom-build target `{package_name}`"),
            )?;
            if package_name != "kagiroi_kernel" || relative != KERNEL_BUILD_SCRIPT_PATH {
                return Err(format!(
                    "local codegen source closure rejects `{package_name}:{relative}`"
                ));
            }
            let (bytes, _, _) = stable_owned_readonly_regular_v2(
                &repo_root.join(&relative),
                "kernel custom-build source",
                None,
            )?;
            if bytes.is_empty() {
                return Err("kernel custom-build source must not be empty".to_string());
            }
            exact_kernel_build_targets += 1;
        }
    }
    if exact_kernel_build_targets != 1 {
        return Err(format!(
            "local codegen source closure requires exactly one `{KERNEL_BUILD_SCRIPT_PATH}` target, got {exact_kernel_build_targets}"
        ));
    }
    Ok(())
}

fn json_string_set_v2(value: Option<&serde_json::Value>) -> std::result::Result<String, String> {
    let mut values = value
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "cargo metadata string-set field is missing".to_string())?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| "cargo metadata string-set contains a non-string".to_string())
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    values.sort();
    Ok(values.join(","))
}

fn json_nullable_string_v2(
    value: Option<&serde_json::Value>,
    null_label: &str,
    field: &str,
) -> std::result::Result<String, String> {
    match value {
        Some(serde_json::Value::String(value)) => Ok(value.clone()),
        Some(serde_json::Value::Null) => Ok(null_label.to_string()),
        Some(_) => Err(format!(
            "cargo metadata nullable string field `{field}` has an invalid type"
        )),
        None => Err(format!(
            "cargo metadata nullable string field `{field}` is missing"
        )),
    }
}

fn cargo_metadata_resolved_edge_records_v2(
    metadata: &serde_json::Value,
) -> std::result::Result<Vec<String>, String> {
    let packages = metadata
        .get("packages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "cargo metadata packages disappeared after shape validation".to_string())?;
    let nodes = metadata
        .pointer("/resolve/nodes")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            "cargo metadata resolve nodes disappeared after shape validation".to_string()
        })?;
    let mut records = Vec::new();
    for package in packages {
        let id = package
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "cargo metadata package id disappeared after validation".to_string())?;
        let name = package
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("package `{id}` name is not a string"))?;
        let version = package
            .get("version")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("package `{id}` version is not a string"))?;
        let source = json_nullable_string_v2(package.get("source"), "path", "package.source")?;
        let manifest_path = package
            .get("manifest_path")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("package `{id}` manifest_path is not a string"))?;
        records.push(format!(
            "package|{id}|{name}|{version}|{source}|manifest={manifest_path}"
        ));
        for target in package
            .get("targets")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("package `{id}` targets disappeared after validation"))?
        {
            let target_name = target
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("package `{id}` target name is missing"))?;
            let kinds = json_string_set_v2(target.get("kind"))?;
            let crate_types = json_string_set_v2(target.get("crate_types"))?;
            let required_features = match target.get("required-features") {
                None => String::new(),
                value => json_string_set_v2(value)?,
            };
            let src_path = target
                .get("src_path")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("package `{id}` target src_path is missing"))?;
            records.push(format!(
                "target|{id}|{target_name}|kind={kinds}|crate_types={crate_types}|required_features={required_features}|src_path={src_path}"
            ));
            if kinds.split(',').any(|kind| kind == "proc-macro")
                || crate_types.split(',').any(|kind| kind == "proc-macro")
            {
                records.push(format!("proc_macro_authority|{id}|{target_name}"));
            }
            if kinds.split(',').any(|kind| kind == "custom-build") {
                records.push(format!("custom_build_authority|{id}|{target_name}"));
            }
        }
        for dependency in package
            .get("dependencies")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("package `{id}` dependencies disappeared after validation"))?
        {
            let dependency_name = dependency
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("package `{id}` dependency name is missing"))?;
            let rename =
                json_nullable_string_v2(dependency.get("rename"), "none", "dependency.rename")?;
            let requirement = dependency
                .get("req")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    format!("package `{id}` dependency `{dependency_name}` lacks requirement")
                })?;
            let dependency_source =
                json_nullable_string_v2(dependency.get("source"), "path", "dependency.source")?;
            let kind =
                json_nullable_string_v2(dependency.get("kind"), "normal", "dependency.kind")?;
            let target =
                json_nullable_string_v2(dependency.get("target"), "all", "dependency.target")?;
            let default_features = dependency
                .get("uses_default_features")
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(|| {
                    format!("package `{id}` dependency `{dependency_name}` lacks default-features")
                })?;
            let optional = dependency
                .get("optional")
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(|| {
                    format!(
                        "package `{id}` dependency `{dependency_name}` lacks optional authority"
                    )
                })?;
            let registry =
                json_nullable_string_v2(dependency.get("registry"), "none", "dependency.registry")?;
            let dependency_path = match dependency.get("path") {
                None => "none".to_string(),
                value => json_nullable_string_v2(value, "none", "dependency.path")?,
            };
            let features = json_string_set_v2(dependency.get("features"))?;
            records.push(format!(
                "declared_dependency|{id}|{dependency_name}|rename={rename}|req={requirement}|source={dependency_source}|registry={registry}|path={dependency_path}|kind={kind}|target={target}|optional={optional}|default_features={default_features}|features={features}"
            ));
        }
    }
    for node in nodes {
        let id = node
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "cargo metadata resolved node id is not a string".to_string())?;
        let features = json_string_set_v2(node.get("features"))?;
        records.push(format!("resolved_features|{id}|{features}"));
        for dependency in node
            .get("deps")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("resolved node `{id}` deps disappeared after validation"))?
        {
            let name = dependency
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("resolved node `{id}` dependency name is missing"))?;
            let package = dependency
                .get("pkg")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("resolved node `{id}` dependency pkg is missing"))?;
            for dep_kind in dependency
                .get("dep_kinds")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| format!("resolved node `{id}` dependency dep_kinds missing"))?
            {
                let kind = json_nullable_string_v2(
                    dep_kind.get("kind"),
                    "normal",
                    "resolved.dep_kind.kind",
                )?;
                let target = json_nullable_string_v2(
                    dep_kind.get("target"),
                    "all",
                    "resolved.dep_kind.target",
                )?;
                records.push(format!(
                    "resolved_edge|{id}|{name}|{package}|kind={kind}|target={target}"
                ));
            }
        }
    }
    // digest_normalized_records_v2 sorts the borrowed records before hashing.
    Ok(records)
}

// Both authorities describe this one validated record. Keep the unmodified
// value for local codegen checks, which still need its actual checkout paths.
fn cargo_metadata_digests_v2(
    metadata: &serde_json::Value,
    repo_root: &Path,
) -> std::result::Result<(String, usize, String), String> {
    validate_cargo_metadata_reachable_authority_shape_v2(metadata, repo_root)?;
    let mut canonical = metadata.clone();
    canonicalize_cargo_metadata_json_v2(&mut canonical, &normalize_path(repo_root));
    let (count, edges) = {
        let records = cargo_metadata_resolved_edge_records_v2(&canonical)?;
        (
            records.len(),
            digest_normalized_records_v2(records.iter().map(String::as_str)),
        )
    };
    let bytes = serde_json::to_vec(&canonical)
        .map_err(|error| format!("canonical cargo metadata serialization failed: {error}"))?;
    Ok((sha256_bytes(&bytes), count, edges))
}

#[cfg(test)]
fn cargo_metadata_resolved_edge_digest_v2(
    metadata: &serde_json::Value,
    repo_root: &Path,
) -> std::result::Result<(usize, String), String> {
    cargo_metadata_digests_v2(metadata, repo_root).map(|(_, count, edges)| (count, edges))
}

#[cfg(test)]
fn cargo_metadata_normalized_digest_v2(
    source: &[u8],
    repo_root: &Path,
) -> std::result::Result<String, String> {
    extract_unique_cargo_metadata_from_broker_log_v2(source, repo_root)
        .map(|artifact| artifact.normalized_metadata_digest)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelCargoMetadataArtifactV2 {
    metadata: serde_json::Value,
    raw_metadata_artifact_digest: String,
    normalized_metadata_digest: String,
    resolved_edge_count: usize,
    resolved_edge_digest: String,
    broker_binding: Option<KernelCargoBrokerBindingV2>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KernelCargoBrokerBindingV2 {
    broker_log_artifact_digest: String,
    broker_terminal_artifact_digest: String,
    source_generation: String,
    action_identity: String,
    invocation_identity: String,
    worktree_identity: String,
    immutable_payload_path: PathBuf,
    immutable_payload_digest: String,
    immutable_payload_byte_len: u64,
    acceptance_eligible: bool,
    release_proof: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct KernelCargoCapturedPayloadV2 {
    path: PathBuf,
    digest: String,
    byte_len: u64,
}

fn trim_ascii_log_record(mut record: &[u8]) -> &[u8] {
    while record.first().is_some_and(u8::is_ascii_whitespace) {
        record = &record[1..];
    }
    while record.last().is_some_and(u8::is_ascii_whitespace) {
        record = &record[..record.len() - 1];
    }
    record
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn cargo_metadata_core_key_marker_present_v2(record: &[u8]) -> bool {
    [
        b"\"packages\"".as_slice(),
        b"\"workspace_members\"".as_slice(),
        b"\"resolve\"".as_slice(),
    ]
    .iter()
    .any(|marker| bytes_contain(record, marker))
}

fn extract_unique_cargo_metadata_from_broker_log_v2(
    broker_log: &[u8],
    repo_root: &Path,
) -> std::result::Result<KernelCargoMetadataArtifactV2, String> {
    let mut candidate: Option<(usize, &[u8], serde_json::Value)> = None;
    for (index, raw_record) in broker_log.split(|byte| *byte == b'\n').enumerate() {
        let line_number = index + 1;
        let record = trim_ascii_log_record(raw_record);
        if record.is_empty() {
            continue;
        }
        let parsed = serde_json::from_slice::<serde_json::Value>(record);
        match parsed {
            Ok(serde_json::Value::Object(map)) => {
                let core_keys = ["packages", "workspace_members", "resolve", "version"];
                let present = core_keys
                    .iter()
                    .filter(|key| map.contains_key(**key))
                    .count();
                let metadata_identity_present =
                    core_keys[..3].iter().any(|key| map.contains_key(*key));
                if !metadata_identity_present {
                    if cargo_metadata_core_key_marker_present_v2(record) {
                        return Err(format!(
                            "broker log line {line_number} nests or embeds cargo metadata inside another JSON object"
                        ));
                    }
                    continue;
                }
                if present != core_keys.len() {
                    return Err(format!(
                        "broker log line {line_number} contains a partial cargo metadata object ({present}/{} core keys)",
                        core_keys.len()
                    ));
                }
                if let Some((first_line, _, _)) = candidate.as_ref() {
                    return Err(format!(
                        "broker log contains multiple cargo metadata objects at lines {first_line} and {line_number}"
                    ));
                }
                candidate = Some((line_number, record, serde_json::Value::Object(map)));
            }
            Ok(_) if cargo_metadata_core_key_marker_present_v2(record) => {
                return Err(format!(
                    "broker log line {line_number} embeds cargo metadata keys in a non-object JSON value"
                ));
            }
            Err(error) if cargo_metadata_core_key_marker_present_v2(record) => {
                return Err(format!(
                    "broker log line {line_number} mixes, truncates, or pretty-prints cargo metadata instead of carrying one exact JSON object: {error}"
                ));
            }
            Ok(_) | Err(_) => {}
        }
    }
    let Some((_line_number, raw_metadata, metadata)) = candidate else {
        return Err(
            "broker log contains no exact cargo metadata JSON object with packages/workspace_members/resolve/version"
                .to_string(),
        );
    };
    let (normalized_metadata_digest, resolved_edge_count, resolved_edge_digest) =
        cargo_metadata_digests_v2(&metadata, repo_root)?;
    Ok(KernelCargoMetadataArtifactV2 {
        metadata,
        raw_metadata_artifact_digest: sha256_bytes(raw_metadata),
        normalized_metadata_digest,
        resolved_edge_count,
        resolved_edge_digest,
        broker_binding: None,
    })
}

fn json_string_pointer<'a>(
    value: &'a serde_json::Value,
    pointer: &str,
) -> std::result::Result<&'a str, String> {
    value
        .pointer(pointer)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("typed broker artifact lacks string `{pointer}`"))
}

fn validate_canonical_sha256_v2(value: &str, label: &str) -> std::result::Result<(), String> {
    validate_kernel_inventory_sha256_v2(value, label, 0)
}

fn validate_build_flight_broker_receipt_name_v2(
    path: &Path,
    expected_action_id: Option<&str>,
    expected_lease_epoch: Option<u64>,
    expected_owner_nonce: Option<&str>,
) -> std::result::Result<(), String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "BuildFlightBrokerV1 receipt filename is not UTF-8".to_string())?;
    let body = name
        .strip_prefix("BuildFlightBrokerV1-")
        .and_then(|name| name.strip_suffix(".json"))
        .ok_or_else(|| "BuildFlightBrokerV1 receipt filename prefix/suffix drifted".to_string())?;
    let parts = body.split('-').collect::<Vec<_>>();
    let lower_hex = |value: &str, len: usize| {
        value.len() == len
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    if parts.len() != 5
        || !lower_hex(parts[0], 16)
        || parts[1]
            .parse::<u64>()
            .ok()
            .filter(|pid| *pid > 0)
            .is_none()
        || parts[2].parse::<u64>().is_err()
        || !lower_hex(parts[3], 16)
        || !lower_hex(parts[4], 32)
    {
        return Err("BuildFlightBrokerV1 receipt filename grammar drifted".to_string());
    }
    if expected_action_id.is_some_and(|action| !action.starts_with(parts[0]))
        || expected_lease_epoch.is_some_and(|epoch| parts[2].parse::<u64>() != Ok(epoch))
        || expected_owner_nonce.is_some_and(|nonce| !nonce.starts_with(parts[3]))
    {
        return Err(
            "BuildFlightBrokerV1 receipt filename does not bind action/lease/owner".to_string(),
        );
    }
    Ok(())
}

fn adopted_owner_terminal_from_joiner_receipt_v2(
    receipt_path: &Path,
    broker_root: &Path,
) -> std::result::Result<(PathBuf, String), String> {
    let receipt_bytes = stable_protected_regular_v2(
        receipt_path,
        "BuildFlightBrokerTerminalV2 joiner receipt",
        true,
    )?;
    let receipt: serde_json::Value = serde_json::from_slice(&receipt_bytes).map_err(|error| {
        format!("BuildFlightBrokerTerminalV2 joiner receipt JSON is invalid: {error}")
    })?;
    if !exact_object_keys(
        &receipt,
        &[
            "schema",
            "contract",
            "role",
            "action_id",
            "source_generation",
            "lease_epoch",
            "owner_nonce",
            "owner_artifacts",
            "adopted_owner_terminal",
            "diagnostics",
            "snapshot_manifest",
            "captured_stdout_control_terminal",
            "wrapper_capsule_custody",
            "process_custody",
            "verdict",
            "complete",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || receipt.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_flight_broker.terminal.v2")
        || receipt.get("contract").and_then(serde_json::Value::as_str)
            != Some("BuildFlightBrokerTerminalV2")
        || receipt.get("role").and_then(serde_json::Value::as_str) != Some("joiner")
        || receipt.get("complete").and_then(serde_json::Value::as_bool) != Some(true)
        || receipt
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || receipt
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || receipt
            .get("diagnostics")
            .and_then(serde_json::Value::as_array)
            .is_none()
    {
        return Err(
            "canonical broker replay receipt is not one exact non-authoritative joiner terminal"
                .to_string(),
        );
    }
    let action_id = json_string_pointer(&receipt, "/action_id")?;
    let source_generation = json_string_pointer(&receipt, "/source_generation")?;
    let owner_nonce = json_string_pointer(&receipt, "/owner_nonce")?;
    let lease_epoch = receipt
        .get("lease_epoch")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "canonical broker replay receipt lease epoch is missing".to_string())?;
    validate_canonical_sha256_v2(action_id, "canonical broker replay action identity")?;
    validate_canonical_sha256_v2(
        source_generation,
        "canonical broker replay source generation",
    )?;
    validate_canonical_sha256_v2(owner_nonce, "canonical broker replay owner nonce")?;
    if lease_epoch == 0 {
        return Err("canonical broker replay receipt lease epoch must be positive".to_string());
    }
    validate_build_flight_broker_receipt_name_v2(
        receipt_path,
        Some(action_id),
        Some(lease_epoch),
        Some(owner_nonce),
    )?;

    let receipt_root = receipt_path
        .parent()
        .ok_or_else(|| "canonical broker replay receipt parent is missing".to_string())?;
    let mut diagnostic_paths = BTreeSet::new();
    for diagnostic in receipt
        .get("diagnostics")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "canonical broker replay diagnostics are missing".to_string())?
    {
        if !exact_object_keys(
            diagnostic,
            &["path", "digest", "acceptance_eligible", "release_proof"],
        ) || diagnostic
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
            || diagnostic
                .get("release_proof")
                .and_then(serde_json::Value::as_bool)
                != Some(false)
        {
            return Err(
                "canonical broker replay diagnostic reference is not exact non-authority"
                    .to_string(),
            );
        }
        let raw_diagnostic_path = Path::new(json_string_pointer(diagnostic, "/path")?);
        let diagnostic_path = lexical_normalize_path(raw_diagnostic_path);
        let relative = diagnostic_path.strip_prefix(receipt_root).map_err(|_| {
            "canonical broker replay diagnostic escaped the receipt root".to_string()
        })?;
        if !raw_diagnostic_path.is_absolute()
            || raw_diagnostic_path != diagnostic_path
            || relative.components().count() != 1
            || !diagnostic_paths.insert(diagnostic_path.clone())
        {
            return Err(
                "canonical broker replay diagnostic path is not canonical and unique".to_string(),
            );
        }
        validate_build_flight_broker_receipt_name_v2(&diagnostic_path, None, None, None)?;
        let diagnostic_digest = json_string_pointer(diagnostic, "/digest")?;
        validate_sha256_uri(
            diagnostic_digest,
            "canonical broker replay diagnostic digest",
        )?;
        let diagnostic_bytes = stable_protected_regular_v2(
            &diagnostic_path,
            "canonical broker replay diagnostic receipt",
            true,
        )?;
        if format!("sha256:{}", sha256_bytes(&diagnostic_bytes)) != diagnostic_digest {
            return Err("canonical broker replay diagnostic digest mismatch".to_string());
        }
        let diagnostic_payload: serde_json::Value = serde_json::from_slice(&diagnostic_bytes)
            .map_err(|error| {
                format!("canonical broker replay diagnostic JSON is invalid: {error}")
            })?;
        if diagnostic_payload
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
            || diagnostic_payload
                .get("release_proof")
                .and_then(serde_json::Value::as_bool)
                != Some(false)
        {
            return Err(
                "canonical broker replay diagnostic payload acquired authority".to_string(),
            );
        }
    }

    let verdict = receipt
        .get("verdict")
        .ok_or_else(|| "canonical broker replay receipt verdict is missing".to_string())?;
    if !exact_object_keys(
        verdict,
        &[
            "status",
            "blocked",
            "blocking_reason",
            "exit_code",
            "acceptance_eligible",
        ],
    ) || verdict.get("status").and_then(serde_json::Value::as_str) != Some("done")
        || verdict.get("blocked").and_then(serde_json::Value::as_bool) != Some(false)
        || verdict
            .get("blocking_reason")
            .and_then(serde_json::Value::as_str)
            != Some("not_applicable")
        || verdict.get("exit_code").and_then(serde_json::Value::as_i64) != Some(0)
        || verdict
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("canonical broker replay receipt verdict is not exact success".to_string());
    }

    let owner_artifacts = receipt
        .get("owner_artifacts")
        .ok_or_else(|| "canonical broker replay owner_artifacts is missing".to_string())?;
    if !exact_object_keys(
        owner_artifacts,
        &[
            "required",
            "result_path",
            "result_digest",
            "publication_path",
            "publication_digest",
        ],
    ) || owner_artifacts
        .get("required")
        .and_then(serde_json::Value::as_bool)
        != Some(false)
        || [
            "result_path",
            "result_digest",
            "publication_path",
            "publication_digest",
        ]
        .iter()
        .any(|key| {
            owner_artifacts
                .get(*key)
                .and_then(serde_json::Value::as_str)
                != Some("")
        })
    {
        return Err(
            "canonical broker replay receipt must not carry owner artifact authority".to_string(),
        );
    }
    let snapshot = receipt
        .get("snapshot_manifest")
        .ok_or_else(|| "canonical broker replay snapshot reference is missing".to_string())?;
    let capture = receipt
        .get("captured_stdout_control_terminal")
        .ok_or_else(|| "canonical broker replay capture reference is missing".to_string())?;
    let wrapper = receipt
        .get("wrapper_capsule_custody")
        .ok_or_else(|| "canonical broker replay wrapper custody is missing".to_string())?;
    let process = receipt
        .get("process_custody")
        .ok_or_else(|| "canonical broker replay process custody is missing".to_string())?;
    if !exact_object_keys(snapshot, &["required", "path", "digest"])
        || snapshot
            .get("required")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || snapshot.get("path").and_then(serde_json::Value::as_str) != Some("")
        || snapshot.get("digest").and_then(serde_json::Value::as_str) != Some("")
        || !exact_object_keys(
            capture,
            &["required", "path", "digest", "transaction_identity"],
        )
        || capture.get("required").and_then(serde_json::Value::as_bool) != Some(false)
        || ["path", "digest", "transaction_identity"]
            .iter()
            .any(|key| capture.get(*key).and_then(serde_json::Value::as_str) != Some(""))
        || !exact_object_keys(wrapper, &["required", "terminal_path", "terminal_digest"])
        || wrapper.get("required").and_then(serde_json::Value::as_bool) != Some(false)
        || ["terminal_path", "terminal_digest"]
            .iter()
            .any(|key| wrapper.get(*key).and_then(serde_json::Value::as_str) != Some(""))
        || !exact_object_keys(process, &["required", "terminal_path", "terminal_digest"])
        || process.get("required").and_then(serde_json::Value::as_bool) != Some(false)
        || ["terminal_path", "terminal_digest"]
            .iter()
            .any(|key| process.get(*key).and_then(serde_json::Value::as_str) != Some(""))
    {
        return Err(
            "canonical broker replay receipt contains unexpected independent authority".to_string(),
        );
    }

    let adopted = receipt
        .get("adopted_owner_terminal")
        .ok_or_else(|| "canonical broker replay adopted owner terminal is missing".to_string())?;
    if !exact_object_keys(adopted, &["required", "path", "digest"])
        || adopted.get("required").and_then(serde_json::Value::as_bool) != Some(true)
    {
        return Err(
            "canonical broker replay receipt lacks one required owner terminal".to_string(),
        );
    }
    let raw_terminal_path = Path::new(json_string_pointer(adopted, "/path")?);
    let terminal_path = lexical_normalize_path(raw_terminal_path);
    let terminal_digest = json_string_pointer(adopted, "/digest")?.to_string();
    validate_sha256_uri(
        &terminal_digest,
        "canonical broker replay owner terminal digest",
    )?;
    let expected_terminal_path = broker_root
        .join(action_id)
        .join(format!("{lease_epoch}.{owner_nonce}"))
        .join("terminal.json");
    if !raw_terminal_path.is_absolute()
        || raw_terminal_path != terminal_path
        || terminal_path != expected_terminal_path
    {
        return Err(
            "canonical broker replay receipt owner terminal path does not bind action/lease/owner"
                .to_string(),
        );
    }
    let terminal_bytes =
        stable_protected_regular_v2(&terminal_path, "adopted BuildFlightBrokerTerminalV2", true)?;
    if format!("sha256:{}", sha256_bytes(&terminal_bytes)) != terminal_digest {
        return Err("canonical broker replay receipt owner terminal digest mismatch".to_string());
    }
    let terminal: serde_json::Value = serde_json::from_slice(&terminal_bytes)
        .map_err(|error| format!("adopted BuildFlightBrokerTerminalV2 JSON is invalid: {error}"))?;
    if terminal.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_flight_broker.terminal.v2")
        || terminal.get("contract").and_then(serde_json::Value::as_str)
            != Some("BuildFlightBrokerTerminalV2")
        || terminal.get("role").and_then(serde_json::Value::as_str) != Some("owner")
        || terminal
            .get("action_id")
            .and_then(serde_json::Value::as_str)
            != Some(action_id)
        || terminal
            .get("source_generation")
            .and_then(serde_json::Value::as_str)
            != Some(source_generation)
        || terminal
            .get("lease_epoch")
            .and_then(serde_json::Value::as_u64)
            != Some(lease_epoch)
        || terminal
            .get("owner_nonce")
            .and_then(serde_json::Value::as_str)
            != Some(owner_nonce)
        || terminal
            .get("complete")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || terminal
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || terminal
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err(
            "canonical broker replay receipt does not bind one exact owner terminal".to_string(),
        );
    }
    Ok((terminal_path, terminal_digest))
}

fn broker_terminal_path_from_log_v2(
    broker_log: &[u8],
    repo_root: &Path,
) -> std::result::Result<(PathBuf, Option<PathBuf>, Option<String>), String> {
    let broker_root =
        lexical_normalize_path(&repo_root.join("out/run/build-broker/owner-artifacts-v2"));
    let broker_receipt_root =
        lexical_normalize_path(&repo_root.join("out/run/build-broker/receipts"));
    let child_root = lexical_normalize_path(&repo_root.join("out/run/build-singleflight"));
    let mut broker_terminal = None;
    let mut broker_receipt = None;
    let mut child_receipt = None;
    let mut last_nonempty = None;
    for (index, raw_record) in broker_log.split(|byte| *byte == b'\n').enumerate() {
        let record = trim_ascii_log_record(raw_record);
        if record.is_empty() {
            continue;
        }
        last_nonempty = Some(record);
        let Some(path_bytes) = record.strip_prefix(b"evidence=") else {
            if bytes_contain(record, b"evidence=") {
                return Err(format!(
                    "broker log line {} embeds a non-canonical evidence reference",
                    index + 1
                ));
            }
            continue;
        };
        let raw_path = std::str::from_utf8(path_bytes)
            .map_err(|_| format!("broker log line {} evidence path is not UTF-8", index + 1))?;
        let raw_path = Path::new(raw_path);
        let path = if raw_path.is_absolute() {
            lexical_normalize_path(raw_path)
        } else {
            lexical_normalize_path(&repo_root.join(raw_path))
        };
        if path.starts_with(&broker_root) {
            if !raw_path.is_absolute()
                || raw_path != path
                || path.file_name().and_then(|name| name.to_str()) != Some("terminal.json")
            {
                return Err(format!(
                    "BuildFlightBrokerTerminalV2 evidence path must be normalized, absolute, and end in terminal.json: {}",
                    raw_path.display()
                ));
            }
            let relative = path.strip_prefix(&broker_root).map_err(|_| {
                "BuildFlightBrokerTerminalV2 evidence escaped the owner artifact root".to_string()
            })?;
            if relative.components().count() != 3 {
                return Err(
                    "BuildFlightBrokerTerminalV2 evidence is not one exact action/owner terminal"
                        .to_string(),
                );
            }
            if broker_terminal.replace(path).is_some() {
                return Err(
                    "broker log contains multiple BuildFlightBrokerTerminalV2 evidence paths"
                        .to_string(),
                );
            }
        } else if path.starts_with(&broker_receipt_root) {
            let relative = path.strip_prefix(&broker_receipt_root).map_err(|_| {
                "BuildFlightBrokerTerminalV2 receipt escaped the canonical receipt root".to_string()
            })?;
            let file_name = path.file_name().and_then(|name| name.to_str());
            if !raw_path.is_absolute()
                || raw_path != path
                || relative.components().count() != 1
                || file_name.is_none()
            {
                return Err(format!(
                    "BuildFlightBrokerTerminalV2 replay receipt path is not canonical: {}",
                    raw_path.display()
                ));
            }
            validate_build_flight_broker_receipt_name_v2(&path, None, None, None)?;
            if broker_receipt.replace(path).is_some() {
                return Err(
                    "broker log contains multiple BuildFlightBrokerTerminalV2 replay receipts"
                        .to_string(),
                );
            }
        } else if path.starts_with(&child_root) {
            if child_receipt.replace(path).is_some() {
                return Err(
                    "broker log contains multiple build-singleflight evidence paths".to_string(),
                );
            }
        } else {
            return Err(format!(
                "broker log carries evidence outside canonical broker/child roots: `{}`",
                raw_path.display()
            ));
        }
    }
    match (broker_terminal, broker_receipt) {
        (Some(terminal), None) => {
            let expected_terminal = format!("evidence={}", normalize_path(&terminal));
            if last_nonempty != Some(expected_terminal.as_bytes()) {
                return Err(
                    "broker log is incomplete or has data after its BuildFlightBrokerTerminalV2 evidence reference"
                        .to_string(),
                );
            }
            Ok((terminal, child_receipt, None))
        }
        (None, Some(receipt)) => {
            if child_receipt.is_some() {
                return Err(
                    "broker replay log cannot mix joiner and build-singleflight receipts"
                        .to_string(),
                );
            }
            let expected_receipt = format!("evidence={}", normalize_path(&receipt));
            if last_nonempty != Some(expected_receipt.as_bytes()) {
                return Err(
                    "broker replay log is incomplete or has data after its joiner receipt"
                        .to_string(),
                );
            }
            let (terminal, digest) =
                adopted_owner_terminal_from_joiner_receipt_v2(&receipt, &broker_root)?;
            Ok((terminal, None, Some(digest)))
        }
        (Some(_), Some(_)) => Err(
            "broker log ambiguously carries both an owner terminal and joiner receipt".to_string(),
        ),
        (None, None) => Err(
            "broker log has no canonical BuildFlightBrokerTerminalV2 evidence reference"
                .to_string(),
        ),
    }
}

#[cfg(unix)]
fn stable_protected_regular_v2(
    path: &Path,
    label: &str,
    private_parent: bool,
) -> std::result::Result<Vec<u8>, String> {
    if !path.is_absolute() || lexical_normalize_path(path) != path {
        return Err(format!(
            "{label} path must be normalized and absolute: {}",
            path.display()
        ));
    }
    let ancestors = path
        .ancestors()
        .skip(1)
        .enumerate()
        .map(|(index, ancestor)| {
            let metadata = fs::symlink_metadata(ancestor).map_err(|error| {
                format!("read {label} ancestor {}: {error}", ancestor.display())
            })?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(format!(
                    "{label} ancestor must be a non-symlink directory: {}",
                    ancestor.display()
                ));
            }
            if private_parent
                && index == 0
                && (metadata.uid() != unsafe { libc::geteuid() }
                    || metadata.mode() & 0o7777 != 0o700)
            {
                return Err(format!(
                    "{label} owner directory must be uid-owned mode-0700: {}",
                    ancestor.display()
                ));
            }
            Ok((
                ancestor.to_path_buf(),
                (
                    metadata.dev(),
                    metadata.ino(),
                    metadata.mode(),
                    metadata.uid(),
                ),
            ))
        })
        .collect::<std::result::Result<Vec<_>, String>>()?;
    let before = fs::symlink_metadata(path)
        .map_err(|error| format!("read {label} metadata {}: {error}", path.display()))?;
    if before.file_type().is_symlink()
        || !before.is_file()
        || before.uid() != unsafe { libc::geteuid() }
        || before.nlink() != 1
        || before.mode() & 0o7777 != 0o600
    {
        return Err(format!(
            "{label} must be one uid-owned mode-0600 single-link regular file: {}",
            path.display()
        ));
    }
    let identity = |metadata: &fs::Metadata| {
        (
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mode(),
            metadata.uid(),
            metadata.nlink(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
    };
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options
        .open(path)
        .map_err(|error| format!("open {label} {}: {error}", path.display()))?;
    let opened = file
        .metadata()
        .map_err(|error| format!("fstat {label} {}: {error}", path.display()))?;
    if identity(&opened) != identity(&before) {
        return Err(format!(
            "{label} identity changed during open: {}",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| format!("read {label} {}: {error}", path.display()))?;
    let closed = file
        .metadata()
        .map_err(|error| format!("post-read fstat {label} {}: {error}", path.display()))?;
    let after = fs::symlink_metadata(path)
        .map_err(|error| format!("post-read lstat {label} {}: {error}", path.display()))?;
    if identity(&closed) != identity(&opened) || identity(&after) != identity(&opened) {
        return Err(format!(
            "{label} changed during one-buffer read: {}",
            path.display()
        ));
    }
    for (ancestor, expected) in ancestors {
        let metadata = fs::symlink_metadata(&ancestor)
            .map_err(|error| format!("re-read {label} ancestor {}: {error}", ancestor.display()))?;
        if metadata.file_type().is_symlink()
            || !metadata.is_dir()
            || (
                metadata.dev(),
                metadata.ino(),
                metadata.mode(),
                metadata.uid(),
            ) != expected
        {
            return Err(format!(
                "{label} ancestor identity changed during read: {}",
                ancestor.display()
            ));
        }
    }
    Ok(bytes)
}

#[cfg(not(unix))]
fn stable_protected_regular_v2(
    path: &Path,
    label: &str,
    _private_parent: bool,
) -> std::result::Result<Vec<u8>, String> {
    Err(format!(
        "{label} requires Unix O_NOFOLLOW/fstat identity checks: {}",
        path.display()
    ))
}

#[cfg(unix)]
fn stable_owned_readonly_regular_v2(
    path: &Path,
    label: &str,
    exact_mode: Option<u32>,
) -> std::result::Result<(Vec<u8>, u64, u64), String> {
    if !path.is_absolute() || lexical_normalize_path(path) != path {
        return Err(format!(
            "{label} path must be normalized and absolute: {}",
            path.display()
        ));
    }
    let ancestors = path
        .ancestors()
        .skip(1)
        .map(|ancestor| {
            let metadata = fs::symlink_metadata(ancestor).map_err(|error| {
                format!("read {label} ancestor {}: {error}", ancestor.display())
            })?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(format!(
                    "{label} ancestor must be a non-symlink directory: {}",
                    ancestor.display()
                ));
            }
            Ok((
                ancestor.to_path_buf(),
                (
                    metadata.dev(),
                    metadata.ino(),
                    metadata.mode(),
                    metadata.uid(),
                ),
            ))
        })
        .collect::<std::result::Result<Vec<_>, String>>()?;
    let before = fs::symlink_metadata(path)
        .map_err(|error| format!("read {label} metadata {}: {error}", path.display()))?;
    if before.file_type().is_symlink()
        || !before.is_file()
        || before.uid() != unsafe { libc::geteuid() }
        || before.nlink() != 1
        || before.mode() & 0o022 != 0
        || exact_mode.is_some_and(|mode| before.mode() & 0o7777 != mode)
    {
        return Err(format!(
            "{label} must be one uid-owned non-writable single-link regular file: {}",
            path.display()
        ));
    }
    let identity = |metadata: &fs::Metadata| {
        (
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mode(),
            metadata.uid(),
            metadata.nlink(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
    };
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options
        .open(path)
        .map_err(|error| format!("open {label} {}: {error}", path.display()))?;
    let opened = file
        .metadata()
        .map_err(|error| format!("fstat {label} {}: {error}", path.display()))?;
    if identity(&opened) != identity(&before) {
        return Err(format!(
            "{label} identity changed during open: {}",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| format!("read {label} {}: {error}", path.display()))?;
    let closed = file
        .metadata()
        .map_err(|error| format!("post-read fstat {label} {}: {error}", path.display()))?;
    let after = fs::symlink_metadata(path)
        .map_err(|error| format!("post-read lstat {label} {}: {error}", path.display()))?;
    if identity(&closed) != identity(&opened) || identity(&after) != identity(&opened) {
        return Err(format!(
            "{label} changed during one-buffer read: {}",
            path.display()
        ));
    }
    for (ancestor, expected) in ancestors {
        let metadata = fs::symlink_metadata(&ancestor)
            .map_err(|error| format!("re-read {label} ancestor {}: {error}", ancestor.display()))?;
        if metadata.file_type().is_symlink()
            || !metadata.is_dir()
            || (
                metadata.dev(),
                metadata.ino(),
                metadata.mode(),
                metadata.uid(),
            ) != expected
        {
            return Err(format!(
                "{label} ancestor identity changed during read: {}",
                ancestor.display()
            ));
        }
    }
    Ok((bytes, before.dev(), before.ino()))
}

#[cfg(not(unix))]
fn stable_owned_readonly_regular_v2(
    path: &Path,
    label: &str,
    _exact_mode: Option<u32>,
) -> std::result::Result<(Vec<u8>, u64, u64), String> {
    Err(format!(
        "{label} requires Unix O_NOFOLLOW/fstat identity checks: {}",
        path.display()
    ))
}

fn write_canonical_custody_json_v1(
    output: &mut Vec<u8>,
    value: &serde_json::Value,
) -> std::result::Result<(), String> {
    match value {
        serde_json::Value::Null => output.extend_from_slice(b"null"),
        serde_json::Value::Bool(true) => output.extend_from_slice(b"true"),
        serde_json::Value::Bool(false) => output.extend_from_slice(b"false"),
        serde_json::Value::Number(number) => {
            if number.as_i64().is_none() && number.as_u64().is_none() {
                return Err(
                    "process custody canonical JSON forbids non-integral numbers".to_string(),
                );
            }
            output.extend_from_slice(number.to_string().as_bytes());
        }
        serde_json::Value::String(string) => {
            output.push(b'"');
            for character in string.chars() {
                match character {
                    '"' => output.extend_from_slice(br#"\""#),
                    '\\' => output.extend_from_slice(br#"\\"#),
                    '\u{08}' => output.extend_from_slice(br#"\b"#),
                    '\u{0c}' => output.extend_from_slice(br#"\f"#),
                    '\n' => output.extend_from_slice(br#"\n"#),
                    '\r' => output.extend_from_slice(br#"\r"#),
                    '\t' => output.extend_from_slice(br#"\t"#),
                    character if character <= '\u{1f}' => {
                        output
                            .extend_from_slice(format!(r#"\u{:04x}"#, character as u32).as_bytes());
                    }
                    character if (' '..='~').contains(&character) => output.push(character as u8),
                    character => {
                        let codepoint = character as u32;
                        if codepoint <= 0xffff {
                            output.extend_from_slice(format!(r#"\u{codepoint:04x}"#).as_bytes());
                        } else {
                            let scalar = codepoint - 0x1_0000;
                            let high = 0xd800 + (scalar >> 10);
                            let low = 0xdc00 + (scalar & 0x3ff);
                            output.extend_from_slice(
                                format!(r#"\u{high:04x}\u{low:04x}"#).as_bytes(),
                            );
                        }
                    }
                }
            }
            output.push(b'"');
        }
        serde_json::Value::Array(values) => {
            output.push(b'[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push(b',');
                }
                write_canonical_custody_json_v1(output, value)?;
            }
            output.push(b']');
        }
        serde_json::Value::Object(object) => {
            output.push(b'{');
            for (index, key) in object
                .keys()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .enumerate()
            {
                if index != 0 {
                    output.push(b',');
                }
                write_canonical_custody_json_v1(
                    output,
                    &serde_json::Value::String(key.to_string()),
                )?;
                output.push(b':');
                write_canonical_custody_json_v1(
                    output,
                    object.get(key).expect("canonical custody key exists"),
                )?;
            }
            output.push(b'}');
        }
    }
    Ok(())
}

fn canonical_custody_json_v1(value: &serde_json::Value) -> std::result::Result<Vec<u8>, String> {
    let mut output = Vec::new();
    write_canonical_custody_json_v1(&mut output, value)?;
    output.push(b'\n');
    Ok(output)
}

fn parse_canonical_custody_json_v1(
    bytes: &[u8],
    label: &str,
) -> std::result::Result<serde_json::Value, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("{label} JSON is invalid: {error}"))?;
    if canonical_custody_json_v1(&value)? != bytes {
        return Err(format!(
            "{label} is not canonical sorted compact JSON with one trailing newline"
        ));
    }
    Ok(value)
}

fn exact_object_keys(value: &serde_json::Value, expected: &[&str]) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
}

fn validate_sha256_uri(value: &str, label: &str) -> std::result::Result<(), String> {
    let digest = value
        .strip_prefix("sha256:")
        .ok_or_else(|| format!("{label} lacks sha256: prefix"))?;
    validate_canonical_sha256_v2(digest, label)
}

#[cfg(unix)]
fn validate_private_directory_v2(
    path: &Path,
    label: &str,
) -> std::result::Result<(u64, u64, u32, u32), String> {
    if !path.is_absolute() || lexical_normalize_path(path) != path {
        return Err(format!(
            "{label} path must be normalized and absolute: {}",
            path.display()
        ));
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("read {label} metadata {}: {error}", path.display()))?;
    if metadata.file_type().is_symlink()
        || !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o7777 != 0o700
    {
        return Err(format!(
            "{label} must be one uid-owned mode-0700 directory: {}",
            path.display()
        ));
    }
    Ok((
        metadata.dev(),
        metadata.ino(),
        metadata.mode(),
        metadata.uid(),
    ))
}

#[cfg(not(unix))]
fn validate_private_directory_v2(
    path: &Path,
    label: &str,
) -> std::result::Result<(u64, u64, u32, u32), String> {
    Err(format!(
        "{label} requires Unix lstat identity checks: {}",
        path.display()
    ))
}

fn require_missing_path(path: &Path, label: &str) -> std::result::Result<(), String> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(format!(
            "{label} must be absent after custody cleanup: {}",
            path.display()
        )),
        Err(error) => Err(format!("inspect {label} {}: {error}", path.display())),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProcessCustodyContainmentScopeV1 {
    SamePosixSession,
}

const PROCESS_CUSTODY_VALIDATOR_CALLERS_V1: &[(&str, &str)] = &[
    (
        "xtask/src/cmd/boundary_policy.rs",
        "fn validate_build_flight_broker_terminal_for_cargo_metadata_v2(",
    ),
    (
        "xtask/src/cmd/autogenesis/development_cycle.rs",
        "fn inspect_terminal_bound_history(",
    ),
];

impl ProcessCustodyContainmentScopeV1 {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::SamePosixSession => "same_posix_session",
        }
    }

    pub(crate) const fn local_acceptance_eligible(self) -> bool {
        match self {
            Self::SamePosixSession => false,
        }
    }
}

fn collect_process_custody_validator_caller_inventory_issues(
    sources: &[(&str, &str)],
) -> Vec<String> {
    let production_storage = sources
        .iter()
        .filter(|(path, _)| !path.ends_with("/tests.rs") && !path.contains("/tests/"))
        .map(|(path, source)| (*path, rust_code_without_cfg_test_items_exact(source)))
        .collect::<Vec<_>>();
    let production_sources = production_storage
        .iter()
        .map(|(path, source)| (*path, source.as_str()))
        .collect::<Vec<_>>();
    let expected_calls = PROCESS_CUSTODY_VALIDATOR_CALLERS_V1
        .iter()
        .map(|(path, _)| ((*path).to_string(), 1usize))
        .collect::<BTreeMap<_, _>>();
    let validator_calls = collect_rust_non_definition_call_inventory(
        &production_sources,
        "validate_process_custody_v1",
    );
    let eligibility_calls = collect_rust_non_definition_call_inventory(
        &production_sources,
        "local_acceptance_eligible",
    );
    let mut issues = Vec::new();
    if validator_calls != expected_calls {
        issues.push(format!(
            "process custody validator repo-wide caller inventory drift: actual={validator_calls:?} expected={expected_calls:?}"
        ));
    }
    if eligibility_calls != expected_calls {
        issues.push(format!(
            "process custody scope-consumer repo-wide caller inventory drift: actual={eligibility_calls:?} expected={expected_calls:?}"
        ));
    }
    for (path, owner) in PROCESS_CUSTODY_VALIDATOR_CALLERS_V1 {
        let Some(source) = production_sources
            .iter()
            .find_map(|(candidate, source)| (*candidate == *path).then_some(*source))
        else {
            issues.push(format!(
                "missing allowlisted process custody validator caller source `{path}`"
            ));
            continue;
        };
        let Some(consumer) = extract_braced_item(source, owner) else {
            issues.push(format!(
                "missing allowlisted process custody validator caller `{owner}` at {path}"
            ));
            continue;
        };
        if rust_non_definition_call_count(consumer, "validate_process_custody_v1") != 1 {
            issues.push(format!(
                "process custody caller `{owner}` at {path} must invoke the canonical validator exactly once"
            ));
        }
        if rust_non_definition_call_count(consumer, "local_acceptance_eligible") != 1 {
            issues.push(format!(
                "process custody caller `{owner}` at {path} must consume the returned scope exactly once"
            ));
        }
    }
    issues
}

fn collect_process_custody_validator_repo_wide_issues() -> Result<Vec<String>> {
    let owned_sources = with_boundary_policy_source_root(|workspace_root| {
        let paths = collect_rs_paths_from_root(workspace_root, "xtask/src")?;
        let mut owned_sources = Vec::with_capacity(paths.len());
        for path in paths {
            let source = fs::read_to_string(workspace_root.join(&path)).with_context(|| {
                format!("read process custody validator inventory source {path}")
            })?;
            owned_sources.push((path, source));
        }
        Ok(owned_sources)
    })?;
    let sources = owned_sources
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect::<Vec<_>>();
    Ok(collect_process_custody_validator_caller_inventory_issues(
        &sources,
    ))
}

fn check_process_custody_validator_caller_inventory(
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) -> Result<()> {
    let issues = collect_process_custody_validator_repo_wide_issues()?;
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "process custody validator repo-wide production caller boundary\n  {}",
            issues.join("\n  ")
        ));
    }
    Ok(())
}

pub(crate) fn validate_process_custody_v1(
    compact: &serde_json::Value,
    owner_root: &Path,
    action_identity: &str,
    lease_epoch: u64,
    owner_nonce: &str,
) -> std::result::Result<ProcessCustodyContainmentScopeV1, String> {
    if !exact_object_keys(compact, &["required", "terminal_path", "terminal_digest"])
        || compact.get("required").and_then(serde_json::Value::as_bool) != Some(true)
    {
        return Err("accepted owner terminal lacks exact process custody authority".to_string());
    }
    let custody_root = owner_root.join("process-custody-v1");
    let terminal_path = custody_root.join("process-custodian-terminal.json");
    let prebound_path = custody_root.join("process-custodian-prebound.json");
    let compact_terminal_path = PathBuf::from(json_string_pointer(compact, "/terminal_path")?);
    let compact_terminal_digest = json_string_pointer(compact, "/terminal_digest")?;
    validate_sha256_uri(compact_terminal_digest, "process custody terminal digest")?;
    // Dispatch by the exact producer path, never by a failed parse. Since the
    // standard-entry switch the canonical bash custodian is absent from the
    // repository, so the bash branch below fails closed for every bash record
    // (plan §6.15: old bash TerminalV2 is preserved, not read).
    if compact_terminal_path == kagiroi_broker::native_recovery::terminal_path(owner_root) {
        return kagiroi_broker::native_recovery::owner::validate_reference(
            owner_root,
            compact_terminal_digest,
            action_identity,
            lease_epoch,
            owner_nonce,
        )
        .map(|_| ProcessCustodyContainmentScopeV1::SamePosixSession)
        .map_err(|error| error.to_string());
    }
    if compact_terminal_path
        == owner_root.join("native-process-supervision-v1/supervision-terminal.json")
    {
        return kagiroi_broker::native_supervision::validate(
            owner_root
                .ancestors()
                .nth(6)
                .ok_or("native supervision repository root missing")?,
            owner_root,
            compact_terminal_digest,
            action_identity,
            lease_epoch,
            owner_nonce,
        )
        .map(|scope| match scope {
            kagiroi_broker::native_supervision::ContainmentScope::SamePosixSession => {
                ProcessCustodyContainmentScopeV1::SamePosixSession
            }
        });
    }
    if compact_terminal_path != terminal_path {
        return Err("process custody terminal is not the exact owner sibling".to_string());
    }
    let custody_root_identity =
        validate_private_directory_v2(&custody_root, "process custody evidence root")?;
    let terminal_bytes =
        stable_protected_regular_v2(&terminal_path, "process custody terminal", true)?;
    if format!("sha256:{}", sha256_bytes(&terminal_bytes)) != compact_terminal_digest {
        return Err("process custody compact digest mismatch".to_string());
    }
    let terminal = parse_canonical_custody_json_v1(&terminal_bytes, "process custody terminal")?;
    if !exact_object_keys(
        &terminal,
        &[
            "schema",
            "contract",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "leader_pid",
            "leader_start_token",
            "session_id",
            "prebound_digest",
            "lease_digest",
            "binding_state",
            "binding_digest",
            "runtime_cleanup_complete",
            "containment_scope",
            "escape_detected",
            "control_peers_drained",
            "control_peer_count",
            "reason",
            "status",
            "cleanup_complete",
            "member_count",
            "lanes",
            "terminal_at",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || terminal.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_process_custodian.terminal.v1")
        || terminal.get("contract").and_then(serde_json::Value::as_str)
            != Some("BuildProcessCustodianV1")
        || terminal
            .get("action_id")
            .and_then(serde_json::Value::as_str)
            != Some(action_identity)
        || terminal
            .get("lease_epoch")
            .and_then(serde_json::Value::as_u64)
            != Some(lease_epoch)
        || terminal
            .get("owner_nonce")
            .and_then(serde_json::Value::as_str)
            != Some(owner_nonce)
        || terminal.get("status").and_then(serde_json::Value::as_str) != Some("terminal_clean")
        || terminal
            .get("cleanup_complete")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || terminal
            .get("runtime_cleanup_complete")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || terminal
            .get("escape_detected")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || terminal
            .get("control_peers_drained")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || !terminal
            .get("control_peer_count")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|count| count <= 1)
        || terminal
            .get("member_count")
            .and_then(serde_json::Value::as_u64)
            != Some(0)
        || terminal
            .get("containment_scope")
            .and_then(serde_json::Value::as_str)
            != Some(ProcessCustodyContainmentScopeV1::SamePosixSession.as_str())
        || terminal
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || terminal
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || !terminal
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|reason| {
                !reason.is_empty()
                    && reason.len() <= 128
                    && reason.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || matches!(byte, b'.' | b'_' | b':' | b'-')
                    })
            })
        || !terminal
            .get("terminal_at")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.is_empty())
    {
        return Err("process custody terminal verdict is not exact clean authority".to_string());
    }
    let leader_pid = terminal
        .get("leader_pid")
        .and_then(serde_json::Value::as_u64)
        .filter(|pid| *pid > 1)
        .ok_or_else(|| "process custody leader pid is invalid".to_string())?;
    if terminal
        .get("session_id")
        .and_then(serde_json::Value::as_u64)
        != Some(leader_pid)
    {
        return Err("process custody terminal session is not leader-owned".to_string());
    }
    for (pointer, label) in [
        ("/leader_start_token", "process custody leader start token"),
        ("/prebound_digest", "process custody prebound digest"),
        ("/lease_digest", "process custody lease digest"),
    ] {
        validate_sha256_uri(json_string_pointer(&terminal, pointer)?, label)?;
    }

    let prebound_bytes =
        stable_protected_regular_v2(&prebound_path, "process custody prebound", true)?;
    let prebound_digest = format!("sha256:{}", sha256_bytes(&prebound_bytes));
    if terminal
        .get("prebound_digest")
        .and_then(serde_json::Value::as_str)
        != Some(prebound_digest.as_str())
    {
        return Err("process custody terminal does not bind the same-buffer prebound".to_string());
    }
    let prebound = parse_canonical_custody_json_v1(&prebound_bytes, "process custody prebound")?;
    if !exact_object_keys(
        &prebound,
        &[
            "schema",
            "contract",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "owner_pid",
            "owner_start_token",
            "helper_path",
            "helper_digest",
            "helper_device",
            "helper_inode",
            "custody_root",
            "runtime_root",
            "paths",
            "created_at",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || prebound.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_process_custodian.prebound.v1")
        || prebound.get("contract").and_then(serde_json::Value::as_str)
            != Some("BuildProcessCustodianV1")
        || prebound
            .get("action_id")
            .and_then(serde_json::Value::as_str)
            != Some(action_identity)
        || prebound
            .get("lease_epoch")
            .and_then(serde_json::Value::as_u64)
            != Some(lease_epoch)
        || prebound
            .get("owner_nonce")
            .and_then(serde_json::Value::as_str)
            != Some(owner_nonce)
        || prebound
            .get("custody_root")
            .and_then(serde_json::Value::as_str)
            != Some(custody_root.to_string_lossy().as_ref())
        || prebound
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || prebound
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || !prebound
            .get("created_at")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.is_empty())
    {
        return Err("process custody prebound contract is invalid".to_string());
    }
    validate_sha256_uri(
        json_string_pointer(&prebound, "/owner_start_token")?,
        "process custody owner start token",
    )?;
    validate_sha256_uri(
        json_string_pointer(&prebound, "/helper_digest")?,
        "process custody helper digest",
    )?;
    if prebound
        .get("owner_pid")
        .and_then(serde_json::Value::as_u64)
        .filter(|pid| *pid > 1)
        .is_none()
    {
        return Err("process custody prebound numeric identity is invalid".to_string());
    }
    let repo_root = owner_root
        .ancestors()
        .nth(6)
        .ok_or_else(|| "process custody owner root cannot derive repository root".to_string())?;
    let canonical_helper = repo_root.join("scripts/kagiroi_build_process_custodian.py");
    let expected_helper = custody_root.join("kagiroi_build_process_custodian.py");
    let helper_path = PathBuf::from(json_string_pointer(&prebound, "/helper_path")?);
    if helper_path != expected_helper {
        return Err("process custody helper path is not the exact custody capsule".to_string());
    }
    let (helper_bytes, helper_device, helper_inode) = stable_owned_readonly_regular_v2(
        &helper_path,
        "process custody helper capsule",
        Some(0o500),
    )?;
    let (canonical_helper_bytes, _, _) = stable_owned_readonly_regular_v2(
        &canonical_helper,
        "canonical process custody helper source",
        None,
    )?;
    if prebound
        .get("helper_digest")
        .and_then(serde_json::Value::as_str)
        != Some(format!("sha256:{}", sha256_bytes(&helper_bytes)).as_str())
        || prebound
            .get("helper_device")
            .and_then(serde_json::Value::as_u64)
            != Some(helper_device)
        || prebound
            .get("helper_inode")
            .and_then(serde_json::Value::as_u64)
            != Some(helper_inode)
        || helper_bytes != canonical_helper_bytes
    {
        return Err("process custody helper capsule/source identity edge is invalid".to_string());
    }
    let runtime_root = PathBuf::from(json_string_pointer(&prebound, "/runtime_root")?);
    let runtime_root_identity =
        validate_private_directory_v2(&runtime_root, "process custody runtime root")?;
    let runtime_dir = runtime_root.join(format!("pc-{}", &owner_nonce[..32]));
    let expected_paths = BTreeMap::from([
        ("prebound", prebound_path.clone()),
        (
            "prebound_stage",
            custody_root.join(".process-custodian-prebound.stage.json"),
        ),
        ("lease", custody_root.join("process-custodian-lease.json")),
        (
            "lease_stage",
            custody_root.join(".process-custodian-lease.stage.json"),
        ),
        (
            "binding",
            custody_root.join("process-custodian-binding.json"),
        ),
        (
            "binding_stage",
            custody_root.join(".process-custodian-binding.stage.json"),
        ),
        ("terminal", terminal_path.clone()),
        (
            "terminal_stage",
            custody_root.join(".process-custodian-terminal.stage.json"),
        ),
        ("ready", custody_root.join("process-custodian-ready.json")),
        (
            "ready_stage",
            custody_root.join(".process-custodian-ready.stage.json"),
        ),
        (
            "lane_remote_ops_authority",
            custody_root.join("process-custodian-lane-remote-ops-authority.json"),
        ),
        (
            "lane_remote_ops_authority_stage",
            custody_root.join(".process-custodian-lane-remote-ops-authority.stage.json"),
        ),
        (
            "lane_singleflight_wrapper",
            custody_root.join("process-custodian-lane-singleflight-wrapper.json"),
        ),
        (
            "lane_singleflight_wrapper_stage",
            custody_root.join(".process-custodian-lane-singleflight-wrapper.stage.json"),
        ),
        ("gate", runtime_dir.join("g")),
        ("control_socket", runtime_dir.join("c")),
        ("control_peer", runtime_dir.join("p")),
        ("control_peer_stage", runtime_dir.join("ps")),
    ]);
    let paths = prebound
        .get("paths")
        .ok_or_else(|| "process custody prebound paths are missing".to_string())?;
    let path_keys = expected_paths.keys().copied().collect::<Vec<_>>();
    if !exact_object_keys(paths, &path_keys)
        || expected_paths.iter().any(|(key, expected)| {
            paths.get(*key).and_then(serde_json::Value::as_str)
                != Some(expected.to_string_lossy().as_ref())
        })
    {
        return Err("process custody prebound path derivation is invalid".to_string());
    }

    let lease_path = expected_paths.get("lease").expect("lease path");
    let lease_bytes = stable_protected_regular_v2(lease_path, "process custody lease", true)?;
    let lease_digest = format!("sha256:{}", sha256_bytes(&lease_bytes));
    if terminal
        .get("lease_digest")
        .and_then(serde_json::Value::as_str)
        != Some(lease_digest.as_str())
    {
        return Err("process custody terminal does not bind the same-buffer lease".to_string());
    }
    let lease = parse_canonical_custody_json_v1(&lease_bytes, "process custody lease")?;
    if !exact_object_keys(
        &lease,
        &[
            "schema",
            "contract",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "owner_pid",
            "owner_start_token",
            "leader_pid",
            "leader_start_token",
            "session_id",
            "process_group_id",
            "helper_digest",
            "prebound_digest",
            "paths",
            "state",
            "created_at",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || lease.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_process_custodian.lease.v1")
        || lease.get("contract").and_then(serde_json::Value::as_str)
            != Some("BuildProcessCustodianV1")
        || lease.get("action_id") != prebound.get("action_id")
        || lease.get("lease_epoch") != prebound.get("lease_epoch")
        || lease.get("owner_nonce") != prebound.get("owner_nonce")
        || lease.get("owner_pid") != prebound.get("owner_pid")
        || lease.get("owner_start_token") != prebound.get("owner_start_token")
        || lease.get("helper_digest") != prebound.get("helper_digest")
        || lease.get("paths") != prebound.get("paths")
        || lease
            .get("prebound_digest")
            .and_then(serde_json::Value::as_str)
            != Some(prebound_digest.as_str())
        || lease.get("state").and_then(serde_json::Value::as_str) != Some("ready_waiting_gate")
        || lease.get("leader_pid").and_then(serde_json::Value::as_u64) != Some(leader_pid)
        || lease.get("leader_start_token") != terminal.get("leader_start_token")
        || lease.get("session_id").and_then(serde_json::Value::as_u64) != Some(leader_pid)
        || lease
            .get("process_group_id")
            .and_then(serde_json::Value::as_u64)
            != Some(leader_pid)
        || lease
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || lease
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || !lease
            .get("created_at")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.is_empty())
    {
        return Err("process custody lease transitive binding is invalid".to_string());
    }

    let binding_path = expected_paths.get("binding").expect("binding path");
    match terminal
        .get("binding_state")
        .and_then(serde_json::Value::as_str)
    {
        Some("absent") => {
            if !terminal
                .get("binding_digest")
                .is_some_and(serde_json::Value::is_null)
            {
                return Err("absent process custody binding carries a digest".to_string());
            }
            require_missing_path(binding_path, "process custody binding")?;
        }
        Some("active" | "published_not_activated") => {
            let binding_bytes =
                stable_protected_regular_v2(binding_path, "process custody binding", true)?;
            let binding_digest = format!("sha256:{}", sha256_bytes(&binding_bytes));
            if terminal
                .get("binding_digest")
                .and_then(serde_json::Value::as_str)
                != Some(binding_digest.as_str())
            {
                return Err("process custody binding digest mismatch".to_string());
            }
            let binding =
                parse_canonical_custody_json_v1(&binding_bytes, "process custody binding")?;
            if !exact_object_keys(
                &binding,
                &[
                    "schema",
                    "contract",
                    "action_id",
                    "lease_epoch",
                    "owner_nonce",
                    "prebound_digest",
                    "lease_digest",
                    "state",
                    "bound_at",
                    "acceptance_eligible",
                    "release_proof",
                ],
            ) || binding.get("schema").and_then(serde_json::Value::as_str)
                != Some("kagiroi.build_process_custodian.binding.v1")
                || binding.get("contract").and_then(serde_json::Value::as_str)
                    != Some("BuildProcessCustodianV1")
                || binding.get("action_id") != prebound.get("action_id")
                || binding.get("lease_epoch") != prebound.get("lease_epoch")
                || binding.get("owner_nonce") != prebound.get("owner_nonce")
                || binding
                    .get("prebound_digest")
                    .and_then(serde_json::Value::as_str)
                    != Some(prebound_digest.as_str())
                || binding
                    .get("lease_digest")
                    .and_then(serde_json::Value::as_str)
                    != Some(lease_digest.as_str())
                || binding.get("state").and_then(serde_json::Value::as_str) != Some("bound")
                || binding
                    .get("acceptance_eligible")
                    .and_then(serde_json::Value::as_bool)
                    != Some(false)
                || binding
                    .get("release_proof")
                    .and_then(serde_json::Value::as_bool)
                    != Some(false)
                || !binding
                    .get("bound_at")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|value| !value.is_empty())
            {
                return Err("process custody binding edge is invalid".to_string());
            }
        }
        _ => return Err("process custody binding state is invalid".to_string()),
    }

    let lanes = terminal
        .get("lanes")
        .and_then(serde_json::Value::as_array)
        .filter(|lanes| lanes.len() <= 2)
        .ok_or_else(|| "process custody terminal lanes are invalid".to_string())?;
    let mut observed_lanes = BTreeSet::new();
    for lane_terminal in lanes {
        if !exact_object_keys(
            lane_terminal,
            &[
                "lane",
                "pid",
                "start_token",
                "session_id",
                "process_group_id",
                "command_digest",
                "executable_digest",
                "lane_lease_digest",
                "exit_code",
                "spawned_at",
            ],
        ) {
            return Err("process custody terminal lane keyset is invalid".to_string());
        }
        let lane = json_string_pointer(lane_terminal, "/lane")?;
        let lane_path_key = match lane {
            "remote_ops_authority" => "lane_remote_ops_authority",
            "singleflight_wrapper" => "lane_singleflight_wrapper",
            _ => return Err("process custody terminal lane identity is invalid".to_string()),
        };
        if !observed_lanes.insert(lane.to_string()) {
            return Err("process custody terminal has duplicate lane authority".to_string());
        }
        let lane_path = expected_paths.get(lane_path_key).expect("lane path");
        let lane_bytes =
            stable_protected_regular_v2(lane_path, "process custody lane lease", true)?;
        let lane_digest = format!("sha256:{}", sha256_bytes(&lane_bytes));
        if lane_terminal
            .get("lane_lease_digest")
            .and_then(serde_json::Value::as_str)
            != Some(lane_digest.as_str())
        {
            return Err("process custody lane digest mismatch".to_string());
        }
        let lane_lease =
            parse_canonical_custody_json_v1(&lane_bytes, "process custody lane lease")?;
        if !exact_object_keys(
            &lane_lease,
            &[
                "schema",
                "contract",
                "action_id",
                "lease_epoch",
                "owner_nonce",
                "lane",
                "leader_pid",
                "leader_start_token",
                "session_id",
                "child_pid",
                "child_start_token",
                "process_group_id",
                "command_digest",
                "executable_digest",
                "state",
                "created_at",
                "acceptance_eligible",
                "release_proof",
            ],
        ) || lane_lease.get("schema").and_then(serde_json::Value::as_str)
            != Some("kagiroi.build_process_custodian.lane_lease.v1")
            || lane_lease
                .get("contract")
                .and_then(serde_json::Value::as_str)
                != Some("BuildProcessCustodianV1")
            || lane_lease.get("action_id") != prebound.get("action_id")
            || lane_lease.get("lease_epoch") != prebound.get("lease_epoch")
            || lane_lease.get("owner_nonce") != prebound.get("owner_nonce")
            || lane_lease.get("lane") != lane_terminal.get("lane")
            || lane_lease.get("leader_pid") != lease.get("leader_pid")
            || lane_lease.get("leader_start_token") != lease.get("leader_start_token")
            || lane_lease.get("session_id") != lease.get("session_id")
            || lane_lease.get("process_group_id") != lane_lease.get("child_pid")
            || lane_lease.get("state").and_then(serde_json::Value::as_str)
                != Some("exec_release_authorized")
            || lane_lease
                .get("acceptance_eligible")
                .and_then(serde_json::Value::as_bool)
                != Some(false)
            || lane_lease
                .get("release_proof")
                .and_then(serde_json::Value::as_bool)
                != Some(false)
            || lane_terminal.get("pid") != lane_lease.get("child_pid")
            || lane_terminal.get("start_token") != lane_lease.get("child_start_token")
            || lane_terminal.get("session_id") != lane_lease.get("session_id")
            || lane_terminal.get("process_group_id") != lane_lease.get("process_group_id")
            || lane_terminal.get("command_digest") != lane_lease.get("command_digest")
            || lane_terminal.get("executable_digest") != lane_lease.get("executable_digest")
            || lane_terminal.get("spawned_at") != lane_lease.get("created_at")
            || !(lane_terminal
                .get("exit_code")
                .is_some_and(serde_json::Value::is_null)
                || lane_terminal
                    .get("exit_code")
                    .and_then(serde_json::Value::as_i64)
                    .is_some())
        {
            return Err("process custody lane transitive edge is invalid".to_string());
        }
        for (value, pointer, label) in [
            (
                lane_terminal,
                "/start_token",
                "process custody terminal lane start token",
            ),
            (
                lane_terminal,
                "/command_digest",
                "process custody terminal lane command digest",
            ),
            (
                lane_terminal,
                "/lane_lease_digest",
                "process custody terminal lane lease digest",
            ),
            (
                &lane_lease,
                "/child_start_token",
                "process custody lane child start token",
            ),
            (
                &lane_lease,
                "/command_digest",
                "process custody lane command digest",
            ),
        ] {
            validate_sha256_uri(json_string_pointer(value, pointer)?, label)?;
        }
        for (value, pointer, label) in [
            (
                lane_terminal,
                "/executable_digest",
                "process custody terminal lane executable digest",
            ),
            (
                &lane_lease,
                "/executable_digest",
                "process custody lane executable digest",
            ),
        ] {
            let digest = json_string_pointer(value, pointer)?;
            if digest != "unavailable" {
                validate_sha256_uri(digest, label)?;
            }
        }
        if lane_lease
            .get("child_pid")
            .and_then(serde_json::Value::as_u64)
            .filter(|pid| *pid > 1)
            .is_none()
            || !lane_lease
                .get("created_at")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|value| !value.is_empty())
        {
            return Err("process custody lane process identity is invalid".to_string());
        }
    }
    for (lane, path_key) in [
        ("remote_ops_authority", "lane_remote_ops_authority"),
        ("singleflight_wrapper", "lane_singleflight_wrapper"),
    ] {
        let path = expected_paths.get(path_key).expect("lane path");
        if observed_lanes.contains(lane) {
            if fs::symlink_metadata(path).is_err() {
                return Err(format!("process custody lane `{lane}` artifact is missing"));
            }
        } else {
            require_missing_path(path, "unobserved process custody lane")?;
        }
    }
    for key in [
        "prebound_stage",
        "lease_stage",
        "binding_stage",
        "terminal_stage",
        "ready_stage",
        "lane_remote_ops_authority_stage",
        "lane_singleflight_wrapper_stage",
    ] {
        require_missing_path(
            expected_paths.get(key).expect("custody stage path"),
            "process custody publication stage",
        )?;
    }
    require_missing_path(&runtime_dir, "process custody runtime directory")?;
    for key in [
        "gate",
        "control_socket",
        "control_peer",
        "control_peer_stage",
    ] {
        require_missing_path(
            expected_paths.get(key).expect("custody runtime path"),
            "process custody runtime artifact",
        )?;
    }
    if validate_private_directory_v2(&custody_root, "process custody evidence root")?
        != custody_root_identity
        || validate_private_directory_v2(&runtime_root, "process custody runtime root")?
            != runtime_root_identity
    {
        return Err(
            "process custody private directory identity changed during validation".to_string(),
        );
    }
    Ok(ProcessCustodyContainmentScopeV1::SamePosixSession)
}

fn build_broker_flight_root_v2(
    repo_root: &Path,
    action_identity: &str,
) -> std::result::Result<PathBuf, String> {
    let output = Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(repo_root)
        .output()
        .map_err(|error| format!("query git common directory for broker evidence: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git common directory query failed with {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let common = std::str::from_utf8(&output.stdout)
        .map_err(|error| format!("git common directory is not UTF-8: {error}"))?
        .trim();
    if common.is_empty() {
        return Err("git common directory query returned an empty path".to_string());
    }
    let common = PathBuf::from(common);
    let common = if common.is_absolute() {
        common
    } else {
        repo_root.join(common)
    };
    Ok(lexical_normalize_path(
        &common
            .join("kagiroi/build-broker/flights")
            .join(action_identity),
    ))
}

#[allow(clippy::too_many_arguments)]
fn validate_cargo_metadata_capture_binding_at_flight_root_v2(
    capture_reference: &serde_json::Value,
    wrapper_reference: &serde_json::Value,
    receipt: &serde_json::Value,
    owner_root: &Path,
    result_path: &Path,
    result_digest: &str,
    publication_path: &Path,
    publication_digest: &str,
    repo_root: &Path,
    action_identity: &str,
    lease_epoch: u64,
    owner_nonce: &str,
    flight_root: &Path,
    canonical_capture_path: &str,
) -> std::result::Result<KernelCargoCapturedPayloadV2, String> {
    let suffix = format!("{lease_epoch}.{owner_nonce}");
    let expected_control_path = flight_root.join(format!(
        "captured-stdout-transaction.{suffix}.terminal.json"
    ));
    let control_path = PathBuf::from(json_string_pointer(capture_reference, "/path")?);
    if control_path != expected_control_path {
        return Err(
            "captured stdout control terminal is not the exact semantic-flight sibling".to_string(),
        );
    }
    let control_digest = json_string_pointer(capture_reference, "/digest")?;
    let transaction_identity = json_string_pointer(capture_reference, "/transaction_identity")?;
    let control_bytes =
        stable_protected_regular_v2(&control_path, "captured stdout control terminal", true)?;
    if format!("sha256:{}", sha256_bytes(&control_bytes)) != control_digest {
        return Err("captured stdout control terminal digest mismatch".to_string());
    }
    let control: serde_json::Value = serde_json::from_slice(&control_bytes)
        .map_err(|error| format!("captured stdout control terminal JSON is invalid: {error}"))?;
    if !exact_object_keys(
        &control,
        &[
            "acceptance_eligible",
            "complete",
            "contract",
            "immutable_payload_byte_len",
            "immutable_payload_digest",
            "immutable_payload_path",
            "journal_path",
            "publication_digest",
            "publication_path",
            "release_proof",
            "result_digest",
            "result_path",
            "schema",
            "state",
            "transaction_digest",
            "transaction_identity",
        ],
    ) || control.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_flight_broker.captured_stdout_terminal_commit.v2")
        || control.get("contract").and_then(serde_json::Value::as_str)
            != Some("BuildFlightBrokerV1.CapturedStdoutTerminalCommitV2")
        || control.get("state").and_then(serde_json::Value::as_str) != Some("committed")
        || control
            .get("transaction_identity")
            .and_then(serde_json::Value::as_str)
            != Some(transaction_identity)
        || control
            .get("result_path")
            .and_then(serde_json::Value::as_str)
            != Some(result_path.to_string_lossy().as_ref())
        || control
            .get("result_digest")
            .and_then(serde_json::Value::as_str)
            != Some(result_digest)
        || control
            .get("publication_path")
            .and_then(serde_json::Value::as_str)
            != Some(publication_path.to_string_lossy().as_ref())
        || control
            .get("publication_digest")
            .and_then(serde_json::Value::as_str)
            != Some(publication_digest)
        || control.get("complete").and_then(serde_json::Value::as_bool) != Some(true)
        || control
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || control
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("captured stdout terminal commit contract is invalid".to_string());
    }
    validate_sha256_uri(
        json_string_pointer(&control, "/transaction_digest")?,
        "captured stdout committed transaction digest",
    )?;
    let expected_journal_path =
        flight_root.join(format!("captured-stdout-transaction.{suffix}.journal.json"));
    if PathBuf::from(json_string_pointer(&control, "/journal_path")?) != expected_journal_path {
        return Err("captured stdout control journal path is not exact".to_string());
    }

    let payload_path = PathBuf::from(json_string_pointer(&control, "/immutable_payload_path")?);
    let expected_payload_path = owner_root.join("captured-stdout.bin");
    if payload_path != expected_payload_path {
        return Err("captured stdout immutable payload is not the exact owner sibling".to_string());
    }
    let payload_digest = json_string_pointer(&control, "/immutable_payload_digest")?.to_string();
    validate_sha256_uri(&payload_digest, "captured stdout immutable payload digest")?;
    let payload_byte_len = control
        .get("immutable_payload_byte_len")
        .and_then(serde_json::Value::as_u64)
        .filter(|length| *length > 0)
        .ok_or_else(|| "captured stdout immutable payload length is invalid".to_string())?;
    let payload =
        stable_protected_regular_v2(&payload_path, "captured stdout immutable payload", true)?;
    if payload.len() as u64 != payload_byte_len
        || format!("sha256:{}", sha256_bytes(&payload)) != payload_digest
    {
        return Err("captured stdout immutable payload bytes do not match terminal".to_string());
    }

    let captured = receipt
        .get("captured_stdout_v1")
        .ok_or_else(|| "BuildFlightBrokerV1 captured stdout receipt is missing".to_string())?;
    if !exact_object_keys(
        captured,
        &[
            "schema",
            "contract",
            "required",
            "path",
            "digest",
            "byte_len",
            "complete",
            "release_proof",
        ],
    ) || captured.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_singleflight.captured_stdout.v1")
        || captured.get("contract").and_then(serde_json::Value::as_str)
            != Some("BuildSingleflightCapturedStdoutV1")
        || captured
            .get("required")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || captured.get("path").and_then(serde_json::Value::as_str)
            != Some(payload_path.to_string_lossy().as_ref())
        || captured.get("digest").and_then(serde_json::Value::as_str)
            != Some(payload_digest.as_str())
        || captured.get("byte_len").and_then(serde_json::Value::as_u64) != Some(payload_byte_len)
        || captured
            .get("complete")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || captured
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("BuildFlightBrokerV1 captured stdout receipt is invalid".to_string());
    }

    let transaction = receipt
        .get("captured_stdout_transaction_v2")
        .ok_or_else(|| "BuildFlightBrokerV1 captured stdout transaction is missing".to_string())?;
    if !exact_object_keys(
        transaction,
        &[
            "acceptance_eligible",
            "canonical_path",
            "complete",
            "contract",
            "immutable_payload_digest",
            "immutable_payload_path",
            "journal_path",
            "old_state",
            "published",
            "quarantine_path",
            "release_proof",
            "required",
            "rollback_anchor_cleanup_complete",
            "rollback_anchor_path",
            "rollback_anchor_retained_until_terminal_commit",
            "rollback_complete",
            "rollback_owner_evidence",
            "schema",
            "stage_path",
            "staged_byte_len",
            "staged_digest",
            "state",
            "terminal_commit_digest",
            "terminal_commit_path",
            "transaction_identity",
        ],
    ) || transaction
        .get("schema")
        .and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_flight_broker.captured_stdout_transaction.v2")
        || transaction
            .get("contract")
            .and_then(serde_json::Value::as_str)
            != Some("BuildFlightBrokerV1.CapturedStdoutTransactionV2")
        || transaction
            .get("required")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || transaction
            .get("canonical_path")
            .and_then(serde_json::Value::as_str)
            != Some(canonical_capture_path)
        || transaction
            .get("immutable_payload_path")
            .and_then(serde_json::Value::as_str)
            != Some(payload_path.to_string_lossy().as_ref())
        || transaction
            .get("immutable_payload_digest")
            .and_then(serde_json::Value::as_str)
            != Some(payload_digest.as_str())
        || transaction
            .get("journal_path")
            .and_then(serde_json::Value::as_str)
            != Some(expected_journal_path.to_string_lossy().as_ref())
        || transaction
            .get("terminal_commit_path")
            .and_then(serde_json::Value::as_str)
            != Some(control_path.to_string_lossy().as_ref())
        || transaction
            .get("terminal_commit_digest")
            .and_then(serde_json::Value::as_str)
            != Some("")
        || transaction
            .get("transaction_identity")
            .and_then(serde_json::Value::as_str)
            != Some(transaction_identity)
        || transaction.get("state").and_then(serde_json::Value::as_str) != Some("commit_ready")
        || transaction
            .get("published")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || transaction
            .get("complete")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || transaction
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || transaction
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || transaction
            .get("staged_digest")
            .and_then(serde_json::Value::as_str)
            != Some(payload_digest.as_str())
        || transaction
            .get("staged_byte_len")
            .and_then(serde_json::Value::as_u64)
            != Some(payload_byte_len)
        || transaction
            .get("rollback_anchor_retained_until_terminal_commit")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || transaction
            .get("rollback_anchor_cleanup_complete")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || transaction
            .get("rollback_complete")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("BuildFlightBrokerV1 captured stdout transaction is invalid".to_string());
    }
    let short_action = &action_identity[..16];
    let short_nonce = &owner_nonce[..16];
    for (field, expected) in [
        (
            "stage_path",
            format!(
                "out/review/boundary-policy-v2/.captured-stdout-stage.{short_action}.{lease_epoch}.{short_nonce}"
            ),
        ),
        (
            "quarantine_path",
            format!(
                "out/review/boundary-policy-v2/.captured-stdout-invalid.{short_action}.{lease_epoch}.{short_nonce}"
            ),
        ),
        (
            "rollback_anchor_path",
            format!(
                "out/review/boundary-policy-v2/.captured-stdout-retired.{short_action}.{lease_epoch}.{short_nonce}"
            ),
        ),
    ] {
        if transaction.get(field).and_then(serde_json::Value::as_str) != Some(expected.as_str()) {
            return Err(format!(
                "BuildFlightBrokerV1 captured stdout transaction `{field}` is not canonical"
            ));
        }
    }

    let wrapper_path = PathBuf::from(json_string_pointer(wrapper_reference, "/terminal_path")?);
    if wrapper_path == flight_root.join(format!("native-cargo-capsule.{suffix}.terminal.json")) {
        // A native producer has no bash wrapper. Select its exact capsule
        // contract explicitly; never retry a failed legacy parser as native.
        let native_terminal = serde_json::json!({
            "action_id": action_identity, "lease_epoch": lease_epoch, "owner_nonce": owner_nonce,
            "source_generation": receipt["source_generation"]["before"],
            "captured_stdout_control_terminal": capture_reference,
            "wrapper_capsule_custody": wrapper_reference,
            "owner_artifacts": {"result_digest":result_digest,"publication_digest":publication_digest},
        });
        let verified = kagiroi_broker::capture::validate_bundle(
            repo_root,
            owner_root,
            flight_root,
            &native_terminal,
            receipt,
        )
        .map_err(|error| format!("native Cargo capture: {error}"))?;
        return Ok(KernelCargoCapturedPayloadV2 {
            path: verified.payload_path,
            digest: verified.payload_digest,
            byte_len: verified.payload_byte_len,
        });
    }
    let expected_wrapper_path =
        flight_root.join(format!("capture-wrapper-capsule.{suffix}.terminal.json"));
    if wrapper_path != expected_wrapper_path {
        return Err(
            "wrapper custody terminal is not the exact semantic-flight sibling".to_string(),
        );
    }
    let wrapper_digest = json_string_pointer(wrapper_reference, "/terminal_digest")?;
    let wrapper_bytes =
        stable_protected_regular_v2(&wrapper_path, "wrapper capsule custody terminal", true)?;
    if format!("sha256:{}", sha256_bytes(&wrapper_bytes)) != wrapper_digest {
        return Err("wrapper capsule custody terminal digest mismatch".to_string());
    }
    let wrapper: serde_json::Value = serde_json::from_slice(&wrapper_bytes)
        .map_err(|error| format!("wrapper capsule custody terminal JSON is invalid: {error}"))?;
    if !exact_object_keys(
        &wrapper,
        &[
            "acceptance_eligible",
            "cleanup_complete",
            "complete",
            "contract",
            "custody_helper_executed_artifact_bytes",
            "direct_exec_disabled",
            "expected_byte_len",
            "expected_digest",
            "materialization_identity_match",
            "materialization_receipt",
            "materialization_receipt_valid",
            "mutation_journal",
            "observed_frontier",
            "original_capsule_identity",
            "original_capsule_path",
            "original_directory_identity",
            "original_directory_path",
            "release_proof",
            "reservation",
            "retained_capsule_identity",
            "retained_capsule_path",
            "retained_directory_identity",
            "retained_directory_path",
            "same_euid_isolation_claimed",
            "schema",
            "state",
        ],
    ) || wrapper.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_flight_broker.wrapper_capsule_terminal.v1")
        || wrapper.get("contract").and_then(serde_json::Value::as_str)
            != Some("BuildFlightBrokerV1.WrapperCapsuleCustodyV1")
        || wrapper.get("state").and_then(serde_json::Value::as_str) != Some("removed")
        || wrapper
            .get("observed_frontier")
            .and_then(serde_json::Value::as_str)
            != Some("final")
        || wrapper.get("complete").and_then(serde_json::Value::as_bool) != Some(true)
        || wrapper
            .get("cleanup_complete")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || wrapper
            .get("direct_exec_disabled")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || wrapper
            .get("custody_helper_executed_artifact_bytes")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || wrapper
            .get("materialization_identity_match")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || wrapper
            .get("materialization_receipt_valid")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || wrapper
            .get("same_euid_isolation_claimed")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || wrapper
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || wrapper
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("wrapper capsule custody terminal contract is invalid".to_string());
    }
    let canonical_wrapper = repo_root.join("scripts/kagiroi_build_singleflight.sh");
    let (canonical_wrapper_bytes, _, _) = stable_owned_readonly_regular_v2(
        &canonical_wrapper,
        "canonical build-singleflight wrapper",
        None,
    )?;
    let expected_wrapper_digest = format!("sha256:{}", sha256_bytes(&canonical_wrapper_bytes));
    if wrapper
        .get("expected_digest")
        .and_then(serde_json::Value::as_str)
        != Some(expected_wrapper_digest.as_str())
        || wrapper
            .get("expected_byte_len")
            .and_then(serde_json::Value::as_u64)
            != Some(canonical_wrapper_bytes.len() as u64)
    {
        return Err("wrapper capsule does not bind the current canonical wrapper".to_string());
    }
    let reservation = wrapper
        .get("reservation")
        .ok_or_else(|| "wrapper capsule reservation is missing".to_string())?;
    if !exact_object_keys(
        reservation,
        &[
            "action_id",
            "flight_root",
            "journal_path",
            "journal_stage_path",
            "lease_epoch",
            "materialization_path",
            "materialization_stage_path",
            "owner_nonce",
            "terminal_path",
            "terminal_stage_path",
        ],
    ) || reservation
        .get("action_id")
        .and_then(serde_json::Value::as_str)
        != Some(action_identity)
        || reservation
            .get("flight_root")
            .and_then(serde_json::Value::as_str)
            != Some(flight_root.to_string_lossy().as_ref())
        || reservation
            .get("lease_epoch")
            .and_then(serde_json::Value::as_u64)
            != Some(lease_epoch)
        || reservation
            .get("owner_nonce")
            .and_then(serde_json::Value::as_str)
            != Some(owner_nonce)
        || reservation
            .get("journal_path")
            .and_then(serde_json::Value::as_str)
            != Some(
                flight_root
                    .join(format!("capture-wrapper-capsule.{suffix}.journal.json"))
                    .to_string_lossy()
                    .as_ref(),
            )
        || reservation
            .get("materialization_path")
            .and_then(serde_json::Value::as_str)
            != Some(
                flight_root
                    .join(format!(
                        "capture-wrapper-capsule.{suffix}.materialization.json"
                    ))
                    .to_string_lossy()
                    .as_ref(),
            )
        || reservation
            .get("terminal_path")
            .and_then(serde_json::Value::as_str)
            != Some(wrapper_path.to_string_lossy().as_ref())
    {
        return Err("wrapper capsule reservation is not exact".to_string());
    }
    let expected_original_directory = flight_root.join(format!("capture-wrapper.{suffix}"));
    if wrapper
        .get("original_directory_path")
        .and_then(serde_json::Value::as_str)
        != Some(expected_original_directory.to_string_lossy().as_ref())
        || wrapper
            .get("original_capsule_path")
            .and_then(serde_json::Value::as_str)
            != Some(
                expected_original_directory
                    .join("kagiroi_build_singleflight.sh")
                    .to_string_lossy()
                    .as_ref(),
            )
        || wrapper
            .get("retained_directory_path")
            .and_then(serde_json::Value::as_str)
            != Some("")
        || wrapper
            .get("retained_capsule_path")
            .and_then(serde_json::Value::as_str)
            != Some("")
    {
        return Err("wrapper capsule terminal path state is inconsistent".to_string());
    }
    for (field, expected_path) in [
        (
            "materialization_receipt",
            flight_root.join(format!(
                "capture-wrapper-capsule.{suffix}.materialization.json"
            )),
        ),
        (
            "mutation_journal",
            flight_root.join(format!("capture-wrapper-capsule.{suffix}.journal.json")),
        ),
    ] {
        let reference = wrapper
            .get(field)
            .ok_or_else(|| format!("wrapper capsule `{field}` reference is missing"))?;
        if !exact_object_keys(reference, &["digest", "path", "required"])
            || reference
                .get("required")
                .and_then(serde_json::Value::as_bool)
                != Some(true)
            || reference.get("path").and_then(serde_json::Value::as_str)
                != Some(expected_path.to_string_lossy().as_ref())
        {
            return Err(format!("wrapper capsule `{field}` reference is invalid"));
        }
        let digest = json_string_pointer(reference, "/digest")?;
        validate_sha256_uri(digest, &format!("wrapper capsule {field} digest"))?;
        let bytes =
            stable_protected_regular_v2(&expected_path, &format!("wrapper capsule {field}"), true)?;
        if format!("sha256:{}", sha256_bytes(&bytes)) != digest {
            return Err(format!("wrapper capsule `{field}` digest mismatch"));
        }
    }

    Ok(KernelCargoCapturedPayloadV2 {
        path: payload_path,
        digest: payload_digest,
        byte_len: payload_byte_len,
    })
}

fn validate_build_flight_broker_terminal_for_cargo_metadata_v2(
    terminal_bytes: &[u8],
    terminal_path: &Path,
    repo_root: &Path,
    child_evidence_from_log: Option<&Path>,
    capture_contract: &CargoMetadataCaptureContractV2,
) -> std::result::Result<KernelCargoBrokerBindingV2, String> {
    let terminal: serde_json::Value = serde_json::from_slice(terminal_bytes)
        .map_err(|error| format!("BuildFlightBrokerTerminalV2 JSON is invalid: {error}"))?;
    let terminal_keys = [
        "schema",
        "contract",
        "role",
        "action_id",
        "source_generation",
        "lease_epoch",
        "owner_nonce",
        "owner_artifacts",
        "adopted_owner_terminal",
        "diagnostics",
        "snapshot_manifest",
        "captured_stdout_control_terminal",
        "wrapper_capsule_custody",
        "process_custody",
        "verdict",
        "complete",
        "acceptance_eligible",
        "release_proof",
    ];
    if !exact_object_keys(&terminal, &terminal_keys)
        || terminal.get("schema").and_then(serde_json::Value::as_str)
            != Some("kagiroi.build_flight_broker.terminal.v2")
        || terminal.get("contract").and_then(serde_json::Value::as_str)
            != Some("BuildFlightBrokerTerminalV2")
        || terminal.get("role").and_then(serde_json::Value::as_str) != Some("owner")
        || terminal
            .get("complete")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || terminal
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || terminal
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("BuildFlightBrokerTerminalV2 top-level authority is invalid".to_string());
    }
    let action_identity = json_string_pointer(&terminal, "/action_id")?;
    let source_generation = json_string_pointer(&terminal, "/source_generation")?;
    validate_canonical_sha256_v2(action_identity, "broker terminal action identity")?;
    validate_canonical_sha256_v2(source_generation, "broker terminal source generation")?;
    let lease_epoch = terminal
        .get("lease_epoch")
        .and_then(serde_json::Value::as_u64)
        .filter(|epoch| *epoch > 0)
        .ok_or_else(|| "accepted owner terminal lacks a positive lease epoch".to_string())?;
    let owner_nonce = json_string_pointer(&terminal, "/owner_nonce")?;
    validate_canonical_sha256_v2(owner_nonce, "broker terminal owner nonce")?;
    let owner_root = terminal_path
        .parent()
        .ok_or_else(|| "broker terminal lacks an owner directory".to_string())?;
    let broker_root =
        lexical_normalize_path(&repo_root.join("out/run/build-broker/owner-artifacts-v2"));
    let relative = terminal_path.strip_prefix(&broker_root).map_err(|_| {
        "BuildFlightBrokerTerminalV2 path escaped canonical owner artifact root".to_string()
    })?;
    let components = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    if components
        != [
            action_identity.to_string(),
            format!("{lease_epoch}.{owner_nonce}"),
            "terminal.json".to_string(),
        ]
    {
        return Err(
            "BuildFlightBrokerTerminalV2 path does not bind action/lease/owner".to_string(),
        );
    }
    let process_custody_scope = validate_process_custody_v1(
        terminal
            .get("process_custody")
            .ok_or_else(|| "BuildFlightBrokerTerminalV2 process custody is missing".to_string())?,
        owner_root,
        action_identity,
        lease_epoch,
        owner_nonce,
    )?;
    if terminal["process_custody"]["terminal_path"]
        == owner_root
            .join("native-process-supervision-v1/supervision-terminal.json")
            .to_string_lossy()
            .as_ref()
    {
        kagiroi_broker::native_launch::validate_owner_publications(owner_root, &terminal)
            .map_err(|error| error.to_string())?;
    }
    let verdict = terminal
        .get("verdict")
        .ok_or_else(|| "BuildFlightBrokerTerminalV2 verdict is missing".to_string())?;
    if !exact_object_keys(
        verdict,
        &[
            "status",
            "blocked",
            "blocking_reason",
            "exit_code",
            "acceptance_eligible",
        ],
    ) || verdict.get("status").and_then(serde_json::Value::as_str) != Some("done")
        || verdict.get("blocked").and_then(serde_json::Value::as_bool) != Some(false)
        || verdict
            .get("blocking_reason")
            .and_then(serde_json::Value::as_str)
            != Some("not_applicable")
        || verdict.get("exit_code").and_then(serde_json::Value::as_i64) != Some(0)
        || verdict
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("BuildFlightBrokerTerminalV2 successful verdict is inconsistent".to_string());
    }
    let owner_artifacts = terminal
        .get("owner_artifacts")
        .ok_or_else(|| "BuildFlightBrokerTerminalV2 owner artifacts are missing".to_string())?;
    if !exact_object_keys(
        owner_artifacts,
        &[
            "required",
            "result_path",
            "result_digest",
            "publication_path",
            "publication_digest",
        ],
    ) || owner_artifacts
        .get("required")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err("BuildFlightBrokerTerminalV2 owner artifact binding is invalid".to_string());
    }
    let result_path = PathBuf::from(json_string_pointer(owner_artifacts, "/result_path")?);
    let publication_path =
        PathBuf::from(json_string_pointer(owner_artifacts, "/publication_path")?);
    if result_path != owner_root.join("result.json")
        || publication_path != owner_root.join("publication.json")
    {
        return Err(
            "BuildFlightBrokerTerminalV2 owner artifact paths are not exact siblings".to_string(),
        );
    }
    let result_digest = json_string_pointer(owner_artifacts, "/result_digest")?;
    let publication_digest = json_string_pointer(owner_artifacts, "/publication_digest")?;
    validate_sha256_uri(result_digest, "broker provisional result digest")?;
    validate_sha256_uri(publication_digest, "broker provisional publication digest")?;
    let result_bytes =
        stable_protected_regular_v2(&result_path, "broker provisional result", true)?;
    let publication_bytes =
        stable_protected_regular_v2(&publication_path, "broker provisional publication", true)?;
    if format!("sha256:{}", sha256_bytes(&result_bytes)) != result_digest
        || format!("sha256:{}", sha256_bytes(&publication_bytes)) != publication_digest
    {
        return Err("BuildFlightBrokerTerminalV2 owner artifact digest mismatch".to_string());
    }
    for (label, field) in [
        ("adopted owner terminal", "adopted_owner_terminal"),
        ("snapshot manifest", "snapshot_manifest"),
    ] {
        let value = terminal
            .get(field)
            .ok_or_else(|| format!("BuildFlightBrokerTerminalV2 {label} is missing"))?;
        if !exact_object_keys(value, &["required", "path", "digest"])
            || value.get("required").and_then(serde_json::Value::as_bool) != Some(false)
            || value.get("path").and_then(serde_json::Value::as_str) != Some("")
            || value.get("digest").and_then(serde_json::Value::as_str) != Some("")
        {
            return Err(format!(
                "cargo metadata BuildFlightBrokerTerminalV2 has unexpected {label} authority"
            ));
        }
    }
    let capture_reference = terminal
        .get("captured_stdout_control_terminal")
        .ok_or_else(|| {
            "BuildFlightBrokerTerminalV2 captured stdout control terminal is missing".to_string()
        })?;
    if !exact_object_keys(
        capture_reference,
        &["required", "path", "digest", "transaction_identity"],
    ) {
        return Err(
            "cargo metadata BuildFlightBrokerTerminalV2 capture reference keyset drifted"
                .to_string(),
        );
    }
    let capture_required = capture_reference
        .get("required")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| {
            "cargo metadata BuildFlightBrokerTerminalV2 capture requirement is invalid".to_string()
        })?;
    if !capture_required {
        if capture_reference
            .get("path")
            .and_then(serde_json::Value::as_str)
            != Some("")
            || capture_reference
                .get("digest")
                .and_then(serde_json::Value::as_str)
                != Some("")
            || capture_reference
                .get("transaction_identity")
                .and_then(serde_json::Value::as_str)
                != Some("")
        {
            return Err("inactive cargo metadata capture reference must be empty".to_string());
        }
    } else {
        validate_sha256_uri(
            json_string_pointer(capture_reference, "/digest")?,
            "captured stdout control terminal digest",
        )?;
        validate_sha256_uri(
            json_string_pointer(capture_reference, "/transaction_identity")?,
            "captured stdout transaction identity",
        )?;
    }
    let wrapper_custody = terminal.get("wrapper_capsule_custody").ok_or_else(|| {
        "BuildFlightBrokerTerminalV2 wrapper capsule custody is missing".to_string()
    })?;
    if !exact_object_keys(
        wrapper_custody,
        &["required", "terminal_path", "terminal_digest"],
    ) || wrapper_custody
        .get("required")
        .and_then(serde_json::Value::as_bool)
        != Some(capture_required)
    {
        return Err("cargo metadata capture and wrapper custody requirements disagree".to_string());
    }
    if !capture_required {
        if wrapper_custody
            .get("terminal_path")
            .and_then(serde_json::Value::as_str)
            != Some("")
            || wrapper_custody
                .get("terminal_digest")
                .and_then(serde_json::Value::as_str)
                != Some("")
        {
            return Err("inactive cargo metadata wrapper custody must be empty".to_string());
        }
    } else {
        validate_sha256_uri(
            json_string_pointer(wrapper_custody, "/terminal_digest")?,
            "wrapper capsule custody terminal digest",
        )?;
    }
    let diagnostics = terminal
        .get("diagnostics")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "BuildFlightBrokerTerminalV2 diagnostics are missing".to_string())?;
    if diagnostics.len() != 1 {
        return Err(
            "cargo metadata native terminal must carry one diagnostic-only execution edge"
                .to_string(),
        );
    }
    let native_reference = &diagnostics[0];
    if !exact_object_keys(
        native_reference,
        &["path", "digest", "acceptance_eligible", "release_proof"],
    ) || native_reference
        .get("acceptance_eligible")
        .and_then(serde_json::Value::as_bool)
        != Some(false)
        || native_reference
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("native execution diagnostic reference is authoritative".to_string());
    }
    let native_path = PathBuf::from(json_string_pointer(native_reference, "/path")?);
    let expected_native_path = owner_root.join("native-same-posix-session-diagnostic.json");
    if native_path != expected_native_path {
        return Err("native execution diagnostic is not the exact owner sibling".to_string());
    }
    let native_digest = json_string_pointer(native_reference, "/digest")?;
    validate_sha256_uri(native_digest, "native execution diagnostic digest")?;
    let native_bytes =
        stable_protected_regular_v2(&native_path, "native execution diagnostic", true)?;
    if format!("sha256:{}", sha256_bytes(&native_bytes)) != native_digest {
        return Err("native execution diagnostic digest mismatch".to_string());
    }
    let native: serde_json::Value = serde_json::from_slice(&native_bytes)
        .map_err(|error| format!("native execution diagnostic JSON is invalid: {error}"))?;
    let platform = native
        .get("platform")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "native execution diagnostic platform is missing".to_string())?;
    let expected_replacement = match platform {
        "macos" => "MacVzExecutionDomainV1",
        "linux" => "LinuxCgroupExecutionDomainV1",
        _ => return Err("native execution diagnostic platform is unsupported".to_string()),
    };
    let process_custody = terminal
        .get("process_custody")
        .ok_or_else(|| "BuildFlightBrokerTerminalV2 process custody is missing".to_string())?;
    if !exact_object_keys(
        &native,
        &[
            "schema",
            "contract",
            "role",
            "platform",
            "execution_backend",
            "containment_scope",
            "execution_class",
            "descendant_lifetime_complete",
            "escape_observation_complete",
            "non_eligibility_reason",
            "current_caller",
            "replacement_contract",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "process_custody_terminal_path",
            "process_custody_terminal_digest",
            "complete",
            "acceptance_eligible",
            "local_acceptance_eligible",
            "governed_conversion_input_eligible",
            "release_proof",
        ],
    ) || native.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_flight_broker.native_execution_diagnostic.v1")
        || native.get("contract").and_then(serde_json::Value::as_str)
            != Some("NativeSamePosixSessionDiagnosticV1")
        || native.get("role").and_then(serde_json::Value::as_str) != Some("diagnostic_fallback")
        || native
            .get("execution_backend")
            .and_then(serde_json::Value::as_str)
            != Some("native_same_posix_session")
        || native
            .get("containment_scope")
            .and_then(serde_json::Value::as_str)
            != Some("same_posix_session")
        || native
            .get("execution_class")
            .and_then(serde_json::Value::as_str)
            != Some("authority-free-local-diagnostic")
        || native
            .get("descendant_lifetime_complete")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || native
            .get("escape_observation_complete")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || native
            .get("non_eligibility_reason")
            .and_then(serde_json::Value::as_str)
            != Some("native_same_posix_session_not_os_containment")
        || native
            .get("current_caller")
            .and_then(serde_json::Value::as_str)
            != Some("BuildFlightBrokerV1.BuildSingleflightV1")
        || native
            .get("replacement_contract")
            .and_then(serde_json::Value::as_str)
            != Some(expected_replacement)
        || native.get("action_id").and_then(serde_json::Value::as_str) != Some(action_identity)
        || native
            .get("lease_epoch")
            .and_then(serde_json::Value::as_u64)
            != Some(lease_epoch)
        || native
            .get("owner_nonce")
            .and_then(serde_json::Value::as_str)
            != Some(owner_nonce)
        || native.get("process_custody_terminal_path") != process_custody.get("terminal_path")
        || native.get("process_custody_terminal_digest") != process_custody.get("terminal_digest")
        || native.get("complete").and_then(serde_json::Value::as_bool) != Some(true)
        || native
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || native
            .get("local_acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || native
            .get("governed_conversion_input_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || native
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("native execution diagnostic contract is invalid".to_string());
    }
    let receipt: serde_json::Value = serde_json::from_slice(&result_bytes).map_err(|error| {
        format!("BuildFlightBrokerV1 provisional result JSON is invalid: {error}")
    })?;
    // One owner-result contract with the broker's closed-owner readers: the
    // rendered receipt plus the frozen host-admission requirement record.
    if !exact_object_keys(&receipt, kagiroi_broker::devcycle::history::RESULT_KEYS)
        || !kagiroi_broker::host_admission::requirement_record_shape_valid(
            &receipt[kagiroi_broker::host_admission::REQUIREMENT_KEY],
        )
    {
        return Err("BuildFlightBrokerV1 provisional result keyset drifted".to_string());
    }
    let feedback_observation = receipt
        .get("feedback_only_broker_observation")
        .ok_or_else(|| "BuildFlightBrokerV1 feedback-only observation is missing".to_string())?;
    if !exact_object_keys(
        feedback_observation,
        &["required", "accepted", "path", "digest"],
    ) || feedback_observation
        .get("required")
        .and_then(serde_json::Value::as_bool)
        != Some(false)
        || feedback_observation
            .get("accepted")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || feedback_observation
            .get("path")
            .and_then(serde_json::Value::as_str)
            != Some("")
        || feedback_observation
            .get("digest")
            .and_then(serde_json::Value::as_str)
            != Some("")
    {
        return Err(
            "cargo metadata must not consume a feedback-only broker observation".to_string(),
        );
    }
    let exact_string = |pointer: &str, expected: &str| -> std::result::Result<(), String> {
        let actual = json_string_pointer(&receipt, pointer)?;
        if actual != expected {
            return Err(format!(
                "BuildFlightBrokerV1 provisional result `{pointer}` drifted: expected={expected} actual={actual}"
            ));
        }
        Ok(())
    };
    exact_string("/schema", "kagiroi.build_flight_broker.v1")?;
    exact_string("/contract", "BuildFlightBrokerV1")?;
    exact_string("/status", "done")?;
    exact_string("/blocking_reason", "not_applicable")?;
    exact_string("/execution/role", "owner")?;
    exact_string(
        "/action_identity/execution_class",
        "authority-free-local-diagnostic",
    )?;
    exact_string(
        "/request_metadata/execution_class",
        "authority-free-local-diagnostic",
    )?;
    if receipt.get("blocked").and_then(serde_json::Value::as_bool) != Some(false)
        || receipt
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || receipt
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || receipt
            .get("publication_complete")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || receipt
            .pointer("/execution/exit_code")
            .and_then(serde_json::Value::as_i64)
            != Some(0)
        || receipt
            .pointer("/execution/wrapper_exit_code")
            .and_then(serde_json::Value::as_i64)
            != Some(0)
        || receipt
            .pointer("/command_redaction_v1/applied")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || receipt
            .pointer("/action_identity/execution_class_in_identity")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || receipt
            .pointer("/request_metadata/execution_class_in_action_identity")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
    {
        return Err(
            "BuildFlightBrokerV1 cargo metadata provisional result is not an exact successful, non-authoritative owner execution"
                .to_string(),
        );
    }
    let result_lease = receipt
        .get("lease")
        .ok_or_else(|| "BuildFlightBrokerV1 provisional result lease is missing".to_string())?;
    let result_owner_terminal = receipt.get("owner_terminal").ok_or_else(|| {
        "BuildFlightBrokerV1 provisional result owner_terminal is missing".to_string()
    })?;
    let source_contract = receipt.get("source_generation").ok_or_else(|| {
        "BuildFlightBrokerV1 provisional result source_generation is missing".to_string()
    })?;
    let transition = receipt.get("authorized_source_transition").ok_or_else(|| {
        "BuildFlightBrokerV1 provisional result authorized transition is missing".to_string()
    })?;
    if !exact_object_keys(
        result_lease,
        &["epoch", "owner_pid", "owner_nonce", "fenced"],
    ) || result_lease
        .get("epoch")
        .and_then(serde_json::Value::as_u64)
        != Some(lease_epoch)
        || result_lease
            .get("owner_nonce")
            .and_then(serde_json::Value::as_str)
            != Some(owner_nonce)
        || result_lease
            .get("fenced")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || !exact_object_keys(
            result_owner_terminal,
            &["path", "digest", "adoption_snapshot_digest"],
        )
        || result_owner_terminal
            .get("path")
            .and_then(serde_json::Value::as_str)
            != Some("")
        || result_owner_terminal
            .get("digest")
            .and_then(serde_json::Value::as_str)
            != Some("")
        || result_owner_terminal
            .get("adoption_snapshot_digest")
            .and_then(serde_json::Value::as_str)
            != Some("")
        || !exact_object_keys(
            source_contract,
            &[
                "algorithm",
                "before",
                "after",
                "unchanged",
                "stable",
                "continuity_accepted",
            ],
        )
        || source_contract
            .get("algorithm")
            .and_then(serde_json::Value::as_str)
            != Some("sha256")
        || !exact_object_keys(
            transition,
            &["accepted", "contract", "receipt_path", "receipt_digest"],
        )
        || transition
            .get("accepted")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || transition
            .get("contract")
            .and_then(serde_json::Value::as_str)
            != Some("not_applicable")
        || transition
            .get("receipt_path")
            .and_then(serde_json::Value::as_str)
            != Some("")
        || transition
            .get("receipt_digest")
            .and_then(serde_json::Value::as_str)
            != Some("")
    {
        return Err(
            "BuildFlightBrokerV1 provisional result terminal identity binding is invalid"
                .to_string(),
        );
    }
    let command = receipt
        .get("command")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "BuildFlightBrokerV1 provisional result command is missing".to_string())?;
    let actual_command = command
        .iter()
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| "BuildFlightBrokerV1 command contains a non-string".to_string())
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if actual_command.as_slice() != capture_contract.command {
        return Err(format!(
            "BuildFlightBrokerV1 cargo metadata command is not canonical: {actual_command:?}"
        ));
    }
    let scope_digest = json_string_pointer(&receipt, "/request_metadata/scope_digest")?;
    let expected_scope_digest = sha256_bytes(capture_contract.scope.as_bytes());
    if scope_digest != expected_scope_digest {
        return Err(format!(
            "BuildFlightBrokerV1 cargo metadata scope is not canonical: expected={expected_scope_digest} actual={scope_digest}"
        ));
    }
    if receipt
        .pointer("/request_metadata/semantic_env/valid")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err("BuildFlightBrokerV1 semantic environment is not valid".to_string());
    }
    let source_before = json_string_pointer(&receipt, "/source_generation/before")?;
    let source_after = json_string_pointer(&receipt, "/source_generation/after")?;
    validate_canonical_sha256_v2(source_before, "broker source generation")?;
    if source_before != source_after
        || source_before != source_generation
        || receipt
            .pointer("/source_generation/unchanged")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || receipt
            .pointer("/source_generation/stable")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || receipt
            .pointer("/source_generation/continuity_accepted")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
    {
        return Err(
            "BuildFlightBrokerV1 source generation changed during cargo metadata".to_string(),
        );
    }
    let result_action_identity = json_string_pointer(&receipt, "/action_identity/digest")?;
    let invocation_identity = json_string_pointer(&receipt, "/action_identity/invocation_digest")?;
    let worktree_identity =
        json_string_pointer(&receipt, "/action_identity/worktree_identity_digest")?;
    for (value, label) in [
        (result_action_identity, "broker action identity"),
        (invocation_identity, "broker invocation identity"),
        (worktree_identity, "broker worktree identity"),
    ] {
        validate_canonical_sha256_v2(value, label)?;
    }
    if result_action_identity != action_identity {
        return Err(
            "BuildFlightBrokerTerminalV2 action does not bind provisional result".to_string(),
        );
    }
    let mut expected_worktree_seed = b"BuildFlightBrokerV1.worktree\0".to_vec();
    expected_worktree_seed.extend_from_slice(normalize_path(repo_root).as_bytes());
    expected_worktree_seed.push(0);
    let expected_worktree_identity = sha256_bytes(&expected_worktree_seed);
    if worktree_identity != expected_worktree_identity {
        return Err(format!(
            "BuildFlightBrokerV1 provisional result cwd/worktree identity mismatch: expected={expected_worktree_identity} actual={worktree_identity}"
        ));
    }
    let child_verified = receipt
        .pointer("/child_receipt/verified")
        .and_then(serde_json::Value::as_bool);
    if child_verified != Some(true) {
        return Err("BuildFlightBrokerV1 child receipt is not verified".to_string());
    }
    let child_path = PathBuf::from(json_string_pointer(&receipt, "/child_receipt/path")?);
    let child_digest = json_string_pointer(&receipt, "/child_receipt/digest")?;
    validate_canonical_sha256_v2(child_digest, "build-singleflight child receipt digest")?;
    let child_root = lexical_normalize_path(&repo_root.join("out/run/build-singleflight"));
    let child_path = lexical_normalize_path(&child_path);
    if !child_path.is_absolute() || !child_path.starts_with(&child_root) {
        return Err(format!(
            "BuildFlightBrokerV1 child receipt escapes canonical root: {}",
            child_path.display()
        ));
    }
    if child_evidence_from_log.is_some_and(|logged| lexical_normalize_path(logged) != child_path) {
        return Err(
            "broker log child evidence does not match the terminal-bound result".to_string(),
        );
    }
    let child_bytes =
        stable_protected_regular_v2(&child_path, "build-singleflight receipt", false)?;
    if sha256_bytes(&child_bytes) != child_digest {
        return Err("BuildFlightBrokerV1 child receipt digest mismatch".to_string());
    }
    let child: serde_json::Value = serde_json::from_slice(&child_bytes)
        .map_err(|error| format!("build-singleflight child receipt JSON is invalid: {error}"))?;
    if child.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_singleflight.v1")
        || child.get("status").and_then(serde_json::Value::as_str) != Some("done")
        || child.get("blocked").and_then(serde_json::Value::as_bool) != Some(false)
        || child
            .get("blocking_reason")
            .and_then(serde_json::Value::as_str)
            != Some("not_applicable")
        || child
            .pointer("/execution_v1/wrapped_command_exit_code")
            .and_then(serde_json::Value::as_i64)
            != Some(0)
        || child.get("timed_out").and_then(serde_json::Value::as_bool) != Some(false)
        || child
            .pointer("/command_redaction_v1/applied")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || child.get("command") != receipt.get("command")
    {
        return Err("build-singleflight child receipt does not bind the exact successful cargo metadata command".to_string());
    }
    let publication: serde_json::Value = serde_json::from_slice(&publication_bytes)
        .map_err(|error| format!("BuildFlightBrokerPublicationV2 JSON is invalid: {error}"))?;
    if !exact_object_keys(
        &publication,
        &[
            "schema",
            "contract",
            "role",
            "action_id",
            "source_generation",
            "authorized_transition_contract",
            "authorized_transition_digest",
            "lease_epoch",
            "owner_nonce",
            "result_path",
            "result_digest",
            "snapshot_required",
            "snapshot_manifest_path",
            "snapshot_manifest_digest",
            "terminal_path",
            "complete",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || publication
        .get("schema")
        .and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_flight_broker.publication.v2")
        || publication
            .get("contract")
            .and_then(serde_json::Value::as_str)
            != Some("BuildFlightBrokerPublicationV2")
        || publication.get("role").and_then(serde_json::Value::as_str) != Some("provisional")
        || publication
            .get("action_id")
            .and_then(serde_json::Value::as_str)
            != Some(action_identity)
        || publication
            .get("source_generation")
            .and_then(serde_json::Value::as_str)
            != Some(source_generation)
        || publication
            .get("authorized_transition_contract")
            .and_then(serde_json::Value::as_str)
            != transition
                .get("contract")
                .and_then(serde_json::Value::as_str)
        || publication
            .get("authorized_transition_digest")
            .and_then(serde_json::Value::as_str)
            != transition
                .get("receipt_digest")
                .and_then(serde_json::Value::as_str)
        || publication
            .get("lease_epoch")
            .and_then(serde_json::Value::as_u64)
            != Some(lease_epoch)
        || publication
            .get("owner_nonce")
            .and_then(serde_json::Value::as_str)
            != Some(owner_nonce)
        || publication
            .get("result_path")
            .and_then(serde_json::Value::as_str)
            != Some(result_path.to_string_lossy().as_ref())
        || publication
            .get("result_digest")
            .and_then(serde_json::Value::as_str)
            != Some(result_digest)
        || publication
            .get("snapshot_required")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || publication
            .get("snapshot_manifest_path")
            .and_then(serde_json::Value::as_str)
            != Some("")
        || publication
            .get("snapshot_manifest_digest")
            .and_then(serde_json::Value::as_str)
            != Some("")
        || publication
            .get("terminal_path")
            .and_then(serde_json::Value::as_str)
            != Some(terminal_path.to_string_lossy().as_ref())
        || publication
            .get("complete")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || publication
            .get("acceptance_eligible")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || publication
            .get("release_proof")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("BuildFlightBrokerPublicationV2 provisional binding is invalid".to_string());
    }
    let local_acceptance_eligible = process_custody_scope.local_acceptance_eligible();
    if !capture_required {
        return Err(
            "BuildFlightBrokerTerminalV2 same_posix_session custody is diagnostic-only and cannot authorize cargo metadata"
                .to_string(),
        );
    }
    if local_acceptance_eligible {
        return Err(
            "cargo metadata capture must remain diagnostic-only and non-acceptance".to_string(),
        );
    }
    let flight_root = build_broker_flight_root_v2(repo_root, action_identity)?;
    let captured = validate_cargo_metadata_capture_binding_at_flight_root_v2(
        capture_reference,
        wrapper_custody,
        &receipt,
        owner_root,
        &result_path,
        result_digest,
        &publication_path,
        publication_digest,
        repo_root,
        action_identity,
        lease_epoch,
        owner_nonce,
        &flight_root,
        capture_contract.capture_path,
    )?;
    Ok(KernelCargoBrokerBindingV2 {
        broker_log_artifact_digest: String::new(),
        broker_terminal_artifact_digest: sha256_bytes(terminal_bytes),
        source_generation: source_before.to_string(),
        action_identity: action_identity.to_string(),
        invocation_identity: invocation_identity.to_string(),
        worktree_identity: worktree_identity.to_string(),
        immutable_payload_path: captured.path,
        immutable_payload_digest: captured.digest,
        immutable_payload_byte_len: captured.byte_len,
        acceptance_eligible: false,
        release_proof: false,
    })
}

fn current_build_flight_broker_source_generation_v2(
    repo_root: &Path,
) -> std::result::Result<String, String> {
    let broker = repo_root.join("out/broker/bin/kagiroi-broker");
    let output = Command::new(&broker)
        .arg("--print-source-generation")
        .current_dir(repo_root)
        .output()
        .map_err(|error| {
            format!(
                "run canonical BuildFlightBrokerV1 source-generation probe {}: {error}",
                broker.display()
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "canonical BuildFlightBrokerV1 source-generation probe failed with {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("canonical source-generation JSON is invalid: {error}"))?;
    if value.get("schema").and_then(serde_json::Value::as_str)
        != Some("kagiroi.build_source_generation.v1")
        || value.get("algorithm").and_then(serde_json::Value::as_str) != Some("sha256")
    {
        return Err("canonical source-generation probe schema/algorithm drifted".to_string());
    }
    let digest = value
        .get("digest")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| value.strip_prefix("sha256:"))
        .ok_or_else(|| "canonical source-generation digest is missing".to_string())?;
    validate_canonical_sha256_v2(digest, "canonical source generation")?;
    Ok(digest.to_string())
}

fn read_kernel_cargo_metadata_broker_log_v2(
    repo_root: &Path,
    probes: &dyn BoundaryPolicyProbesV1,
) -> Result<Option<KernelCargoMetadataArtifactV2>> {
    let path = repo_root.join(KERNEL_CARGO_METADATA_BROKER_LOG_PATH_V2);
    let broker_log = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "read canonical cargo metadata broker log {}",
                    path.display()
                )
            });
        }
    };
    let (terminal_path, child_path, adopted_terminal_digest) =
        broker_terminal_path_from_log_v2(&broker_log, repo_root)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("bind canonical broker evidence in {}", path.display()))?;
    let terminal_bytes =
        stable_protected_regular_v2(&terminal_path, "BuildFlightBrokerTerminalV2", true)
            .map_err(anyhow::Error::msg)?;
    if adopted_terminal_digest
        .is_some_and(|digest| format!("sha256:{}", sha256_bytes(&terminal_bytes)) != digest)
    {
        bail!("canonical broker replay owner terminal changed after joiner receipt validation");
    }
    let mut binding = validate_build_flight_broker_terminal_for_cargo_metadata_v2(
        &terminal_bytes,
        &terminal_path,
        repo_root,
        child_path.as_deref(),
        &KERNEL_CARGO_METADATA_CAPTURE_CONTRACT_V2,
    )
    .map_err(anyhow::Error::msg)?;
    let current_source_generation = probes.source_generation(repo_root)?;
    if binding.source_generation != current_source_generation {
        bail!(
            "canonical cargo metadata broker terminal is stale for the current source generation: terminal={} current={current_source_generation}",
            binding.source_generation
        );
    }
    binding.broker_log_artifact_digest = sha256_bytes(&broker_log);
    if binding.acceptance_eligible || binding.release_proof {
        bail!("cargo metadata runtime evidence unexpectedly acquired acceptance authority");
    }
    let immutable_payload = stable_protected_regular_v2(
        &binding.immutable_payload_path,
        "captured Cargo metadata immutable payload",
        true,
    )
    .map_err(anyhow::Error::msg)?;
    if immutable_payload.len() as u64 != binding.immutable_payload_byte_len
        || format!("sha256:{}", sha256_bytes(&immutable_payload))
            != binding.immutable_payload_digest
    {
        bail!("captured Cargo metadata immutable payload changed after terminal validation");
    }
    let mut artifact =
        extract_unique_cargo_metadata_from_broker_log_v2(&immutable_payload, repo_root)
            .map_err(anyhow::Error::msg)
            .with_context(|| {
                format!(
                    "parse terminal-bound Cargo metadata payload {}",
                    binding.immutable_payload_path.display()
                )
            })?;
    validate_kernel_reachable_local_codegen_files_v2(repo_root, &artifact.metadata)
        .map_err(anyhow::Error::msg)?;
    artifact.broker_binding = Some(binding);
    Ok(Some(artifact))
}

fn render_kernel_cargo_resolved_authority_inventory_v2(
    canonical_pre_input_root: &str,
    artifact: &KernelCargoMetadataArtifactV2,
) -> std::result::Result<String, String> {
    let binding = artifact.broker_binding.as_ref().ok_or_else(|| {
        "ready Cargo authority cannot be rendered without a typed BuildFlightBrokerV1 binding"
            .to_string()
    })?;
    if binding.acceptance_eligible || binding.release_proof {
        return Err(
            "portable Cargo authority cannot be rendered from acceptance-authoritative runtime evidence"
                .to_string(),
        );
    }
    Ok(format!(
        "schema|{KERNEL_CARGO_RESOLVED_AUTHORITY_SCHEMA_V2}\n\
generator|{KERNEL_CARGO_RESOLVED_AUTHORITY_GENERATOR_V2}|{KERNEL_CARGO_RESOLVED_AUTHORITY_GENERATOR_VERSION_V2}\n\
status|ready\n\
role|portable_semantic_baseline\n\
acceptance_eligible|false\n\
release_proof|false\n\
canonical_pre_input_root|{canonical_pre_input_root}\n\
normalized_metadata|{}\n\
resolved_edges|{}|{}\n",
        artifact.normalized_metadata_digest,
        artifact.resolved_edge_count,
        artifact.resolved_edge_digest,
    ))
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct KernelCargoResolvedAuthorityInventoryV2 {
    pending: bool,
    portable_semantic_baseline: bool,
    acceptance_eligible: Option<bool>,
    release_proof: Option<bool>,
    canonical_pre_input_root: Option<String>,
    normalized_metadata_digest: Option<String>,
    resolved_edge_count: Option<usize>,
    resolved_edge_digest: Option<String>,
}

fn parse_kernel_cargo_resolved_authority_inventory_v2(
    source: &str,
    label: &str,
) -> std::result::Result<KernelCargoResolvedAuthorityInventoryV2, String> {
    let mut inventory = KernelCargoResolvedAuthorityInventoryV2::default();
    let mut schema_seen = false;
    let mut generator_seen = false;
    let mut status_seen = false;
    for (index, line) in source.lines().enumerate() {
        let line_number = index + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || is_manifest_comment_line(trimmed) {
            continue;
        }
        let fields = trimmed.split('|').map(str::trim).collect::<Vec<_>>();
        if fields.iter().any(|field| field.is_empty()) {
            return Err(format!(
                "{label}:{line_number}: resolved authority fields must be non-empty"
            ));
        }
        match fields.as_slice() {
            ["schema", schema]
                if *schema == KERNEL_CARGO_RESOLVED_AUTHORITY_SCHEMA_V2 && !schema_seen =>
            {
                schema_seen = true;
            }
            ["generator", generator, version]
                if *generator == KERNEL_CARGO_RESOLVED_AUTHORITY_GENERATOR_V2
                    && *version == KERNEL_CARGO_RESOLVED_AUTHORITY_GENERATOR_VERSION_V2
                    && !generator_seen =>
            {
                generator_seen = true;
            }
            ["status", KERNEL_CARGO_METADATA_PENDING_BASELINE_V2] if !status_seen => {
                inventory.pending = true;
                status_seen = true;
            }
            ["status", "ready"] if !status_seen => {
                status_seen = true;
            }
            ["role", "portable_semantic_baseline"] if !inventory.portable_semantic_baseline => {
                inventory.portable_semantic_baseline = true;
            }
            ["acceptance_eligible", "false"] if inventory.acceptance_eligible.is_none() => {
                inventory.acceptance_eligible = Some(false);
            }
            ["release_proof", "false"] if inventory.release_proof.is_none() => {
                inventory.release_proof = Some(false);
            }
            ["canonical_pre_input_root", digest]
                if inventory.canonical_pre_input_root.is_none() =>
            {
                validate_kernel_inventory_sha256_v2(digest, label, line_number)?;
                inventory.canonical_pre_input_root = Some((*digest).to_string());
            }
            ["normalized_metadata", digest] if inventory.normalized_metadata_digest.is_none() => {
                validate_kernel_inventory_sha256_v2(digest, label, line_number)?;
                inventory.normalized_metadata_digest = Some((*digest).to_string());
            }
            ["resolved_edges", count, digest]
                if inventory.resolved_edge_count.is_none()
                    && inventory.resolved_edge_digest.is_none() =>
            {
                let count = count.parse::<usize>().map_err(|error| {
                    format!("{label}:{line_number}: invalid resolved edge count `{count}`: {error}")
                })?;
                validate_kernel_inventory_sha256_v2(digest, label, line_number)?;
                inventory.resolved_edge_count = Some(count);
                inventory.resolved_edge_digest = Some((*digest).to_string());
            }
            _ => {
                return Err(format!(
                    "{label}:{line_number}: unknown, duplicate, or malformed resolved authority record"
                ));
            }
        }
    }
    if !schema_seen || !generator_seen || !status_seen {
        return Err(format!(
            "{label}: schema, exact generator version, and status are required"
        ));
    }
    let ready_fields = [
        inventory.portable_semantic_baseline,
        inventory.acceptance_eligible == Some(false),
        inventory.release_proof == Some(false),
        inventory.canonical_pre_input_root.is_some(),
        inventory.normalized_metadata_digest.is_some(),
        inventory.resolved_edge_count.is_some(),
        inventory.resolved_edge_digest.is_some(),
    ];
    if inventory.pending {
        if ready_fields.iter().any(|present| *present) {
            return Err(format!(
                "{label}: pending_baseline must not carry partially trusted resolved authority"
            ));
        }
    } else if ready_fields.iter().any(|present| !*present) {
        return Err(format!(
            "{label}: ready resolved authority must be a non-acceptance portable semantic baseline binding pre-input, normalized graph, and exact edges"
        ));
    }
    Ok(inventory)
}

fn cargo_canonical_pre_input_root_v2(
    repo_root: &Path,
    metadata: &serde_json::Value,
    probes: &dyn BoundaryPolicyProbesV1,
) -> Result<String> {
    validate_kernel_reachable_local_codegen_files_v2(repo_root, metadata)
        .map_err(anyhow::Error::msg)?;
    let packages = metadata
        .get("packages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("Cargo metadata packages disappeared after validation"))?;
    let mut paths = BTreeSet::new();
    for package in packages {
        match package.get("source") {
            Some(serde_json::Value::Null) => {
                let manifest_path = package
                    .get("manifest_path")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        anyhow::anyhow!("repo-local Cargo package lacks an exact manifest path")
                    })?;
                let relative = cargo_repo_relative_path_v2(
                    manifest_path,
                    repo_root,
                    "repo-local Cargo package manifest",
                )
                .map_err(anyhow::Error::msg)?;
                if Path::new(&relative)
                    .file_name()
                    .and_then(|name| name.to_str())
                    != Some("Cargo.toml")
                {
                    bail!(
                        "repo-local Cargo package manifest must end in `Cargo.toml`: `{relative}`"
                    );
                }
                if !paths.insert(relative.clone()) {
                    bail!("repo-local Cargo manifest authority is duplicated: `{relative}`");
                }
            }
            Some(serde_json::Value::String(_)) => {}
            _ => bail!("Cargo metadata package source authority is malformed"),
        }
    }
    for path in KERNEL_CARGO_AUTHORITY_PATHS_V2
        .iter()
        .copied()
        .chain(std::iter::once(KERNEL_BUILD_SCRIPT_PATH))
    {
        paths.insert(path.to_owned());
    }
    let mut records = Vec::new();
    for path in paths {
        let bytes = fs::read(repo_root.join(&path))
            .with_context(|| format!("read Cargo canonical pre-input `{path}`"))?;
        records.push(format!("file|{path}|{}", sha256_bytes(&bytes)));
    }
    for path in ["abi/build.rs", "kagiroi_test/build.rs"] {
        records.push(format!(
            "forbidden_codegen_presence|{path}|{}",
            repo_root.join(path).exists()
        ));
    }
    for (tool, argument) in [("cargo", "-V"), ("rustc", "-Vv")] {
        let output = probes.tool_version(tool, argument)?;
        records.push(format!("tool|{tool}|{argument}|{}", sha256_bytes(&output)));
    }
    Ok(digest_normalized_records_v2(
        records.iter().map(String::as_str),
    ))
}

fn validate_cargo_source_replacement_absent_v2(
    workspace_source: &str,
    cargo_config_source: &str,
) -> std::result::Result<(), String> {
    let workspace: TomlValue = toml::from_str(workspace_source)
        .map_err(|error| format!("parse workspace patch/replace authority: {error}"))?;
    if workspace.get("patch").is_some() || workspace.get("replace").is_some() {
        return Err("workspace Cargo patch/replace authority is forbidden by V2".to_string());
    }
    let cargo_config: TomlValue = toml::from_str(cargo_config_source)
        .map_err(|error| format!("parse .cargo config source authority: {error}"))?;
    if cargo_config.get("source").is_some()
        || cargo_config.get("registries").is_some()
        || cargo_config.get("registry").is_some()
    {
        return Err(
            ".cargo config source/registry replacement authority is forbidden by V2".to_string(),
        );
    }
    Ok(())
}

fn validate_kernel_cargo_authority_files_v2(
    repo_root: &Path,
    policy: &KernelLinuxBoundaryInventory,
) -> Result<()> {
    for path in KERNEL_CARGO_AUTHORITY_PATHS_V2 {
        let bytes = fs::read(repo_root.join(path))
            .with_context(|| format!("read Cargo authority `{path}`"))?;
        let actual = sha256_bytes(&bytes);
        let expected = policy
            .cargo_authority_digests_v2
            .get(*path)
            .ok_or_else(|| anyhow::anyhow!("Cargo authority baseline `{path}` is missing"))?;
        if &actual != expected {
            bail!("Cargo authority `{path}` drifted: expected={expected} actual={actual}");
        }
    }
    Ok(())
}

fn validate_kernel_cargo_authority_v2(
    repo_root: &Path,
    policy: &KernelLinuxBoundaryInventory,
    probes: &dyn BoundaryPolicyProbesV1,
) -> Result<()> {
    validate_kernel_cargo_authority_files_v2(repo_root, policy)?;
    let workspace_source = fs::read_to_string(repo_root.join(WORKSPACE_MANIFEST_PATH))
        .context("read workspace manifest for patch/replace authority")?;
    let cargo_config_source = fs::read_to_string(repo_root.join(".cargo/config.toml"))
        .context("read .cargo/config.toml source authority")?;
    validate_cargo_source_replacement_absent_v2(&workspace_source, &cargo_config_source)
        .map_err(anyhow::Error::msg)?;
    let expected_rustc = policy
        .rustc_identity_digest_v2
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("rustc identity baseline is missing"))?;
    let rustc = probes.tool_version("rustc", "-Vv")?;
    let actual_rustc = sha256_bytes(&rustc);
    if actual_rustc != expected_rustc {
        bail!(
            "rustc identity drifted for compiler-owned macro registry: expected={expected_rustc} actual={actual_rustc}"
        );
    }
    let actual_registry = compiler_registry_digest_v2(policy);
    let expected_registry = policy
        .compiler_registry_digest_v2
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("compiler registry baseline is missing"))?;
    if actual_registry != expected_registry {
        bail!(
            "compiler-owned attribute/derive/function-macro registry drifted: expected={expected_registry} actual={actual_registry}"
        );
    }
    let expected_metadata = policy
        .cargo_metadata_digest_v2
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("Cargo metadata authority baseline is missing"))?;
    let resolved_path = repo_root.join(KERNEL_CARGO_RESOLVED_AUTHORITY_PATH_V2);
    let resolved_bytes =
        fs::read(&resolved_path).with_context(|| format!("read {}", resolved_path.display()))?;
    let resolved_source = std::str::from_utf8(&resolved_bytes)
        .context("resolved Cargo authority inventory must be UTF-8")?;
    let resolved = parse_kernel_cargo_resolved_authority_inventory_v2(
        resolved_source,
        KERNEL_CARGO_RESOLVED_AUTHORITY_PATH_V2,
    )
    .map_err(anyhow::Error::msg)?;
    if expected_metadata == KERNEL_CARGO_METADATA_PENDING_BASELINE_V2 || resolved.pending {
        if expected_metadata != KERNEL_CARGO_METADATA_PENDING_BASELINE_V2 || !resolved.pending {
            bail!("Cargo metadata pending status is inconsistent across V2 inventories");
        }
        let candidate = probes
            .kernel_metadata(repo_root)?
            .map(|artifact| {
                let pre_input =
                    cargo_canonical_pre_input_root_v2(repo_root, &artifact.metadata, probes)?;
                render_kernel_cargo_resolved_authority_inventory_v2(&pre_input, &artifact)
                    .map_err(anyhow::Error::msg)
            })
            .transpose()?;
        let candidate_note = candidate
            .as_deref()
            .map(|candidate| {
                format!("\nvalidated terminal-bound portable semantic candidate:\n{candidate}")
            })
            .unwrap_or_default();
        bail!(
            "Cargo metadata V2 baseline is pending; create `out/broker/bin/kagiroi-broker --scope {KERNEL_CARGO_METADATA_BROKER_SCOPE_V2} --execution-class authority-free-local-diagnostic --timeout-secs 600 --capture-stdout {KERNEL_CARGO_METADATA_CAPTURE_PATH_V2} -- cargo metadata --locked --offline --format-version 1 > {KERNEL_CARGO_METADATA_BROKER_LOG_PATH_V2} 2>&1` before updating the checked-in portable semantic inventory{candidate_note}"
        );
    }
    let resolved_inventory_digest = sha256_bytes(&resolved_bytes);
    if resolved_inventory_digest != expected_metadata {
        bail!(
            "checked-in resolved Cargo authority inventory drifted: expected={expected_metadata} actual={resolved_inventory_digest}"
        );
    }
    let artifact = probes.kernel_metadata(repo_root)?.ok_or_else(|| {
        anyhow::anyhow!(
            "ready Cargo authority requires a fresh typed BuildFlightBrokerV1 capture log at `{KERNEL_CARGO_METADATA_BROKER_LOG_PATH_V2}`"
        )
    })?;
    let actual_pre_input =
        cargo_canonical_pre_input_root_v2(repo_root, &artifact.metadata, probes)?;
    let expected_pre_input = resolved
        .canonical_pre_input_root
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("ready Cargo resolved inventory lacks pre-input root"))?;
    if actual_pre_input != expected_pre_input {
        // Report the already verified capture in one diagnostic. Repeated
        // gate runs must not be needed to discover each subsequent digest.
        // This never writes or accepts a replacement inventory.
        let candidate =
            render_kernel_cargo_resolved_authority_inventory_v2(&actual_pre_input, &artifact)
                .map_err(anyhow::Error::msg)?;
        bail!(
            "Cargo canonical pre-input root is stale: expected={expected_pre_input} actual={actual_pre_input}; diagnostic candidate only, baseline not written:\n{candidate}"
        );
    }
    let expected_normalized = resolved
        .normalized_metadata_digest
        .as_deref()
        .ok_or_else(|| {
            anyhow::anyhow!("ready Cargo resolved inventory lacks normalized graph digest")
        })?;
    let expected_edge_count = resolved
        .resolved_edge_count
        .ok_or_else(|| anyhow::anyhow!("ready Cargo resolved inventory lacks edge count"))?;
    let expected_edge_digest = resolved
        .resolved_edge_digest
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("ready Cargo resolved inventory lacks edge digest"))?;
    let binding = artifact.broker_binding.as_ref().ok_or_else(|| {
        anyhow::anyhow!("ready Cargo metadata artifact lacks typed broker binding")
    })?;
    if binding.acceptance_eligible || binding.release_proof {
        bail!("runtime Cargo metadata evidence cannot authorize acceptance or release");
    }
    if artifact.normalized_metadata_digest != expected_normalized
        || artifact.resolved_edge_count != expected_edge_count
        || artifact.resolved_edge_digest != expected_edge_digest
    {
        bail!(
            "terminal-bound Cargo metadata disagrees with portable semantic authority: expected_normalized={expected_normalized} actual_normalized={} expected_edges={expected_edge_count}:{expected_edge_digest} actual_edges={}:{} runtime_action={} runtime_terminal={} runtime_payload={}:{}",
            artifact.normalized_metadata_digest,
            artifact.resolved_edge_count,
            artifact.resolved_edge_digest,
            binding.action_identity,
            binding.broker_terminal_artifact_digest,
            binding.immutable_payload_digest,
            binding.immutable_payload_byte_len,
        );
    }
    Ok(())
}

// Collection retains source-edge and generated-source authority checks. The strict
// caller additionally requires the raw inventory and macro closure below.

#[cfg(test)]
fn collect_kernel_linux_policy_backflow_counts_from_paths(
    paths: impl IntoIterator<Item = String>,
    excluded_prefix: Option<&str>,
) -> Result<BTreeMap<String, usize>> {
    let mut counts = BTreeMap::new();
    for normalized in paths {
        if excluded_prefix.is_some_and(|prefix| normalized.starts_with(prefix)) {
            continue;
        }
        let resolved = boundary_policy_resolve_repo_path(Path::new(&normalized))?;
        let src = fs::read_to_string(&resolved)
            .with_context(|| format!("failed to read {}", resolved.display()))?;
        let count = count_kernel_linux_policy_backflow_production_occurrences(&src)
            .map_err(|issue| anyhow::anyhow!("{normalized}: {issue}"))?;
        if count != 0 {
            counts.insert(normalized, count);
        }
    }
    Ok(counts)
}

/// Where the producer below also publishes its record. A broker caller that
/// joins a completed owner of the same action (the check-pins of an earlier
/// `check` at this source generation) receives only the owner's evidence
/// line, never its stdout; `scripts/kagiroi_dev_cycle.py repin` then reads
/// the owner's record here and still checks its source generation and
/// inventory digest itself.
pub const CARGO_PIN_CANDIDATE_PUBLICATION_V1: &str =
    "out/review/boundary-policy-v2/cargo-pin-candidate.json";

/// A diagnostic producer for the explicit repin command. The boundary gate
/// still checks the committed baseline independently.
pub fn write_cargo_pin_candidate() -> Result<()> {
    let root = boundary_policy_repo_root().map_err(anyhow::Error::msg)?;
    let probes = NativeBoundaryPolicyProbesV1;
    let source = probes.source_generation(&root)?;
    let artifact = probes
        .kernel_metadata(&root)?
        .context("missing workspace Cargo capture")?;
    let input = cargo_canonical_pre_input_root_v2(&root, &artifact.metadata, &probes)?;
    let inventory = render_kernel_cargo_resolved_authority_inventory_v2(&input, &artifact)
        .map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        probes.source_generation(&root)? == source,
        "source changed during Cargo pin calculation"
    );
    let record = serde_json::to_string(
        &serde_json::json!({"schema":"kagiroi.cargo_pin_candidate.v1",
        "source_generation":format!("sha256:{source}"),"inventory":inventory,"cargo_metadata":sha256_bytes(inventory.as_bytes()),
        "acceptance_eligible":false,"release_proof":false}),
    )?;
    publish_cargo_pin_candidate(&root.join(CARGO_PIN_CANDIDATE_PUBLICATION_V1), &record)?;
    println!("{record}");
    Ok(())
}

/// Replace the published record whole: a reader sees the previous record or
/// this one, never part of either.
#[cfg(unix)]
fn publish_cargo_pin_candidate(destination: &Path, record: &str) -> Result<()> {
    use std::io::Write as _;
    let parent = destination
        .parent()
        .context("Cargo pin candidate publication has no directory")?;
    fs::create_dir_all(parent)?;
    let staged = parent.join(format!(".cargo-pin-candidate.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&staged);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staged)
        .context("stage the Cargo pin candidate publication")?;
    file.write_all(format!("{record}\n").as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&staged, destination).context("publish the Cargo pin candidate")?;
    Ok(())
}

#[cfg(not(unix))]
fn publish_cargo_pin_candidate(_destination: &Path, _record: &str) -> Result<()> {
    bail!("Cargo pin candidate publication requires Unix")
}

pub fn run() -> Result<()> {
    let wiring = check_boundary_wiring_development();
    run_timing::mark("boundary_wiring_development", 0, 0);
    wiring?;
    let policy = check_boundary_policy();
    run_timing::mark("boundary_policy: report and verdict", 0, 0);
    policy
}

pub(crate) fn split_exact_final_cfg_test_module(
    source: &str,
) -> std::result::Result<(&str, &str), String> {
    // Do not use `rust_production_code` here. A cfg(test)-annotated struct
    // field is not a top-level item, and the generic stripper can otherwise
    // consume the following production item while looking for `;` or `{`.
    let code = rust_code_without_comments_and_strings(source);
    let marker = "#[cfg(test)]\nmod tests {";
    let marker_start = code
        .rfind(marker)
        .ok_or_else(|| "missing exact final `#[cfg(test)] mod tests` module".to_string())?;

    let mut brace_depth = 0usize;
    for token in rust_lexical_tokens(&code[..marker_start]) {
        match token.as_str() {
            "{" => brace_depth += 1,
            "}" => {
                let Some(next) = brace_depth.checked_sub(1) else {
                    return Err("unbalanced production braces before test module".to_string());
                };
                brace_depth = next;
            }
            _ => {}
        }
    }
    if brace_depth != 0 {
        return Err("final cfg(test) module marker is not top-level".to_string());
    }

    let module_start = marker_start
        + code[marker_start..]
            .find("mod tests")
            .ok_or_else(|| "final cfg(test) marker lost its module".to_string())?;
    let module = extract_braced_item(&code[module_start..], "mod tests")
        .ok_or_else(|| "final cfg(test) module is not a complete braced item".to_string())?;
    let module_end = module_start + module.len();
    if !rust_lexical_tokens(&code[module_end..]).is_empty() {
        return Err("production item follows the final cfg(test) module".to_string());
    }
    Ok((&source[..marker_start], &source[marker_start..module_end]))
}

fn rust_source_without_cfg_test_items_preserving_literals(source: &str) -> String {
    // Boundary checks for credential origins must inspect string literal values,
    // while negative-corpus tests must not count as production consumers. Use a
    // position-preserving syntax projection only to locate cfg(test) items, then
    // blank the same ranges in the comment-free source that still has literals.
    const MARKER: &str = "#[cfg(test)]";
    let literal_code = rust_code_without_comments_preserving_literals(source);
    // Masking can only replace bytes with spaces, never create this marker.
    if !literal_code.contains(MARKER) {
        return literal_code;
    }
    let syntax = rust_code_without_comments_and_strings(source);
    let original = syntax.as_bytes();
    let mut output = literal_code.into_bytes();
    let mut search_start = 0usize;
    while let Some(relative) = syntax[search_start..].find(MARKER) {
        let item_start = search_start + relative;
        let mut cursor = item_start;
        loop {
            while cursor < original.len() && original[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if original.get(cursor..cursor + 2) != Some(b"#[") {
                break;
            }
            let mut attribute_depth = 0usize;
            while cursor < original.len() {
                if original[cursor] == b'[' {
                    attribute_depth += 1;
                } else if original[cursor] == b']' {
                    attribute_depth = attribute_depth.saturating_sub(1);
                    cursor += 1;
                    if attribute_depth == 0 {
                        break;
                    }
                    continue;
                }
                cursor += 1;
            }
        }

        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut angle_depth = 0usize;
        let mut item_end = None;
        while cursor < original.len() {
            match original[cursor] {
                b'(' => paren_depth += 1,
                b')' => paren_depth = paren_depth.saturating_sub(1),
                b'[' => bracket_depth += 1,
                b']' => bracket_depth = bracket_depth.saturating_sub(1),
                b'<' if paren_depth == 0 && bracket_depth == 0 => angle_depth += 1,
                b'>' if paren_depth == 0 && bracket_depth == 0 => {
                    angle_depth = angle_depth.saturating_sub(1)
                }
                b';' | b',' if paren_depth == 0 && bracket_depth == 0 && angle_depth == 0 => {
                    item_end = Some(cursor + 1);
                    break;
                }
                b'{' if paren_depth == 0 && bracket_depth == 0 && angle_depth == 0 => {
                    let mut brace_depth = 1usize;
                    cursor += 1;
                    while cursor < original.len() && brace_depth != 0 {
                        if original[cursor] == b'{' {
                            brace_depth += 1;
                        } else if original[cursor] == b'}' {
                            brace_depth = brace_depth.saturating_sub(1);
                        }
                        cursor += 1;
                    }
                    if original.get(cursor).is_some_and(|byte| *byte == b',') {
                        cursor += 1;
                    }
                    item_end = Some(cursor);
                    break;
                }
                _ => {}
            }
            cursor += 1;
        }
        let Some(item_end) = item_end else {
            break;
        };
        for byte in &mut output[item_start..item_end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        search_start = item_end;
    }
    String::from_utf8(output)
        .expect("Rust source remains UTF-8 after literal-preserving cfg(test) stripping")
}

#[cfg(test)]
fn cfg_attribute_test_is_necessary(attribute: &str) -> std::result::Result<Option<bool>, String> {
    let Some(expression) = cfg_attribute_expression(attribute)? else {
        return Ok(None);
    };
    Ok(Some(!cfg_expression_can_be_true_without_test(&expression)?))
}

fn rust_code_without_cfg_test_items_exact(source: &str) -> String {
    // This parser differs deliberately from `rust_production_code`: a comma at
    // the current item depth terminates cfg(test) fields, enum variants and
    // parameters, except while an item-level `where` clause is open. That
    // prevents one test-only field from swallowing the next production item
    // without truncating cfg(test) structs/impls at a trailing where-predicate
    // comma.
    const MARKER: &str = "#[cfg(test)]";
    let code = rust_code_without_comments_and_strings(source);
    let Some(mut item_start) = code.find(MARKER) else {
        return code;
    };
    let original = code.as_bytes();
    let mut output = original.to_vec();
    loop {
        let mut cursor = item_start;
        loop {
            while cursor < original.len() && original[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if original.get(cursor..cursor + 2) != Some(b"#[") {
                break;
            }
            let mut attribute_depth = 0usize;
            while cursor < original.len() {
                if original[cursor] == b'[' {
                    attribute_depth += 1;
                } else if original[cursor] == b']' {
                    attribute_depth = attribute_depth.saturating_sub(1);
                    cursor += 1;
                    if attribute_depth == 0 {
                        break;
                    }
                    continue;
                }
                cursor += 1;
            }
        }

        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut angle_depth = 0usize;
        let mut in_where_clause = false;
        let mut item_end = None;
        while cursor < original.len() {
            if paren_depth == 0
                && bracket_depth == 0
                && angle_depth == 0
                && original.get(cursor..cursor + 5) == Some(b"where")
                && cursor
                    .checked_sub(1)
                    .and_then(|position| original.get(position))
                    .is_none_or(|byte| {
                        !byte.is_ascii_alphanumeric() && *byte != b'_' && *byte != b'#'
                    })
                && original
                    .get(cursor + 5)
                    .is_none_or(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
            {
                in_where_clause = true;
                cursor += 5;
                continue;
            }
            match original[cursor] {
                b'(' => paren_depth += 1,
                b')' => paren_depth = paren_depth.saturating_sub(1),
                b'[' => bracket_depth += 1,
                b']' => bracket_depth = bracket_depth.saturating_sub(1),
                b'<' if paren_depth == 0 && bracket_depth == 0 => angle_depth += 1,
                b'>' if paren_depth == 0 && bracket_depth == 0 => {
                    angle_depth = angle_depth.saturating_sub(1)
                }
                b';' if paren_depth == 0 && bracket_depth == 0 && angle_depth == 0 => {
                    item_end = Some(cursor + 1);
                    break;
                }
                b',' if paren_depth == 0
                    && bracket_depth == 0
                    && angle_depth == 0
                    && !in_where_clause =>
                {
                    item_end = Some(cursor + 1);
                    break;
                }
                b'{' if paren_depth == 0 && bracket_depth == 0 && angle_depth == 0 => {
                    let mut brace_depth = 1usize;
                    cursor += 1;
                    while cursor < original.len() && brace_depth != 0 {
                        if original[cursor] == b'{' {
                            brace_depth += 1;
                        } else if original[cursor] == b'}' {
                            brace_depth = brace_depth.saturating_sub(1);
                        }
                        cursor += 1;
                    }
                    if original.get(cursor).is_some_and(|byte| *byte == b',') {
                        cursor += 1;
                    }
                    item_end = Some(cursor);
                    break;
                }
                _ => {}
            }
            cursor += 1;
        }
        let Some(item_end) = item_end else {
            break;
        };
        for byte in &mut output[item_start..item_end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        let Some(relative) = code[item_end..].find(MARKER) else {
            break;
        };
        item_start = item_end + relative;
    }
    String::from_utf8(output).expect("Rust source remains UTF-8 after exact cfg(test) stripping")
}

fn markers_appear_in_order(source: &str, markers: &[&str]) -> bool {
    let mut cursor = 0usize;
    for marker in markers {
        let Some(relative) = source[cursor..].find(marker) else {
            return false;
        };
        cursor += relative + marker.len();
    }
    true
}

fn check_aarch64_return_frontiers(
    inventory: &str,
    aarch64_entry: &str,
    aarch64_exception: &str,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    let issues =
        collect_aarch64_return_frontier_issues(inventory, aarch64_entry, aarch64_exception);
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "AArch64 final-ELF exception-return inventory contract\n  {}",
            issues.join("\n  ")
        ));
    }
}

fn collect_aarch64_return_frontier_issues(
    inventory: &str,
    aarch64_entry: &str,
    aarch64_exception: &str,
) -> Vec<String> {
    let mut issues = Vec::new();
    for forbidden in [
        "acceptance_eligible: true",
        "release_proof: true",
        "runtime_execution_proof: true",
    ] {
        if inventory.contains(forbidden) {
            issues.push(format!(
                "local final-ELF verifier must not promote `{forbidden}`"
            ));
        }
    }

    for (symbol, source) in [
        ("__kagiroi_el0_eret_boot_v1", aarch64_entry),
        ("__kagiroi_el0_eret_irq_v1", aarch64_exception),
        ("__kagiroi_el0_eret_sync_frame_v1", aarch64_exception),
    ] {
        for marker in [
            format!(".global {symbol}"),
            format!(".type {symbol}, %function"),
            format!("{symbol}:"),
            format!(".size {symbol}, . - {symbol}"),
        ] {
            if !source.contains(&marker) {
                issues.push(format!(
                    "stable AArch64 return frontier `{symbol}` missing `{marker}`"
                ));
            }
        }
        if !inventory.contains(&format!("symbol: \"{symbol}\"")) {
            issues.push(format!(
                "final-ELF verifier expected set missing frontier `{symbol}`"
            ));
        }
    }

    issues.sort();
    issues.dedup();
    issues
}

#[derive(Clone, Copy)]
struct LinuxTerminalControlEndpointSources<'a> {
    abi_syscall: &'a str,
    aarch64_trap: &'a str,
    x86_64_syscall_table: &'a str,
    linux_bridge: &'a str,
    service_binding: &'a str,
}

fn check_linux_terminal_control_endpoint_contract(
    sources: LinuxTerminalControlEndpointSources<'_>,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    let issues = collect_linux_terminal_control_endpoint_contract_issues(sources);
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "Reserved Linux terminal syscalls and protected forwarding bind\n  {}",
            issues.join("\n  ")
        ));
    }
}

fn rust_scoped_lexical_tokens(source: &str) -> Vec<String> {
    let source = rust_code_without_comments_and_strings(source);
    let bytes = source.as_bytes();
    let is_word = |byte: u8| byte == b'_' || byte.is_ascii_alphanumeric();
    let raw_identifier_at = |index: usize| {
        bytes.get(index) == Some(&b'r')
            && bytes.get(index + 1) == Some(&b'#')
            && bytes
                .get(index + 2)
                .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphabetic())
    };
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if raw_identifier_at(index) {
            index += 2;
            let start = index;
            while bytes.get(index).copied().is_some_and(is_word) {
                index += 1;
            }
            tokens.push(source[start..index].to_string());
            continue;
        }
        let character = bytes[index];
        if is_word(character) {
            let start = index;
            index += 1;
            // The existing lexer recognizes r#ident even after a word prefix.
            // Keep that boundary; a raw identifier's own body is scanned above.
            while bytes.get(index).copied().is_some_and(is_word) && !raw_identifier_at(index) {
                index += 1;
            }
            tokens.push(source[start..index].to_string());
            continue;
        }
        // Most lookahead positions are masked text or whitespace. Allocate
        // only a token that will be emitted, never a speculative pair String.
        let pair = match (character, bytes.get(index + 1).copied()) {
            (b'-', Some(b'>')) => Some("->"),
            (b'=', Some(b'>')) => Some("=>"),
            (b':', Some(b':')) => Some("::"),
            (b'!', Some(b'=')) => Some("!="),
            (b'=', Some(b'=')) => Some("=="),
            (b'<', Some(b'=')) => Some("<="),
            (b'>', Some(b'=')) => Some(">="),
            (b'&', Some(b'&')) => Some("&&"),
            (b'|', Some(b'|')) => Some("||"),
            _ => None,
        };
        if let Some(pair) = pair {
            tokens.push(pair.to_string());
            index += 2;
            continue;
        }
        if matches!(
            character,
            b'(' | b')'
                | b'{'
                | b'}'
                | b'['
                | b']'
                | b';'
                | b'\''
                | b'<'
                | b'>'
                | b':'
                | b','
                | b'='
                | b'!'
                | b'|'
                | b'&'
                | b'?'
                | b'#'
        ) {
            tokens.push((character as char).to_string());
        }
        // Every recognized token byte is ASCII. Non-ASCII UTF-8 bytes produce
        // no token, exactly as the previous char scan's non-ASCII characters.
        index += 1;
    }
    tokens
}

fn rust_same_lexical_depth(
    depths: &[RustLexicalDepthV1],
    index: usize,
    expected: RustLexicalDepthV1,
) -> bool {
    depths.get(index).is_some_and(|depth| *depth == expected)
}

const RETIRED_LINUX_TERMINAL_SYSCALLS: &[(u128, &str, &str, &str)] = &[
    (
        611,
        "SYS_EXO_LINUX_TERMINAL_COMPLETION_DEQUEUE",
        "sys_exo_linux_terminal_completion_dequeue",
        "exo_linux_terminal_completion_dequeue",
    ),
    (
        612,
        "SYS_EXO_LINUX_TERMINAL_COMPLETION_ACK",
        "sys_exo_linux_terminal_completion_ack",
        "exo_linux_terminal_completion_ack",
    ),
    (
        613,
        "SYS_EXO_LINUX_TERMINAL_ARM_RESERVATION_DEQUEUE",
        "sys_exo_linux_terminal_arm_reservation_dequeue",
        "exo_linux_terminal_arm_reservation_dequeue",
    ),
    (
        614,
        "SYS_EXO_LINUX_TERMINAL_ARM_SUBMIT",
        "sys_exo_linux_terminal_arm_submit",
        "exo_linux_terminal_arm_submit",
    ),
    (
        615,
        "SYS_EXO_LINUX_TERMINAL_ORIGIN_DEQUEUE",
        "sys_exo_linux_terminal_origin_dequeue",
        "exo_linux_terminal_origin_dequeue",
    ),
    (
        616,
        "SYS_EXO_LINUX_TERMINAL_ORIGIN_SUBMIT",
        "sys_exo_linux_terminal_origin_submit",
        "exo_linux_terminal_origin_submit",
    ),
];

fn collect_linux_terminal_control_endpoint_repo_wide_issues(
    sources: &[(&str, &str)],
) -> Vec<String> {
    let mut issues = Vec::new();
    let mut production_source_storage = Vec::new();
    for (path, source) in sources
        .iter()
        .filter(|(path, _)| !path.ends_with("/tests.rs") && !path.contains("/tests/"))
    {
        let path = *path;
        let source = *source;
        if [
            "kernel/src/sched/linux_terminal_arm_staging.rs",
            "kernel/src/sched/linux_terminal_origin_staging.rs",
            "kernel/src/sched/linux_terminal_completion_core.rs",
            "libraryOS/linux_compat/src/terminal_exit/action_ledger.rs",
            "libraryOS/linux_compat/src/terminal_exit/effect_executor.rs",
            "libraryOS/linux_compat/src/terminal_exit/effect_journal.rs",
            "libraryOS/linux_compat/src/terminal_exit/effect_plan.rs",
        ]
        .contains(&path)
        {
            issues.push(format!(
                "{path} restores a retired terminal staging or effect source"
            ));
        }
        let owns_terminal_endpoint_contract = path.starts_with("libraryOS/linux_compat/")
            || [
                AARCH64_IRQ_BIND_PATH,
                EXECUTION_RETIREMENT_PATH,
                RESIDENT_CALL_PATH,
            ]
            .contains(&path);
        if owns_terminal_endpoint_contract
            && source.contains("#[cfg(test)]\nmod tests {")
            && let Err(error) = split_exact_final_cfg_test_module(source)
        {
            issues.push(format!(
                "terminal endpoint final #[cfg(test)] module invalid in {path}: {error}"
            ));
        }
        production_source_storage.push((path, rust_code_without_cfg_test_items_exact(source)));
    }
    let production_sources = production_source_storage
        .iter()
        .map(|(path, source)| (*path, source.as_str()))
        .collect::<Vec<_>>();
    if production_sources.iter().any(|(path, source)| {
        *path == X86_64_SYSCALL_PRELUDE_IO_PATH
            && !normalize_rust_source(source).contains(
                "handler(arg1,arg2,arg3,clean_arg4,clean_arg5,clean_arg6)}else{(-ENOSYS)asusize}",
            )
    }) {
        issues.push("x86_64 table default must return ENOSYS for empty syscall slots".to_string());
    }
    for (path, source) in &production_sources {
        for retired in ["SYS_EXO_CREATE_ENV", "sys_exo_create_env", "exo_create_env"] {
            if rust_identifier_count(source, retired) != 0 {
                issues.push(format!(
                    "{path} restores retired syscall-508 ABI/handler/wrapper `{retired}`"
                ));
            }
        }
        for &(_, selector, handler, wrapper) in RETIRED_LINUX_TERMINAL_SYSCALLS {
            for retired in [handler, wrapper] {
                if source.contains(retired) && rust_identifier_count(source, retired) != 0 {
                    issues.push(format!(
                        "{path} restores retired terminal syscall adapter `{retired}`"
                    ));
                }
            }
            if *path != AARCH64_IRQ_BIND_PATH
                && source.contains(selector)
                && rust_identifier_count(source, selector) != 0
            {
                issues.push(format!(
                    "{path} references reserved terminal syscall selector `{selector}`"
                ));
            }
        }
    }
    const LOCAL_PROJECTION_VERIFY_SELECTOR: &str =
        "SYS_EXO_PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFY";
    const LOCAL_PROJECTION_VERIFY_WRAPPER: &str = "exo_protected_endpoint_local_projection_verify";
    let mut local_projection_verify_libos_inventory = BTreeMap::new();
    for (path, source) in &production_sources {
        if !path.starts_with("libraryOS/") {
            continue;
        }
        let selector_count = rust_identifier_count(source, LOCAL_PROJECTION_VERIFY_SELECTOR);
        let wrapper_count = rust_identifier_count(source, LOCAL_PROJECTION_VERIFY_WRAPPER);
        if selector_count != 0 || wrapper_count != 0 {
            local_projection_verify_libos_inventory.insert(*path, (selector_count, wrapper_count));
        }
    }
    let expected_local_projection_verify_libos_inventory =
        BTreeMap::from([(COMMON_PRODUCER_ISOLATED_SPSC_PATH, (1usize, 0usize))]);
    if local_projection_verify_libos_inventory != expected_local_projection_verify_libos_inventory {
        issues.push(format!(
            "syscall 631 libOS inventory must retain one exact D4 runtime caller: actual={local_projection_verify_libos_inventory:?} expected={expected_local_projection_verify_libos_inventory:?}"
        ));
    }
    const LOCAL_PROJECTION_VERIFY_HANDLER: &str =
        "sys_exo_protected_endpoint_local_projection_verify_v1";
    let mut local_projection_verify_kernel_inventory = BTreeMap::new();
    for (path, source) in &production_sources {
        if !path.starts_with("kernel/src/") {
            continue;
        }
        let handler_count = rust_identifier_count(source, LOCAL_PROJECTION_VERIFY_HANDLER);
        if handler_count != 0 {
            local_projection_verify_kernel_inventory.insert(*path, handler_count);
        }
    }
    let expected_local_projection_verify_kernel_inventory = BTreeMap::from([
        (AARCH64_EXECUTION_LIFECYCLE_SYSCALL_PATH, 1usize),
        (AARCH64_IRQ_BIND_PATH, 1usize),
        (X86_64_EXECUTION_LIFECYCLE_SYSCALL_PATH, 1usize),
        (X86_64_SYSCALL_TABLE_PATH, 1usize),
    ]);
    if local_projection_verify_kernel_inventory != expected_local_projection_verify_kernel_inventory
    {
        issues.push(format!(
            "syscall 631 Kernel inventory must retain one exact handler and route per architecture: actual={local_projection_verify_kernel_inventory:?} expected={expected_local_projection_verify_kernel_inventory:?}"
        ));
    }
    const LOCAL_INITIAL_IMAGE_COMMIT_SELECTOR: &str = "SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE";
    const LOCAL_INITIAL_IMAGE_COMMIT_WRAPPER: &str = "exo_commit_local_initial_image";
    let mut local_initial_image_commit_libos_inventory = BTreeMap::new();
    for (path, source) in &production_sources {
        if !path.starts_with("libraryOS/") {
            continue;
        }
        let selector_count = rust_identifier_count(source, LOCAL_INITIAL_IMAGE_COMMIT_SELECTOR);
        let wrapper_count = rust_identifier_count(source, LOCAL_INITIAL_IMAGE_COMMIT_WRAPPER);
        if selector_count != 0 || wrapper_count != 0 {
            local_initial_image_commit_libos_inventory
                .insert(*path, (selector_count, wrapper_count));
        }
    }
    let expected_local_initial_image_commit_libos_inventory = BTreeMap::from([
        (IOOS_PROC_PRELUDE_API_PATH, (0usize, 2usize)),
        (LINUX_COMPAT_SYSCALL_PATH, (1usize, 2usize)),
    ]);
    if local_initial_image_commit_libos_inventory
        != expected_local_initial_image_commit_libos_inventory
    {
        issues.push(format!(
            "syscall 632 libOS inventory must retain the exact AArch64-only D4 adapter surface: actual={local_initial_image_commit_libos_inventory:?} expected={expected_local_initial_image_commit_libos_inventory:?}"
        ));
    }
    const LOCAL_INITIAL_IMAGE_COMMIT_HANDLER: &str = "sys_exo_commit_local_initial_image";
    let mut local_initial_image_commit_kernel_inventory = BTreeMap::new();
    for (path, source) in &production_sources {
        if !path.starts_with("kernel/src/") {
            continue;
        }
        let handler_count = rust_identifier_count(source, LOCAL_INITIAL_IMAGE_COMMIT_HANDLER);
        if handler_count != 0 {
            local_initial_image_commit_kernel_inventory.insert(*path, handler_count);
        }
    }
    let expected_local_initial_image_commit_kernel_inventory = BTreeMap::from([
        (AARCH64_IRQ_BIND_PATH, 1usize),
        (AARCH64_STATS_CAP_IOMMU_PATH, 1usize),
    ]);
    if local_initial_image_commit_kernel_inventory
        != expected_local_initial_image_commit_kernel_inventory
    {
        issues.push(format!(
            "syscall 632 Kernel inventory must retain the sole AArch64 handler and route: actual={local_initial_image_commit_kernel_inventory:?} expected={expected_local_initial_image_commit_kernel_inventory:?}"
        ));
    }
    for (path, source) in &production_sources {
        for retired in [
            "linux_terminal_arm_staging",
            "linux_terminal_origin_staging",
            "LINUX_TERMINAL_ARM_STAGING",
            "LINUX_TERMINAL_ORIGIN_STAGING",
            "LinuxTerminalArmStagingV1",
            "LinuxTerminalOriginStagingV1",
            "ProductionLinuxTerminalArmTransportReservationV1",
            "ProductionLinuxTerminalArmTransportClaimedV1",
            "bind_linux_terminal_arm_transport",
            "bind_linux_terminal_arm_transport_with_mapping_custody",
            "begin_linux_terminal_prepark_continuation",
            "ProductionLinuxTerminalPreParkFramePreparedNoWaitV1",
            "MappingLeasePreclaimedIdentityWriterLoanV1",
            "park_caller_reversible_with_transition_external_loan",
            "ProductionTerminalPayloadCapsuleV1",
            "ProductionTerminalCleanupPrevalidatedFramePlanV1",
            "ProductionTerminalPreFrontierResumeAuthorizedV1",
            "bind_execution_set_terminal_prepark_frame",
            "execute_execution_set_terminal_prepared_no_wait",
            "prepare_claimed_no_wait",
            "attest_production_terminal_cleanup_entry_infallible",
            "recover_production_terminal_capsule_prefrontier_infallible",
            "compose_execution_set_terminal_attachment",
            "ProductionTerminalCompletionPreparedAttachmentV1",
            "ProductionTerminalCompletionArmedAttachmentV1",
            "publish_target_installed_infallible",
            "reserve_and_publish",
            "claim_staged_for_origin",
            "claim_invalidation",
            "invalidate_quiescent_for_endpoint",
            "LinuxTerminalPolicyEffectExecutorV1",
            "serve_terminal_completion_once",
            "claim_next_terminal_control_endpoint_delivery",
            "consume_terminal_control_endpoint_delivery",
            "take_terminal_control_endpoint_policy_ready",
            "claim_linux_terminal_arm_reservation_offer",
            "begin_linux_terminal_arm_stage",
            "claim_linux_terminal_origin_offer",
            "begin_linux_terminal_origin_plan_stage",
            "stage_linux_terminal_submitted_arm",
            "claim_linux_terminal_submitted_arm",
            "LINUX_TERMINAL_COMPLETION_MAILBOX",
            "reserve_linux_terminal_completion",
            "reserve_linux_terminal_completion_with_mapping_custody",
            "claim_linux_terminal_completion_delivery",
            "acknowledge_linux_terminal_completion",
            "prepin_current_linux_terminal_completion_endpoint",
            "current_linux_terminal_completion_endpoint_binding",
            "ProductionLinuxTerminalCompletionDeliveryClaimV1",
            "ProductionLinuxTerminalCompletionEndpointAuthorizationV1",
            "ProductionLinuxTerminalCompletionArmedV1",
        ] {
            if source.contains(retired) && rust_identifier_count(source, retired) != 0 {
                issues.push(format!(
                    "{path} restores retired terminal staging or effect item `{retired}`"
                ));
            }
        }
    }
    for (path, source) in &production_sources {
        if !path.starts_with("libraryOS/linux_compat/") {
            continue;
        }
        let code_without_strings = rust_code_without_comments_and_strings(source);
        let sanitized_lines = code_without_strings.lines().collect::<Vec<_>>();

        let mut magic_selector = None;
        for line in &sanitized_lines {
            let mut search_from = 0usize;
            while search_from < line.len() {
                let Some(relative_start) = line[search_from..]
                    .char_indices()
                    .find(|(_, character)| character.is_ascii_digit())
                    .map(|(offset, _)| offset)
                else {
                    break;
                };
                let start = search_from + relative_start;
                let before = line[..start].chars().next_back();
                if before.is_some_and(is_ident_char) {
                    search_from = start + 1;
                    continue;
                }
                let end = line[start..]
                    .char_indices()
                    .take_while(|(_, character)| {
                        character.is_ascii_alphanumeric() || *character == '_'
                    })
                    .last()
                    .map_or(start + 1, |(offset, character)| {
                        start + offset + character.len_utf8()
                    });
                let token = &line[start..end];
                let after = line[end..].chars().next();
                let decimal_float = after == Some('.')
                    && line[end + 1..]
                        .chars()
                        .next()
                        .is_some_and(|character| character.is_ascii_digit());
                let parsed = (!decimal_float)
                    .then(|| parse_rust_integer_literal_v1(token))
                    .flatten();
                if parsed.is_some_and(|value| (611..=616).contains(&value)) {
                    magic_selector = parsed;
                    break;
                }
                search_from = end;
            }
            if magic_selector.is_some() {
                break;
            }
        }
        if let Some(selector) = magic_selector {
            issues.push(format!(
                "magic terminal control selector literal resolving to {selector} in {path}"
            ));
        }

        let mut in_use_statement = false;
        for (line_index, line) in sanitized_lines.iter().enumerate() {
            let normalized_line = line
                .chars()
                .filter(|character| !character.is_whitespace())
                .collect::<String>();
            let line_tokens = rust_lexical_tokens(line);
            let starts_use = normalized_line.starts_with("use")
                || normalized_line.starts_with("pubuse")
                || normalized_line.starts_with("pub(crate)use");
            if starts_use {
                in_use_statement = true;
            }
            for arity in 0..=6 {
                let syscall = format!("raw_syscall{arity}");
                for (token_index, _) in line_tokens
                    .iter()
                    .enumerate()
                    .filter(|(_, token)| *token == &syscall)
                {
                    let definition = token_index
                        .checked_sub(1)
                        .and_then(|index| line_tokens.get(index))
                        .is_some_and(|token| token == "fn");
                    let next = line_tokens.get(token_index + 1).map(String::as_str);
                    let direct_call = next == Some("(");
                    let plain_import = in_use_statement && next != Some("as");
                    if !definition && !direct_call && !plain_import {
                        issues.push(format!(
                            "raw syscall function-item alias `{syscall}` at {path}:{}",
                            line_index + 1
                        ));
                    }
                    if next == Some("as") {
                        issues.push(format!(
                            "raw syscall function-item alias `{syscall}` at {path}:{}",
                            line_index + 1
                        ));
                    }
                }
            }
            if in_use_statement && normalized_line.contains(';') {
                in_use_statement = false;
            }
        }

        let normalized = code_without_strings
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect::<String>();
        for arity in 0..=6 {
            let syscall = format!("raw_syscall{arity}(");
            for (offset, _) in normalized.match_indices(&syscall) {
                let before = &normalized[..offset];
                if before.ends_with("fn") || before.chars().next_back().is_some_and(is_ident_char) {
                    continue;
                }
                let selector_tail = &normalized[offset + syscall.len()..];
                let selector_end = selector_tail
                    .find(|character| matches!(character, ',' | ')'))
                    .unwrap_or(selector_tail.len());
                let selector = &selector_tail[..selector_end];
                if selector.chars().any(|character| {
                    matches!(character, '+' | '-' | '*' | '/' | '%' | '|' | '&' | '^')
                }) || selector.contains("<<")
                    || selector.contains(">>")
                {
                    issues.push(format!(
                        "raw syscall selector must be a named constant or variable, not a composite expression `{selector}` in {path}"
                    ));
                }
            }
        }
    }

    issues
}

fn check_linux_nr94_residual_contract(
    operation: &str,
    source: &str,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    let code = rust_code_without_comments_and_strings(source);
    let normalized = normalize_rust_source(&code);
    let mut issues = Vec::new();
    let decoder = normalize_rust_source(&rust_code_without_comments_and_strings(operation));
    if decoder.matches("93|94=>Self::Exit{group:nr==94}").count() != 1
        || normalized
            .matches("Request::Exit{group}=>returnexit_request(tf,nr,pid,group)")
            .count()
            != 1
        || !normalized
            .contains("retire_linux_subject(pid,is_exit_group,ExitReason::Exited(status))")
    {
        issues.push(
            "the kernel must retain the exact Linux exit and exit_group routing arm".to_string(),
        );
    }
    for forbidden in [
        "SYS_EXO_LINUX_TERMINAL_ORIGIN_DEQUEUE",
        "SYS_EXO_LINUX_TERMINAL_ORIGIN_SUBMIT",
        "reserve_linux_terminal_origin",
    ] {
        if normalized.contains(forbidden) || decoder.contains(forbidden) {
            issues.push(format!(
                "Linux exit_group must reject retired terminal routing `{forbidden}`"
            ));
        }
    }
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "Linux nr94 residual routing contract\n  {}",
            issues.join("\n  ")
        ));
    }
}

fn rust_item_attached_attribute_inventory(source: &str, item_start: usize) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut cursor = item_start.min(bytes.len());
    let mut attributes = Vec::new();
    loop {
        while cursor != 0 && bytes[cursor - 1].is_ascii_whitespace() {
            cursor -= 1;
        }
        if cursor == 0 || bytes[cursor - 1] != b']' {
            break;
        }
        let mut depth = 0usize;
        let mut index = cursor;
        let mut attribute_start = None;
        while index != 0 {
            index -= 1;
            match bytes[index] {
                b']' => depth += 1,
                b'[' if depth != 0 => {
                    depth -= 1;
                    if depth == 0 {
                        if index != 0 && bytes[index - 1] == b'#' {
                            attribute_start = Some(index - 1);
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(start) = attribute_start else {
            break;
        };
        attributes.push(normalize_rust_source(&source[start..cursor]));
        cursor = start;
    }
    attributes.reverse();
    attributes
}

fn rust_production_code(source: &str) -> String {
    rust_code_without_cfg_test_items_exact(source)
}

fn rust_integer_expression_tokens_v1(source: &str) -> Vec<String> {
    rust_integer_tokens_in_code_v1(&rust_code_without_comments_and_strings(source))
}

fn rust_integer_tokens_in_code_v1(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'_' || byte.is_ascii_alphanumeric() || !byte.is_ascii() {
            // Keep non-ASCII names intact, including combining marks and
            // adjacent ASCII. Rust's non-ASCII Pattern_White_Space separates
            // tokens even when it follows the final character of a name.
            let start = index;
            while index < bytes.len() {
                let byte = bytes[index];
                if byte == b'_' || byte.is_ascii_alphanumeric() {
                    index += 1;
                } else if !byte.is_ascii() {
                    let ch = source[index..].chars().next().unwrap();
                    if matches!(
                        ch,
                        '\u{85}' | '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}'
                    ) {
                        break;
                    }
                    index += ch.len_utf8();
                } else {
                    break;
                }
            }
            if index == start {
                index += source[index..].chars().next().unwrap().len_utf8();
            } else {
                tokens.push(source[start..index].to_string());
            }
            continue;
        }
        if let Some(pair) = source.get(index..index + 2)
            && matches!(pair, "::" | "=>" | "<<" | ">>" | "&&" | "||")
        {
            tokens.push(pair.to_string());
            index += 2;
            continue;
        }
        if b"(){}[]:;,=.+-*/%|&^<>".contains(&byte) {
            tokens.push((byte as char).to_string());
        }
        index += 1;
    }
    tokens
}

fn parse_rust_integer_literal_v1(token: &str) -> Option<u128> {
    let (base, prefix) = if token.starts_with("0x") || token.starts_with("0X") {
        (16, 2)
    } else if token.starts_with("0o") || token.starts_with("0O") {
        (8, 2)
    } else if token.starts_with("0b") || token.starts_with("0B") {
        (2, 2)
    } else {
        (10, 0)
    };
    let tail = &token[prefix..];
    let valid = |character: char| match base {
        2 => matches!(character, '0' | '1'),
        8 => matches!(character, '0'..='7'),
        10 => character.is_ascii_digit(),
        16 => character.is_ascii_hexdigit(),
        _ => false,
    };
    let digit_end = tail
        .char_indices()
        .take_while(|(_, character)| *character == '_' || valid(*character))
        .last()
        .map_or(0, |(offset, character)| offset + character.len_utf8());
    let digits = tail[..digit_end].replace('_', "");
    if digits.is_empty() {
        return None;
    }
    let suffix = &tail[digit_end..];
    if !matches!(
        suffix,
        "" | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
    ) {
        return None;
    }
    u128::from_str_radix(&digits, base).ok()
}

fn evaluate_rust_integer_expression_v1(
    tokens: &[String],
    constants: &std::collections::BTreeMap<String, u128>,
) -> Option<u128> {
    struct Parser<'a> {
        tokens: &'a [String],
        constants: &'a std::collections::BTreeMap<String, u128>,
        cursor: usize,
    }
    impl Parser<'_> {
        fn primary(&mut self) -> Option<u128> {
            let token = self.tokens.get(self.cursor)?;
            if token == "(" {
                self.cursor += 1;
                let value = self.expression(0)?;
                (self.tokens.get(self.cursor)?.as_str() == ")").then_some(())?;
                self.cursor += 1;
                return Some(value);
            }
            if token == "+" {
                self.cursor += 1;
                return self.primary();
            }
            if token == "-" {
                self.cursor += 1;
                return 0u128.checked_sub(self.primary()?);
            }
            if let Some(value) = parse_rust_integer_literal_v1(token) {
                self.cursor += 1;
                return Some(value);
            }
            if token
                .as_bytes()
                .first()
                .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphabetic() || !byte.is_ascii())
            {
                let mut name = token.clone();
                self.cursor += 1;
                while self
                    .tokens
                    .get(self.cursor)
                    .is_some_and(|token| token == "::")
                {
                    self.cursor += 1;
                    name = self.tokens.get(self.cursor)?.clone();
                    self.cursor += 1;
                }
                return self.constants.get(&name).copied();
            }
            None
        }

        fn integer_cast_suffixes(&mut self) -> Option<()> {
            while self
                .tokens
                .get(self.cursor)
                .is_some_and(|token| token == "as")
            {
                self.cursor += 1;
                let ty = self.tokens.get(self.cursor)?.as_str();
                matches!(
                    ty,
                    "u8" | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "isize"
                )
                .then_some(())?;
                self.cursor += 1;
            }
            Some(())
        }

        fn expression(&mut self, minimum_precedence: u8) -> Option<u128> {
            let mut lhs = self.primary()?;
            self.integer_cast_suffixes()?;
            loop {
                let operator = self.tokens.get(self.cursor).map(String::as_str);
                let precedence = match operator {
                    Some("|") => 1,
                    Some("^") => 2,
                    Some("&") => 3,
                    Some("<<" | ">>") => 4,
                    Some("+" | "-") => 5,
                    Some("*" | "/" | "%") => 6,
                    _ => break,
                };
                if precedence < minimum_precedence {
                    break;
                }
                let operator = operator?.to_string();
                self.cursor += 1;
                let rhs = self.expression(precedence + 1)?;
                lhs = match operator.as_str() {
                    "|" => lhs | rhs,
                    "^" => lhs ^ rhs,
                    "&" => lhs & rhs,
                    "<<" => lhs.checked_shl(u32::try_from(rhs).ok()?)?,
                    ">>" => lhs.checked_shr(u32::try_from(rhs).ok()?)?,
                    "+" => lhs.checked_add(rhs)?,
                    "-" => lhs.checked_sub(rhs)?,
                    "*" => lhs.checked_mul(rhs)?,
                    "/" => lhs.checked_div(rhs)?,
                    "%" => lhs.checked_rem(rhs)?,
                    _ => return None,
                };
            }
            Some(lhs)
        }
    }
    let mut parser = Parser {
        tokens,
        constants,
        cursor: 0,
    };
    let value = parser.expression(0)?;
    (parser.cursor == tokens.len()).then_some(value)
}

fn resolved_rust_integer_constants_v1(
    source: &str,
    seed: &std::collections::BTreeMap<String, u128>,
) -> std::collections::BTreeMap<String, u128> {
    let tokens = rust_integer_expression_tokens_v1(source);
    resolved_rust_integer_constants_from_tokens_v1(&tokens, seed)
}

fn resolved_rust_integer_constants_from_tokens_v1(
    tokens: &[String],
    seed: &std::collections::BTreeMap<String, u128>,
) -> std::collections::BTreeMap<String, u128> {
    let mut declarations = Vec::new();
    let mut cursor = 0usize;
    while cursor < tokens.len() {
        // Only a named, typed declaration can supply an integer binding.
        // `const fn` / `const {}` are not declarations; a generic parameter
        // or an associated constant without an initializer must not consume
        // an '=' or ';' belonging to the next item.
        if tokens[cursor] != "const" || tokens.get(cursor + 2).map(String::as_str) != Some(":") {
            cursor += 1;
            continue;
        }
        let name = tokens[cursor + 1].clone();
        let boundary = |token: &str| matches!(token, ";" | "{" | "}" | "," | ">");
        let Some(equal) = (cursor + 3..tokens.len())
            .find(|index| tokens[*index] == "=" || boundary(&tokens[*index]))
            .filter(|index| tokens[*index] == "=")
        else {
            cursor += 1;
            continue;
        };
        let Some(end) = (equal + 1..tokens.len())
            .find(|index| boundary(&tokens[*index]))
            .filter(|index| tokens[*index] == ";")
        else {
            cursor += 1;
            continue;
        };
        declarations.push((name, &tokens[equal + 1..end]));
        cursor = end + 1;
    }
    let mut resolved = seed.clone();
    for _ in 0..=declarations.len() {
        let mut changed = false;
        for (name, expression) in &declarations {
            if resolved.contains_key(name) {
                continue;
            }
            if let Some(value) = evaluate_rust_integer_expression_v1(expression, &resolved) {
                resolved.insert(name.clone(), value);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    resolved
}

fn rust_dispatch_count_for_number_v1(
    source: &str,
    constants: &std::collections::BTreeMap<String, u128>,
    target: u128,
) -> usize {
    let tokens = rust_integer_expression_tokens_v1(source);
    let mut count = 0;
    for arrow in tokens
        .iter()
        .enumerate()
        .filter_map(|(index, token)| (token == "=>").then_some(index))
    {
        let start = (0..arrow)
            .rev()
            .find(|index| matches!(tokens[*index].as_str(), "{" | "}" | "," | ";"))
            .map_or(0, |index| index + 1);
        let selector = &tokens[start..arrow];
        if evaluate_rust_integer_expression_v1(selector, constants) == Some(target) {
            count += 1;
            continue;
        }
        let mut alternative_start = 0usize;
        for alternative_end in
            (0..=selector.len()).filter(|index| *index == selector.len() || selector[*index] == "|")
        {
            if evaluate_rust_integer_expression_v1(
                &selector[alternative_start..alternative_end],
                constants,
            ) == Some(target)
            {
                count += 1;
                break;
            }
            alternative_start = alternative_end.saturating_add(1);
        }
    }
    count
}

fn retired_syscall_508_resolves_v1(
    abi_source: &str,
    aarch64_source: &str,
    x86_64_source: &str,
) -> (bool, bool) {
    let empty = std::collections::BTreeMap::new();
    let abi_constants = resolved_rust_integer_constants_v1(abi_source, &empty);
    let assigned = abi_constants.values().any(|value| *value == 508);
    let aarch64_constants = resolved_rust_integer_constants_v1(aarch64_source, &abi_constants);
    let x86_64_constants = resolved_rust_integer_constants_v1(x86_64_source, &abi_constants);
    let dispatched = rust_dispatch_count_for_number_v1(aarch64_source, &aarch64_constants, 508)
        != 0
        || rust_dispatch_count_for_number_v1(x86_64_source, &x86_64_constants, 508) != 0;
    (assigned, dispatched)
}

fn collect_linux_terminal_control_endpoint_contract_issues(
    sources: LinuxTerminalControlEndpointSources<'_>,
) -> Vec<String> {
    const INITIAL_IMAGE_SYSCALLS: &[&str] = &[
        "SYS_EXO_CREATE_ENV_V3",
        "SYS_EXO_INITIAL_IMAGE_PREPARED",
        "SYS_EXO_SPAWN_ENDPOINT_BIND",
        "SYS_EXO_INITIAL_IMAGE_QUARANTINE",
        "SYS_EXO_CREATE_ENV_V3_RECONCILE",
        "SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE_RECONCILE",
        "SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE",
        "SYS_EXO_ABORT_ENV_RECONCILE",
    ];
    const PROTECTED_ENDPOINT_SYSCALLS: &[(&str, &str)] = &[
        (
            "SYS_EXO_EXECUTION_LIFECYCLE_BIND",
            "sys_exo_execution_lifecycle_bind_v1",
        ),
        (
            "SYS_EXO_EXECUTION_LIFECYCLE_OFFER_SUBMIT",
            "sys_exo_execution_lifecycle_offer_submit_v1",
        ),
        (
            "SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_DEQUEUE",
            "sys_exo_execution_lifecycle_endpoint_dequeue_v1",
        ),
        (
            "SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_ACK",
            "sys_exo_execution_lifecycle_endpoint_ack_v1",
        ),
        (
            "SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_DEQUEUE",
            "sys_exo_execution_lifecycle_creator_dequeue_v1",
        ),
        (
            "SYS_EXO_EXECUTION_LIFECYCLE_CREATOR_ACK",
            "sys_exo_execution_lifecycle_creator_ack_v1",
        ),
        (
            "SYS_EXO_PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFY",
            "sys_exo_protected_endpoint_local_projection_verify_v1",
        ),
    ];
    let mut issues = Vec::new();
    let normalize = |source: &str| {
        source
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect::<String>()
    };
    let normalized_abi = normalize(sources.abi_syscall);
    let normalized_aarch64_trap = normalize(sources.aarch64_trap);
    let normalized_x86_64_table = normalize(sources.x86_64_syscall_table);
    let (syscall_508_assigned, syscall_508_dispatched) = retired_syscall_508_resolves_v1(
        sources.abi_syscall,
        sources.aarch64_trap,
        sources.x86_64_syscall_table,
    );
    if syscall_508_assigned
        || normalized_abi.contains("pubconstSYS_EXO_CREATE_ENV:usize=")
        || normalized_abi.contains("pubconstSYS_EXO_CREATE_ENV=")
    {
        issues.push(
            "syscall 508 and unsuffixed SYS_EXO_CREATE_ENV are retired and must remain unassigned"
                .to_string(),
        );
    }
    if syscall_508_dispatched
        || normalized_aarch64_trap.contains("syscall::SYS_EXO_CREATE_ENV=>")
        || normalized_x86_64_table.contains("syscall_nr::SYS_EXO_CREATE_ENV=>")
    {
        issues.push(
            "retired syscall 508 must remain dispatch-free on both architectures".to_string(),
        );
    }
    let syscall_607_assigned = normalized_abi.split(';').any(|statement| {
        statement.starts_with("pubconstSYS_") && statement.ends_with(":usize=607")
    });
    if syscall_607_assigned
        || normalized_abi.contains("pubconstSYS_EXO_CREATE_ENV_V2:usize=")
        || normalized_abi.contains("pubconstSYS_EXO_CREATE_ENV_V2=")
    {
        issues.push(
            "syscall 607 must remain unassigned; removed SYS_EXO_CREATE_ENV_V2 descriptor restored"
                .to_string(),
        );
    }
    if normalized_aarch64_trap.contains("607=>")
        || normalized_x86_64_table.contains("607=>")
        || normalized_aarch64_trap.contains("syscall::SYS_EXO_CREATE_ENV_V2=>")
        || normalized_x86_64_table.contains("syscall_nr::SYS_EXO_CREATE_ENV_V2=>")
    {
        issues.push(
            "syscall 607 must remain dispatch-free so both architectures return ENOSYS".to_string(),
        );
    }
    for required in [
        "pubconstSYS_EXO_CREATE_ENV_V3:usize=617;",
        "pubconstSYS_EXO_INITIAL_IMAGE_PREPARED:usize=618;",
        "pubconstSYS_EXO_SPAWN_ENDPOINT_BIND:usize=619;",
        "pubconstSYS_EXO_INITIAL_IMAGE_QUARANTINE:usize=620;",
        "pubconstSYS_EXO_CREATE_ENV_V3_RECONCILE:usize=621;",
        "pubconstSYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE_RECONCILE:usize=622;",
        "pubconstSYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE:usize=623;",
        "pubconstSYS_EXO_ABORT_ENV_RECONCILE:usize=624;",
        "pubconstSYS_EXO_EXECUTION_LIFECYCLE_BIND:usize=625;",
        "pubconstSYS_EXO_EXECUTION_LIFECYCLE_OFFER_SUBMIT:usize=626;",
        "pubconstSYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_DEQUEUE:usize=627;",
        "pubconstSYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_ACK:usize=628;",
        "pubconstSYS_EXO_EXECUTION_LIFECYCLE_CREATOR_DEQUEUE:usize=629;",
        "pubconstSYS_EXO_EXECUTION_LIFECYCLE_CREATOR_ACK:usize=630;",
        "pubconstSYS_EXO_PROTECTED_ENDPOINT_LOCAL_PROJECTION_VERIFY:usize=631;",
        "pubconstSYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE:usize=632;",
        "pubconstSYS_EXO_OPAQUE_UART_RX_LEASE_V1:usize=634;",
        "pubconstSYS_EXO_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1:usize=635;",
        "pubconstSYS_EXO_ALLOC_UNMAPPED_RAM_V1:usize=636;",
        "pubconstSYS_EXO_ROOTFS_METADATA_V1:usize=653;",
        "pubconstSYS_EXO_LINUX_WORKSPACE_CHANNEL_V1:usize=654;",
        "pubconstSYS_EXO_LEND_SHARED_DMA_READ_V1:usize=655;",
        "pubconstSYS_EXO_BOOT_WALLCLOCK_BASE_V1:usize=656;",
        "pubconstSYS_EXO_MACHINE_POWER_V1:usize=657;",
        "pubconstSYS_EXO_CHANNEL_V1:usize=676;",
        "pubconstSYS_EXO_KERNEL_CODE_V1:usize=678;",
        "pubconstMAX_SYSCALL_NR:usize=SYS_EXO_KERNEL_CODE_V1;",
    ] {
        if !normalized_abi.contains(required) {
            issues.push(format!(
                "terminal endpoint ABI missing pinned marker `{required}`"
            ));
        }
    }
    for (syscall_name, handler) in PROTECTED_ENDPOINT_SYSCALLS {
        let aarch64_arm = sources
            .aarch64_trap
            .split_once(&format!("syscall::{syscall_name} =>"))
            .and_then(|(_, suffix)| suffix.split_once("return;"))
            .map(|(body, _)| body);
        if sources
            .aarch64_trap
            .matches(&format!("syscall::{syscall_name} =>"))
            .count()
            != 1
            || aarch64_arm.is_none_or(|body| {
                !body.contains(&format!("{handler}(")) || body.contains("ENOSYS")
            })
        {
            issues.push(format!(
                "AArch64 protected-endpoint D4 activation must have one exact `{handler}` dispatch for `{syscall_name}`"
            ));
        }
        let x86_marker = format!("syscall_nr::{syscall_name}=>{handler}");
        if sources
            .x86_64_syscall_table
            .matches(&format!("syscall_nr::{syscall_name} =>"))
            .count()
            != 1
            || !normalized_x86_64_table.contains(&x86_marker)
        {
            issues.push(format!(
                "x86_64 protected-endpoint D4 activation must have one exact `{handler}` dispatch for `{syscall_name}`"
            ));
        }
    }
    const LOCAL_INITIAL_IMAGE_COMMIT: &str = "SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE";
    let local_commit_aarch64 = sources
        .aarch64_trap
        .split_once("syscall::SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE =>")
        .and_then(|(_, suffix)| suffix.split_once("return;"))
        .map(|(body, _)| body);
    if sources
        .aarch64_trap
        .matches("syscall::SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE =>")
        .count()
        != 1
        || local_commit_aarch64.is_none_or(|body| {
            !body.contains("sys_exo_commit_local_initial_image(") || body.contains("ENOSYS")
        })
    {
        issues.push(format!(
            "AArch64 D4 activation must have one exact local initial-image commit dispatch `{LOCAL_INITIAL_IMAGE_COMMIT}`"
        ));
    }
    let local_commit_x86 = "syscall_nr::SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE=>sys_enosys";
    if sources
        .x86_64_syscall_table
        .matches("syscall_nr::SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE =>")
        .count()
        != 1
        || !normalized_x86_64_table.contains(local_commit_x86)
    {
        issues.push(format!(
            "x86_64 disconnected admission freeze must have one explicit ENOSYS dispatch `{LOCAL_INITIAL_IMAGE_COMMIT}`"
        ));
    }
    for syscall_name in INITIAL_IMAGE_SYSCALLS {
        if sources
            .aarch64_trap
            .matches(&format!("syscall::{syscall_name} =>"))
            .count()
            != 1
        {
            issues.push(format!(
                "{syscall_name} must have exactly one AArch64 trap dispatch"
            ));
        }
        let x86_marker = format!("syscall_nr::{syscall_name}=>sys_enosys");
        if sources
            .x86_64_syscall_table
            .matches(&format!("syscall_nr::{syscall_name} =>"))
            .count()
            != 1
            || !normalized_x86_64_table.contains(&x86_marker)
        {
            issues.push(format!(
                "x86_64 initial-image extension must have one explicit ENOSYS dispatch `{syscall_name}`"
            ));
        }
    }
    for (syscall_name, handler) in [
        ("SYS_EXO_CREATE_ENV_V3", "sys_exo_create_env_v3"),
        (
            "SYS_EXO_CREATE_ENV_V3_RECONCILE",
            "sys_exo_create_env_v3_reconcile",
        ),
        (
            "SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE_RECONCILE",
            "sys_exo_create_bootstrap_initial_image_reconcile",
        ),
        (
            "SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE",
            "sys_exo_create_bootstrap_initial_image",
        ),
    ] {
        let exact_dispatch = format!(
            "syscall::{syscall_name}=>{{letret={handler}(tf.x(0),tf.x(1),tf.x(2),tf.x(3),tf.x(4),tf.x(5));"
        );
        let exact_dispatch_rustfmt_trailing_comma = format!(
            "syscall::{syscall_name}=>{{letret={handler}(tf.x(0),tf.x(1),tf.x(2),tf.x(3),tf.x(4),tf.x(5),);"
        );
        if !normalized_aarch64_trap.contains(&exact_dispatch)
            && !normalized_aarch64_trap.contains(&exact_dispatch_rustfmt_trailing_comma)
        {
            issues.push(format!(
                "{syscall_name} must preserve exact AArch64 x0..x5 argument order"
            ));
        }
    }
    let reserved_pattern = RETIRED_LINUX_TERMINAL_SYSCALLS
        .iter()
        .map(|(_, selector, _, _)| format!("syscall::{selector}"))
        .collect::<Vec<_>>()
        .join("|");
    let reserved_arm =
        format!("{reserved_pattern}=>{{tf.set_x(0,-(errno::ENOSYSasi64)asu64);return;}}");
    let aarch64_code = rust_code_without_comments_and_strings(sources.aarch64_trap);
    if normalize(&aarch64_code).matches(&reserved_arm).count() != 1 {
        issues.push(
            "AArch64 reserved terminal syscall selectors must share one no-effect ENOSYS arm"
                .to_string(),
        );
    }
    let abi_constants = resolved_rust_integer_constants_v1(sources.abi_syscall, &BTreeMap::new());
    let aarch64_constants = resolved_rust_integer_constants_v1(&aarch64_code, &abi_constants);
    let x86_constants =
        resolved_rust_integer_constants_v1(sources.x86_64_syscall_table, &abi_constants);
    for &(number, selector, _, _) in RETIRED_LINUX_TERMINAL_SYSCALLS {
        if abi_constants.get(selector) != Some(&number)
            || abi_constants
                .values()
                .filter(|value| **value == number)
                .count()
                != 1
        {
            issues.push(format!(
                "reserved terminal syscall `{selector}` must be the only ABI constant at {number}"
            ));
        }
        if rust_identifier_count(&aarch64_code, selector) != 1
            || rust_dispatch_count_for_number_v1(&aarch64_code, &aarch64_constants, number) != 1
        {
            issues.push(format!(
                "AArch64 reserved terminal syscall selector `{selector}` must have one dispatch"
            ));
        }
        if !normalize(&rust_code_without_comments_and_strings(
            sources.x86_64_syscall_table,
        ))
        .contains("letmuttable:[Option<SyscallFn>;$len]=[None;$len];")
            || rust_identifier_count(sources.x86_64_syscall_table, selector) != 0
            || rust_dispatch_count_for_number_v1(
                sources.x86_64_syscall_table,
                &x86_constants,
                number,
            ) != 0
        {
            issues.push(format!(
                "x86_64 reserved terminal syscall selector `{selector}` must reach default ENOSYS"
            ));
        }
    }

    let native = rust_code_without_comments_and_strings(sources.service_binding);
    let dispatch = "syscall::SYS_EXO_LINUX_FWD_BIND=>{letret=crate::proc::compat_service_binding::nominate(current_pid,tf.x(0));";
    if normalized_aarch64_trap.matches(dispatch).count() != 1
        || rust_identifier_count(sources.linux_bridge, "nominate") != 0
    {
        issues.push(
            "Linux forwarding bind syscall must preserve the caller PID from the kernel"
                .to_string(),
        );
    }
    let nomination = extract_braced_item(&native, "fn nominate(").map(normalize);
    if nomination.is_none_or(|body| {
        !body.ends_with("{control_subject(caller).and_then(|()|bind(serviceasu32,crate::storage::workspace_runtime::reset)).map_or_else(|error|error,|()|0)}")
    }) {
        issues.push("Linux forwarding server bind loses ordered marker for authorization before native binding".to_string());
    }
    let Some(bind) = extract_braced_item(&native, "pub(crate) fn bind(").map(normalize) else {
        issues.push("missing native Linux forwarding server bind".to_string());
        return issues;
    };
    let mut previous = None;
    for marker in [
        "try_lock_linux_terminal_completion_lifecycle().ok_or(-EBUSY)?",
        "ifpid==0||!(alive(pid)||crate::proc::is_reserved_pid(pid)){returnErr(-ENOENT);}",
        "ifserver()==pid{returnOk(());}",
        "GENERATION.fetch_update(Ordering::AcqRel,Ordering::Acquire,",
        "reset();",
        "SERVER.store(pid,Ordering::Release);",
    ] {
        let position = bind.find(marker);
        if position.is_none() || position <= previous || bind.matches(marker).count() != 1 {
            issues.push(format!(
                "Linux forwarding server bind loses ordered marker `{marker}`"
            ));
        }
        previous = position;
    }
    if !bind.contains("current.checked_add(1).filter(|next|*next<=u32::MAXasu64)")
        || !bind.contains("}).map_err(|_|-EBUSY)?;")
    {
        issues.push("endpoint binding generation must fail closed before wrap".to_string());
    }
    let allowed_caller = extract_braced_item(&native, "fn control_subject(").map(normalize);
    if allowed_caller.is_none_or(|caller| {
        !caller.ends_with("{matchcaller{Some(crate::storage::ORCHESTRATOROS_PID|crate::storage::DISPLAYOS_PID)=>Ok(()),_=>Err(-abi::errno::EPERM),}}")
    }) {
        issues.push("Linux forwarding bind must validate the exact OrchestratorOS or DisplayOS caller".to_string());
    }
    let alive = extract_braced_item(&native, "pub(crate) fn alive(").map(normalize);
    let server = extract_braced_item(&native, "pub(crate) fn server()").map(normalize);
    if alive.is_none_or(|target| {
        !target.ends_with("{pid!=0&&crate::proc::PROC_TABLE.lock().get_opt(pid).is_some()}")
    }) || server.is_none_or(|body| !body.ends_with("{SERVER.load(Ordering::Acquire)}"))
        || !bind.contains(
            "ifpid==0||!(alive(pid)||crate::proc::is_reserved_pid(pid)){returnErr(-ENOENT);}",
        )
    {
        issues.push(
            "Linux forwarding bind must validate the exact live or reserved target PID".to_string(),
        );
    }

    issues
}

#[allow(clippy::too_many_arguments)]
fn check_fail_stop_convergence(
    proc_source: &str,
    proc_mem: &str,
    context: &str,
    mapping_lease: &str,
    hint_adapter: &str,
    waitset: &str,
    hint_core: &str,
    res_table: &str,
    stop_primitive: &str,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    let issues = collect_fail_stop_convergence_issues(
        proc_source,
        proc_mem,
        context,
        mapping_lease,
        hint_adapter,
        waitset,
        hint_core,
        res_table,
        stop_primitive,
    );
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "Terminal post-frontier fail-stop convergence contract\n  {}",
            issues.join("\n  ")
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_fail_stop_convergence_issues(
    proc_source: &str,
    proc_mem: &str,
    context: &str,
    mapping_lease: &str,
    hint_adapter: &str,
    waitset: &str,
    hint_core: &str,
    res_table: &str,
    stop_primitive: &str,
) -> Vec<String> {
    let mut issues = Vec::new();
    let primitive_call = "crate::stop::kernel_stop(";
    // Every terminal fail-stop converges on the single stop primitive. No
    // owner keeps its own park, spin or interrupt-mask detour.
    let converges = |item: &str| {
        let normalized = normalize_rust_source(item);
        normalized.contains(primitive_call)
            && !normalized.contains("loop{")
            && !normalized.contains("\"wfi\"")
            && !normalized.contains("spin_loop")
            && !normalized.contains("daifset")
    };
    for (source, owner, signature) in [
        (
            proc_source,
            "ProcGroupExit",
            "pub(crate) fn proc_group_exit_preclaimed_fail_stop() -> !",
        ),
        (
            context,
            "selected target install",
            "fn direct_dispatch_fail_stop() -> !",
        ),
        (
            mapping_lease,
            "MappingLease",
            "fn mapping_lease_terminal_fail_stop() -> !",
        ),
        (
            hint_adapter,
            "scheduler hint adapter",
            "fn hint_adapter_fail_stop() -> !",
        ),
        (waitset, "waitset", "fn waitset_terminal_fail_stop() -> !"),
    ] {
        let Some(fail_stop) = extract_braced_item(source, signature) else {
            issues.push(format!("missing {owner} fail-stop"));
            continue;
        };
        if !converges(fail_stop) {
            issues.push(format!(
                "{owner} fail-stop must converge through the single stop primitive"
            ));
        }
    }
    let proc_mem_fail_stop =
        extract_braced_item(proc_mem, "fn proc_mem_owner_terminal_fail_stop() -> !");
    let page_table_fail_stop = extract_braced_item(
        proc_mem,
        "pub(crate) fn page_table_mutation_invariant_fail_stop() -> !",
    );
    if !proc_mem_fail_stop.is_some_and(|item| {
        let normalized = normalize_rust_source(item);
        normalized.contains("page_table_mutation_invariant_fail_stop()")
            && rust_non_definition_call_count(item, "page_table_mutation_invariant_fail_stop") == 1
    }) || !page_table_fail_stop.is_some_and(converges)
    {
        issues.push(
            "ProcMem fail-stop must delegate exactly once to the page-table invariant owner that converges through the single stop primitive"
                .to_string(),
        );
    }

    // The primitive records first and then parks; nothing else in the Kernel
    // parks a stopped core.
    match extract_braced_item(stop_primitive, "pub(crate) fn kernel_stop_with(") {
        Some(entry) => {
            let normalized = normalize_rust_source(entry);
            let order = [
                "arch::mask_interrupts()",
                "KAGIROI_STOP_V1.claim(core)",
                "publish(claim,request,arch::frames(core))",
                "arch::after_publish()",
                "arch::park()",
            ]
            .map(|needle| normalized.find(needle));
            if order.iter().any(Option::is_none) || !order.windows(2).all(|pair| pair[0] < pair[1])
            {
                issues.push(
                    "stop primitive must mask, claim, publish the record, flush its output and park in that order"
                        .to_string(),
                );
            }
        }
        None => issues.push("missing single stop primitive".to_string()),
    }
    for (source, owner, signature) in [
        (
            hint_core,
            "architecture-neutral hint core",
            "fn hint_mailbox_fail_stop() -> !",
        ),
        (
            res_table,
            "architecture-neutral RES core",
            "fn res_group_exit_terminal_fail_stop() -> !",
        ),
    ] {
        let Some(fail_stop) = extract_braced_item(source, signature) else {
            issues.push(format!("missing {owner} fail-stop"));
            continue;
        };
        if !converges(fail_stop) {
            issues.push(format!(
                "{owner} must resolve its fatal branch to the single stop primitive"
            ));
        }
    }

    issues
}

// Select from raw source before cfg projection: inactive, nested and duplicate
// declarations cannot impersonate the production owner. The existing lexical
// span/depth and raw attribute helpers keep comments and literals out of scope.
fn boundary_exact_root_item_with_attributes<'a>(
    source: &'a str,
    signature: &str,
    expected_attributes: &[&str],
) -> Option<&'a str> {
    let masked = rust_code_without_comments_preserving_literals(source);
    let (start, end) = raw_root_item_range(&masked, signature, false)?;
    let attributes = rust_item_attached_attribute_inventory(&masked, start);
    if !attributes
        .iter()
        .map(String::as_str)
        .eq(expected_attributes.iter().copied())
        || rust_token_pattern_count(&masked, signature) != 1
        || RawRustSource::new(&masked)
            .top_level_item(signature)
            .is_none()
    {
        return None;
    }
    source.get(start..end)
}

fn check_versioned_hint_contract(
    core_source: &str,
    adapter_source: &str,
    legacy_source_present: bool,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    let issues =
        collect_versioned_hint_contract_issues(core_source, adapter_source, legacy_source_present);
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "versioned scheduler hint custody contract\n  {}",
            issues.join("\n  ")
        ));
    }
}

fn collect_versioned_hint_contract_issues(
    core_source: &str,
    adapter_source: &str,
    legacy_source_present: bool,
) -> Vec<String> {
    let mut issues = Vec::new();
    if legacy_source_present {
        issues.push("legacy unversioned kernel/src/sched_hint.rs must remain absent".to_string());
    }
    for required in [
        "pub struct HintMailboxV1<const CORES: usize>",
        "pid: AtomicU32",
        "control: AtomicU64",
        "const PHASE_BITS: u32 = 3",
        "const NONCE_MAX: u64 = u64::MAX >> PHASE_BITS",
        "Publishing = 1",
        "Available = 2",
        "Taken = 3",
        "RetirementSealed = 4",
        "PhantomData<*mut ()>",
    ] {
        if !core_source.contains(required) {
            issues.push(format!("versioned hint core loses `{required}`"));
        }
    }
    if core_source.contains("wrapping_add")
        || core_source.contains("wrapping_sub")
        || core_source.contains(".min(CORES - 1)")
        || core_source.contains("% CORES")
    {
        issues.push(
            "hint core must reject aliasing and nonce reuse instead of wrapping/clamping"
                .to_string(),
        );
    }

    let slot_lookup = extract_braced_item(core_source, "fn slot(&self, core_id: usize)");
    if !slot_lookup.is_some_and(|item| {
        item.contains("self.slots")
            && item.contains(".get(core_id)")
            && item.contains("HintMailboxErrorV1::CoreOutOfRange { core_id }")
    }) {
        issues.push("hint core index lookup must reject every out-of-range core".to_string());
    }

    let seal = extract_braced_item(core_source, "pub fn seal_retiring_members(");
    if !seal.is_some_and(|item| {
        item.contains("HintPhaseV1::RetirementSealed")
            && item.contains("rollback_sealed_prefix")
            && item.contains("phase == HintPhaseV1::Publishing")
            && item.contains("phase != HintPhaseV1::Available")
    }) || !core_source.contains("pub fn commit_infallible(mut self)")
        || !core_source.contains("impl<const CORES: usize> Drop for HintRetirementSealV1")
    {
        issues.push(
            "retirement hint cleanup must retain a reversible exact all-core seal".to_string(),
        );
    }

    for required in [
        "const MAX_CORES: usize = crate::sched::arch::MAX_CORE",
        "static NEXT_HINT: ProductionHintMailboxV1 = ProductionHintMailboxV1::new()",
        "static HINT_TAKE_PID_OWNER: [AtomicU32; crate::proc::MAX_ENVS]",
        "begin_introduction(pid)",
        "begin_runtime_generation_operation(pid)",
        "NEXT_HINT.publish(core_id, pid)",
        "NEXT_HINT.take_exact(identity)",
        "NEXT_HINT.seal_retiring_members(members)",
        "pub(crate) struct ProductionHintTakeV1",
    ] {
        if !adapter_source.contains(required) {
            issues.push(format!("hint architecture adapter loses `{required}`"));
        }
    }
    if adapter_source.contains("const MAX_CORES: usize = 8")
        || adapter_source.contains(".min(MAX_CORES - 1)")
        || adapter_source.contains("NEXT_PID")
        || adapter_source.contains("AtomicU64")
    {
        issues.push("hint adapter must not own aliased or duplicate mailbox state".to_string());
    }
    for forbidden in ["mem::forget", "ManuallyDrop", "Box::leak", "wrapping_add"] {
        if core_source.contains(forbidden) || adapter_source.contains(forbidden) {
            issues.push(format!(
                "hint custody exposes forbidden escape `{forbidden}`"
            ));
        }
    }
    issues
}

fn collect_versioned_hint_repo_wide_issues(sources: &[(&str, &str)]) -> Vec<String> {
    let mut issues = Vec::new();
    let expected_take = BTreeMap::from([
        (AARCH64_SELECTED_DISPATCH_PATH, 2usize),
        (X86_64_INTERRUPTS_PATH, 2usize),
        (X86_64_SYSCALL_PRELUDE_IO_PATH, 2usize),
    ]);
    let expected_take_identifiers = BTreeMap::from([
        (SCHED_HINT_ADAPTER_PATH, 1usize),
        (AARCH64_SELECTED_DISPATCH_PATH, 2usize),
        (X86_64_INTERRUPTS_PATH, 2usize),
        (X86_64_SYSCALL_PRELUDE_IO_PATH, 2usize),
    ]);
    let expected_seal = BTreeMap::from([(AARCH64_PROC_PATH, 1usize)]);
    // hint_core.rs: 1 definition + 10 host-test calls on local mailboxes.
    let expected_seal_identifiers = BTreeMap::from([
        (SCHED_HINT_CORE_PATH, 11usize),
        (SCHED_HINT_ADAPTER_PATH, 3usize),
        (AARCH64_PROC_PATH, 1usize),
    ]);
    for (path, source) in sources {
        let take_count = source
            .matches("crate::sched::hint::take_next_exact(")
            .count();
        let expected_take_count = expected_take
            .iter()
            .find_map(|(expected_path, count)| path.ends_with(expected_path).then_some(*count))
            .unwrap_or(0);
        if take_count != expected_take_count {
            issues.push(format!(
                "exact hint take caller inventory drift at {path}: expected={expected_take_count} actual={take_count}"
            ));
        }
        let take_identifier_count = rust_identifier_count(source, "take_next_exact");
        let expected_take_identifier_count = expected_take_identifiers
            .iter()
            .find_map(|(expected_path, count)| path.ends_with(expected_path).then_some(*count))
            .unwrap_or(0);
        if take_identifier_count != expected_take_identifier_count {
            issues.push(format!(
                "exact hint take lexical identifier inventory drift at {path}: expected={expected_take_identifier_count} actual={take_identifier_count}"
            ));
        }
        let seal_count = source
            .matches("crate::sched::hint::seal_retiring_members(")
            .count();
        let expected_seal_count = expected_seal
            .iter()
            .find_map(|(expected_path, count)| path.ends_with(expected_path).then_some(*count))
            .unwrap_or(0);
        if seal_count != expected_seal_count {
            issues.push(format!(
                "hint retirement seal caller inventory drift at {path}: expected={expected_seal_count} actual={seal_count}"
            ));
        }
        let seal_identifier_count = rust_identifier_count(source, "seal_retiring_members");
        let expected_seal_identifier_count = expected_seal_identifiers
            .iter()
            .find_map(|(expected_path, count)| path.ends_with(expected_path).then_some(*count))
            .unwrap_or(0);
        if seal_identifier_count != expected_seal_identifier_count {
            issues.push(format!(
                "hint retirement seal lexical identifier inventory drift at {path}: expected={expected_seal_identifier_count} actual={seal_identifier_count}"
            ));
        }
    }

    let source_for = |path: &str| {
        sources
            .iter()
            .find_map(|(candidate, source)| candidate.ends_with(path).then_some(*source))
    };
    for (path, item_start, exact_call) in [
        (
            AARCH64_SELECTED_DISPATCH_PATH,
            "fn select_exact_hint_dispatch(",
            "crate::sched::hint::take_next_exact(",
        ),
        (
            AARCH64_SELECTED_DISPATCH_PATH,
            "fn pull_next_dispatch_with_eligibility(",
            "crate::sched::hint::take_next_exact(",
        ),
        (
            X86_64_INTERRUPTS_PATH,
            "extern \"C\" fn timer_interrupt_handler_tf(",
            "crate::sched::hint::take_next_exact(",
        ),
        (
            AARCH64_PROC_PATH,
            "fn prepare_pid_runtime_generation_retirement_with_preclaimed_release(",
            "crate::sched::hint::seal_retiring_members(",
        ),
    ] {
        let Some(source) = source_for(path) else {
            issues.push(format!("missing hint consumer source at {path}"));
            continue;
        };
        let Some(item) = extract_braced_item(source, item_start) else {
            issues.push(format!(
                "missing sealed hint consumer `{item_start}` at {path}; source_len={}",
                source.len()
            ));
            continue;
        };
        let expected_direct_calls = if path == X86_64_INTERRUPTS_PATH
            && item_start == "extern \"C\" fn timer_interrupt_handler_tf("
        {
            2
        } else {
            1
        };
        if item.matches(exact_call).count() != expected_direct_calls {
            issues.push(format!(
                "sealed hint consumer `{item_start}` must retain {expected_direct_calls} direct canonical call(s) `{exact_call}`"
            ));
        }
        let exact_aarch_preclaimed_fail_stop = path == AARCH64_PROC_PATH
            && item_start
                == "fn prepare_pid_runtime_generation_retirement_with_preclaimed_release("
            && item.matches("core::mem::forget(address_identity);").count() == 1
            && item.matches("mem::forget").count() == 1
            && markers_appear_in_order(
                item,
                &[
                    "if failure_posture.must_retain_exact_authorities()",
                    "core::mem::forget(address_identity);",
                    "exclusive.quarantine_and_fail_stop();",
                    "proc_group_exit_preclaimed_fail_stop();",
                ],
            );
        if item.contains("mem::forget") && !exact_aarch_preclaimed_fail_stop {
            issues.push(format!(
                "sealed hint consumer `{item_start}` exposes custody escape `mem::forget`"
            ));
        }
        for forbidden in ["ManuallyDrop", "Box::leak"] {
            if item.contains(forbidden) {
                issues.push(format!(
                    "sealed hint consumer `{item_start}` exposes custody escape `{forbidden}`"
                ));
            }
        }
    }
    let scalar_dispatch = collect_rust_identifier_inventory(sources, "pull_next_pid");
    if !scalar_dispatch.is_empty() {
        issues.push(format!(
            "production scalar selected-dispatch API `pull_next_pid` must remain absent: identifiers={scalar_dispatch:?}"
        ));
    }
    issues
}

fn reservation_attach_uses_retained_resource_mutation(source: &str) -> bool {
    let Some(attach) = boundary_exact_root_item_with_attributes(source, "pub fn attach(", &[])
    else {
        return false;
    };
    let compact = rust_lexical_tokens(attach).join("");
    let prefix = concat!(
        "pubfnattach(owner_pid:u32,cap:&Capability,pid:u32)->Result<(),Error>{",
        "ifpid==0{returnErr(Error::Invalid);}",
        "let_resource_mutation=crate::sched::execution_retirement::begin_resource_mutation(pid)",
        ".map_err(|error|{usecrate::sched::execution_retirement_core::ExecutionRetirementErrorV1;",
        "matcherror{ExecutionRetirementErrorV1::InvalidPid|ExecutionRetirementErrorV1::SlotOutOfRange=>Error::Invalid,",
        "_=>Error::Busy,}})?;",
    );
    let guard = compact.find("begin_resource_mutation(pid)");
    let operation = compact.find("slot_operation_by_res_id(res)?");
    let slot_cas =
        compact.find(".attached_pid.compare_exchange(0,pid,Ordering::AcqRel,Ordering::Acquire)");
    let binding_cas = compact
        .find("binding.compare_exchange(0,expected_binding,Ordering::AcqRel,Ordering::Acquire)");
    compact.starts_with(prefix)
        && matches!((guard, operation, slot_cas, binding_cas),
            (Some(guard), Some(operation), Some(slot_cas), Some(binding_cas))
                if guard < operation && operation < slot_cas && slot_cas < binding_cas)
        && compact.contains("slot.owner_pid.load(Ordering::Acquire)!=owner_pid")
        && compact.contains("encode_pid_res_binding(pid,res.payload())")
        && rust_identifier_count(attach, "_resource_mutation") == 1
        && rust_crate_path_counts(source)
            .get("crate::sched::execution_retirement::begin_resource_mutation")
            == Some(&1)
        && !rust_crate_path_counts(source)
            .contains_key("crate::sched::execution_retirement::begin_introduction")
        && compact.ends_with("Ok(())}")
}

fn collect_rust_identifier_inventory(
    sources: &[(&str, &str)],
    identifier: &str,
) -> BTreeMap<String, usize> {
    let mut inventory = BTreeMap::new();
    for (path, source) in sources {
        let count = rust_identifier_count(source, identifier);
        if count != 0 {
            inventory.insert((*path).to_string(), count);
        }
    }
    inventory
}

fn collect_rust_non_definition_call_inventory(
    sources: &[(&str, &str)],
    identifier: &str,
) -> BTreeMap<String, usize> {
    let mut inventory = BTreeMap::new();
    for (path, source) in sources {
        let count = rust_non_definition_call_count(source, identifier);
        if count != 0 {
            inventory.insert((*path).to_string(), count);
        }
    }
    inventory
}

fn rust_identifier_count(source: &str, identifier: &str) -> usize {
    if identifier.is_ascii() && !source.contains(identifier) {
        return 0;
    }
    rust_lexical_tokens(source)
        .iter()
        .filter(|token| token.as_str() == identifier)
        .count()
}

fn rust_non_definition_call_count(source: &str, identifier: &str) -> usize {
    if identifier.is_ascii() && !source.contains(identifier) {
        return 0;
    }
    rust_non_definition_call_count_from_tokens_v1(&rust_lexical_tokens(source), identifier)
}

fn rust_non_definition_call_count_from_tokens_v1(tokens: &[String], identifier: &str) -> usize {
    tokens
        .windows(3)
        .filter(|window| window[0] != "fn" && window[1] == identifier && window[2] == "(")
        .count()
}

fn rust_token_pattern_count(source: &str, pattern: &str) -> usize {
    let pattern = rust_lexical_tokens(pattern);
    if pattern.is_empty() {
        return 0;
    }
    rust_lexical_tokens(source)
        .windows(pattern.len())
        .filter(|tokens| *tokens == pattern.as_slice())
        .count()
}

fn rust_crate_path_counts(source: &str) -> BTreeMap<String, usize> {
    let tokens = rust_lexical_tokens(source);
    let mut paths = BTreeMap::new();
    let mut index = 0usize;
    while index + 3 < tokens.len() {
        if tokens[index] != "crate" || tokens[index + 1] != ":" || tokens[index + 2] != ":" {
            index += 1;
            continue;
        }
        let mut path = String::from("crate");
        let mut cursor = index + 3;
        while cursor < tokens.len() && is_rust_identifier_token(&tokens[cursor]) {
            path.push_str("::");
            path.push_str(&tokens[cursor]);
            cursor += 1;
            if cursor + 2 >= tokens.len() || tokens[cursor] != ":" || tokens[cursor + 1] != ":" {
                break;
            }
            cursor += 2;
        }
        *paths.entry(path).or_insert(0) += 1;
        index = cursor;
    }
    paths
}

fn ambiguous_raw_syscall_identifiers(source: &str) -> Vec<String> {
    let tokens = rust_lexical_tokens(source);
    [0, 1, 2, 3, 4, 6]
        .into_iter()
        .map(|arity| format!("raw_syscall{arity}"))
        .filter(|identifier| tokens.iter().any(|token| token == identifier))
        .collect()
}

/// The tokens of [`rust_lexical_tokens`], one at a time and in order, so a
/// caller that decides on the first few tokens does not lex the rest of the
/// source (#195).

/// The tokens of [`rust_lexical_tokens`] lexed only as far as a caller has
/// looked: `get(index)` is `rust_lexical_tokens(source).get(index)`.

fn collect_execution_introduction_publication_inventory_issues(
    workspace_root: &Path,
    sources: &[(&str, &str)],
) -> Vec<String> {
    let mut issues = Vec::new();
    let workspace_prefix = format!("{}/", workspace_root.display());
    // The collector supplies absolute paths; test fixtures also use canonical
    // relative paths. Strip only this known root, never an arbitrary suffix.
    let sources = sources
        .iter()
        .map(|(path, source)| {
            (
                path.strip_prefix(workspace_prefix.as_str()).unwrap_or(path),
                *source,
            )
        })
        .collect::<Vec<_>>();
    let mut seen_paths = BTreeSet::new();
    for (path, _) in &sources {
        if !seen_paths.insert(*path) {
            issues.push(format!("duplicate execution publication source: {path}"));
        }
    }
    let expected = BTreeMap::from([
        (AARCH64_IRQ_BIND_PATH.to_string(), 1usize),
        (
            "kernel/src/arch/aarch64/syscall/stats_cap_iommu.rs".to_string(),
            1usize,
        ),
        (AARCH64_SCHED_PATH.to_string(), 5usize),
        // bccd084c3 and 6899e2722 folded the three selected-dispatch sources
        // into the one `claim_dispatch_guards` introduction.
        (AARCH64_SELECTED_DISPATCH_PATH.to_string(), 1usize),
        (AARCH64_USERMODE_CONTEXT_PATH.to_string(), 1usize),
        (X86_64_EXECUTION_PATH.to_string(), 1usize),
        ("kernel/src/proc/initial_image.rs".to_string(), 1usize),
        // The resume token is published under the lease's live introductions.
        ("kernel/src/sched/handoff.rs".to_string(), 2usize),
        (SCHED_HINT_ADAPTER_PATH.to_string(), 1usize),
    ]);
    let reservation_source = sources
        .iter()
        .find_map(|(path, source)| (*path == SCHED_RESERVATION_PATH).then_some(*source));
    if !reservation_source.is_some_and(reservation_attach_uses_retained_resource_mutation) {
        issues.push("reservation attachment must retain the exact resource-mutation guard before its binding CAS, without execution introduction".to_string());
    }
    let mut actual = BTreeMap::new();
    for (path, source) in &sources {
        if *path == AARCH64_SCHED_PATH {
            let production = rust_production_code(source);
            let initial_peer = extract_braced_item(
                &production,
                "pub(crate) fn publish_initial_pair_peer_run_queue_infallible(",
            )
            .map(normalize_rust_source);
            if !initial_peer.as_deref().is_some_and(|owner| {
                ["boot", "peer"].iter().all(|role| {
                    owner.contains(&format!(
                        "let_{role}_introduction=crate::sched::execution_retirement::begin_introduction({role}_pid).unwrap_or_else(|_|pid_state_terminal_fail_stop());"
                    )) && !owner.contains(&format!("drop(_{role}_introduction)"))
                }) && owner.matches("::begin_introduction(").count() == 2
            }) {
                issues.push(
                    "initial peer publication must retain exact boot/peer production introduction guards on its installed-pair owner"
                        .to_string(),
                );
            }
        }
        let count = rust_crate_path_counts(source)
            .get("crate::sched::execution_retirement::begin_introduction")
            .copied()
            .unwrap_or(0);
        if count != 0 {
            actual.insert((*path).to_string(), count);
        }
        if source.contains("EXECUTION_RETIREMENT.begin_introduction(") {
            issues.push(format!(
                "raw production execution-retirement static bypass at {path}"
            ));
        }
        issues.extend(proc_table_guard_reentrant_publication_issues(path, source));
    }
    if actual != expected {
        issues.push(format!(
            "all execution publication callsites must use the production wrapper exactly: actual={actual:?}"
        ));
    }
    issues
}

fn proc_table_guard_reentrant_publication_issues(path: &str, source: &str) -> Vec<String> {
    let tokens = rust_lexical_tokens(source);
    let mut issues = Vec::new();
    let mut guards: Vec<(String, usize)> = Vec::new();
    let mut brace_depth = 0usize;
    let mut statement_start = 0usize;
    let mut index = 0usize;
    while index < tokens.len() {
        match tokens[index].as_str() {
            "{" => {
                brace_depth += 1;
                statement_start = index + 1;
            }
            "}" => {
                guards.retain(|(_, depth)| *depth < brace_depth);
                brace_depth = brace_depth.saturating_sub(1);
                statement_start = index + 1;
            }
            ";" => {
                let statement = &tokens[statement_start..=index];
                if let Some(name) = direct_proc_table_guard_binding(statement) {
                    guards.push((name, brace_depth));
                }
                statement_start = index + 1;
            }
            "drop" if tokens.get(index + 1).is_some_and(|token| token == "(") => {
                if let Some(name) = tokens.get(index + 2) {
                    guards.retain(|(guard, _)| guard != name);
                }
            }
            "begin_introduction" | "wake_pid" | "set_next"
                if tokens.get(index + 1).is_some_and(|token| token == "(")
                    && !guards.is_empty() =>
            {
                issues.push(format!(
                    "ProcTable guard may cross `{}` publication call in {path}: guards={:?}",
                    tokens[index], guards
                ));
            }
            _ => {}
        }
        index += 1;
    }
    issues
}

fn direct_proc_table_guard_binding(statement: &[String]) -> Option<String> {
    let mut cursor = 0usize;
    if statement.get(cursor).is_none_or(|token| token != "let") {
        return None;
    }
    cursor += 1;
    if statement.get(cursor).is_some_and(|token| token == "mut") {
        cursor += 1;
    }
    let name = statement.get(cursor)?.clone();
    if !is_rust_identifier_token(&name)
        || statement.get(cursor + 1).is_none_or(|token| token != "=")
    {
        return None;
    }
    let rhs = &statement[cursor + 2..];
    let direct = ["PROC_TABLE", ".", "lock", "(", ")", ";"];
    let qualified = [
        "crate",
        ":",
        ":",
        "proc",
        ":",
        ":",
        "PROC_TABLE",
        ".",
        "lock",
        "(",
        ")",
        ";",
    ];
    (rhs.iter().map(String::as_str).eq(direct) || rhs.iter().map(String::as_str).eq(qualified))
        .then_some(name)
}

fn rust_scoped_lexical_token_spans(source: &str, tokens: &[String]) -> Option<Vec<(usize, usize)>> {
    let source = rust_code_without_comments_and_strings(source);
    let is_word = |byte: u8| byte == b'_' || byte.is_ascii_alphanumeric();
    let mut spans = Vec::with_capacity(tokens.len());
    let mut cursor = 0usize;
    for token in tokens {
        let word_like = token.as_bytes().iter().copied().all(is_word);
        let mut search = cursor;
        let (start, end) = loop {
            let relative = source.get(search..)?.find(token)?;
            let start = search + relative;
            let end = start + token.len();
            let left_is_word = start
                .checked_sub(1)
                .and_then(|index| source.as_bytes().get(index))
                .copied()
                .is_some_and(is_word);
            let right_is_word = source.as_bytes().get(end).copied().is_some_and(is_word);
            if !word_like || (!left_is_word && !right_is_word) {
                break (start, end);
            }
            search = start + source[start..].chars().next()?.len_utf8();
        };
        spans.push((start, end));
        cursor = end;
    }
    Some(spans)
}

fn check_aarch64_paging_phys_kva_guard(
    src: &str,
    failures: &mut Vec<String>,
    pass_count: &mut usize,
) {
    let issues = collect_aarch64_paging_phys_kva_issues(src);
    if issues.is_empty() {
        *pass_count += 1;
    } else {
        failures.push(format!(
            "{}:\n  {}",
            AARCH64_PAGING_PATH,
            issues.join("\n  ")
        ));
    }
}

fn collect_aarch64_paging_phys_kva_issues(src: &str) -> Vec<String> {
    let mut issues = Vec::new();

    for marker in AARCH64_PAGING_PHYS_KVA_MARKERS {
        if !src.contains(marker) {
            issues.push(format!(
                "missing phys/KVA paging boundary marker: {}",
                marker
            ));
        }
    }

    let reclaim_inventory = extract_braced_item(
        src,
        "pub(crate) unsafe fn inventory_reclaim_user_tables_and_bootinfo_in_context(",
    );
    if !reclaim_inventory.is_some_and(|item| {
        let normalized = normalize_rust_source(item);
        let binding = normalized.find("letl1_boot_phys=");
        let typed_pointer = normalized.find("table_const_ptr_from_phys(l1_boot_phys)");
        matches!(
            (binding, typed_pointer),
            (Some(binding), Some(typed_pointer))
                if binding < typed_pointer
                    && !normalized[binding..typed_pointer].contains(".as_u64()")
        ) && !normalized.contains("PhysAddr::new(l1_boot_phys)")
    }) {
        issues.push(
            "descriptor-derived l1_boot_phys must remain a PhysAddr through its table pointer conversion"
                .to_string(),
        );
    }

    for (idx, line) in src.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.contains("as *mut PageTable") || trimmed.contains("as *const PageTable") {
            issues.push(format!(
                "forbidden raw PageTable pointer cast at line {}: {}; use table_ptr_from_phys/table_const_ptr_from_phys or set_table_kva",
                idx + 1,
                trimmed
            ));
        }
        if trimmed.contains("| TABLE") && trimmed.contains("KERNEL_PHYS_OFFSET") {
            issues.push(format!(
                "table descriptor appears to include a high-half KVA at line {}: {}; descriptors must be built from PhysAddr",
                idx + 1,
                trimmed
            ));
        }
        if trimmed.contains("& 0x0000_FFFF_FFFF_F000")
            && (trimmed.contains("as *mut") || trimmed.contains("as *const"))
        {
            issues.push(format!(
                "descriptor address bits cast directly to pointer at line {}: {}; decode to PhysAddr then convert through phys_addr_to_kva",
                idx + 1,
                trimmed
            ));
        }
    }

    issues
}

#[cfg(test)]
#[path = "boundary_lexical_tests.rs"]
mod lexical_scan_tests;

#[cfg(all(test, unix))]
#[path = "tests/broker_binary_reader.rs"]
pub(crate) mod broker_binary_reader_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn source_batches_keep_duplicate_sites_in_order_and_propagate_panics() {
        let sources = (0..97)
            .map(|index| {
                (
                    format!("file-{}.rs", index % 5),
                    if index % 3 == 0 {
                        "const 種: u32 = 8; fn bad() { let resource_type = 種; }"
                    } else {
                        "fn ok() {}"
                    }
                    .to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let expected = super::scan_type_08_sources(&sources);
        assert_eq!(expected.len(), 33);
        assert_eq!(
            super::scan_source_batches(&sources, super::scan_type_08_sources),
            expected
        );
        let result = std::panic::catch_unwind(|| {
            super::scan_source_batches(&sources, |batch| {
                assert!(!std::ptr::eq(
                    batch.last().unwrap(),
                    sources.last().unwrap()
                ));
                Vec::<()>::new()
            })
        });
        assert!(result.is_err());
    }

    #[test]
    fn rust_comment_projections_preserve_offsets_and_literal_boundaries() {
        let prefix = r##"fn f<'a>() { let x = br#"/*🦀*/ //"#; let y = '/'; let z = "\"//"; }"##;
        let comment = "/* 外 /* nested */\n end */ // trailing";
        let input = format!("{prefix}{comment}\nkeep");
        let blank: String = comment
            .bytes()
            .map(|b| if b == b'\n' { '\n' } else { ' ' })
            .collect();
        let literals = super::rust_code_without_comments_preserving_literals(&input);
        assert_eq!(literals, format!("{prefix}{blank}\nkeep"));
        let syntax = super::rust_code_without_comments_and_strings(&input);
        assert_eq!(syntax.len(), input.len());
        assert!(syntax.starts_with("fn f<'a>()"));
        assert!(!syntax.contains('/') && !syntax.contains('"'));
        assert_eq!(&syntax[prefix.len()..], &literals[prefix.len()..]);
    }

    #[test]
    fn rust_char_literal_scan_preserves_unicode_escapes_and_lifetimes() {
        for literal in [
            "'a'",
            "'é'",
            "'日'",
            "'🦀'",
            "'\\n'",
            "'\\x7f'",
            "'\\u{1F980}'",
            "'\\''",
        ] {
            for tail in ["", " text 'static // 日", " /* 🦀 */ '\\n'"] {
                let source = format!("prefix {literal}{tail}");
                assert_eq!(
                    super::rust_char_literal_end(source.as_bytes(), 7),
                    Some(7 + literal.len())
                );
            }
        }
        for source in [
            "'static",
            "'a:",
            "'loop: loop {}",
            "'",
            "''",
            "'ab'",
            "'日x'",
            "'\n'",
            "'\r'",
            "'\\xg0'",
            "'\\u{}'",
        ] {
            assert_eq!(
                super::rust_char_literal_end(source.as_bytes(), 0),
                None,
                "{source:?}"
            );
        }
        for malformed in [
            b"'\xc0\xaf'".as_slice(),
            b"'\xe0\x80\x80'",
            b"'\xed\xa0\x80'",
            b"'\xf4\x90\x80\x80'",
            b"'\xf0\x9f",
            b"'\x80'",
        ] {
            assert_eq!(super::rust_char_literal_end(malformed, 0), None);
        }
    }

    const TYPE_08_ACTIVE_D0C_PROTOCOL_PATH_V1: &str = "tools/example_protocol/frame.rs";

    use super::{
        collect_aarch64_descriptor_writer_boundary_violations,
        collect_aarch64_paging_phys_kva_issues, collect_rs_paths,
        collect_with_state_mut_lock_boundary_violations,
        collect_x86_64_page_table_writer_boundary_violations, count_baseline_migration_action,
        format_boundary_drift, resolve_module_path, rust_lexical_tokens,
    };
    use serde_json::Value;
    use std::{
        collections::BTreeMap,
        env, fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    fn aarch64_paging_phys_kva_typed_fixture(extra: &str) -> String {
        [
            r#"
            pub(crate) struct PhysAddr(u64);
            pub(crate) struct KernelVirtAddr(u64);
            fn phys_addr_to_kva(phys: PhysAddr) -> KernelVirtAddr { KernelVirtAddr(phys.0) }
            fn kernel_virt_to_phys_addr(kva: KernelVirtAddr) -> PhysAddr { PhysAddr(kva.0) }
            fn table_desc_from_phys(phys: PhysAddr) -> u64 { phys.0 }
            fn table_ptr_from_phys(phys: PhysAddr) -> *mut PageTable { let _ = phys; core::ptr::null_mut() }
            fn table_const_ptr_from_phys(phys: PhysAddr) -> *const PageTable { let _ = phys; core::ptr::null() }
            fn set_table_phys(parent: *mut PageTable, idx: usize, child: PhysAddr) { let _ = (parent, idx, child); }
            fn decode() {
                table_const_ptr_from_phys(l1_boot_phys);
                table_const_ptr_from_phys(l1_phys);
                table_const_ptr_from_phys(l2_phys);
                table_const_ptr_from_phys(l3_phys);
                table_ptr_from_phys(l3_phys);
            }
            pub(crate) unsafe fn inventory_reclaim_user_tables_and_bootinfo_in_context() {
                let l1_boot_phys = PhysAddr(0);
                let _l1_boot = table_const_ptr_from_phys(l1_boot_phys);
            }
        "#,
            extra,
        ]
        .join("\n")
    }

    #[test]
    fn boundary_policy_source_inventory_rejects_root_rebind() {
        let before = tempfile::tempdir().expect("before root");
        let after = tempfile::tempdir().expect("after root");
        fs::write(before.path().join("input.rs"), "before").unwrap();
        fs::write(after.path().join("input.rs"), "after").unwrap();
        let mut roots = [before.path().to_path_buf(), after.path().to_path_buf()].into_iter();
        let result = super::with_boundary_policy_source_root_probe(
            || Ok(roots.next().expect("bounded root observations")),
            |root| {
                let source = fs::read_to_string(root.join("input.rs"))?;
                assert_eq!(source, "before");
                Ok(source)
            },
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("source root changed during inventory"),
            "a completed read must not be published under a different active worktree"
        );
    }

    #[test]
    fn boundary_policy_source_inventory_requires_valid_root_at_both_edges() {
        for invalid_edge in [0, 1] {
            let mut edge = 0;
            let read_called = std::cell::Cell::new(false);
            let result = super::with_boundary_policy_source_root_probe(
                || {
                    let current = edge;
                    edge += 1;
                    if current == invalid_edge {
                        Err("invalid root identity".to_string())
                    } else {
                        Ok(PathBuf::from("/fixture/active"))
                    }
                },
                |_| {
                    read_called.set(true);
                    Ok("candidate")
                },
            );
            assert_eq!(result.unwrap_err().to_string(), "invalid root identity");
            assert_eq!(read_called.get(), invalid_edge == 1);
        }
        let failed_read: anyhow::Result<()> = super::with_boundary_policy_source_root_probe(
            || Ok(PathBuf::from("/fixture/active")),
            |_| anyhow::bail!("source read failed"),
        );
        assert_eq!(failed_read.unwrap_err().to_string(), "source read failed");
    }

    fn read_workspace_source(path: &str) -> String {
        let workspace = crate::env::workspace_context::test_source_root();
        fs::read_to_string(workspace.join(path)).expect("read workspace source")
    }

    fn boundary_checkout_fixture(root: &Path) {
        fs::create_dir_all(root.join("xtask")).unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(
            root.join("xtask/Cargo.toml"),
            "[package]\nname = \"xtask\"\n",
        )
        .unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn boundary_policy_repo_root_uses_the_declared_context() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("declared");
        boundary_checkout_fixture(&root);
        let declared =
            autogenesis_core::source_context::resolve_legacy_start_directory(&root).unwrap();
        assert_eq!(
            crate::env::workspace_context::checked_root_of(&declared)
                .and_then(|path| super::checked_boundary_root(&path))
                .unwrap(),
            root
        );
        fs::rename(&root, root.with_extension("moved")).unwrap();
        boundary_checkout_fixture(&root);
        assert!(
            crate::env::workspace_context::checked_root_of(&declared)
                .and_then(|path| super::checked_boundary_root(&path))
                .is_err(),
            "a replacement at the same name cannot inherit the source context"
        );
        let process = crate::env::workspace_context::context().unwrap();
        assert_eq!(super::boundary_policy_repo_root().unwrap(), process.root());
    }

    #[cfg(unix)]
    #[test]
    fn boundary_policy_repo_root_rejects_invalid_markers_in_a_surrounding_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().canonicalize().unwrap();
        boundary_checkout_fixture(&outer);
        let root = outer.join("inner");
        boundary_checkout_fixture(&root);
        let declared =
            autogenesis_core::source_context::resolve_legacy_start_directory(&root).unwrap();
        assert_eq!(
            crate::env::workspace_context::checked_root_of(&declared)
                .and_then(|path| super::checked_boundary_root(&path))
                .unwrap(),
            root
        );
        fs::rename(root.join(".git"), root.join("real-git")).unwrap();
        assert!(
            crate::env::workspace_context::checked_root_of(&declared)
                .and_then(|path| super::checked_boundary_root(&path))
                .is_err()
        );
        std::os::unix::fs::symlink(root.join("real-git"), root.join(".git")).unwrap();
        assert!(
            crate::env::workspace_context::checked_root_of(&declared)
                .and_then(|path| super::checked_boundary_root(&path))
                .is_err()
        );
        fs::remove_file(root.join(".git")).unwrap();
        fs::write(root.join(".git"), "gitdir: missing\n").unwrap();
        assert!(
            crate::env::workspace_context::checked_root_of(&declared)
                .and_then(|path| super::checked_boundary_root(&path))
                .is_err()
        );
        fs::write(root.join(".git"), "gitdir: real-git\n").unwrap();
        assert_eq!(
            crate::env::workspace_context::checked_root_of(&declared)
                .and_then(|path| super::checked_boundary_root(&path))
                .unwrap(),
            root
        );
    }

    #[test]
    fn type_08_guard_rejects_executable_alias_constructor_and_raw_forms() {
        let has_origin = |source: &str| {
            let code = super::rust_code_without_comments_and_strings(source);
            let semantic = super::type_08_semantic_sites_in_code(&code);
            let tokens = super::rust_integer_expression_tokens_v1(source);
            assert_eq!(
                semantic,
                super::type_08_semantic_sites_in_tokens(&tokens),
                "identifier prefilter changed the site set for {source}"
            );
            !super::type_08_narrow_sites_in_code(&code).is_empty() || !semantic.is_empty()
        };
        for source in [
            "fn reject() { let _ = ResId::make(8, 1); }",
            "fn reject() { let _ = abi::capability::ResId::try_make(0x08, 1); }",
            "fn reject() { let _ = ResId::new(0x8000_0001); }",
            "const RING: u32 = 0x8002_0001;",
            "fn reject(pid: u32) { let _ = 0x8800_0000 | pid; }",
            "#[cfg(test)] fn fixture() { let _ = ResId::make(8u8, 1); }",
            "const LEGACY_TYPE: u32 = 0x08; fn reject() { let _ = ResId::new((LEGACY_TYPE << 28) | 7); }",
            "fn reject() { let _ = CapToken { res_id: ((8u32) << 28) | 9, mac: [0; 8] }; }",
            "fn reject() { let _ = CapSpecV1 { raw_res_id: ((8 as u32) << 28) | 11 }; }",
            "fn reject() { let _ = KexCapManifestEntry { type_tag: 8, ..Default::default() }; }",
            "const 種別: u32 = 8; fn 拒否() { let resource_type = 種別; }",
            "const K種別: u32 = 8; fn 拒否() { let resource_type\u{200e}= K種別; }",
            "fn 判定() { let resource_id = (8 << 28) | 1; }",
            "const K: u32 = B << 1; const B: u32 = 4; fn 拒否() { let resource_type = K; }",
            "const EXO_ABI_FEATURE_EXECUTION_LIFECYCLE_V1: u64 = 1 << 15;",
            "const PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1: u16 = 1;",
            "const BOOTREC_PRODUCER_ISOLATED_SPSC_V1: u16 = 0x0012;",
        ] {
            assert!(
                has_origin(source),
                "type-0x08 executable reintroduction escaped: {source}"
            );
        }
        for source in [
            "fn safe() { let _ = ResId::make(0x07, 1); }",
            "fn 安全() { let resource_type = 7; }",
            "fn 安全() { let 独自resource_type = 8; let resource_type別 = 8; }",
            "fn 確認() { let 値 = 1 << 3; }",
            "fn safe(cap: Capability) { let _ = ResId::new(cap.res_id); }",
            "fn safe() { let _ = \"0x8002_0001\"; /* ResId::make(8, 1) */ }",
            "const PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1: u16 = 1;",
            "const BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1: u16 = 0x0012;",
        ] {
            assert!(
                !has_origin(source),
                "descriptive or non-type-0x08 input became an authority origin: {source}"
            );
        }
    }

    #[test]
    fn type_08_guard_rejects_json_toml_generated_names_and_kex_manifests() {
        for (path, bytes) in [
            (
                "fixture.json",
                br#"{"capability":{"type_tag":8}}"#.as_slice(),
            ),
            (
                "fixture.json",
                br#"{"capability":{"res_id":"0x80000009"}}"#.as_slice(),
            ),
            (
                "fixture.json",
                br#"{"identifier":"EXO_ABI_FEATURE_EXECUTION_LIFECYCLE_V1"}"#.as_slice(),
            ),
            (
                "fixture.toml",
                b"[[capability]]\ntype_tag = 0x08\n".as_slice(),
            ),
        ] {
            let issues = super::type_08_tracked_manifest_reintroduction_sites_v1(path, bytes)
                .expect("parse manifest fixture");
            assert!(
                !issues.is_empty(),
                "manifest reintroduction escaped: {path}"
            );
        }
        let canonical = super::type_08_tracked_manifest_reintroduction_sites_v1(
            "fixture.json",
            br#"{"identifier":"PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1","resource_type":7}"#,
        )
        .expect("parse canonical manifest fixture");
        assert!(
            canonical.is_empty(),
            "canonical manifest became legacy: {canonical:?}"
        );
        assert!(
            super::type_08_tracked_manifest_reintroduction_sites_v1(
                "unrelated-invalid.toml",
                b"values = [1, // tolerated by an external producer\n2]\n",
            )
            .expect("irrelevant invalid TOML is outside the type-0x08 authority grammar")
            .is_empty(),
            "unrelated invalid TOML must not become a type-0x08 authority input"
        );
        assert!(
            super::type_08_tracked_manifest_reintroduction_sites_v1(
                "authority-invalid.toml",
                b"type_tag = [8, // malformed authority input\n]\n",
            )
            .is_err(),
            "malformed TOML carrying a type-0x08 authority key must fail closed"
        );

        let mut kex = vec![0u8; 136];
        kex[0..4].copy_from_slice(b"KEX1");
        kex[72..76].copy_from_slice(&104u32.to_le_bytes());
        kex[76..78].copy_from_slice(&1u16.to_le_bytes());
        kex[108..112].copy_from_slice(&8u32.to_le_bytes());
        let issues = super::type_08_kex_manifest_reintroduction_sites_v1(&kex)
            .expect("parse bounded KEX fixture");
        assert!(!issues.is_empty(), "KEX type_tag=8 escaped");
        kex[108..112].copy_from_slice(&7u32.to_le_bytes());
        assert!(
            super::type_08_kex_manifest_reintroduction_sites_v1(&kex)
                .expect("parse safe KEX fixture")
                .is_empty()
        );
    }

    #[test]
    fn type_08_current_inventory_is_exact_bounded_and_excludes_artifacts() {
        for excluded in ["docs", "kagiroi_test", "tests", "out", "target"] {
            assert!(
                !super::TYPE_08_NARROW_SOURCE_ROOTS_V1.contains(&excluded),
                "test-only or generated-artifact root entered production inventory: {excluded}"
            );
        }
        let test_fixtures = r#"
            #[test] fn fixture() { let resource_id = 0x8000_0010; }
            #[cfg(all(test, unix))] mod fixtures { fn fixture() { let resource_id = 0x8000_0011; } }
        "#;
        let scan = super::type_08_generic_origin_scan_source_v1("fixture.rs", test_fixtures);
        assert!(super::type_08_semantic_rust_reintroduction_sites(&scan).is_empty());
        for rogue in [
            "fn production() { let resource_id = 0x8000_0012; }",
            "#[cfg(any(test, unix))] fn production() { let resource_id = 0x8000_0012; }",
            "#[cfg_attr(test, test)] fn production() { let resource_id = 0x8000_0012; }",
        ] {
            let scan = super::type_08_generic_origin_scan_source_v1(
                "fixture.rs",
                &format!("{test_fixtures}\n{rogue}"),
            );
            assert!(
                !super::type_08_semantic_rust_reintroduction_sites(&scan).is_empty(),
                "production survived test projection: {rogue}"
            );
        }
        assert!(
            super::rust_code_without_test_necessary_cfg_items("#[test] struct Invalid;").is_err()
        );
        let export_path = "kernel/src/protected_endpoint/initial_export.rs";
        let export_source = read_workspace_source(export_path);
        let scan = super::type_08_generic_origin_scan_source_v1(export_path, &export_source);
        assert!(
            super::type_08_semantic_rust_reintroduction_sites(&scan).is_empty(),
            "exact initial-export owner"
        );
        for mutation in [
            export_source.replacen("!binding.remains_exact_unpublished()", "false", 1),
            export_source.replacen(
                "newly_acquired_authority_exact(resource, identity.full_pid())",
                "newly_acquired_authority_exact(resource, creator_pid)",
                1,
            ),
            export_source.replacen(
                "let payload = registry.next_object_payload;",
                "let payload = 1;",
                1,
            ),
            format!("{export_source}\nfn rogue() {{ let _ = ResId::make(8, 7); }}"),
        ] {
            assert_ne!(mutation, export_source);
            let scan = super::type_08_generic_origin_scan_source_v1(export_path, &mutation);
            assert!(
                !super::type_08_semantic_rust_reintroduction_sites(&scan).is_empty(),
                "initial-export owner mutation escaped"
            );
        }
        let scan =
            super::type_08_generic_origin_scan_source_v1("kernel/src/rogue.rs", &export_source);
        assert!(!super::type_08_semantic_rust_reintroduction_sites(&scan).is_empty());
        let canonical = r#"
            fn prepare_fresh_execution_lifecycle_binding_with_identity_v1() {
                let _ = ResId::try_make(
                    abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                    object_payload,
                );
            }
            fn reserve_registry<T>() {
                let _ = ResId::try_make(
                    abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                    object_payload,
                );
            }
            fn unrelated() {}
        "#;
        let generic_scan =
            super::type_08_generic_origin_scan_source_v1(super::PROTECTED_ENDPOINT_PATH, canonical);
        assert!(
            super::type_08_semantic_rust_reintroduction_sites(&generic_scan).is_empty(),
            "canonical typed kind-1/kind-2 owners must not need a whole-file digest allowlist"
        );
        let rogue = format!("{canonical}\nfn rogue() {{ let _ = ResId::make(8, 7); }}");
        let rogue_scan =
            super::type_08_generic_origin_scan_source_v1(super::PROTECTED_ENDPOINT_PATH, &rogue);
        assert!(
            !super::type_08_semantic_rust_reintroduction_sites(&rogue_scan).is_empty(),
            "generic type-0x08 origin escaped beside canonical owners"
        );
        let issues =
            super::collect_type_08_current_inventory_issues().expect("scan bounded inventory");
        assert!(
            issues.is_empty(),
            "reviewed current type-0x08 inventory drifted: {issues:?}"
        );

        let legacy_d0c = r##"
            fn validate_d0c_controller_active_authority_frame(active: &[u8], commit_b: &[u8]) -> Result<u64> {
                let mut expected = commit_b.to_vec();
                let active_deadline = d0c_frame_u64(active, 368)?;
                let prepared_deadline = d0c_frame_u64(commit_b, 368)?;
                expected[12..16].copy_from_slice(&0x8002_0003_u32.to_be_bytes());
                expected[16..24].copy_from_slice(&3_u64.to_be_bytes());
                expected[256..260].copy_from_slice(&0x0f9f_u32.to_be_bytes());
                expected[368..376].copy_from_slice(&active_deadline.to_be_bytes());
                let owner_timeout_ms = u64::from(d0c_frame_u32(active, 268)?);
                let remaining_ms = d0c_controller_remaining_ms(active_deadline)?;
                if active != expected || active_deadline < prepared_deadline || remaining_ms > owner_timeout_ms {
                    return Err(Failure::new("active_authority_invalid"));
                }
                Ok(active_deadline)
            }
            fn decoy() {
                // fn validate_d0c_controller_active_authority_frame() { 0x8002_0003_u32 }
                let _ = "expected[12..16].copy_from_slice(&0x8002_0003_u32.to_be_bytes());";
                let _ = r#"fn validate_d0c_controller_active_authority_frame() { 0x8002_0003_u32 }"#;
            }
        "##;
        let legacy_d0c_scan = super::type_08_generic_origin_scan_source_v1(
            TYPE_08_ACTIVE_D0C_PROTOCOL_PATH_V1,
            legacy_d0c,
        );
        assert!(
            !super::type_08_narrow_reintroduction_sites(&legacy_d0c_scan).is_empty(),
            "legacy integer active-authority protocol spelling must remain rejected"
        );
        let canonical_d0c_bytes = r##"
            #[derive(Clone, Copy, Eq, PartialEq)]
            struct D0cControllerMessageKindV2;
            impl D0cControllerMessageKindV2 {
                const ACTIVE_AUTHORITY_RETAINED: [u8; 4] = [0x80, 0x02, 0x00, 0x03];
                const fn as_bytes() -> [u8; 4] { Self::ACTIVE_AUTHORITY_RETAINED }
            }
            fn validate_d0c_controller_active_authority_frame(expected: &mut [u8]) {
                expected[12..16].copy_from_slice(&D0cControllerMessageKindV2::as_bytes());
            }
        "##;
        let canonical_d0c_bytes_scan = super::type_08_generic_origin_scan_source_v1(
            TYPE_08_ACTIVE_D0C_PROTOCOL_PATH_V1,
            canonical_d0c_bytes,
        );
        assert!(
            super::type_08_narrow_reintroduction_sites(&canonical_d0c_bytes_scan).is_empty()
                && super::type_08_semantic_rust_reintroduction_sites(&canonical_d0c_bytes_scan)
                    .is_empty(),
            "byte-typed D0c active-authority protocol must not resemble a type-0x08 resource origin"
        );
        for (label, mutant) in [
            (
                "moved to another function",
                format!("{canonical_d0c_bytes}\nfn moved() {{ let _ = 0x8002_0003_u32; }}"),
            ),
            (
                "different receiver",
                canonical_d0c_bytes
                    .replace("expected[12..16]", "other[12..16]")
                    .replace(
                        "D0cControllerMessageKindV2::as_bytes()",
                        "0x8002_0003_u32.to_be_bytes()",
                    ),
            ),
            (
                "u32 local",
                format!("{canonical_d0c_bytes}\nfn typed() {{ let _code: u32 = 0x8002_0003; }}"),
            ),
            (
                "ResId constructor",
                format!(
                    "{canonical_d0c_bytes}\nfn resid() {{ let _ = ResId::new(0x8002_0003_u32); }}"
                ),
            ),
            (
                "function-item alias",
                format!(
                    "{canonical_d0c_bytes}\nfn alias() {{ let constructor = ResId::new; let _ = constructor(0x8002_0003_u32); }}"
                ),
            ),
            (
                "local value",
                format!(
                    "{canonical_d0c_bytes}\nfn local() {{ let local = 0x8002_0003_u32; let _ = local; }}"
                ),
            ),
            (
                "tuple value",
                format!("{canonical_d0c_bytes}\nfn tuple() {{ let _ = (0x8002_0003_u32, 1u8); }}"),
            ),
            (
                "field value",
                format!(
                    "{canonical_d0c_bytes}\nstruct Frame {{ code: u32 }}\nfn field() {{ let _ = Frame {{ code: 0x8002_0003_u32 }}; }}"
                ),
            ),
            (
                "dynamic checked_res_id",
                format!(
                    "{canonical_d0c_bytes}\nfn dynamic(value: u32) {{ let _ = checked_res_id(value ^ 0x8002_0003_u32); }}"
                ),
            ),
        ] {
            let scan = super::type_08_generic_origin_scan_source_v1(
                TYPE_08_ACTIVE_D0C_PROTOCOL_PATH_V1,
                &mutant,
            );
            assert!(
                !super::type_08_narrow_reintroduction_sites(&scan).is_empty(),
                "byte protocol mutation escaped type-0x08 rejection: {label}"
            );
        }
        let decoy_plus_rogue = format!(
            "// 0x8002_0003_u32\nconst DECOY: &str = \"0x8002_0003_u32\";\n{canonical_d0c_bytes}\nfn rogue() {{ let _ = 0x8002_0003_u32; }}"
        );
        let decoy_plus_rogue_scan = super::type_08_generic_origin_scan_source_v1(
            TYPE_08_ACTIVE_D0C_PROTOCOL_PATH_V1,
            &decoy_plus_rogue,
        );
        assert!(
            !super::type_08_narrow_reintroduction_sites(&decoy_plus_rogue_scan).is_empty(),
            "comment/string decoys must not hide an active D0c protocol rogue"
        );
        for (label, source) in [
            (
                "same literal in another function",
                format!("{legacy_d0c}\nfn rogue() {{ let _ = 0x8002_0003_u32; }}"),
            ),
            (
                "duplicate literal in the active-authority function",
                legacy_d0c.replacen(
                    "expected[16..24].copy_from_slice(&3_u64.to_be_bytes());",
                    "let alias = 0x8002_0003_u32;\n                expected[16..24].copy_from_slice(&3_u64.to_be_bytes());",
                    1,
                ),
            ),
            (
                "altered target slice",
                legacy_d0c.replacen("expected[12..16]", "expected[11..16]", 1),
            ),
            (
                "altered receiver",
                legacy_d0c.replacen("expected[12..16]", "wrong[12..16]", 1),
            ),
            (
                "altered callee",
                legacy_d0c.replacen("copy_from_slice", "copy_to_slice", 1),
            ),
            (
                "altered literal suffix",
                legacy_d0c.replacen("0x8002_0003_u32", "0x8002_0003_u64", 1),
            ),
        ] {
            let scan = super::type_08_generic_origin_scan_source_v1(
                TYPE_08_ACTIVE_D0C_PROTOCOL_PATH_V1,
                &source,
            );
            assert!(
                !super::type_08_narrow_reintroduction_sites(&scan).is_empty(),
                "active protocol drift escaped generic type-0x08 rejection: {label}"
            );
        }
        let wrong_path_scan = super::type_08_generic_origin_scan_source_v1(
            "tools/example_protocol/other.rs",
            legacy_d0c,
        );
        assert!(
            !super::type_08_narrow_reintroduction_sites(&wrong_path_scan).is_empty(),
            "active protocol literal must remain rejected outside its exact production path"
        );
    }

    fn validate_kernel_macro_fixture(
        source: &str,
    ) -> std::result::Result<super::KernelRustMacroClosureInventory, String> {
        let policy =
            super::load_kernel_linux_boundary_inventory().map_err(|error| error.to_string())?;
        validate_kernel_macro_fixture_with_policy(source, &policy)
    }

    fn validate_kernel_macro_fixture_with_policy(
        source: &str,
        policy: &super::KernelLinuxBoundaryInventory,
    ) -> std::result::Result<super::KernelRustMacroClosureInventory, String> {
        let source_root = Path::new("/fixture/kernel/src");
        let sources = std::collections::BTreeMap::from([(
            source_root.join("fixture.rs"),
            source.to_string(),
        )]);
        super::validate_kernel_rust_macro_closure(&sources, source_root, policy)
    }

    #[test]
    fn integer_constant_resolution_preserves_items_after_const_functions_and_generics() {
        let source = r#"
            pub const SYS: usize = 636;
            pub const fn mode(raw: u64) -> Option<u64> {
                match raw { 0 => Some(0), _ => None }
            }
            pub const MAX_SYSCALL_NR: usize = SYS;
            fn generic<const N: usize>() { let ignored = 11; }
            pub const AFTER_GENERIC: usize = SYS + 1;
            struct Defaulted<const DEFAULT: usize = 27>;
            pub const SHIFTED: usize = 1 << 9;
            trait Bound { const MISSING: usize; }
            pub const AFTER_TRAIT: usize = SYS + 2;
            fn local_alias() { const RETIRED: usize = 500 + 8; }
        "#;
        let constants = super::resolved_rust_integer_constants_v1(source, &BTreeMap::new());
        assert_eq!(constants.get("MAX_SYSCALL_NR"), Some(&636));
        assert_eq!(constants.get("AFTER_GENERIC"), Some(&637));
        assert_eq!(constants.get("AFTER_TRAIT"), Some(&638));
        assert_eq!(constants.get("SHIFTED"), Some(&512));
        assert_eq!(constants.get("RETIRED"), Some(&508));
        for absent in ["fn", "N", "DEFAULT", "MISSING"] {
            assert!(!constants.contains_key(absent), "{absent}");
        }
    }

    #[test]
    fn rust_production_code_keeps_production_after_cfg_test_fields_variants_and_blocks() {
        let source = r#"
            enum Gate {
                Empty,
                #[cfg(test)]
                Reserved { pid: u32 },
                Live { pid: u32 },
            }

            struct Owner {
                stable: u32,
                #[cfg(test)]
                prior: u32,
                tail: u32,
            }

            fn publish() {
                #[cfg(test)]
                {
                    test_only_effect();
                }
                production_effect();
            }

            #[cfg(test)]
            struct TestOwner<T>
            where
                T: Copy,
            {
                value: T,
            }

            #[cfg(test)]
            impl<T> TestOwner<T>
            where
                T: Copy,
            {
                fn recycle_for_test(self) -> T {
                    self.value
                }
            }

            fn after_test_only_where_items() {
                retained_after_where_items();
            }
        "#;
        let compact = super::normalize_rust_source(&super::rust_production_code(source));
        for removed in [
            "Reserved{pid:u32}",
            "prior:u32",
            "test_only_effect()",
            "structTestOwner",
            "impl<T>TestOwner<T>",
            "recycle_for_test",
        ] {
            assert!(
                !compact.contains(removed),
                "cfg(test) syntax survived production projection: {removed}"
            );
        }
        for retained in [
            "Live{pid:u32}",
            "stable:u32",
            "tail:u32",
            "production_effect()",
            "after_test_only_where_items()",
            "retained_after_where_items()",
        ] {
            assert!(
                compact.contains(retained),
                "cfg(test) stripping swallowed following production syntax: {retained}"
            );
        }
    }

    #[test]
    fn kernel_linux_policy_backflow_projection_ignores_cfg_test_and_detects_production() {
        let test_only = r#"
            #[cfg(test)]
            use crate::compat::linux_bridge as test_bridge;

            #[cfg(test)]
            const LINUX_FIXTURE: &str = include_str!("../../../kernel/src/compat/linux_bridge.rs");

            #[cfg(test)]
            fn exercise_linux_fixture() {
                let _ = test_bridge::prepare_wait_or_futex_resume(7);
            }

            // crate::compat::linux_bridge::prepare_wait_or_futex_resume(8);
            const DOCUMENTATION: &str = "linux_bridge::prepare_wait_or_futex_resume";
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(test_only)
                .expect("project test-only backflow"),
            0
        );

        let production = format!(
            "{test_only}\nfn production_backflow() {{ let _ = crate::compat::linux_bridge::prepare_wait_or_futex_resume(9); }}"
        );
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(&production)
                .expect("project production backflow"),
            1
        );

        let valid_literals_and_non_cfg_attribute = r##"
            fn literal_fixture() {
                let _byte_quote = b'"';
                let _character_quote = '"';
                let _fake_attribute = "\n#[unterminated";
            }

            #[must_use = "non-cfg payload may contain #[unterminated text"]
            fn production_backflow() {
                let _ = crate::compat::linux_bridge::prepare_wait_or_futex_resume(9);
            }
        "##;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                valid_literals_and_non_cfg_attribute,
            )
            .expect("skip syntax-valid non-cfg attributes after exact literal masking"),
            1,
            "byte/character quotes must not expose fake attributes from string data"
        );
    }

    #[test]
    fn kernel_linux_policy_backflow_counts_canonical_paths_and_rejects_aliases() {
        let occurrences = r#"
            fn production() {
                crate :: compat :: linux_bridge :: first(); crate::compat::linux::second();
                futex(); epoll();
                let my_futex_counter = 1;
                let epollish = my_futex_counter;
            }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(occurrences)
                .expect("count exact lexical occurrences"),
            4
        );

        let grouped_aliases = r#"
            use crate::compat::{linux_bridge::{first as bridge_first, second}, linux as lin};
            fn production() { bridge_first(); second(); lin::third(); }
        "#;
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(grouped_aliases)
                .is_err(),
            "grouped Linux policy aliases must fail closed"
        );

        let alias_fixpoint = r#"
            use compat_alias::linux_bridge as bridge;
            use crate::compat as compat_alias;
            fn production() { bridge::first(); }
        "#;
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(alias_fixpoint)
                .is_err(),
            "forward Linux policy alias chains must fail closed"
        );

        let crate_root_alias = r#"
            use crate as root;
            use root::compat::linux_bridge as bridge;
            fn production() { bridge::first(); }
        "#;
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(crate_root_alias)
                .is_err(),
            "crate-root alias chains reaching Linux policy must fail closed"
        );
        let harmless_crate_root_alias = r#"
            use crate as root;
            fn production() { root::other::ok(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                harmless_crate_root_alias,
            )
            .expect("track harmless crate-root alias without counting Linux backflow"),
            0
        );
        let crate_root_target_alias = r#"
            use crate as root;
            fn production() { root::compat::linux_bridge::first(); }
        "#;
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                crate_root_target_alias,
            )
            .is_err(),
            "crate-root aliases must not qualify Linux policy paths"
        );
        let harmless_parent_glob = r#"
            mod nested {
                use super::*;
                fn production() { local_helper(); }
            }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(harmless_parent_glob)
                .expect("an exact parent glob is not itself a Linux-policy path"),
            0
        );
        let parent_glob_with_bare_linux = r#"
            mod nested {
                use super::*;
                fn production() { linux_bridge::first(); }
            }
        "#;
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                parent_glob_with_bare_linux,
            )
            .is_err(),
            "a parent glob must not hide a bare Linux-policy path"
        );
        let relative_aliases = r#"
            use super::compat::linux_bridge as bridge;
            fn production() {
                bridge::first();
                super::super::compat::linux::second();
            }
        "#;
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(relative_aliases)
                .is_err(),
            "relative Linux policy paths and aliases must fail closed"
        );

        let raw_canonical = r#"
            fn production() { crate::r#compat::r#linux_bridge::first(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(raw_canonical)
                .expect("normalize canonical raw identifiers"),
            1
        );

        let raw_use = r#"
            use crate::r#compat::r#linux_bridge as bridge;
            fn production() { bridge::first(); }
        "#;
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(raw_use).is_err(),
            "raw Linux policy aliases must fail closed"
        );

        for noncanonical in [
            "fn production() { compat::linux_bridge::first(); }",
            "fn production() { linux_bridge::first(); }",
            "fn production() { linux::first(); }",
            "fn production() { self::compat::linux_bridge::first(); }",
            "fn production() { super::compat::linux::first(); }",
            "fn production() { crate::r # compat::linux_bridge::first(); }",
        ] {
            assert!(
                super::count_kernel_linux_policy_backflow_production_occurrences(noncanonical)
                    .is_err(),
                "noncanonical Linux policy path must fail closed: {noncanonical}"
            );
        }

        for ambiguous in [
            "use crate::compat::linux_bridge; fn production() { linux_bridge::first(); }",
            "use crate::compat::linux_bridge as bridge; fn production() { bridge::first(); }",
            "use crate::compat::linux_bridge::*;",
            "use crate::compat::linux as shared; use crate::compat::linux_bridge as shared;",
            "use crate::compat as compat_alias; use compat_alias::unknown as hidden;",
            "use mystery as root; use root::compat::linux_bridge as hidden;",
            "use mystery::linux_bridge as hidden;",
            "use crate::compat::{linux_bridge::{first as f};",
        ] {
            assert!(
                super::count_kernel_linux_policy_backflow_production_occurrences(ambiguous)
                    .is_err(),
                "ambiguous Linux policy import must fail closed: {ambiguous}"
            );
        }
    }

    #[test]
    fn kernel_linux_policy_cfg_projection_is_exact_and_preserves_next_production_item() {
        let standalone_test = r#"
            #[test] fn fixture() { crate::compat::linux_bridge::hidden(); }
            fn production() { crate::compat::linux_bridge::visible(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(standalone_test)
                .expect("built-in test projection"),
            1
        );
        let source = r#"
            #[ cfg ( all ( test, feature = "fixture" ) ) ]
            const TEST_COMPARISON: bool = { let _ = crate::compat::linux_bridge::first(); 1 < 2 };
            #[cfg(not(not(test)))]
            const TEST_SHIFT: usize = { let _ = crate::compat::linux_bridge::second(); 1 << 2 };
            #[cfg(all(any(test, a), any(test, not(a))))]
            const TEST_CORRELATED: usize = {
                let closure = || { crate::compat::linux_bridge::third(); 1 < 2 };
                closure() as usize
            };
            #[cfg(any(test, feature = "production"))]
            fn conditional_production() { crate::compat::linux_bridge::fourth(); }
            fn next_production() { crate::compat::linux_bridge::fifth(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(source)
                .expect("project compound cfg expressions"),
            2,
            "only the satisfiable production cfg item and following production item remain"
        );

        let stacked_item_cfg = r#"
            #[cfg(any(test, a))]
            #[allow(dead_code)]
            #[cfg(any(test, not(a)))]
            fn fixture() { crate::compat::linux_bridge::hidden(); }
            fn production() { crate::compat::linux_bridge::visible(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(stacked_item_cfg)
                .expect("evaluate stacked item cfg attributes as a conjunction"),
            1
        );

        let cfg_attr_projection = r#"
            #[cfg_attr(not(test), cfg(test))]
            fn hidden() { crate::compat::linux_bridge::hidden(); }
            #[cfg_attr(test, cfg(test))]
            fn visible() { crate::compat::linux_bridge::visible(); }
            #[cfg_attr(
                not(test),
                allow(dead_code),
                cfg(any(test, a)),
                cfg(any(test, not(a)))
            )]
            fn correlated_hidden() { crate::compat::linux_bridge::also_hidden(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(cfg_attr_projection)
                .expect("project exact cfg_attr inclusion formulas"),
            1,
            "only cfg_attr whose inclusion remains satisfiable without test is production"
        );
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                "#[cfg_attr(test, cfg_attr(not(test), cfg(test)))] fn hidden() { futex(); }"
            )
            .is_err(),
            "nested cfg_attr gating must fail closed"
        );

        let cfg_attr_file_and_stacked = r#"#![cfg_attr(not(test), cfg(any(test, a)))]
            #[cfg_attr(not(test), cfg(any(test, not(a))))]
            #[allow(dead_code)]
            fn correlated_hidden() { crate::compat::linux_bridge::hidden(); }
            fn production() { crate::compat::linux_bridge::visible(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                cfg_attr_file_and_stacked,
            )
            .expect("conjoin file-level and stacked cfg_attr inclusion formulas"),
            1,
            "file-level and item-level cfg_attr constraints must retain their correlation"
        );

        let file_test_only = r#"#![cfg(test)]
            fn fixture() { crate::compat::linux_bridge::hidden(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(file_test_only)
                .expect("project file-level cfg(test)"),
            0
        );
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                "#![cfg(any(test, feature = \"production\"))]\nfn visible() { futex(); }"
            )
            .expect("preserve satisfiable file-level production cfg"),
            1
        );
        let stacked_inner_cfg = r#"#![cfg(any(test, a))]
            #![allow(dead_code)]
            #![cfg(any(test, not(a)))]
            fn fixture() { crate::compat::linux_bridge::hidden(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(stacked_inner_cfg)
                .expect("evaluate stacked inner cfg attributes as a conjunction"),
            0
        );
        let inner_and_item_cfg = r#"#![cfg(any(test, a))]
            #[cfg(any(test, not(a)))]
            fn fixture() { crate::compat::linux_bridge::hidden(); }
            fn production() { crate::compat::linux_bridge::visible(); }
        "#;
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(inner_and_item_cfg)
                .expect("conjoin file-level and item-level cfg constraints"),
            1
        );
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                "fn body() { #[cfg(test)] unsafe { futex(); } crate::compat::linux_bridge::visible(); }"
            )
            .expect("project cfg-gated block without swallowing following production"),
            1
        );
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                "mod nested { #![cfg(test)] fn hidden() { futex(); } }"
            )
            .is_err(),
            "non-file inner cfg must fail closed"
        );
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(
                "#[cfg(all(test,)) fn malformed() { futex(); }"
            )
            .is_err(),
            "malformed cfg must fail closed"
        );
    }

    #[test]
    fn kernel_linux_policy_cfg_exact_solver_is_bounded() {
        fn cfg_any_with_atoms(count: usize) -> String {
            let atoms = (0..count)
                .map(|index| format!("feature_{index}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("#[cfg(any(test, {atoms}))]")
        }

        fn cfg_any_with_repeated_atom(count: usize) -> String {
            format!("#[cfg(any({}))]", vec!["a"; count].join(", "))
        }

        fn cfg_nested_not(depth: usize) -> String {
            let mut expression = "a".to_string();
            for _ in 0..depth {
                expression = format!("not({expression})");
            }
            format!("#[cfg({expression})]")
        }

        assert_eq!(
            super::cfg_attribute_test_is_necessary(&cfg_any_with_atoms(20))
                .expect("20-atom cfg remains within exact bound"),
            Some(false)
        );
        for count in [21, 30] {
            assert!(
                super::cfg_attribute_test_is_necessary(&cfg_any_with_atoms(count)).is_err(),
                "{count}-atom cfg must fail closed above the exact bound"
            );
        }
        let cfg_attr_with_atoms = |count: usize| {
            let atoms = (0..count)
                .map(|index| format!("feature_{index}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("#[cfg_attr(any({atoms}), cfg(test))]")
        };
        assert_eq!(
            super::cfg_attribute_test_is_necessary(&cfg_attr_with_atoms(20))
                .expect("20-atom cfg_attr remains within exact bound"),
            Some(false)
        );
        assert!(
            super::cfg_attribute_test_is_necessary(&cfg_attr_with_atoms(21)).is_err(),
            "cfg_attr inclusion formula must share the exact atom bound"
        );

        assert_eq!(
            super::cfg_attribute_test_is_necessary(&cfg_any_with_repeated_atom(
                super::MAX_CFG_BOOLEAN_NODES - 1,
            ))
            .expect("exact cfg AST node limit remains accepted"),
            Some(false)
        );
        assert!(
            super::cfg_attribute_test_is_necessary(&cfg_any_with_repeated_atom(
                super::MAX_CFG_BOOLEAN_NODES,
            ))
            .is_err(),
            "repeated atoms must not bypass the cfg AST node bound"
        );
        assert_eq!(
            super::cfg_attribute_test_is_necessary(&cfg_nested_not(
                super::MAX_CFG_BOOLEAN_DEPTH - 1,
            ))
            .expect("exact cfg AST depth limit remains accepted"),
            Some(false)
        );
        assert!(
            super::cfg_attribute_test_is_necessary(&cfg_nested_not(super::MAX_CFG_BOOLEAN_DEPTH,))
                .is_err(),
            "nested cfg expressions must fail closed above the AST depth bound"
        );

        let stacked_cfg_source = |count: usize| {
            format!(
                "{}fn production() {{ crate::compat::linux_bridge::visible(); }}",
                "#[cfg(a)]\n".repeat(count)
            )
        };
        assert_eq!(
            super::count_kernel_linux_policy_backflow_production_occurrences(&stacked_cfg_source(
                super::MAX_CFG_BOOLEAN_NODES - 1
            ),)
            .expect("stacked cfg conjunction at the AST node bound"),
            1
        );
        assert!(
            super::count_kernel_linux_policy_backflow_production_occurrences(&stacked_cfg_source(
                super::MAX_CFG_BOOLEAN_NODES
            ),)
            .is_err(),
            "stacked cfg attributes must share the aggregate AST node bound"
        );
    }

    #[test]
    fn kernel_linux_policy_root_rs_inventory_is_included_once() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let root = env::temp_dir().join(format!(
            "kagiroi-boundary-policy-root-rs-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create temporary Rust inventory root");
        let root_file = root.join("root.rs");
        fs::write(
            &root_file,
            "fn root_backflow() { crate::compat::linux_bridge::root(); }",
        )
        .expect("write root Rust fixture");
        let paths = super::collect_rs_paths(root.to_str().expect("UTF-8 temp path"))
            .expect("collect root and descendant Rust paths");
        assert_eq!(paths, vec![root_file.to_string_lossy().replace('\\', "/")]);
        let counts = super::collect_kernel_linux_policy_backflow_counts_from_paths(paths, None)
            .expect("count root Rust fixture");
        assert_eq!(counts.values().copied().collect::<Vec<_>>(), vec![1]);
        fs::remove_file(&root_file).expect("remove temporary root Rust fixture");
        fs::remove_dir(&root).expect("remove temporary Rust inventory root");
    }

    #[test]
    fn kernel_source_expansion_follows_only_reviewed_edges() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source_root = root.join("kernel/src");
        fs::create_dir_all(source_root.join("spec")).unwrap();
        fs::create_dir_all(root.join("outside")).unwrap();
        fs::create_dir_all(source_root.join("inline")).unwrap();
        fs::write(root.join("outside/legacy.rs"), "pub fn legacy() {}\n").unwrap();
        fs::write(source_root.join("safe.rs"), "pub fn safe() {}\n").unwrap();
        fs::write(
            source_root.join("nested.rs"),
            "include!(\"../../outside/legacy.rs\");\n",
        )
        .unwrap();
        fs::write(
            root.join(super::KERNEL_LINUX_POLICY_GENERATED_INCLUDE_OWNER),
            "pub mod generated { include!(concat!(env!(\"OUT_DIR\"), \"/kagiroi_generated.rs\")); }\n",
        )
        .unwrap();
        let policy = super::load_kernel_linux_boundary_inventory().unwrap();
        let paths = [
            super::KERNEL_LINUX_POLICY_GENERATED_INCLUDE_OWNER.to_string(),
            "kernel/src/owner.rs".to_string(),
        ]
        .into();
        let refusal = |owner: &str| {
            fs::write(source_root.join("owner.rs"), owner).unwrap();
            super::collect_kernel_linux_policy_expanded_source_set_v2_at(&root, &paths, &policy)
                .err()
                .expect("the fixture has no reviewed generator")
                .to_string()
        };
        let escapes = "escapes noncompat kernel source";
        let dynamic = "rejects dynamic production source expansion";
        for (owner, reason) in [
            ("include!(\"../../outside/legacy.rs\");", escapes),
            ("#[path = \"../../outside/legacy.rs\"] mod legacy;", escapes),
            (
                "mod inline { #[path = \"../../../outside/legacy.rs\"] mod legacy; }",
                escapes,
            ),
            ("include!(\"nested.rs\");", escapes),
            ("include!(concat!(\"sa\", \"fe.rs\"));", dynamic),
            ("include!(env!(\"KAGIROI_SOURCE\"));", dynamic),
        ] {
            let error = refusal(owner);
            assert!(error.contains(reason), "{owner}: {error}");
        }
        // Reviewed edges get as far as the generator, which this fixture lacks.
        let error =
            refusal("#[cfg(test)] include!(\"../../outside/legacy.rs\");\ninclude!(\"safe.rs\");");
        assert!(error.contains("kernel/build.rs"), "{error}");
        fs::create_dir(source_root.join("compat")).unwrap();
        assert!(refusal("").contains("retired compatibility source present"));
    }

    #[test]
    fn kernel_direct_dependency_macro_authority_is_semantic_and_exact() {
        let manifest = read_workspace_source(super::KERNEL_MANIFEST_PATH);
        let policy = super::load_kernel_linux_boundary_inventory()
            .expect("parse canonical typed kernel boundary inventory");
        super::validate_kernel_direct_macro_dependency_manifest(&manifest, &policy)
            .expect("current kernel direct dependency inventory is reviewed and exact");

        let inventory_source =
            read_workspace_source(super::KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH);
        let without_bitflags =
            inventory_source.replacen("direct_dependency|bitflags|bitflags|1\n", "", 1);
        assert_ne!(
            without_bitflags, inventory_source,
            "direct dependency inventory mutant must alter the fixture"
        );
        let policy_without_bitflags =
            super::parse_kernel_linux_boundary_inventory_source(&without_bitflags, "fixture")
                .expect("parse inventory without bitflags dependency authority");
        assert!(
            super::validate_kernel_direct_macro_dependency_manifest(
                &manifest,
                &policy_without_bitflags,
            )
            .is_err(),
            "direct dependencies must not have a hardcoded fallback outside typed inventory"
        );

        let proc_macro = manifest.replacen(
            "bitflags = { version = \"2.7.0\"",
            "bitflags = { proc-macro = true, version = \"2.7.0\"",
            1,
        );
        assert_ne!(proc_macro, manifest, "proc-macro mutant must alter fixture");
        assert!(
            super::validate_kernel_direct_macro_dependency_manifest(&proc_macro, &policy)
                .expect_err("direct proc-macro authority must fail closed")
                .contains("proc-macro authority")
        );

        let renamed = manifest.replacen(
            "lazy_static = { version = \"1.4.0\"",
            "lazy_static = { package = \"unreviewed_generator\", version = \"1.4.0\"",
            1,
        );
        assert_ne!(
            renamed, manifest,
            "package-rename mutant must alter fixture"
        );
        assert!(
            super::validate_kernel_direct_macro_dependency_manifest(&renamed, &policy).is_err(),
            "package aliases must not bypass the reviewed direct dependency inventory"
        );

        let unknown = format!("{manifest}\nunreviewed_generator = \"1\"\n");
        assert!(
            super::validate_kernel_direct_macro_dependency_manifest(&unknown, &policy).is_err(),
            "a new direct dependency must remain fail-closed"
        );

        let workspace = read_workspace_source(super::WORKSPACE_MANIFEST_PATH);
        super::validate_kernel_workspace_macro_dependency_manifest(&workspace)
            .expect("reviewed workspace x86_64 dependency remains exact");
        let workspace_path_mutant = workspace.replacen(
            "x86_64 = \"0.14.13\"",
            "x86_64 = { package = \"x86_64\", path = \"unreviewed\" }",
            1,
        );
        assert_ne!(
            workspace_path_mutant, workspace,
            "workspace dependency mutant must alter fixture"
        );
        assert!(
            super::validate_kernel_workspace_macro_dependency_manifest(&workspace_path_mutant)
                .is_err(),
            "workspace inheritance must not hide a local or renamed code generator"
        );

        assert!(
            super::validate_non_proc_macro_local_dependency_manifest(
                Path::new("/definitely/missing/Cargo.toml"),
                "missing",
                false,
                false,
            )
            .is_err(),
            "unreadable local dependency manifests must fail closed"
        );
        for proc_macro_manifest in [
            "[package]\nname = \"abi\"\n[lib]\nproc-macro = true\n",
            "[package]\nname = \"abi\"\n[lib]\ncrate-type = [\"rlib\", \"proc-macro\"]\n",
        ] {
            assert!(
                super::validate_non_proc_macro_local_dependency_manifest_source(
                    proc_macro_manifest,
                    "fixture/Cargo.toml",
                    "abi",
                    false,
                    false,
                )
                .is_err(),
                "local proc-macro crate type must fail closed"
            );
        }
        assert!(
            super::validate_non_proc_macro_local_dependency_manifest_source(
                "[package]\nname = \"abi\"\nbuild = \"codegen.rs\"\n",
                "abi/Cargo.toml",
                "abi",
                false,
                false,
            )
            .is_err(),
            "an explicit non-kernel build script must fail closed"
        );
        assert!(
            super::validate_non_proc_macro_local_dependency_manifest_source(
                "[package]\nname = \"abi\"\n",
                "abi/Cargo.toml",
                "abi",
                true,
                false,
            )
            .is_err(),
            "a conventional non-kernel build.rs must fail closed"
        );
        super::validate_non_proc_macro_local_dependency_manifest_source(
            "[package]\nname = \"kagiroi_kernel\"\nbuild = \"build.rs\"\n",
            "kernel/Cargo.toml",
            "kagiroi_kernel",
            true,
            true,
        )
        .expect("only the exact kernel/build.rs owner may retain custom-build authority");
        assert!(
            super::validate_non_proc_macro_local_dependency_manifest_source(
                "[package]\nname = \"kagiroi_kernel\"\nbuild = \"codegen.rs\"\n",
                "kernel/Cargo.toml",
                "kagiroi_kernel",
                true,
                true,
            )
            .is_err(),
            "kernel custom-build authority must remain the exact conventional build.rs"
        );
    }

    #[test]
    fn kernel_macro_codegen_surface_rejects_custom_attributes_and_derives() {
        for mutant in [
            "#[unreviewed_proc] fn generated() {}",
            "#[unreviewed::proc] fn generated() {}",
            "#[derive(Clone, UnreviewedDerive)] struct Generated;",
            "#[derive(unreviewed::Derive)] struct Generated;",
            "use unreviewed::Clone; #[derive(Clone)] struct Generated;",
            "use unreviewed::test; #[test] fn generated() {}",
        ] {
            assert!(
                validate_kernel_macro_fixture(mutant).is_err(),
                "custom attribute/derive escaped the explicit compiler allowset: {mutant}"
            );
        }
        validate_kernel_macro_fixture(
            "#[derive(Clone, Copy, Debug, Eq, PartialEq)] #[cfg_attr(test, allow(dead_code))] struct Builtin;",
        )
        .expect("explicit compiler-owned attributes and derives remain accepted");
    }

    #[test]
    fn kernel_inventory_traces_imports_after_precise_lifetime_captures() {
        let source = r#"
fn source<'a>(value: &'a str) -> impl Iterator<Item = &'a str> + use<'a> {
    use core::iter;
    use crate::compat::linux as linux;
    linux::answer();
    iter::once(value)
}
"#;
        let tokens = super::rust_lexical_tokens(source);
        let bindings = super::collect_kernel_rust_use_bindings(&tokens).unwrap();
        assert_eq!(bindings.len(), 2);
        let refused = super::collect_kernel_linux_policy_aliases(&tokens)
            .err()
            .expect("a policy import must still be refused after a precise capture");
        assert!(refused.contains("production Linux-policy use alias is forbidden outside compat"));
        let allowed = source.replace(
            "    use crate::compat::linux as linux;\n    linux::answer();\n",
            "",
        );
        let allowed = super::rust_lexical_tokens(&allowed);
        assert!(super::collect_kernel_linux_policy_aliases(&allowed).is_ok());
    }

    #[test]
    fn kernel_external_function_macro_origins_reject_indirection() {
        let bare = validate_kernel_macro_fixture(
            "use lazy_static::lazy_static; lazy_static! { static ref VALUE: usize = 1; }",
        )
        .expect("exact private bare macro import and invocation");
        assert_eq!(bare.external_imports.len(), 1);
        assert_eq!(bare.external_invocations.len(), 1);
        assert!(bare.external_qualified_invocations.is_empty());

        let qualified = validate_kernel_macro_fixture(
            "lazy_static::lazy_static! { static ref VALUE: usize = 1; }",
        )
        .expect("exact fully-qualified reviewed macro origin");
        assert!(qualified.external_imports.is_empty());
        assert!(qualified.external_invocations.is_empty());
        assert_eq!(qualified.external_qualified_invocations.len(), 1);

        for mutant in [
            "use lazy_static::lazy_static as ls;",
            "pub use lazy_static::lazy_static;",
            "pub(crate) use lazy_static::lazy_static;",
            "use lazy_static::*;",
            "use crate::unreviewed::lazy_static;",
            "use crate::unreviewed as lazy_static;",
            "extern crate lazy_static as ls;",
            "use lazy_static::lazy_static; crate::lazy_static! {}",
            "mod lazy_static {} lazy_static::lazy_static! {}",
            "use crate::safe as lazy_static; lazy_static::lazy_static! {}",
            "use crate::safe as lazy_static; use lazy_static::*;",
            "mod core {} core::arch::asm!(\"\");",
        ] {
            assert!(
                validate_kernel_macro_fixture(mutant).is_err(),
                "external macro alias/reexport/glob/shadow escaped: {mutant}"
            );
        }
    }

    #[test]
    fn kernel_standard_thread_local_macro_retains_test_only_and_raw_closure() {
        let invocation = "std::thread_local! { static SLOT: core::cell::Cell<u32> = const { core::cell::Cell::new(0) }; }";
        let valid = format!("#![cfg(test)]\n{invocation}");
        let inventory = validate_kernel_macro_fixture(&valid)
            .expect("standard-library TLS is admitted in provably test-only source");
        assert_eq!(
            inventory.actual_edges_v2["builtin_function_macro"]
                .iter()
                .filter(|edge| edge.starts_with("fixture.rs|std::thread_local|"))
                .count(),
            1,
            "test-only does not omit the exact macro payload from raw closure"
        );
        for prefix in [
            "",
            "// #![cfg(test)]\n",
            "#![cfg(any(test, feature = \"production\"))]\n",
            "#![cfg(not(test))]\n",
            "#![cfg_attr(test, cfg(test))]\n",
        ] {
            let error = validate_kernel_macro_fixture(&format!("{prefix}{invocation}"))
                .expect_err("TLS must not acquire a possible production consumer");
            assert!(
                error.starts_with("standard thread-local macro requires"),
                "{error}"
            );
        }
        for body in [
            format!("mod std {{}} {invocation}"),
            format!("use crate::unreviewed as std; {invocation}"),
            "use std::thread_local as tls; tls! {}".to_string(),
            format!("{invocation} unreviewed_generator!();"),
        ] {
            assert!(
                validate_kernel_macro_fixture(&format!("#![cfg(test)]\n{body}")).is_err(),
                "test-only cannot authorize shadowing, aliases or unknown macros: {body}"
            );
        }
        let changed = valid.replace("Cell::new(0)", "Cell::new(1)");
        let changed_inventory = validate_kernel_macro_fixture(&changed).unwrap();
        assert_ne!(
            inventory.actual_edges_v2["builtin_function_macro"],
            changed_inventory.actual_edges_v2["builtin_function_macro"],
            "changed test macro payload must invalidate the raw semantic edge"
        );
    }

    #[test]
    fn kernel_local_macro_graph_and_body_are_closed() {
        let local = validate_kernel_macro_fixture(
            "macro_rules! trace { () => { assert!(true) } } trace!();",
        )
        .expect("reviewed local macro definition and invocation graph");
        assert_eq!(
            local
                .local_definitions
                .get(&("fixture.rs".to_string(), "trace".to_string())),
            Some(&1)
        );
        assert_eq!(
            local
                .local_invocations
                .get(&("fixture.rs".to_string(), "trace".to_string())),
            Some(&1)
        );

        for mutant in [
            "unknown_generator!();",
            "r#unknown_generator!();",
            "macro generated($value:expr) { $value }",
            "macro_rules! unreviewed { () => {} }",
            "macro_rules! trace { () => {} } use trace as aliased_trace;",
            "macro_rules! trace { () => {} } pub(crate) use trace;",
            "use crate::unreviewed::trace; trace!();",
            "macro_rules! trace { () => { macro_rules! hidden { () => {} } } }",
            "macro_rules! trace { () => { futex() } } trace!();",
            "macro_rules! trace { () => { crate::compat::linux_bridge::run() } } trace!();",
        ] {
            assert!(
                validate_kernel_macro_fixture(mutant).is_err(),
                "unknown/local-body code generation escaped closure: {mutant}"
            );
        }
    }

    #[test]
    fn kernel_local_macro_origin_is_observed_before_inventory_fallback() {
        let source_root = Path::new("/fixture/kernel/src");
        let policy = super::load_kernel_linux_boundary_inventory()
            .expect("parse canonical typed kernel boundary inventory");
        let ambiguous = std::collections::BTreeMap::from([
            (
                source_root.join("left.rs"),
                "macro_rules! trace { () => {} }".to_string(),
            ),
            (
                source_root.join("right.rs"),
                "macro_rules! trace { () => {} }".to_string(),
            ),
            (source_root.join("caller.rs"), "trace!();".to_string()),
        ]);
        assert!(
            super::validate_kernel_rust_macro_closure(&ambiguous, source_root, &policy).is_err(),
            "a bare local macro with multiple observed definition owners must fail closed"
        );

        let mut conflicting_policy = policy;
        conflicting_policy
            .local_macro_invocation_semantics_v2
            .insert(
                (
                    "right.rs".to_string(),
                    "trace".to_string(),
                    "left.rs".to_string(),
                    "7".repeat(64),
                ),
                1,
            );
        let shadowed = std::collections::BTreeMap::from([
            (
                source_root.join("left.rs"),
                "macro_rules! trace { () => {} }".to_string(),
            ),
            (
                source_root.join("right.rs"),
                "macro_rules! trace { () => {} } trace!();".to_string(),
            ),
        ]);
        assert!(
            super::validate_kernel_rust_macro_closure(&shadowed, source_root, &conflicting_policy,)
                .is_err(),
            "an observed same-owner shadow must not be overwritten by inventoried origin"
        );
    }

    #[test]
    fn kernel_macro_exact_inventories_reject_duplicates_and_ceiling_slack() {
        let source = read_workspace_source(super::KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH);
        let duplicate = format!("{source}\nlocal_definition|arch/x86_64/./entry.rs|print|1\n");
        assert!(
            super::parse_kernel_linux_boundary_inventory_source(&duplicate, "fixture").is_err(),
            "duplicate typed macro sites must fail closed"
        );
        let zero = format!("{source}\nlocal_invocation|fixture.rs|trace|0\n");
        assert!(
            super::parse_kernel_linux_boundary_inventory_source(&zero, "fixture").is_err(),
            "zero-count typed macro ceilings must fail closed"
        );
        let unknown = format!("{source}\nunreviewed_category|value\n");
        assert!(
            super::parse_kernel_linux_boundary_inventory_source(&unknown, "fixture").is_err(),
            "unknown typed inventory categories must fail closed"
        );

        let builtin_local_collision = source.replacen(
            "builtin_function_macro|assert\n",
            "builtin_function_macro|trace\n",
            1,
        );
        assert_ne!(
            builtin_local_collision, source,
            "compiler/local namespace collision mutant must alter the fixture"
        );
        assert!(
            super::parse_kernel_linux_boundary_inventory_source(
                &builtin_local_collision,
                "fixture",
            )
            .is_err(),
            "compiler function-macro terminals must be disjoint from local macro names"
        );
        assert!(
            super::parse_kernel_linux_boundary_inventory_source(
                &format!("{source}\nlocal_glob_root|lazy_static\n"),
                "fixture",
            )
            .is_err(),
            "local glob roots must be disjoint from external qualified macro roots"
        );

        let without_derive_attribute = source.replacen("builtin_attribute|derive\n", "", 1);
        assert_ne!(
            without_derive_attribute, source,
            "derive attribute inventory mutant must alter the fixture"
        );
        let policy_without_derive = super::parse_kernel_linux_boundary_inventory_source(
            &without_derive_attribute,
            "fixture",
        )
        .expect("parse inventory without derive attribute authority");
        assert!(
            validate_kernel_macro_fixture_with_policy(
                "#[derive(Clone)] struct Generated;",
                &policy_without_derive,
            )
            .is_err(),
            "builtin attributes must not have a hardcoded fallback outside typed inventory"
        );

        let without_assert_macro = source.replacen("builtin_function_macro|assert\n", "", 1);
        assert_ne!(
            without_assert_macro, source,
            "assert macro inventory mutant must alter the fixture"
        );
        let policy_without_assert =
            super::parse_kernel_linux_boundary_inventory_source(&without_assert_macro, "fixture")
                .expect("parse inventory without assert macro authority");
        assert!(
            validate_kernel_macro_fixture_with_policy("assert!(true);", &policy_without_assert)
                .is_err(),
            "builtin function macros must not have a hardcoded fallback outside typed inventory"
        );

        let policy = super::parse_kernel_linux_boundary_inventory_source(&source, "fixture")
            .expect("parse canonical typed inventory");
        let mut actual = super::KernelRustMacroClosureInventory {
            local_definitions: policy.local_macro_definitions.clone(),
            local_invocations: policy.local_macro_invocations.clone(),
            local_definition_semantics_v2: policy.local_macro_definition_semantics_v2.clone(),
            local_invocation_semantics_v2: policy.local_macro_invocation_semantics_v2.clone(),
            local_forwarding_v2: policy.local_macro_forwarding_v2.clone(),
            external_imports: policy.external_bare_macros.clone(),
            external_invocations: policy.external_bare_macros.clone(),
            external_qualified_invocations: policy.external_qualified_macros.clone(),
            actual_edges_v2: std::collections::BTreeMap::new(),
        };
        assert_eq!(actual.local_invocations, policy.local_macro_invocations);
        *actual
            .local_invocations
            .get_mut(&(
                "arch/x86_64/usermode/elf_loader.rs".to_string(),
                "trace_elf".to_string(),
            ))
            .expect("trace_elf invocation inventory") -= 1;
        assert_ne!(actual.local_invocations, policy.local_macro_invocations);
    }

    #[test]
    fn kernel_boundary_v2_resolved_cargo_inventory_is_two_phase_and_exact() {
        let pending = format!(
            "schema|{}\ngenerator|{}|{}\nstatus|pending_baseline\n",
            super::KERNEL_CARGO_RESOLVED_AUTHORITY_SCHEMA_V2,
            super::KERNEL_CARGO_RESOLVED_AUTHORITY_GENERATOR_V2,
            super::KERNEL_CARGO_RESOLVED_AUTHORITY_GENERATOR_VERSION_V2,
        );
        let parsed = super::parse_kernel_cargo_resolved_authority_inventory_v2(&pending, "fixture")
            .expect("exact pending inventory");
        assert!(parsed.pending);
        assert!(
            super::parse_kernel_cargo_resolved_authority_inventory_v2(
                &(pending.clone() + &format!("canonical_pre_input_root|{}\n", "0".repeat(64))),
                "fixture",
            )
            .is_err(),
            "partial authority must not be trusted while pending"
        );
        let incomplete_ready = pending.replace("pending_baseline", "ready");
        assert!(
            super::parse_kernel_cargo_resolved_authority_inventory_v2(
                &incomplete_ready,
                "fixture",
            )
            .is_err(),
            "ready without raw/normalized/edge/pre-input roots must fail closed"
        );

        let metadata = serde_json::json!({
            "version": 1,
            "workspace_members": ["path+file:///repo/kernel#kagiroi_kernel@0.1.0"],
            "packages": [{
                "id": "path+file:///repo/kernel#kagiroi_kernel@0.1.0",
                "name": "kagiroi_kernel",
                "version": "0.1.0",
                "source": null,
                "manifest_path": "/repo/kernel/Cargo.toml",
                "features": {},
                "targets": [{
                    "name": "kagiroi_kernel",
                    "kind": ["bin"],
                    "crate_types": ["bin"],
                    "required-features": [],
                    "src_path": "/repo/kernel/src/main.rs"
                }, {
                    "name": "build-script-build",
                    "kind": ["custom-build"],
                    "crate_types": ["bin"],
                    "required-features": [],
                    "src_path": "/repo/kernel/build.rs"
                }],
                "dependencies": [{
                    "name": "helper",
                    "source": null,
                    "registry": null,
                    "req": "*",
                    "kind": null,
                    "rename": null,
                    "optional": false,
                    "uses_default_features": true,
                    "features": [],
                    "target": null,
                    "path": "/repo/helper"
                }]
            }, {
                "id": "path+file:///repo/helper#0.1.0",
                "name": "helper",
                "version": "0.1.0",
                "source": null,
                "manifest_path": "/repo/helper/Cargo.toml",
                "features": {},
                "targets": [{
                    "name": "helper",
                    "kind": ["lib"],
                    "crate_types": ["lib"],
                    "required-features": [],
                    "src_path": "/repo/helper/src/lib.rs"
                }],
                "dependencies": []
            }],
            "resolve": {"nodes": [{
                "id": "path+file:///repo/kernel#kagiroi_kernel@0.1.0",
                "deps": [{
                    "name": "helper",
                    "pkg": "path+file:///repo/helper#0.1.0",
                    "dep_kinds": [{"kind": null, "target": null}]
                }],
                "features": []
            }, {
                "id": "path+file:///repo/helper#0.1.0",
                "deps": [],
                "features": []
            }]}
        });
        let encoded = serde_json::to_vec(&metadata).expect("encode metadata fixture");
        let first = super::cargo_metadata_normalized_digest_v2(&encoded, Path::new("/repo"))
            .expect("normalize exact metadata fixture");
        let base_edges =
            super::cargo_metadata_resolved_edge_digest_v2(&metadata, Path::new("/repo"))
                .expect("collect base resolved edge authority");
        let mut omitted_empty_required_features = metadata.clone();
        omitted_empty_required_features["packages"][0]["targets"][0]
            .as_object_mut()
            .expect("target fixture object")
            .remove("required-features");
        assert_eq!(
            base_edges,
            super::cargo_metadata_resolved_edge_digest_v2(
                &omitted_empty_required_features,
                Path::new("/repo"),
            )
            .expect("Cargo may omit an empty target required-features array"),
            "omitted and explicitly empty required-features must normalize identically"
        );
        let mut registry_dependency_without_path = metadata.clone();
        registry_dependency_without_path["packages"][0]["dependencies"]
            .as_array_mut()
            .expect("dependency fixture array")
            .push(serde_json::json!({
                "name": "registry-helper",
                "source": "registry+https://github.com/rust-lang/crates.io-index",
                "registry": null,
                "req": "^1",
                "kind": null,
                "rename": null,
                "optional": true,
                "uses_default_features": false,
                "features": [],
                "target": null
            }));
        super::cargo_metadata_resolved_edge_digest_v2(
            &registry_dependency_without_path,
            Path::new("/repo"),
        )
        .expect("Cargo omits path for registry dependencies");
        let mut local_dependency_without_path = metadata.clone();
        local_dependency_without_path["packages"][0]["dependencies"][0]
            .as_object_mut()
            .expect("local dependency fixture object")
            .remove("path");
        assert!(
            super::cargo_metadata_resolved_edge_digest_v2(
                &local_dependency_without_path,
                Path::new("/repo"),
            )
            .is_err(),
            "a repo-local dependency must not omit its path authority"
        );
        let mut dependency_features = metadata.clone();
        dependency_features["packages"][0]["dependencies"][0]["features"] =
            serde_json::json!(["reviewed-feature"]);
        assert_ne!(
            base_edges,
            super::cargo_metadata_resolved_edge_digest_v2(
                &dependency_features,
                Path::new("/repo"),
            )
            .expect("collect declared dependency feature mutant"),
            "declared dependency features/defaults must change exact edge authority"
        );
        let mut dependency_target = metadata.clone();
        dependency_target["resolve"]["nodes"][0]["deps"][0]["dep_kinds"][0]["target"] =
            serde_json::json!("cfg(target_arch = \"aarch64\")");
        assert_ne!(
            base_edges,
            super::cargo_metadata_resolved_edge_digest_v2(&dependency_target, Path::new("/repo"),)
                .expect("collect resolved dependency target mutant"),
            "resolved dependency kind/target must change exact edge authority"
        );
        let mut package_version = metadata.clone();
        package_version["packages"][1]["version"] = serde_json::json!("0.2.0");
        assert_ne!(
            base_edges,
            super::cargo_metadata_resolved_edge_digest_v2(&package_version, Path::new("/repo"),)
                .expect("collect package version mutant"),
            "resolved package source/version must change exact edge authority"
        );
        let mut malformed_dependency = metadata.clone();
        malformed_dependency["packages"][0]["dependencies"][0]
            .as_object_mut()
            .expect("dependency fixture object")
            .remove("registry");
        assert!(
            super::cargo_metadata_resolved_edge_digest_v2(
                &malformed_dependency,
                Path::new("/repo"),
            )
            .is_err(),
            "missing declared dependency authority fields must fail closed"
        );
        let mut wrong_workspace = metadata.clone();
        wrong_workspace["workspace_members"] = serde_json::json!([]);
        assert!(
            super::cargo_metadata_normalized_digest_v2(
                &serde_json::to_vec(&wrong_workspace).expect("encode wrong workspace fixture"),
                Path::new("/repo"),
            )
            .is_err(),
            "kernel must remain an exact workspace member"
        );

        let mut mutated = metadata.clone();
        mutated["resolve"]["nodes"][0]["features"] = serde_json::json!(["new-default"]);
        let second = super::cargo_metadata_normalized_digest_v2(
            &serde_json::to_vec(&mutated).expect("encode metadata mutant"),
            Path::new("/repo"),
        )
        .expect("normalize metadata mutant");
        assert_ne!(
            first, second,
            "resolved feature drift must change authority"
        );
        let mut proc_macro = mutated.clone();
        proc_macro["packages"][0]["targets"][0]["kind"] = serde_json::json!(["proc-macro"]);
        proc_macro["packages"][0]["targets"][0]["crate_types"] = serde_json::json!(["proc-macro"]);
        assert!(
            super::cargo_metadata_resolved_edge_digest_v2(&proc_macro, Path::new("/repo")).is_err(),
            "reachable local proc-macro authority must fail closed"
        );
        let mut custom_build = mutated;
        custom_build["packages"][0]["targets"][0]["kind"] = serde_json::json!(["custom-build"]);
        assert!(
            super::cargo_metadata_resolved_edge_digest_v2(&custom_build, Path::new("/repo"))
                .is_err(),
            "reachable custom-build authority outside exact kernel/build.rs must fail closed"
        );

        let mut external_path_dependency = metadata.clone();
        external_path_dependency["packages"][0]["dependencies"][0]["path"] =
            serde_json::json!("/outside/helper");
        assert!(
            super::cargo_metadata_resolved_edge_digest_v2(
                &external_path_dependency,
                Path::new("/repo"),
            )
            .is_err(),
            "repo-external path dependencies must fail closed"
        );
        let mut external_local_manifest = metadata.clone();
        external_local_manifest["packages"][1]["manifest_path"] =
            serde_json::json!("/outside/helper/Cargo.toml");
        assert!(
            super::cargo_metadata_resolved_edge_digest_v2(
                &external_local_manifest,
                Path::new("/repo"),
            )
            .is_err(),
            "source-null packages outside the repo must fail closed"
        );
        let mut sibling_prefix_escape = metadata.clone();
        sibling_prefix_escape["packages"][1]["targets"][0]["src_path"] =
            serde_json::json!("/repo-other/helper/src/lib.rs");
        assert!(
            super::cargo_metadata_resolved_edge_digest_v2(
                &sibling_prefix_escape,
                Path::new("/repo"),
            )
            .is_err(),
            "a checkout-name prefix collision must not canonicalize as repo-local"
        );
        let mut external_kernel = metadata.clone();
        external_kernel["packages"][0]["source"] =
            serde_json::json!("registry+https://github.com/rust-lang/crates.io-index");
        assert!(
            super::cargo_metadata_resolved_edge_digest_v2(&external_kernel, Path::new("/repo"))
                .is_err(),
            "the kernel package itself must remain the exact repo-local package"
        );
        let mut duplicate_package = metadata.clone();
        duplicate_package["packages"]
            .as_array_mut()
            .expect("package fixture array")
            .push(metadata["packages"][1].clone());
        assert!(
            super::cargo_metadata_resolved_edge_digest_v2(&duplicate_package, Path::new("/repo"),)
                .is_err(),
            "duplicate package identities must fail closed"
        );

        for (workspace, config) in [
            (
                "[workspace]\nmembers=[]\n[patch.crates-io]\nserde={path='fork'}\n",
                "",
            ),
            (
                "[workspace]\nmembers=[]\n[replace]\n'old:1.0'={path='fork'}\n",
                "",
            ),
            (
                "[workspace]\nmembers=[]\n",
                "[source.crates-io]\nreplace-with='fork'\n",
            ),
        ] {
            assert!(
                super::validate_cargo_source_replacement_absent_v2(workspace, config).is_err(),
                "Cargo patch/replace/source indirection must fail closed"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn kernel_cargo_pre_input_root_is_metadata_scoped_and_cache_independent() {
        use std::os::unix::fs::PermissionsExt as _;

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let root = fs::canonicalize(env::temp_dir())
            .expect("canonicalize temporary root")
            .join(format!(
                "kagiroi-cargo-pre-input-{}-{unique}",
                std::process::id()
            ));
        for directory in [".cargo", "kernel/src", "abi", "kagiroi_test"] {
            fs::create_dir_all(root.join(directory)).expect("create fixture directory");
        }
        for (path, source) in [
            ("Cargo.toml", "[workspace]\nmembers=['kernel']\n"),
            ("Cargo.lock", "version = 4\n"),
            (".cargo/config.toml", "[net]\noffline = true\n"),
            ("rust-toolchain.toml", "[toolchain]\nchannel='stable'\n"),
            (
                "kernel/Cargo.toml",
                "[package]\nname='kagiroi_kernel'\nversion='0.1.0'\n",
            ),
            ("abi/Cargo.toml", "[package]\nname='abi'\nversion='0.1.0'\n"),
            (
                "kagiroi_test/Cargo.toml",
                "[package]\nname='kagiroi_test'\nversion='0.1.0'\n",
            ),
            ("kernel/build.rs", "fn main() {}\n"),
            ("kernel/src/main.rs", "fn main() {}\n"),
        ] {
            fs::write(root.join(path), source).expect("write fixture authority");
        }
        fs::set_permissions(
            root.join("kernel/build.rs"),
            fs::Permissions::from_mode(0o444),
        )
        .expect("seal fixture build script");

        let kernel_id = format!(
            "path+file://{}#kagiroi_kernel@0.1.0",
            root.join("kernel").to_string_lossy()
        );
        let metadata = serde_json::json!({
            "version": 1,
            "workspace_members": [kernel_id.clone()],
            "packages": [{
                "id": kernel_id.clone(),
                "name": "kagiroi_kernel",
                "version": "0.1.0",
                "source": null,
                "manifest_path": root.join("kernel/Cargo.toml").to_string_lossy(),
                "features": {},
                "targets": [{
                    "name": "kagiroi_kernel",
                    "kind": ["bin"],
                    "crate_types": ["bin"],
                    "required-features": [],
                    "src_path": root.join("kernel/src/main.rs").to_string_lossy()
                }, {
                    "name": "build-script-build",
                    "kind": ["custom-build"],
                    "crate_types": ["bin"],
                    "required-features": [],
                    "src_path": root.join("kernel/build.rs").to_string_lossy()
                }],
                "dependencies": []
            }],
            "resolve": {"nodes": [{
                "id": kernel_id,
                "deps": [],
                "features": []
            }]}
        });

        let before = super::cargo_canonical_pre_input_root_v2(
            &root,
            &metadata,
            &super::NativeBoundaryPolicyProbesV1,
        )
        .expect("compute exact metadata-scoped pre-input root");
        let ignored_cache = root.join(".cargo-local/registry/src/cache/package/Cargo.toml");
        fs::create_dir_all(ignored_cache.parent().expect("cache parent"))
            .expect("create ignored cache fixture");
        fs::write(
            &ignored_cache,
            "[package]\nname='ambient-cache'\nversion='9.9.9'\n",
        )
        .expect("write ignored cache manifest");
        let after_cache = super::cargo_canonical_pre_input_root_v2(
            &root,
            &metadata,
            &super::NativeBoundaryPolicyProbesV1,
        )
        .expect("recompute pre-input root with ambient cache");
        assert_eq!(
            before, after_cache,
            "an unmodeled ignored registry cache manifest must not enter canonical authority"
        );

        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=['kernel']\n[profile.dev.package.xtask]\nincremental=false\n",
        )
        .expect("mutate root profile without changing the metadata graph");
        let after_profile = super::cargo_canonical_pre_input_root_v2(
            &root,
            &metadata,
            &super::NativeBoundaryPolicyProbesV1,
        )
        .expect("recompute pre-input root after a root profile change");
        assert_ne!(
            before, after_profile,
            "profile-only edits must invalidate pre-input even when metadata is unchanged"
        );

        fs::write(
            root.join("kernel/Cargo.toml"),
            "[package]\nname='kagiroi_kernel'\nversion='0.1.1'\n",
        )
        .expect("mutate exact local manifest authority");
        let after_local = super::cargo_canonical_pre_input_root_v2(
            &root,
            &metadata,
            &super::NativeBoundaryPolicyProbesV1,
        )
        .expect("recompute pre-input root after exact manifest drift");
        assert_ne!(
            after_profile, after_local,
            "a terminal-bound repo-local manifest must remain in canonical authority"
        );
        fs::remove_dir_all(&root).expect("remove pre-input fixture");
    }

    #[test]
    fn kernel_boundary_v2_broker_log_metadata_extraction_is_unique_and_exact() {
        let metadata = serde_json::json!({
            "version": 1,
            "workspace_members": ["path+file:///repo/kernel#kagiroi_kernel@0.1.0"],
            "packages": [{
                "id": "path+file:///repo/kernel#kagiroi_kernel@0.1.0",
                "name": "kagiroi_kernel",
                "version": "0.1.0",
                "source": null,
                "manifest_path": "/repo/kernel/Cargo.toml",
                "features": {},
                "targets": [{
                    "name": "kagiroi_kernel",
                    "kind": ["bin"],
                    "crate_types": ["bin"],
                    "required-features": [],
                    "src_path": "/repo/kernel/src/main.rs"
                }, {
                    "name": "build-script-build",
                    "kind": ["custom-build"],
                    "crate_types": ["bin"],
                    "required-features": [],
                    "src_path": "/repo/kernel/build.rs"
                }],
                "dependencies": []
            }],
            "resolve": {"nodes": [{
                "id": "path+file:///repo/kernel#kagiroi_kernel@0.1.0",
                "deps": [],
                "features": []
            }]}
        });
        let compact = serde_json::to_string(&metadata).expect("encode compact metadata");
        let clean_log = format!(
            "broker preflight\n{{\"event\":\"broker\",\"version\":1}}\n{compact}\nbroker complete\n"
        );
        let mut artifact = super::extract_unique_cargo_metadata_from_broker_log_v2(
            clean_log.as_bytes(),
            Path::new("/repo"),
        )
        .expect("extract exactly one cargo metadata object from broker output");
        assert_eq!(
            artifact.raw_metadata_artifact_digest,
            super::sha256_bytes(compact.as_bytes()),
            "raw authority must bind the exact JSON object bytes, excluding only the log record delimiter"
        );

        // Independently spell the fixture's portable paths. Both digests
        // must bind that graph, while consumers retain the original paths.
        let portable = compact.replace("/repo", "$REPO");
        assert_eq!(artifact.metadata, metadata);
        assert_eq!(
            artifact.normalized_metadata_digest,
            super::sha256_bytes(portable.as_bytes())
        );
        let portable: serde_json::Value =
            serde_json::from_str(&portable).expect("decode portable fixture");
        let records = super::cargo_metadata_resolved_edge_records_v2(&portable)
            .expect("collect portable edge records");
        assert_eq!(artifact.resolved_edge_count, records.len());
        assert_eq!(
            artifact.resolved_edge_digest,
            super::digest_normalized_records_v2(records.iter().map(String::as_str))
        );

        let spaced = compact.replacen("\"packages\":[", "\"packages\": [", 1);
        assert_ne!(spaced, compact, "fixture must change internal JSON bytes");
        let spaced_artifact = super::extract_unique_cargo_metadata_from_broker_log_v2(
            format!("{spaced}\n").as_bytes(),
            Path::new("/repo"),
        )
        .expect("extract semantically equivalent metadata bytes");
        assert_ne!(
            artifact.raw_metadata_artifact_digest, spaced_artifact.raw_metadata_artifact_digest,
            "internal whitespace drift must change raw artifact authority"
        );
        assert_eq!(
            artifact.normalized_metadata_digest, spaced_artifact.normalized_metadata_digest,
            "normalized graph authority must remain semantic"
        );
        assert_eq!(
            artifact.resolved_edge_digest, spaced_artifact.resolved_edge_digest,
            "resolved edge authority must remain semantic"
        );

        let relocated = compact.replace("/repo", "/different-root");
        let relocated_artifact = super::extract_unique_cargo_metadata_from_broker_log_v2(
            format!("{relocated}\n").as_bytes(),
            Path::new("/different-root"),
        )
        .expect("extract metadata generated from a relocated checkout");
        assert_ne!(
            artifact.raw_metadata_artifact_digest, relocated_artifact.raw_metadata_artifact_digest,
            "raw artifact authority retains exact checkout bytes"
        );
        assert_eq!(
            artifact.normalized_metadata_digest, relocated_artifact.normalized_metadata_digest,
            "normalized graph authority must not depend on the checkout path"
        );
        assert_eq!(
            artifact.resolved_edge_digest, relocated_artifact.resolved_edge_digest,
            "resolved edge authority must not depend on the checkout path"
        );

        artifact.broker_binding = Some(super::KernelCargoBrokerBindingV2 {
            broker_log_artifact_digest: "1".repeat(64),
            broker_terminal_artifact_digest: "2".repeat(64),
            source_generation: "3".repeat(64),
            action_identity: "4".repeat(64),
            invocation_identity: "5".repeat(64),
            worktree_identity: "6".repeat(64),
            immutable_payload_path: PathBuf::from("/runtime/captured-stdout.bin"),
            immutable_payload_digest: format!("sha256:{}", "7".repeat(64)),
            immutable_payload_byte_len: compact.len() as u64,
            acceptance_eligible: false,
            release_proof: false,
        });
        let rendered =
            super::render_kernel_cargo_resolved_authority_inventory_v2(&"0".repeat(64), &artifact)
                .expect("typed broker binding is required for a ready inventory");
        let ready = super::parse_kernel_cargo_resolved_authority_inventory_v2(&rendered, "fixture")
            .expect("rendered ready inventory must parse exactly");
        assert!(!ready.pending);
        assert_eq!(
            ready.normalized_metadata_digest.as_deref(),
            Some(artifact.normalized_metadata_digest.as_str())
        );
        assert!(ready.portable_semantic_baseline);
        assert_eq!(ready.acceptance_eligible, Some(false));
        assert_eq!(ready.release_proof, Some(false));
        assert!(
            !rendered.contains("broker_")
                && !rendered.contains("raw_metadata_artifact")
                && !rendered.contains("/runtime/"),
            "checked-in semantic baseline must not retain run- or checkout-specific evidence"
        );
        assert!(
            super::parse_kernel_cargo_resolved_authority_inventory_v2(
                &(rendered.clone() + &format!("broker_source_generation|{}\n", "8".repeat(64))),
                "fixture",
            )
            .is_err(),
            "legacy ephemeral broker identity must fail closed instead of re-entering the portable baseline"
        );

        for (label, log) in [
            ("zero", "broker preflight\nbroker complete\n".to_string()),
            ("multiple", format!("{compact}\n{compact}\n")),
            ("partial", "{\"packages\":[]}\n".to_string()),
            ("prefix", format!("broker-prefix {compact}\n")),
            ("suffix", format!("{compact} broker-suffix\n")),
            (
                "nested_wrapper",
                serde_json::json!({"event": "post", "payload": metadata.clone()}).to_string(),
            ),
            (
                "pretty_printed_multiline",
                serde_json::to_string_pretty(&metadata).expect("encode pretty metadata"),
            ),
            ("truncated", "{\"packages\":\n".to_string()),
        ] {
            assert!(
                super::extract_unique_cargo_metadata_from_broker_log_v2(
                    log.as_bytes(),
                    Path::new("/repo"),
                )
                .is_err(),
                "ambiguous broker log `{label}` must fail closed"
            );
        }

        let mut wrong_version = metadata;
        wrong_version["version"] = serde_json::json!(2);
        assert!(
            super::extract_unique_cargo_metadata_from_broker_log_v2(
                format!("{}\n", serde_json::to_string(&wrong_version).unwrap()).as_bytes(),
                Path::new("/repo"),
            )
            .is_err(),
            "unexpected metadata format versions must fail closed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn kernel_boundary_v2_cargo_capture_binding_is_terminal_bound_and_nonacceptance() {
        use std::os::unix::fs::PermissionsExt as _;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after Unix epoch")
            .as_nanos();
        let temp_root =
            fs::canonicalize(env::temp_dir()).expect("canonicalize capture fixture root");
        let root = temp_root.join(format!(
            "kagiroi-boundary-v2-cargo-capture-{}-{nonce}",
            std::process::id()
        ));
        let action = "4".repeat(64);
        let owner_nonce = "6".repeat(64);
        let lease_epoch = 1u64;
        let suffix = format!("{lease_epoch}.{owner_nonce}");
        let owner_root = root.join("owner");
        let flight_root = root.join("flight");
        let scripts_root = root.join("scripts");
        for directory in [&owner_root, &flight_root, &scripts_root] {
            fs::create_dir_all(directory).expect("create capture fixture directory");
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
                .expect("protect capture fixture directory");
        }
        let write_private = |path: &Path, bytes: &[u8]| {
            fs::write(path, bytes).expect("write capture fixture");
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .expect("protect capture fixture");
        };

        let wrapper_source_path = scripts_root.join("kagiroi_build_singleflight.sh");
        let wrapper_source = b"#!/bin/sh\nexit 0\n";
        fs::write(&wrapper_source_path, wrapper_source).expect("write canonical wrapper fixture");
        fs::set_permissions(&wrapper_source_path, fs::Permissions::from_mode(0o755))
            .expect("protect canonical wrapper fixture");
        let wrapper_source_digest = format!("sha256:{}", super::sha256_bytes(wrapper_source));

        let payload_path = owner_root.join("captured-stdout.bin");
        let payload =
            br#"{"version":1,"packages":[],"workspace_members":[],"resolve":{"nodes":[]}}"#;
        write_private(&payload_path, payload);
        let payload_digest = format!("sha256:{}", super::sha256_bytes(payload));
        let result_path = owner_root.join("result.json");
        let publication_path = owner_root.join("publication.json");
        let result_digest = format!("sha256:{}", "a".repeat(64));
        let publication_digest = format!("sha256:{}", "b".repeat(64));
        let control_path = flight_root.join(format!(
            "captured-stdout-transaction.{suffix}.terminal.json"
        ));
        let journal_path =
            flight_root.join(format!("captured-stdout-transaction.{suffix}.journal.json"));
        let transaction_identity = format!("sha256:{}", "c".repeat(64));
        let control = serde_json::json!({
            "acceptance_eligible": false,
            "complete": true,
            "contract": "BuildFlightBrokerV1.CapturedStdoutTerminalCommitV2",
            "immutable_payload_byte_len": payload.len(),
            "immutable_payload_digest": payload_digest.clone(),
            "immutable_payload_path": super::normalize_path(&payload_path),
            "journal_path": super::normalize_path(&journal_path),
            "publication_digest": publication_digest.clone(),
            "publication_path": super::normalize_path(&publication_path),
            "release_proof": false,
            "result_digest": result_digest.clone(),
            "result_path": super::normalize_path(&result_path),
            "schema": "kagiroi.build_flight_broker.captured_stdout_terminal_commit.v2",
            "state": "committed",
            "transaction_digest": format!("sha256:{}", "d".repeat(64)),
            "transaction_identity": transaction_identity.clone(),
        });
        let control_bytes = serde_json::to_vec(&control).expect("encode capture control fixture");
        write_private(&control_path, &control_bytes);
        let capture_reference = serde_json::json!({
            "required": true,
            "path": super::normalize_path(&control_path),
            "digest": format!("sha256:{}", super::sha256_bytes(&control_bytes)),
            "transaction_identity": transaction_identity.clone(),
        });

        let short_action = &action[..16];
        let short_nonce = &owner_nonce[..16];
        let transaction = serde_json::json!({
            "acceptance_eligible": false,
            "canonical_path": super::KERNEL_CARGO_METADATA_CAPTURE_PATH_V2,
            "complete": false,
            "contract": "BuildFlightBrokerV1.CapturedStdoutTransactionV2",
            "immutable_payload_digest": payload_digest.clone(),
            "immutable_payload_path": super::normalize_path(&payload_path),
            "journal_path": super::normalize_path(&journal_path),
            "old_state": {"kind": "absent"},
            "published": true,
            "quarantine_path": format!("out/review/boundary-policy-v2/.captured-stdout-invalid.{short_action}.{lease_epoch}.{short_nonce}"),
            "release_proof": false,
            "required": true,
            "rollback_anchor_cleanup_complete": false,
            "rollback_anchor_path": format!("out/review/boundary-policy-v2/.captured-stdout-retired.{short_action}.{lease_epoch}.{short_nonce}"),
            "rollback_anchor_retained_until_terminal_commit": true,
            "rollback_complete": false,
            "rollback_owner_evidence": {},
            "schema": "kagiroi.build_flight_broker.captured_stdout_transaction.v2",
            "stage_path": format!("out/review/boundary-policy-v2/.captured-stdout-stage.{short_action}.{lease_epoch}.{short_nonce}"),
            "staged_byte_len": payload.len(),
            "staged_digest": payload_digest.clone(),
            "state": "commit_ready",
            "terminal_commit_digest": "",
            "terminal_commit_path": super::normalize_path(&control_path),
            "transaction_identity": transaction_identity,
        });
        let receipt = serde_json::json!({
            "captured_stdout_v1": {
                "schema": "kagiroi.build_singleflight.captured_stdout.v1",
                "contract": "BuildSingleflightCapturedStdoutV1",
                "required": true,
                "path": super::normalize_path(&payload_path),
                "digest": payload_digest,
                "byte_len": payload.len(),
                "complete": true,
                "release_proof": false,
            },
            "captured_stdout_transaction_v2": transaction,
        });

        let wrapper_terminal_path =
            flight_root.join(format!("capture-wrapper-capsule.{suffix}.terminal.json"));
        let wrapper_journal_path =
            flight_root.join(format!("capture-wrapper-capsule.{suffix}.journal.json"));
        let wrapper_materialization_path = flight_root.join(format!(
            "capture-wrapper-capsule.{suffix}.materialization.json"
        ));
        let wrapper_journal = b"{\"state\":\"removed\"}\n";
        let wrapper_materialization = b"{\"state\":\"materialized\"}\n";
        write_private(&wrapper_journal_path, wrapper_journal);
        write_private(&wrapper_materialization_path, wrapper_materialization);
        let original_directory = flight_root.join(format!("capture-wrapper.{suffix}"));
        let wrapper_terminal = serde_json::json!({
            "acceptance_eligible": false,
            "cleanup_complete": true,
            "complete": true,
            "contract": "BuildFlightBrokerV1.WrapperCapsuleCustodyV1",
            "custody_helper_executed_artifact_bytes": false,
            "direct_exec_disabled": true,
            "expected_byte_len": wrapper_source.len(),
            "expected_digest": wrapper_source_digest,
            "materialization_identity_match": true,
            "materialization_receipt": {
                "digest": format!("sha256:{}", super::sha256_bytes(wrapper_materialization)),
                "path": super::normalize_path(&wrapper_materialization_path),
                "required": true,
            },
            "materialization_receipt_valid": true,
            "mutation_journal": {
                "digest": format!("sha256:{}", super::sha256_bytes(wrapper_journal)),
                "path": super::normalize_path(&wrapper_journal_path),
                "required": true,
            },
            "observed_frontier": "final",
            "original_capsule_identity": {},
            "original_capsule_path": super::normalize_path(&original_directory.join("kagiroi_build_singleflight.sh")),
            "original_directory_identity": {},
            "original_directory_path": super::normalize_path(&original_directory),
            "release_proof": false,
            "reservation": {
                "action_id": action.clone(),
                "flight_root": super::normalize_path(&flight_root),
                "journal_path": super::normalize_path(&wrapper_journal_path),
                "journal_stage_path": super::normalize_path(&flight_root.join(format!(".capture-wrapper-capsule.{suffix}.journal.stage"))),
                "lease_epoch": lease_epoch,
                "materialization_path": super::normalize_path(&wrapper_materialization_path),
                "materialization_stage_path": super::normalize_path(&flight_root.join(format!(".capture-wrapper-capsule.{suffix}.materialization.stage"))),
                "owner_nonce": owner_nonce.clone(),
                "terminal_path": super::normalize_path(&wrapper_terminal_path),
                "terminal_stage_path": super::normalize_path(&flight_root.join(format!(".capture-wrapper-capsule.{suffix}.terminal.stage"))),
            },
            "retained_capsule_identity": {},
            "retained_capsule_path": "",
            "retained_directory_identity": {},
            "retained_directory_path": "",
            "same_euid_isolation_claimed": false,
            "schema": "kagiroi.build_flight_broker.wrapper_capsule_terminal.v1",
            "state": "removed",
        });
        let wrapper_terminal_bytes =
            serde_json::to_vec(&wrapper_terminal).expect("encode wrapper terminal fixture");
        write_private(&wrapper_terminal_path, &wrapper_terminal_bytes);
        let wrapper_reference = serde_json::json!({
            "required": true,
            "terminal_path": super::normalize_path(&wrapper_terminal_path),
            "terminal_digest": format!("sha256:{}", super::sha256_bytes(&wrapper_terminal_bytes)),
        });

        let validate = |capture: &Value, wrapper: &Value, result: &Value| {
            super::validate_cargo_metadata_capture_binding_at_flight_root_v2(
                capture,
                wrapper,
                result,
                &owner_root,
                &result_path,
                &result_digest,
                &publication_path,
                &publication_digest,
                &root,
                &action,
                lease_epoch,
                &owner_nonce,
                &flight_root,
                super::KERNEL_CARGO_METADATA_CAPTURE_PATH_V2,
            )
        };
        let binding = validate(&capture_reference, &wrapper_reference, &receipt)
            .expect("terminal-bound non-acceptance capture fixture");
        assert_eq!(binding.path, payload_path);
        assert_eq!(binding.byte_len, payload.len() as u64);

        let mut rebound_control = control;
        rebound_control["acceptance_eligible"] = serde_json::json!(true);
        let rebound_control_bytes =
            serde_json::to_vec(&rebound_control).expect("encode rebound control mutant");
        write_private(&control_path, &rebound_control_bytes);
        let mut rebound_capture = capture_reference.clone();
        rebound_capture["digest"] = serde_json::json!(format!(
            "sha256:{}",
            super::sha256_bytes(&rebound_control_bytes)
        ));
        assert!(
            validate(&rebound_capture, &wrapper_reference, &receipt).is_err(),
            "digest rebinding must not promote capture control to acceptance authority"
        );
        write_private(&control_path, &control_bytes);

        let mut wrong_transaction = receipt;
        wrong_transaction["captured_stdout_transaction_v2"]["canonical_path"] =
            serde_json::json!("out/review/other.json");
        assert!(
            validate(&capture_reference, &wrapper_reference, &wrong_transaction).is_err(),
            "capture transaction must remain bound to the canonical runtime output"
        );
        fs::remove_dir_all(&root).expect("remove capture fixture tree");
    }

    #[test]
    fn native_owner_episode_projection_rejects_mutations() {
        let root = super::boundary_policy_repo_root().expect("discover repository root");
        let read = |path: &str| std::fs::read_to_string(root.join(path)).expect(path);
        let flight = read(super::NATIVE_OWNER_EPISODE_FLIGHT_PATH_V1);
        let guest = read(super::NATIVE_OWNER_EPISODE_GUEST_PATH_V1);
        let context = read(super::NATIVE_OWNER_EPISODE_CONTEXT_PATH_V1);
        let collect = |flight: &str, guest: &str, context: &str| {
            super::collect_native_owner_episode_issues_v1(flight, guest, context)
        };
        assert_eq!(collect(&flight, &guest, &context), Vec::<String>::new());
        let replace = |source: &str, from: &str, to: &str| {
            assert_eq!(source.matches(from).count(), 1, "mutation anchor {from:?}");
            source.replacen(from, to, 1)
        };
        // A second production launch, inserted before the first test module.
        let production_spawn = flight.replacen(
            "\n#[cfg(test)]",
            "\nfn rogue() { let _ = supervise::Spawn { }; }\n#[cfg(test)]",
            1,
        );
        let derivation = super::NATIVE_OWNER_EPISODE_DERIVATION_V1;
        let flight_mutants = [
            (
                "generic episode not derived from the lease",
                replace(
                    &flight,
                    &format!("{derivation}\n        for (name, value) in"),
                    "let episode = action.clone();\n        for (name, value) in",
                ),
            ),
            (
                "DevelopmentCycle episode dropped",
                replace(
                    &flight,
                    "context.owner_episode_digest.clone(),",
                    "context.action.clone(),",
                ),
            ),
            (
                "guest lane not rebuilt",
                replace(&flight, "self.guest_child_environment();", ""),
            ),
            (
                "launch environment not the owner context",
                replace(
                    &flight,
                    super::NATIVE_OWNER_EPISODE_SPAWN_ENV_V1,
                    "let mut env: Env = Vec::new();",
                ),
            ),
            ("second unbound launch", production_spawn),
        ];
        for (label, mutant) in flight_mutants {
            assert_ne!(mutant, flight, "{label}: mutation did not apply");
            assert!(
                !collect(&mutant, &guest, &context).is_empty(),
                "mutation escaped: {label}"
            );
        }
        let guest_mutants = [
            (
                "guest episode not derived",
                replace(&guest, derivation, "let episode = action.clone();"),
            ),
            (
                "guest context not installed",
                replace(&guest, "self.child_env = env;", "drop(env);"),
            ),
        ];
        for (label, mutant) in guest_mutants {
            assert!(
                !collect(&flight, &mutant, &context).is_empty(),
                "mutation escaped: {label}"
            );
        }
        let context_mutant = replace(
            &context,
            "            owner_episode_digest.to_string(),",
            "            action.to_string(),",
        );
        assert!(
            !collect(&flight, &guest, &context_mutant).is_empty(),
            "context mutation escaped"
        );
        // Test-only text never satisfies or breaks the production projection.
        let test_only =
            format!("{flight}\n#[cfg(test)]\nfn x() {{ let _ = supervise::Spawn {{ }}; }}\n");
        assert!(collect(&test_only, &guest, &context).is_empty());
    }

    #[test]
    fn workspace_local_project_memory_rejects_cloud_path_reintroduction() {
        let agents = concat!(
            "resolved directory must remain under this checkout's `.agents/project_packets/`\n",
            "`Mobile Documents`, `CloudStorage`, network mounts, and other cloud-backed locations are forbidden\n",
            "do not follow an external fallback\n",
        );
        let goal = "external cloud-backed fallback is forbidden";
        let local_root = ".agents/project_packets/Kagiroi";
        let local_pointer = format!("project packet\n`{local_root}/`\n");
        assert!(
            super::collect_workspace_local_path_policy_issues(
                agents,
                goal,
                Some(&local_pointer),
                local_root,
            )
            .is_empty()
        );

        for (label, mutated_agents, mutated_goal, mutated_pointer) in [
            (
                "mobile-documents-pointer",
                agents.to_string(),
                goal.to_string(),
                Some("`/Users/test/Library/Mobile Documents/packet/`".to_string()),
            ),
            (
                "cloud-storage-goal",
                agents.to_string(),
                "/Users/test/Library/CloudStorage/packet".to_string(),
                Some(local_pointer.clone()),
            ),
            (
                "icloud-container-agents",
                format!("{agents}\n/Users/test/Library/Mobile Documents/iCloud~md~obsidian"),
                goal.to_string(),
                Some(local_pointer.clone()),
            ),
            (
                "external-fallback-guard-removed",
                agents.replace(
                    "do not follow an external fallback",
                    "external fallback allowed",
                ),
                goal.to_string(),
                Some(local_pointer.clone()),
            ),
        ] {
            assert!(
                !super::collect_workspace_local_path_policy_issues(
                    &mutated_agents,
                    &mutated_goal,
                    mutated_pointer.as_deref(),
                    local_root,
                )
                .is_empty(),
                "{label} must fail closed"
            );
        }
    }

    #[test]
    fn scoped_lexer_pairs_preserve_tokens_precedence_and_boundaries() {
        let cases: &[(&str, &[&str])] = &[
            (
                "a->b=>c::d!=e==f<=g>=h&&i||j",
                &[
                    "a", "->", "b", "=>", "c", "::", "d", "!=", "e", "==", "f", "<=", "g", ">=",
                    "h", "&&", "i", "||", "j",
                ],
            ),
            (
                "::: !== &&& ||| ->>",
                &["::", ":", "!=", "=", "&&", "&", "||", "|", "->", ">"],
            ),
            (
                "- > =\n> : : ! = < = > = & & | |",
                &[
                    ">", "=", ">", ":", ":", "!", "=", "<", "=", ">", "=", "&", "&", "|", "|",
                ],
            ),
            (
                "r#type::name _1 >= 0x10",
                &["type", "::", "name", "_1", ">=", "0x10"],
            ),
            (
                "left /* -> == */ != \"&& ||\" right // ::\nr#match",
                &["left", "!=", "right", "match"],
            ),
            ("arr#type", &["ar", "type"]),
            ("r#foor#bar", &["foor", "#", "bar"]),
            ("12r#match", &["12", "match"]),
            ("r#9", &["r", "#", "9"]),
            ("λ->🦀<=文", &["->", "<="]),
            (" \t\n", &[]),
            ("", &[]),
            ("-", &[]),
            ("=", &["="]),
            ("&", &["&"]),
        ];
        for (source, expected) in cases {
            assert_eq!(
                super::rust_scoped_lexical_tokens(source),
                expected
                    .iter()
                    .map(|token| token.to_string())
                    .collect::<Vec<_>>(),
                "{source:?}",
            );
        }
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires a fresh canonical brokered Cargo metadata capture"]
    fn kernel_boundary_v2_current_cargo_capture_matches_portable_authority() {
        let repo_root = super::boundary_policy_repo_root()
            .expect("discover runtime Kagiroi repo root without compile-time path binding");
        let policy = super::load_kernel_linux_boundary_inventory()
            .expect("load exact kernel Linux boundary inventory");
        super::validate_kernel_cargo_authority_v2(
            &repo_root,
            &policy,
            &super::NativeBoundaryPolicyProbesV1,
        )
        .expect("fresh terminal-bound capture must match portable non-acceptance authority");
    }

    // This report is an inspection aid, never a host gate or an inventory writer.
    // Tuple-keyed inventories use ordered record arrays, not JSON object keys.
    fn kernel_inventory_observation_comparison<T: serde::Serialize + PartialEq>(
        expected: &T,
        actual: &T,
    ) -> Value {
        serde_json::json!({"expected": expected, "actual": actual, "matches": expected == actual})
    }

    // Lossless wire compression for diagnostic output only. Sorted suffixes are
    // interned once; owner runs retain every index, its order, and duplicates.
    // Strict count/digest comparison still consumes the original records.
    fn kernel_inventory_owner_dictionary(
        records: &[String],
    ) -> (Vec<&str>, Vec<(&str, Vec<usize>)>) {
        let suffixes: Vec<_> = records
            .iter()
            .map(|record| {
                let end = record.find('|').map_or(0, |index| index + 1);
                &record[end..]
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let indices: std::collections::BTreeMap<_, _> = suffixes
            .iter()
            .enumerate()
            .map(|(index, suffix)| (*suffix, index))
            .collect();
        let mut runs: Vec<(&str, Vec<usize>)> = Vec::new();
        for record in records {
            let end = record.find('|').map_or(0, |index| index + 1);
            let (prefix, suffix) = record.split_at(end);
            let index = indices[suffix];
            if let Some((previous, values)) = runs.last_mut() {
                if *previous == prefix {
                    values.push(index);
                    continue;
                }
            }
            runs.push((prefix, vec![index]));
        }
        (suffixes, runs)
    }

    #[test]
    fn kernel_inventory_owner_dictionary_is_lossless_and_ordered() {
        let records: Vec<String> = [
            "owner.rs|a",
            "owner.rs|a",
            "owner.rs|b|c",
            "別.rs|値",
            "",
            "plain",
            "owner.rs|z",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let dictionary = kernel_inventory_owner_dictionary(&records);
        let encoded = serde_json::to_vec(&dictionary).unwrap();
        let (suffixes, runs): (Vec<String>, Vec<(String, Vec<usize>)>) =
            serde_json::from_slice(&encoded).unwrap();
        let restored: Vec<_> = runs
            .into_iter()
            .flat_map(|(prefix, values)| {
                values
                    .into_iter()
                    .map(|index| format!("{prefix}{}", suffixes[index]))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(restored, records);
        assert_eq!(
            super::digest_normalized_records_v2(restored.iter().map(String::as_str)),
            super::digest_normalized_records_v2(records.iter().map(String::as_str))
        );
        assert_eq!(dictionary.1.len(), 4);
        assert!(dictionary.0.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(kernel_inventory_owner_dictionary(&[]), (vec![], vec![]));
        let repeated = vec!["long/owner/path/fixture.rs|same".to_owned(); 1000];
        assert!(
            serde_json::to_vec(&kernel_inventory_owner_dictionary(&repeated))
                .unwrap()
                .len()
                < serde_json::to_vec(&repeated).unwrap().len() / 2
        );
    }

    fn kernel_inventory_observation(
        repo_root: &Path,
        expanded: &super::ExpandedSourceSetV2,
        policy: &super::KernelLinuxBoundaryInventory,
    ) -> Value {
        let macro_observation = match super::validate_kernel_rust_macro_closure(
            &expanded.rust_sources,
            &repo_root.join("kernel/src"),
            policy,
        ) {
            Err(error) => serde_json::json!({"complete": false, "error": error, "actual": null}),
            Ok(actual) => {
                let compare = kernel_inventory_observation_comparison;
                let mut sections = serde_json::Map::new();
                macro_rules! compare_records {
                    ($name:literal, $expected:expr, $actual:expr) => {
                        sections.insert(
                            $name.into(),
                            kernel_inventory_observation_comparison(
                                &$expected.iter().collect::<Vec<_>>(),
                                &$actual.iter().collect::<Vec<_>>(),
                            ),
                        );
                    };
                }
                compare_records!(
                    "local_definitions",
                    policy.local_macro_definitions,
                    actual.local_definitions
                );
                compare_records!(
                    "local_invocations",
                    policy.local_macro_invocations,
                    actual.local_invocations
                );
                compare_records!(
                    "local_definition_semantics",
                    policy.local_macro_definition_semantics_v2,
                    actual.local_definition_semantics_v2
                );
                compare_records!(
                    "local_invocation_semantics",
                    policy.local_macro_invocation_semantics_v2,
                    actual.local_invocation_semantics_v2
                );
                compare_records!(
                    "local_forwarding",
                    policy.local_macro_forwarding_v2,
                    actual.local_forwarding_v2
                );
                compare_records!(
                    "external_imports",
                    policy.external_bare_macros,
                    actual.external_imports
                );
                compare_records!(
                    "external_invocations",
                    policy.external_bare_macros,
                    actual.external_invocations
                );
                compare_records!(
                    "external_qualified_invocations",
                    policy.external_qualified_macros,
                    actual.external_qualified_invocations
                );
                // The baseline stores only count/digest here. Do not invent old records.
                let categories = policy
                    .actual_edge_digests_v2
                    .keys()
                    .chain(actual.actual_edges_v2.keys())
                    .collect::<std::collections::BTreeSet<_>>();
                let edges = categories.into_iter().map(|category| {
                    let expected = policy.actual_edge_digests_v2.get(category)
                        .map(|value| serde_json::json!({"count": value.count, "digest": value.digest}));
                    let records = actual.actual_edges_v2.get(category);
                    let observed = records.map(|records| serde_json::json!({
                        "count": records.len(),
                        "digest": super::digest_normalized_records_v2(records.iter().map(String::as_str)),
                    }));
                    let encoded_records = records.map(|records| {
                        let (suffixes, runs) = kernel_inventory_owner_dictionary(records);
                        serde_json::json!({
                            "encoding": "ordered_owner_suffix_dictionary_v2",
                            "suffixes": suffixes, "runs": runs,
                        })
                    });
                    serde_json::json!({"category": category, "comparison": compare(&expected, &observed), "actual_records": encoded_records})
                }).collect::<Vec<_>>();
                serde_json::json!({
                    "complete": true,
                    "inventory_error": super::validate_kernel_rust_macro_inventory_exact(&actual, policy).err(),
                    "sections": sections, "edges": edges,
                })
            }
        };
        // Macro rejection must not hide an independently observable backflow delta.
        let backflow_observation = match super::collect_kernel_linux_policy_backflow_observations_v2(
            repo_root, expanded, policy,
        ) {
            Err(error) => {
                serde_json::json!({"complete": false, "error": error.to_string(), "actual": null})
            }
            Ok(actual) => {
                let expected = policy
                    .backflow_contracts_v2
                    .iter()
                    .map(|(owner, contract)| {
                        serde_json::json!({"owner": owner, "count": contract.expected_count,
                        "raw_digest": contract.exact_source_digest,
                        "normalized_digest": contract.normalized_owner_digest,
                        "origin": contract.resolved_origin, "item": contract.item,
                        "enforcement": match contract.enforcement {
                            super::KernelBackflowEnforcementV2::NoGrowth => "no_growth",
                            super::KernelBackflowEnforcementV2::CallerZero => "caller_zero",
                        }})
                    })
                    .collect::<Vec<_>>();
                let records = actual.iter().map(|(owner, (count, raw, normalized))| {
                    serde_json::json!({"owner": owner, "count": count, "raw_digest": raw, "normalized_digest": normalized})
                }).collect::<Vec<_>>();
                serde_json::json!({"complete": true, "expected": expected, "actual": records,
                    "inventory_error": super::validate_kernel_linux_policy_backflow_observations_v2(&actual, policy).err().map(|error| error.to_string())})
            }
        };
        serde_json::json!({
            "role": "diagnostic_candidate", "acceptance_eligible": false,
            "release_proof": false, "direct_merge": false, "baseline_written": false,
            "collection_complete": macro_observation["complete"] == true && backflow_observation["complete"] == true,
            "raw_inventory": kernel_inventory_observation_comparison(&policy.expanded_source_set_digest_v2, &Some(expanded.exact_raw_digest.clone())),
            "source_edge_inventory": kernel_inventory_observation_comparison(&policy.source_edges_v2, &expanded.source_edges),
            "strict_expanded_inventory_error": super::validate_kernel_linux_policy_expanded_inventory_v2(expanded, &repo_root.join("kernel/src"), policy).err().map(|error| error.to_string()),
            "macro": macro_observation, "backflow": backflow_observation,
        })
    }

    fn kernel_inventory_fixture(source: &str) -> super::ExpandedSourceSetV2 {
        super::ExpandedSourceSetV2 {
            rust_sources: std::collections::BTreeMap::from([(
                Path::new("/fixture/kernel/src/fixture.rs").into(),
                source.into(),
            )]),
            exact_raw_digest: super::digest_normalized_records_v2([format!(
                "kernel/src/fixture.rs|{}",
                super::sha256_bytes(source.as_bytes())
            )
            .as_str()]),
            ..Default::default()
        }
    }

    #[test]
    fn kernel_boundary_v2_observation_preserves_strict_raw_then_macro_order() {
        let root = Path::new("/fixture");
        let expanded = kernel_inventory_fixture("fn f() {}\n");
        let mut policy = super::KernelLinuxBoundaryInventory {
            expanded_source_set_digest_v2: Some(expanded.exact_raw_digest.clone()),
            actual_edge_digests_v2: super::KERNEL_MACRO_ACTUAL_EDGE_CATEGORIES_V2
                .iter()
                .map(|category| {
                    (
                        (*category).into(),
                        super::KernelActualEdgeDigestV2 {
                            count: 0,
                            digest:
                                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                                    .into(),
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };
        super::validate_kernel_linux_policy_expanded_inventory_v2(
            &expanded,
            &root.join("kernel/src"),
            &policy,
        )
        .unwrap();
        let mut new_edge = expanded.clone();
        new_edge.source_edges.insert((
            "kernel/src/fixture.rs".into(),
            "include".into(),
            "kernel/src/static_inventory.rs".into(),
        ));
        let report = kernel_inventory_observation(root, &new_edge, &policy);
        assert_eq!(report["collection_complete"], true);
        assert_eq!(report["source_edge_inventory"]["matches"], false);
        assert_eq!(
            report["source_edge_inventory"]["actual"],
            serde_json::json!(new_edge.source_edges)
        );
        for field in [
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
            "baseline_written",
        ] {
            assert_eq!(report[field], false);
        }
        let error = super::validate_kernel_linux_policy_expanded_inventory_v2(
            &new_edge,
            &root.join("kernel/src"),
            &policy,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("ExpandedSourceSetV2 exact full source-edge inventory drifted:")
        );
        assert!(
            report["strict_expanded_inventory_error"]
                .as_str()
                .unwrap()
                .starts_with("ExpandedSourceSetV2 exact full source-edge inventory drifted:")
        );
        for candidate in [
            &expanded,
            &kernel_inventory_fixture("// raw-only change\nfn f() {}\n"),
        ] {
            let report = kernel_inventory_observation(root, candidate, &policy);
            assert_eq!(report["collection_complete"], true);
            assert_eq!(report["macro"]["inventory_error"], Value::Null);
            for field in [
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
                "baseline_written",
            ] {
                assert_eq!(report[field], false);
            }
        }
        let changed = kernel_inventory_fixture("// raw-only change\nfn f() {}\n");
        let error = super::validate_kernel_linux_policy_expanded_inventory_v2(
            &changed,
            &root.join("kernel/src"),
            &policy,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("ExpandedSourceSetV2 exact raw source-set digest drifted:")
        );
        let unknown = kernel_inventory_fixture("fn f() { unreviewed!(); }\n");
        let error = super::validate_kernel_linux_policy_expanded_inventory_v2(
            &unknown,
            &root.join("kernel/src"),
            &policy,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("ExpandedSourceSetV2 exact raw source-set digest drifted:")
        );
        policy.expanded_source_set_digest_v2 = Some(unknown.exact_raw_digest.clone());
        let error = super::validate_kernel_linux_policy_expanded_inventory_v2(
            &unknown,
            &root.join("kernel/src"),
            &policy,
        )
        .unwrap_err();
        assert!(!error.to_string().starts_with("ExpandedSourceSetV2"));
        let report = kernel_inventory_observation(root, &unknown, &policy);
        assert_eq!(report["collection_complete"], false);
        assert_eq!(report["macro"]["complete"], false);
        assert_eq!(report["macro"]["actual"], Value::Null);
        assert_eq!(report["backflow"]["complete"], true);
    }

    #[test]
    fn kernel_boundary_v2_observation_retains_backflow_when_macro_is_invalid() {
        let root = Path::new("/fixture");
        let expanded = kernel_inventory_fixture(
            "fn f() { unreviewed!(); crate::compat::linux_bridge::prepare_wait_or_futex_resume(9); }\n",
        );
        let policy = super::load_kernel_linux_boundary_inventory().unwrap();
        let report = kernel_inventory_observation(root, &expanded, &policy);
        assert_eq!(report["macro"]["complete"], false);
        assert_eq!(report["backflow"]["complete"], true);
        assert_eq!(
            report["backflow"]["actual"][0]["owner"],
            "kernel/src/fixture.rs"
        );
        assert_eq!(report["backflow"]["actual"][0]["count"], 1);
        assert!(
            report["backflow"]["inventory_error"]
                .as_str()
                .unwrap()
                .starts_with("V2 Linux backflow owner inventory drifted:")
        );
    }

    #[test]
    fn kernel_boundary_v2_observation_backflow_comparisons_remain_exact() {
        let root = Path::new("/fixture");
        let source = "fn f() { crate::compat::linux_bridge::prepare_wait_or_futex_resume(9); }\n";
        let expanded = kernel_inventory_fixture(source);
        let owner = "kernel/src/fixture.rs".to_string();
        let contract = super::KernelBackflowContractV2 {
            resolved_origin: "kernel/src/compat".into(),
            item: "kernel_compat_linux_policy".into(),
            exact_source_digest: super::sha256_bytes(source.as_bytes()),
            normalized_owner_digest: super::normalized_rust_semantic_digest_v2(source, &owner)
                .unwrap(),
            enforcement: super::KernelBackflowEnforcementV2::NoGrowth,
            expected_count: 1,
        };
        let mut policy = super::KernelLinuxBoundaryInventory::default();
        policy
            .backflow_contracts_v2
            .insert(owner.clone(), contract.clone());
        let actual =
            super::collect_kernel_linux_policy_backflow_observations_v2(root, &expanded, &policy)
                .unwrap();
        assert_eq!(actual[&owner].0, 1);
        super::validate_kernel_linux_policy_backflow_observations_v2(&actual, &policy).unwrap();
        let mutations: [fn(&mut super::KernelBackflowContractV2); 6] = [
            |c| c.resolved_origin = "elsewhere".into(),
            |c| c.item = "unprotected".into(),
            |c| c.exact_source_digest = "0".repeat(64),
            |c| c.normalized_owner_digest = "0".repeat(64),
            |c| c.expected_count = 0,
            |c| c.enforcement = super::KernelBackflowEnforcementV2::CallerZero,
        ];
        for mutate in mutations {
            let mut changed = policy.clone();
            mutate(changed.backflow_contracts_v2.get_mut(&owner).unwrap());
            assert!(
                super::validate_kernel_linux_policy_backflow_observations_v2(&actual, &changed)
                    .is_err()
            );
        }
        let test_only = kernel_inventory_fixture(
            "#[cfg(test)] fn f() { crate::compat::linux_bridge::prepare_wait_or_futex_resume(9); }\n",
        );
        let observed =
            super::collect_kernel_linux_policy_backflow_observations_v2(root, &test_only, &policy)
                .unwrap();
        assert_eq!(observed[&owner].0, 0);
        assert_ne!(expanded.exact_raw_digest, test_only.exact_raw_digest);
        assert!(
            super::validate_kernel_linux_policy_backflow_observations_v2(&observed, &policy)
                .is_err()
        );
    }

    #[test]
    #[ignore = "read-only inventory diagnostic; requires canonical broker source fencing"]
    fn kernel_boundary_v2_current_inventory_observation() {
        let root = fs::canonicalize(super::boundary_policy_repo_root().unwrap()).unwrap();
        let inventory_path = root.join(super::KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH);
        let collector_path = root.join("xtask/src/cmd/boundary_policy.rs");
        let inventory = fs::read(&inventory_path).unwrap();
        let collector = fs::read(&collector_path).unwrap();
        let compiled_collector = include_bytes!("boundary_policy.rs");
        assert!(
            compiled_collector.as_slice() == collector.as_slice(),
            "compiled collector is stale"
        );
        let shared_collector_sources = super::collector_sources::verify(&root)
            .expect("compiled shared collector source is current");
        let policy = super::parse_kernel_linux_boundary_inventory_source(
            std::str::from_utf8(&inventory).unwrap(),
            super::KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH,
        )
        .unwrap();
        let collect_paths = || {
            let mut paths = std::collections::BTreeSet::new();
            for source_root in super::KERNEL_LINUX_POLICY_BACKFLOW_ROOTS {
                paths.extend(collect_rs_paths(source_root).unwrap());
            }
            paths
        };
        let paths = collect_paths();
        let (_, expanded) =
            super::collect_kernel_linux_policy_expanded_inputs_v2(&paths, &policy).unwrap();
        let mut report = kernel_inventory_observation(&root, &expanded, &policy);
        report["schema"] = "KernelBoundaryInventoryObservationV2".into();
        report["broker_context"] = serde_json::json!({
            "action_id": std::env::var("KAGIROI_BUILD_BROKER_ACTION_ID").unwrap(),
            "source_generation": std::env::var("KAGIROI_BUILD_BROKER_SOURCE_GENERATION").unwrap(),
        });
        report["inventory"] = serde_json::json!({"path": super::KERNEL_LINUX_POLICY_BACKFLOW_BASELINE_PATH, "digest": super::sha256_bytes(&inventory)});
        report["collector"] = serde_json::json!({"path": "xtask/src/cmd/boundary_policy.rs", "digest": super::sha256_bytes(&collector), "compiled_digest": super::sha256_bytes(compiled_collector)});
        report["collector"]["shared_sources"] = shared_collector_sources;
        report["source_records"] = expanded.rust_sources.iter().map(|(path, source)| {
            serde_json::json!({"owner": super::normalize_path(path.strip_prefix(&root).unwrap()), "digest": super::sha256_bytes(source.as_bytes())})
        }).collect::<Vec<_>>().into();
        report["source_edges"] = serde_json::json!(expanded.source_edges);
        report["generated_inputs"] = policy.generated_inputs_v2.iter().map(|(path, input)| {
            serde_json::json!({"path": path, "module": input.module, "digest": input.digest})
        }).collect::<Vec<_>>().into();
        let transform = policy.generated_transform_v2.as_ref().unwrap();
        report["generated_transform"] = serde_json::json!({"owner": transform.owner,
            "function": transform.function, "owner_digest": transform.owner_digest,
            "normalized_transform_digest": transform.normalized_transform_digest,
            "output_digest": transform.output_digest, "normalized_output_digest": transform.normalized_output_digest});
        // No output on an interrupted/changed collection. The broker additionally
        // binds this diagnostic's source generation and terminal result.
        assert_eq!(
            paths,
            collect_paths(),
            "source path set changed during observation"
        );
        let (_, after) =
            super::collect_kernel_linux_policy_expanded_inputs_v2(&paths, &policy).unwrap();
        assert!(expanded == after, "source bytes changed during observation");
        assert!(
            inventory == fs::read(inventory_path).unwrap(),
            "inventory changed"
        );
        assert!(
            collector == fs::read(collector_path).unwrap(),
            "collector changed"
        );
        let encoded = serde_json::to_string(&report).unwrap();
        assert!(
            encoded.len() <= 2 * 1024 * 1024,
            "diagnostic exceeds 2 MiB; do not truncate"
        );
        let stdout = std::io::stdout();
        std::io::Write::write_all(&mut stdout.lock(), format!("\n{encoded}\n").as_bytes()).unwrap();
    }

    #[test]
    fn process_custody_v1_json_is_python_canonical_and_duplicate_closed() {
        let value = serde_json::json!({"z": "😀", "a": "\u{7f}"});
        let canonical = super::canonical_custody_json_v1(&value)
            .expect("encode canonical process custody JSON");
        assert_eq!(canonical, b"{\"a\":\"\\u007f\",\"z\":\"\\ud83d\\ude00\"}\n");
        assert_eq!(
            super::parse_canonical_custody_json_v1(&canonical, "canonical fixture")
                .expect("parse canonical process custody JSON"),
            value
        );
        assert!(
            super::parse_canonical_custody_json_v1(b"{ \"a\":1}\n", "whitespace mutant").is_err()
        );
        assert!(
            super::parse_canonical_custody_json_v1(b"{\"a\":1,\"a\":1}\n", "duplicate-key mutant")
                .is_err()
        );
    }

    #[test]
    fn process_custody_scope_cannot_be_discarded_or_authorize_local_acceptance() {
        assert_eq!(
            super::ProcessCustodyContainmentScopeV1::SamePosixSession.as_str(),
            "same_posix_session"
        );
        assert!(
            !super::ProcessCustodyContainmentScopeV1::SamePosixSession.local_acceptance_eligible()
        );

        let issues = super::collect_process_custody_validator_repo_wide_issues()
            .expect("collect repo-wide process custody validator inventory");
        assert!(issues.is_empty(), "current inventory issues={issues:?}");

        let fourth_caller = [(
            "xtask/src/cmd/future_scope_discard.rs",
            r#"
                fn future_scope_discard() {
                    let _ = crate::cmd::boundary_policy::validate_process_custody_v1(
                        todo!(), todo!(), todo!(), 0, todo!(),
                    );
                }
            "#,
        )];
        let issues =
            super::collect_process_custody_validator_caller_inventory_issues(&fourth_caller);
        assert!(
            issues.iter().any(|issue| {
                issue.contains("validator repo-wide caller inventory drift")
                    && issue.contains("future_scope_discard.rs")
            }),
            "a fourth production caller must fail closed: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("scope-consumer repo-wide caller inventory drift")),
            "discarding the typed scope must fail closed: {issues:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn kernel_boundary_v2_typed_broker_terminal_is_fresh_and_exact() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after Unix epoch")
            .as_nanos();
        let temp_root =
            fs::canonicalize(env::temp_dir()).expect("canonicalize broker terminal fixture root");
        let root = temp_root.join(format!(
            "kagiroi-boundary-v2-broker-terminal-{}-{nonce}",
            std::process::id()
        ));
        let child_dir = root.join("out/run/build-singleflight");
        let action_id = "4".repeat(64);
        let owner_nonce = "6".repeat(64);
        let broker_dir = root
            .join("out/run/build-broker/owner-artifacts-v2")
            .join(&action_id)
            .join(format!("1.{owner_nonce}"));
        fs::create_dir_all(&child_dir).expect("create child receipt fixture directory");
        fs::create_dir_all(&broker_dir).expect("create broker terminal fixture directory");
        fs::set_permissions(&broker_dir, fs::Permissions::from_mode(0o700))
            .expect("protect broker terminal fixture directory");
        let write_protected = |path: &Path, bytes: &[u8]| {
            fs::write(path, bytes).expect("write protected fixture");
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .expect("protect fixture mode");
        };
        let child_path = child_dir.join("child.json");
        let command = serde_json::json!([
            "cargo",
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1"
        ]);
        let child = serde_json::json!({
            "schema": "kagiroi.build_singleflight.v1",
            "status": "done",
            "blocked": false,
            "blocking_reason": "not_applicable",
            "timed_out": false,
            "execution_v1": {"wrapped_command_exit_code": 0},
            "command_redaction_v1": {"applied": false},
            "command": command.clone()
        });
        let child_bytes = serde_json::to_vec(&child).expect("encode child receipt fixture");
        write_protected(&child_path, &child_bytes);
        let mut worktree_seed = b"BuildFlightBrokerV1.worktree\0".to_vec();
        worktree_seed.extend_from_slice(super::normalize_path(&root).as_bytes());
        worktree_seed.push(0);
        let worktree_identity = super::sha256_bytes(&worktree_seed);
        let source_generation = "3".repeat(64);
        let result_path = broker_dir.join("result.json");
        let publication_path = broker_dir.join("publication.json");
        let terminal_path = broker_dir.join("terminal.json");
        let custody_root = broker_dir.join("process-custody-v1");
        let custody_runtime_root = root.join("custody-runtime");
        fs::create_dir_all(&custody_root).expect("create custody fixture root");
        fs::create_dir_all(&custody_runtime_root).expect("create custody runtime fixture root");
        fs::set_permissions(&custody_root, fs::Permissions::from_mode(0o700))
            .expect("protect custody fixture root");
        fs::set_permissions(&custody_runtime_root, fs::Permissions::from_mode(0o700))
            .expect("protect custody runtime fixture root");
        let canonical_helper_path = root.join("scripts/kagiroi_build_process_custodian.py");
        fs::create_dir_all(
            canonical_helper_path
                .parent()
                .expect("custody helper parent"),
        )
        .expect("create custody helper fixture parent");
        let canonical_helper_bytes = b"# fixture process custodian\n";
        fs::write(&canonical_helper_path, canonical_helper_bytes)
            .expect("write canonical custody helper fixture");
        fs::set_permissions(&canonical_helper_path, fs::Permissions::from_mode(0o755))
            .expect("protect canonical custody helper fixture");
        let custody_helper_path = custody_root.join("kagiroi_build_process_custodian.py");
        fs::write(&custody_helper_path, canonical_helper_bytes)
            .expect("write custody helper capsule fixture");
        fs::set_permissions(&custody_helper_path, fs::Permissions::from_mode(0o500))
            .expect("protect custody helper capsule fixture");
        let (custody_helper_bytes, helper_device, helper_inode) =
            super::stable_owned_readonly_regular_v2(
                &custody_helper_path,
                "custody helper capsule fixture",
                Some(0o500),
            )
            .expect("read custody helper capsule");
        let custody_helper_digest =
            format!("sha256:{}", super::sha256_bytes(&custody_helper_bytes));
        let custody_runtime_dir = custody_runtime_root.join(format!("pc-{}", &owner_nonce[..32]));
        let custody_paths = serde_json::json!({
            "prebound": super::normalize_path(&custody_root.join("process-custodian-prebound.json")),
            "prebound_stage": super::normalize_path(&custody_root.join(".process-custodian-prebound.stage.json")),
            "lease": super::normalize_path(&custody_root.join("process-custodian-lease.json")),
            "lease_stage": super::normalize_path(&custody_root.join(".process-custodian-lease.stage.json")),
            "binding": super::normalize_path(&custody_root.join("process-custodian-binding.json")),
            "binding_stage": super::normalize_path(&custody_root.join(".process-custodian-binding.stage.json")),
            "terminal": super::normalize_path(&custody_root.join("process-custodian-terminal.json")),
            "terminal_stage": super::normalize_path(&custody_root.join(".process-custodian-terminal.stage.json")),
            "ready": super::normalize_path(&custody_root.join("process-custodian-ready.json")),
            "ready_stage": super::normalize_path(&custody_root.join(".process-custodian-ready.stage.json")),
            "lane_remote_ops_authority": super::normalize_path(&custody_root.join("process-custodian-lane-remote-ops-authority.json")),
            "lane_remote_ops_authority_stage": super::normalize_path(&custody_root.join(".process-custodian-lane-remote-ops-authority.stage.json")),
            "lane_singleflight_wrapper": super::normalize_path(&custody_root.join("process-custodian-lane-singleflight-wrapper.json")),
            "lane_singleflight_wrapper_stage": super::normalize_path(&custody_root.join(".process-custodian-lane-singleflight-wrapper.stage.json")),
            "gate": super::normalize_path(&custody_runtime_dir.join("g")),
            "control_socket": super::normalize_path(&custody_runtime_dir.join("c")),
            "control_peer": super::normalize_path(&custody_runtime_dir.join("p")),
            "control_peer_stage": super::normalize_path(&custody_runtime_dir.join("ps")),
        });
        let custody_prebound_path = custody_root.join("process-custodian-prebound.json");
        let custody_lease_path = custody_root.join("process-custodian-lease.json");
        let custody_terminal_path = custody_root.join("process-custodian-terminal.json");
        let custody_prebound = serde_json::json!({
            "schema": "kagiroi.build_process_custodian.prebound.v1",
            "contract": "BuildProcessCustodianV1",
            "action_id": action_id.clone(),
            "lease_epoch": 1,
            "owner_nonce": owner_nonce.clone(),
            "owner_pid": 2,
            "owner_start_token": format!("sha256:{}", "a".repeat(64)),
            "helper_path": super::normalize_path(&custody_helper_path),
            "helper_digest": custody_helper_digest.clone(),
            "helper_device": helper_device,
            "helper_inode": helper_inode,
            "custody_root": super::normalize_path(&custody_root),
            "runtime_root": super::normalize_path(&custody_runtime_root),
            "paths": custody_paths.clone(),
            "created_at": "2026-07-23T00:00:00Z",
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let custody_prebound_bytes = super::canonical_custody_json_v1(&custody_prebound)
            .expect("encode canonical custody prebound");
        write_protected(&custody_prebound_path, &custody_prebound_bytes);
        let custody_prebound_digest =
            format!("sha256:{}", super::sha256_bytes(&custody_prebound_bytes));
        let custody_lease = serde_json::json!({
            "schema": "kagiroi.build_process_custodian.lease.v1",
            "contract": "BuildProcessCustodianV1",
            "action_id": action_id.clone(),
            "lease_epoch": 1,
            "owner_nonce": owner_nonce.clone(),
            "owner_pid": 2,
            "owner_start_token": format!("sha256:{}", "a".repeat(64)),
            "leader_pid": 2,
            "leader_start_token": format!("sha256:{}", "c".repeat(64)),
            "session_id": 2,
            "process_group_id": 2,
            "helper_digest": custody_helper_digest,
            "prebound_digest": custody_prebound_digest.clone(),
            "paths": custody_paths,
            "state": "ready_waiting_gate",
            "created_at": "2026-07-23T00:00:01Z",
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let custody_lease_bytes = super::canonical_custody_json_v1(&custody_lease)
            .expect("encode canonical custody lease");
        write_protected(&custody_lease_path, &custody_lease_bytes);
        let custody_lease_digest = format!("sha256:{}", super::sha256_bytes(&custody_lease_bytes));
        let custody_terminal = serde_json::json!({
            "schema": "kagiroi.build_process_custodian.terminal.v1",
            "contract": "BuildProcessCustodianV1",
            "action_id": action_id.clone(),
            "lease_epoch": 1,
            "owner_nonce": owner_nonce.clone(),
            "leader_pid": 2,
            "leader_start_token": format!("sha256:{}", "c".repeat(64)),
            "session_id": 2,
            "prebound_digest": custody_prebound_digest,
            "lease_digest": custody_lease_digest,
            "binding_state": "absent",
            "binding_digest": null,
            "runtime_cleanup_complete": true,
            "containment_scope": "same_posix_session",
            "escape_detected": false,
            "control_peers_drained": true,
            "control_peer_count": 0,
            "reason": "fixture_clean",
            "status": "terminal_clean",
            "cleanup_complete": true,
            "member_count": 0,
            "lanes": [],
            "terminal_at": "2026-07-23T00:00:02Z",
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let custody_terminal_bytes = super::canonical_custody_json_v1(&custody_terminal)
            .expect("encode canonical custody terminal");
        write_protected(&custody_terminal_path, &custody_terminal_bytes);
        let process_custody = serde_json::json!({
            "required": true,
            "terminal_path": super::normalize_path(&custody_terminal_path),
            "terminal_digest": format!("sha256:{}", super::sha256_bytes(&custody_terminal_bytes)),
        });
        let native_path = broker_dir.join("native-same-posix-session-diagnostic.json");
        let (native_platform, replacement_contract) = if cfg!(target_os = "macos") {
            ("macos", "MacVzExecutionDomainV1")
        } else {
            ("linux", "LinuxCgroupExecutionDomainV1")
        };
        let native_diagnostic = serde_json::json!({
            "schema": "kagiroi.build_flight_broker.native_execution_diagnostic.v1",
            "contract": "NativeSamePosixSessionDiagnosticV1",
            "role": "diagnostic_fallback",
            "platform": native_platform,
            "execution_backend": "native_same_posix_session",
            "containment_scope": "same_posix_session",
            "execution_class": "authority-free-local-diagnostic",
            "descendant_lifetime_complete": false,
            "escape_observation_complete": false,
            "non_eligibility_reason": "native_same_posix_session_not_os_containment",
            "current_caller": "BuildFlightBrokerV1.BuildSingleflightV1",
            "replacement_contract": replacement_contract,
            "action_id": action_id.clone(),
            "lease_epoch": 1,
            "owner_nonce": owner_nonce.clone(),
            "process_custody_terminal_path": super::normalize_path(&custody_terminal_path),
            "process_custody_terminal_digest": format!(
                "sha256:{}",
                super::sha256_bytes(&custody_terminal_bytes)
            ),
            "complete": true,
            "acceptance_eligible": false,
            "local_acceptance_eligible": false,
            "governed_conversion_input_eligible": false,
            "release_proof": false,
        });
        let native_bytes =
            serde_json::to_vec(&native_diagnostic).expect("encode native diagnostic fixture");
        write_protected(&native_path, &native_bytes);
        let native_reference = serde_json::json!({
            "path": super::normalize_path(&native_path),
            "digest": format!("sha256:{}", super::sha256_bytes(&native_bytes)),
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let result = serde_json::json!({
            "schema": "kagiroi.build_flight_broker.v1",
            "contract": "BuildFlightBrokerV1",
            "generatedAt": "2026-07-23T00:00:00Z",
            "status": "done",
            "blocked": false,
            "blocking_reason": "not_applicable",
            "verdict_scope": "local_development_cycle",
            "acceptance_eligible": false,
            "release_proof": false,
            "action_identity": {
                "digest": action_id.clone(),
                "invocation_digest": "5".repeat(64),
                "execution_class": "authority-free-local-diagnostic",
                "execution_class_in_identity": true,
                "worktree_identity_digest": worktree_identity
            },
            "docgen_cargo_tool_identity": null,
            "remote_ops_exact_consumer": {},
            "remote_ops_exact_consumer_grant": {},
            "secret_authority": {},
            "request_metadata": {
                "scope_digest": super::sha256_bytes(
                    super::KERNEL_CARGO_METADATA_BROKER_SCOPE_V2.as_bytes()
                ),
                "execution_class": "authority-free-local-diagnostic",
                "execution_class_in_action_identity": true,
                "semantic_env": {"valid": true}
            },
            "source_generation": {
                "algorithm": "sha256",
                "before": source_generation.clone(),
                "after": source_generation.clone(),
                "unchanged": true,
                "stable": true,
                "continuity_accepted": true
            },
            "authorized_source_transition": {
                "accepted": false,
                "contract": "not_applicable",
                "receipt_path": "",
                "receipt_digest": ""
            },
            "docgen_stage_publish": {},
            "development_cycle_parent_observation": {},
            "feedback_only_broker_observation": {
                "required": false,
                "accepted": false,
                "path": "",
                "digest": ""
            },
            "lease": {
                "epoch": 1,
                "owner_pid": 1,
                "owner_nonce": owner_nonce.clone(),
                "fenced": true
            },
            "execution": {
                "role": "owner",
                "wrapper_exit_code": 0,
                "exit_code": 0
            },
            "artifact_writer": {},
            "command": command,
            "command_redaction_v1": {"applied": false},
            "captured_stdout_v1": {},
            "captured_stdout_producer_v1": {},
            "captured_stdout_transaction_v2": {},
            "child_receipt": {
                "path": super::normalize_path(&child_path),
                "digest": super::sha256_bytes(&child_bytes),
                "verified": true
            },
            "owner_terminal": {
                "path": "",
                "digest": "",
                "adoption_snapshot_digest": ""
            },
            "stale_owner_recovered": false,
            "publication_complete": false,
            "host_admission_requirement_v1": {
                "schema": "kagiroi.host_ram.requirement.v1",
                "required": false,
                "config_path": super::normalize_path(&root.join(".git/kagiroi/host-admission.json")),
                "config_digest": null,
                "config_identity": null,
                "ledger_dir": null,
                "policy_digest": null
            }
        });
        let result_bytes = serde_json::to_vec(&result).expect("encode provisional result");
        write_protected(&result_path, &result_bytes);
        let publication = serde_json::json!({
            "schema": "kagiroi.build_flight_broker.publication.v2",
            "contract": "BuildFlightBrokerPublicationV2",
            "role": "provisional",
            "action_id": action_id,
            "source_generation": source_generation,
            "authorized_transition_contract": "not_applicable",
            "authorized_transition_digest": "",
            "lease_epoch": 1,
            "owner_nonce": owner_nonce,
            "result_path": super::normalize_path(&result_path),
            "result_digest": format!("sha256:{}", super::sha256_bytes(&result_bytes)),
            "snapshot_required": false,
            "snapshot_manifest_path": "",
            "snapshot_manifest_digest": "",
            "terminal_path": super::normalize_path(&terminal_path),
            "complete": false,
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let publication_bytes =
            serde_json::to_vec(&publication).expect("encode provisional publication");
        write_protected(&publication_path, &publication_bytes);
        let terminal = serde_json::json!({
            "schema": "kagiroi.build_flight_broker.terminal.v2",
            "contract": "BuildFlightBrokerTerminalV2",
            "role": "owner",
            "action_id": "4".repeat(64),
            "source_generation": "3".repeat(64),
            "lease_epoch": 1,
            "owner_nonce": "6".repeat(64),
            "owner_artifacts": {
                "required": true,
                "result_path": super::normalize_path(&result_path),
                "result_digest": format!("sha256:{}", super::sha256_bytes(&result_bytes)),
                "publication_path": super::normalize_path(&publication_path),
                "publication_digest": format!("sha256:{}", super::sha256_bytes(&publication_bytes)),
            },
            "adopted_owner_terminal": {"required": false, "path": "", "digest": ""},
            "diagnostics": [native_reference],
            "snapshot_manifest": {"required": false, "path": "", "digest": ""},
            "captured_stdout_control_terminal": {
                "required": false,
                "path": "",
                "digest": "",
                "transaction_identity": "",
            },
            "wrapper_capsule_custody": {
                "required": false,
                "terminal_path": "",
                "terminal_digest": "",
            },
            "process_custody": process_custody,
            "verdict": {
                "status": "done",
                "blocked": false,
                "blocking_reason": "not_applicable",
                "exit_code": 0,
                "acceptance_eligible": false,
            },
            "complete": true,
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let terminal_bytes = serde_json::to_vec(&terminal).expect("encode broker terminal");
        write_protected(&terminal_path, &terminal_bytes);
        let validate = |value: &Value| {
            super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
                &serde_json::to_vec(value).expect("encode broker terminal fixture"),
                &terminal_path,
                &root,
                Some(&child_path),
                &super::KERNEL_CARGO_METADATA_CAPTURE_CONTRACT_V2,
            )
        };
        let diagnostic_only_reason = "BuildFlightBrokerTerminalV2 same_posix_session custody is diagnostic-only and cannot authorize cargo metadata";
        let diagnostic_only = validate(&terminal)
            .expect_err("same-session process custody must never authorize cargo metadata");
        assert_eq!(diagnostic_only, diagnostic_only_reason);
        let assert_invalid_before_scope = |value: &Value, label: &str| {
            let error = validate(value)
                .expect_err("mutated authority must not reach the diagnostic-only boundary");
            assert_ne!(
                error, diagnostic_only_reason,
                "{label} reached the diagnostic-only boundary without detecting its mutation"
            );
        };

        fs::write(
            &canonical_helper_path,
            b"# changed canonical process custodian\n",
        )
        .expect("mutate canonical custody helper source");
        assert_invalid_before_scope(
            &terminal,
            "custody capsule must remain byte-bound to the canonical helper source",
        );
        fs::write(&canonical_helper_path, canonical_helper_bytes)
            .expect("restore canonical custody helper source");

        fs::set_permissions(&custody_helper_path, fs::Permissions::from_mode(0o700))
            .expect("make custody capsule mutable for negative corpus");
        fs::write(&custody_helper_path, b"# changed custody capsule\n")
            .expect("mutate custody helper capsule");
        fs::set_permissions(&custody_helper_path, fs::Permissions::from_mode(0o500))
            .expect("restore custody capsule protection after mutation");
        assert_invalid_before_scope(
            &terminal,
            "mutated custody capsule must fail its prebound and source identity edges",
        );
        fs::set_permissions(&custody_helper_path, fs::Permissions::from_mode(0o700))
            .expect("make custody capsule mutable for restoration");
        fs::write(&custody_helper_path, canonical_helper_bytes)
            .expect("restore custody helper capsule");
        fs::set_permissions(&custody_helper_path, fs::Permissions::from_mode(0o500))
            .expect("restore exact custody capsule mode");
        fs::set_permissions(&custody_helper_path, fs::Permissions::from_mode(0o555))
            .expect("weaken custody capsule mode");
        assert_invalid_before_scope(&terminal, "custody capsule must retain exact mode 0500");
        fs::set_permissions(&custody_helper_path, fs::Permissions::from_mode(0o500))
            .expect("restore custody capsule mode after negative corpus");

        let mut wrong_helper_prebound = custody_prebound.clone();
        wrong_helper_prebound["helper_path"] =
            serde_json::json!(super::normalize_path(&canonical_helper_path));
        let wrong_helper_prebound_bytes = super::canonical_custody_json_v1(&wrong_helper_prebound)
            .expect("encode wrong helper prebound");
        write_protected(&custody_prebound_path, &wrong_helper_prebound_bytes);
        let mut wrong_helper_terminal = custody_terminal.clone();
        wrong_helper_terminal["prebound_digest"] = serde_json::json!(format!(
            "sha256:{}",
            super::sha256_bytes(&wrong_helper_prebound_bytes)
        ));
        let wrong_helper_terminal_bytes = super::canonical_custody_json_v1(&wrong_helper_terminal)
            .expect("encode wrong helper custody terminal");
        write_protected(&custody_terminal_path, &wrong_helper_terminal_bytes);
        let mut wrong_helper_broker_terminal = terminal.clone();
        wrong_helper_broker_terminal["process_custody"]["terminal_digest"] =
            serde_json::json!(format!(
                "sha256:{}",
                super::sha256_bytes(&wrong_helper_terminal_bytes)
            ));
        assert_invalid_before_scope(
            &wrong_helper_broker_terminal,
            "canonical source path must not substitute for the custody capsule path",
        );
        write_protected(&custody_prebound_path, &custody_prebound_bytes);
        write_protected(&custody_terminal_path, &custody_terminal_bytes);

        let mut whitespace_prebound_bytes =
            serde_json::to_vec_pretty(&custody_prebound).expect("encode whitespace mutant");
        whitespace_prebound_bytes.push(b'\n');
        let mut duplicate_key_prebound_bytes =
            b"{\"schema\":\"kagiroi.build_process_custodian.prebound.v1\",".to_vec();
        duplicate_key_prebound_bytes.extend_from_slice(&custody_prebound_bytes[1..]);
        for (label, noncanonical_prebound_bytes) in [
            ("whitespace", whitespace_prebound_bytes),
            ("duplicate-key", duplicate_key_prebound_bytes),
        ] {
            write_protected(&custody_prebound_path, &noncanonical_prebound_bytes);
            let mut rebound_custody_terminal = custody_terminal.clone();
            rebound_custody_terminal["prebound_digest"] = serde_json::json!(format!(
                "sha256:{}",
                super::sha256_bytes(&noncanonical_prebound_bytes)
            ));
            let rebound_custody_terminal_bytes =
                super::canonical_custody_json_v1(&rebound_custody_terminal)
                    .expect("encode rebound custody terminal");
            write_protected(&custody_terminal_path, &rebound_custody_terminal_bytes);
            let mut rebound_broker_terminal = terminal.clone();
            rebound_broker_terminal["process_custody"]["terminal_digest"] =
                serde_json::json!(format!(
                    "sha256:{}",
                    super::sha256_bytes(&rebound_custody_terminal_bytes)
                ));
            assert_invalid_before_scope(
                &rebound_broker_terminal,
                &format!("{label} custody JSON must fail after every digest is rebound"),
            );
        }
        write_protected(&custody_prebound_path, &custody_prebound_bytes);
        write_protected(&custody_terminal_path, &custody_terminal_bytes);

        let mut custody_verdict_mutant = custody_terminal.clone();
        custody_verdict_mutant["control_peers_drained"] = serde_json::json!(false);
        let custody_verdict_mutant_bytes =
            super::canonical_custody_json_v1(&custody_verdict_mutant)
                .expect("encode canonical custody verdict mutant");
        write_protected(&custody_terminal_path, &custody_verdict_mutant_bytes);
        let mut custody_rebound_terminal = terminal.clone();
        custody_rebound_terminal["process_custody"]["terminal_digest"] =
            serde_json::json!(format!(
                "sha256:{}",
                super::sha256_bytes(&custody_verdict_mutant_bytes)
            ));
        assert_invalid_before_scope(
            &custody_rebound_terminal,
            "clean terminal must reject a rebound custody verdict mutation",
        );
        write_protected(&custody_terminal_path, &custody_terminal_bytes);

        fs::set_permissions(&custody_terminal_path, fs::Permissions::from_mode(0o644))
            .expect("weaken custody terminal mode");
        assert_invalid_before_scope(&terminal, "unprotected custody terminal must fail closed");
        fs::set_permissions(&custody_terminal_path, fs::Permissions::from_mode(0o600))
            .expect("restore custody terminal mode");
        let custody_hardlink = custody_root.join("process-custodian-terminal.alias.json");
        fs::hard_link(&custody_terminal_path, &custody_hardlink)
            .expect("create custody terminal hardlink");
        assert_invalid_before_scope(&terminal, "multi-link custody terminal must fail closed");
        fs::remove_file(&custody_hardlink).expect("remove custody terminal hardlink");
        let custody_real = custody_root.join("process-custodian-terminal.real.json");
        fs::rename(&custody_terminal_path, &custody_real)
            .expect("move custody terminal for symlink test");
        symlink(&custody_real, &custody_terminal_path).expect("create custody terminal symlink");
        assert_invalid_before_scope(&terminal, "symlink custody terminal must fail closed");
        fs::remove_file(&custody_terminal_path).expect("remove custody terminal symlink");
        fs::rename(&custody_real, &custody_terminal_path).expect("restore custody terminal");

        fs::set_permissions(&broker_dir, fs::Permissions::from_mode(0o755))
            .expect("weaken owner artifact directory mode");
        assert_invalid_before_scope(
            &terminal,
            "non-private owner artifact directory must fail closed",
        );
        fs::set_permissions(&broker_dir, fs::Permissions::from_mode(0o700))
            .expect("restore owner artifact directory mode");

        for (label, pointer, mutant) in [
            ("result lease", "/lease/epoch", serde_json::json!(2)),
            (
                "result owner terminal",
                "/owner_terminal/path",
                serde_json::json!(super::normalize_path(&terminal_path)),
            ),
            (
                "result transition",
                "/authorized_source_transition/contract",
                serde_json::json!("legacy_transition"),
            ),
            (
                "result action execution class",
                "/action_identity/execution_class",
                serde_json::json!("descendant-contained"),
            ),
            (
                "result request execution class",
                "/request_metadata/execution_class",
                serde_json::json!("descendant-contained"),
            ),
            (
                "result feedback-only observation",
                "/feedback_only_broker_observation/required",
                serde_json::json!(true),
            ),
            (
                "result host-admission requirement",
                "/host_admission_requirement_v1/schema",
                serde_json::json!("kagiroi.host_ram.requirement.v0"),
            ),
            (
                "result null host-admission requirement",
                "/host_admission_requirement_v1",
                serde_json::Value::Null,
            ),
        ] {
            let mut changed_result = result.clone();
            *changed_result
                .pointer_mut(pointer)
                .expect("provisional result mutant pointer") = mutant;
            let changed_result_bytes =
                serde_json::to_vec(&changed_result).expect("encode changed result");
            write_protected(&result_path, &changed_result_bytes);
            let mut changed_publication = publication.clone();
            changed_publication["result_digest"] = serde_json::json!(format!(
                "sha256:{}",
                super::sha256_bytes(&changed_result_bytes)
            ));
            let changed_publication_bytes =
                serde_json::to_vec(&changed_publication).expect("encode changed publication");
            write_protected(&publication_path, &changed_publication_bytes);
            let mut changed_terminal = terminal.clone();
            changed_terminal["owner_artifacts"]["result_digest"] = serde_json::json!(format!(
                "sha256:{}",
                super::sha256_bytes(&changed_result_bytes)
            ));
            changed_terminal["owner_artifacts"]["publication_digest"] = serde_json::json!(format!(
                "sha256:{}",
                super::sha256_bytes(&changed_publication_bytes)
            ));
            assert_invalid_before_scope(
                &changed_terminal,
                &format!("terminal must reject {label} mutation after digest rebinding"),
            );
        }
        write_protected(&result_path, &result_bytes);
        write_protected(&publication_path, &publication_bytes);

        let mut changed_publication = publication.clone();
        changed_publication["authorized_transition_contract"] =
            serde_json::json!("legacy_transition");
        let changed_publication_bytes =
            serde_json::to_vec(&changed_publication).expect("encode changed publication");
        write_protected(&publication_path, &changed_publication_bytes);
        let mut changed_terminal = terminal.clone();
        changed_terminal["owner_artifacts"]["publication_digest"] = serde_json::json!(format!(
            "sha256:{}",
            super::sha256_bytes(&changed_publication_bytes)
        ));
        assert_invalid_before_scope(
            &changed_terminal,
            "terminal must reject publication transition mutation after digest rebinding",
        );
        write_protected(&publication_path, &publication_bytes);

        let mut changed_native = native_diagnostic.clone();
        changed_native["execution_class"] = serde_json::json!("descendant-contained");
        let changed_native_bytes =
            serde_json::to_vec(&changed_native).expect("encode changed native diagnostic");
        write_protected(&native_path, &changed_native_bytes);
        let mut changed_native_terminal = terminal.clone();
        changed_native_terminal["diagnostics"][0]["digest"] = serde_json::json!(format!(
            "sha256:{}",
            super::sha256_bytes(&changed_native_bytes)
        ));
        assert_invalid_before_scope(
            &changed_native_terminal,
            "terminal must reject a rebound native diagnostic execution class",
        );
        write_protected(&native_path, &native_bytes);

        for (label, pointer, mutant) in [
            (
                "result_digest",
                "/owner_artifacts/result_digest",
                serde_json::json!(format!("sha256:{}", "8".repeat(64))),
            ),
            (
                "result_path",
                "/owner_artifacts/result_path",
                serde_json::json!(super::normalize_path(&publication_path)),
            ),
            (
                "verdict",
                "/verdict/acceptance_eligible",
                serde_json::json!(true),
            ),
            (
                "top_verdict",
                "/acceptance_eligible",
                serde_json::json!(true),
            ),
            (
                "source",
                "/source_generation",
                serde_json::json!("9".repeat(64)),
            ),
            (
                "custody_digest",
                "/process_custody/terminal_digest",
                serde_json::json!(format!("sha256:{}", "0".repeat(64))),
            ),
            (
                "custody_path",
                "/process_custody/terminal_path",
                serde_json::json!(super::normalize_path(&result_path)),
            ),
            (
                "wrapper_custody_required",
                "/wrapper_capsule_custody/required",
                serde_json::json!(true),
            ),
            (
                "wrapper_custody_path",
                "/wrapper_capsule_custody/terminal_path",
                serde_json::json!(super::normalize_path(&result_path)),
            ),
            (
                "wrapper_custody_digest",
                "/wrapper_capsule_custody/terminal_digest",
                serde_json::json!(format!("sha256:{}", "0".repeat(64))),
            ),
        ] {
            let mut changed = terminal.clone();
            *changed
                .pointer_mut(pointer)
                .expect("broker terminal mutant pointer") = mutant;
            assert_invalid_before_scope(
                &changed,
                &format!("typed broker terminal must reject {label} substitution"),
            );
        }
        assert!(
            super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
                &result_bytes,
                &terminal_path,
                &root,
                Some(&child_path),
                &super::KERNEL_CARGO_METADATA_CAPTURE_CONTRACT_V2,
            )
            .is_err(),
            "legacy result alone must never acquire terminal authority"
        );
        assert!(
            super::stable_protected_regular_v2(
                &broker_dir.join("missing-terminal.json"),
                "missing terminal",
                true,
            )
            .is_err(),
            "missing terminal must fail closed"
        );

        let log = format!(
            "metadata-json\nevidence=out/run/build-singleflight/child.json\nevidence={}\n",
            super::normalize_path(&terminal_path)
        );
        let (parsed_broker, parsed_child, parsed_adopted_digest) =
            super::broker_terminal_path_from_log_v2(log.as_bytes(), &root)
                .expect("exact terminal broker/child evidence binding");
        assert_eq!(parsed_broker, terminal_path);
        assert_eq!(parsed_child.as_deref(), Some(child_path.as_path()));
        assert_eq!(parsed_adopted_digest, None);

        let receipts_dir = root.join("out/run/build-broker/receipts");
        fs::create_dir_all(&receipts_dir).expect("create broker replay receipt directory");
        fs::set_permissions(&receipts_dir, fs::Permissions::from_mode(0o700))
            .expect("protect broker replay receipt directory");
        let replay_receipt_path = receipts_dir.join(format!(
            "BuildFlightBrokerV1-{}-123-1-{}-{}.json",
            "4".repeat(16),
            "6".repeat(16),
            "a".repeat(32),
        ));
        let replay_diagnostic_path = receipts_dir.join(format!(
            "BuildFlightBrokerV1-{}-123-0-{}-{}.json",
            "4".repeat(16),
            "e".repeat(16),
            "b".repeat(32),
        ));
        let replay_diagnostic = serde_json::json!({
            "schema": "kagiroi.build_flight_broker.v1",
            "contract": "BuildFlightBrokerV1",
            "status": "done",
            "blocked": false,
            "blocking_reason": "not_applicable",
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let replay_diagnostic_bytes =
            serde_json::to_vec(&replay_diagnostic).expect("encode broker replay diagnostic");
        write_protected(&replay_diagnostic_path, &replay_diagnostic_bytes);
        let replay_terminal_digest = format!("sha256:{}", super::sha256_bytes(&terminal_bytes));
        let replay_receipt = serde_json::json!({
            "schema": "kagiroi.build_flight_broker.terminal.v2",
            "contract": "BuildFlightBrokerTerminalV2",
            "role": "joiner",
            "action_id": "4".repeat(64),
            "source_generation": "3".repeat(64),
            "lease_epoch": 1,
            "owner_nonce": "6".repeat(64),
            "owner_artifacts": {
                "required": false,
                "result_path": "",
                "result_digest": "",
                "publication_path": "",
                "publication_digest": "",
            },
            "adopted_owner_terminal": {
                "required": true,
                "path": super::normalize_path(&terminal_path),
                "digest": replay_terminal_digest,
            },
            "diagnostics": [{
                "path": super::normalize_path(&replay_diagnostic_path),
                "digest": format!(
                    "sha256:{}",
                    super::sha256_bytes(&replay_diagnostic_bytes)
                ),
                "acceptance_eligible": false,
                "release_proof": false,
            }],
            "snapshot_manifest": {"required": false, "path": "", "digest": ""},
            "captured_stdout_control_terminal": {
                "required": false,
                "path": "",
                "digest": "",
                "transaction_identity": "",
            },
            "wrapper_capsule_custody": {
                "required": false,
                "terminal_path": "",
                "terminal_digest": "",
            },
            "process_custody": {
                "required": false,
                "terminal_path": "",
                "terminal_digest": "",
            },
            "verdict": {
                "status": "done",
                "blocked": false,
                "blocking_reason": "not_applicable",
                "exit_code": 0,
                "acceptance_eligible": false,
            },
            "complete": true,
            "acceptance_eligible": false,
            "release_proof": false,
        });
        let write_replay_receipt = |value: &Value| {
            write_protected(
                &replay_receipt_path,
                &serde_json::to_vec(value).expect("encode broker replay receipt fixture"),
            );
        };
        write_replay_receipt(&replay_receipt);
        let replay_log = format!("evidence={}\n", super::normalize_path(&replay_receipt_path));
        let (replayed_broker, replayed_child, replayed_digest) =
            super::broker_terminal_path_from_log_v2(replay_log.as_bytes(), &root)
                .expect("exact joiner receipt must resolve its adopted owner terminal");
        assert_eq!(replayed_broker, terminal_path);
        assert_eq!(replayed_child, None);
        assert_eq!(
            replayed_digest.as_deref(),
            replay_receipt["adopted_owner_terminal"]["digest"].as_str()
        );

        let malformed_receipt_path = receipts_dir.join("BuildFlightBrokerV1-test.json");
        write_protected(
            &malformed_receipt_path,
            &serde_json::to_vec(&replay_receipt).expect("encode malformed-name receipt"),
        );
        assert!(
            super::broker_terminal_path_from_log_v2(
                format!(
                    "evidence={}\n",
                    super::normalize_path(&malformed_receipt_path)
                )
                .as_bytes(),
                &root,
            )
            .is_err(),
            "joiner receipt filename must use the exact reserve grammar"
        );

        let mut wrong_digest = replay_receipt.clone();
        wrong_digest["adopted_owner_terminal"]["digest"] =
            serde_json::json!(format!("sha256:{}", "0".repeat(64)));
        write_replay_receipt(&wrong_digest);
        assert!(
            super::broker_terminal_path_from_log_v2(replay_log.as_bytes(), &root).is_err(),
            "joiner receipt with the wrong owner-terminal digest must fail closed"
        );
        let mut foreign_action = replay_receipt.clone();
        foreign_action["action_id"] = serde_json::json!("7".repeat(64));
        write_replay_receipt(&foreign_action);
        assert!(
            super::broker_terminal_path_from_log_v2(replay_log.as_bytes(), &root).is_err(),
            "joiner receipt cannot adopt a terminal from a foreign action"
        );
        let mut acceptance_mutant = replay_receipt.clone();
        acceptance_mutant["acceptance_eligible"] = serde_json::json!(true);
        write_replay_receipt(&acceptance_mutant);
        assert!(
            super::broker_terminal_path_from_log_v2(replay_log.as_bytes(), &root).is_err(),
            "joiner receipt cannot acquire acceptance authority"
        );
        let mut unknown_field = replay_receipt.clone();
        unknown_field
            .as_object_mut()
            .expect("joiner receipt object")
            .insert("unknown".to_string(), serde_json::json!(true));
        write_replay_receipt(&unknown_field);
        assert!(
            super::broker_terminal_path_from_log_v2(replay_log.as_bytes(), &root).is_err(),
            "joiner receipt with an unknown authority field must fail closed"
        );
        let mut diagnostic_authority = replay_receipt.clone();
        diagnostic_authority["diagnostics"][0]["acceptance_eligible"] = serde_json::json!(true);
        write_replay_receipt(&diagnostic_authority);
        assert!(
            super::broker_terminal_path_from_log_v2(replay_log.as_bytes(), &root).is_err(),
            "joiner diagnostic reference cannot acquire acceptance authority"
        );
        let mut duplicate_diagnostic = replay_receipt.clone();
        duplicate_diagnostic["diagnostics"] = serde_json::json!([
            replay_receipt["diagnostics"][0].clone(),
            replay_receipt["diagnostics"][0].clone(),
        ]);
        write_replay_receipt(&duplicate_diagnostic);
        assert!(
            super::broker_terminal_path_from_log_v2(replay_log.as_bytes(), &root).is_err(),
            "joiner diagnostic references must be unique"
        );
        let mut diagnostic_payload_authority = replay_diagnostic.clone();
        diagnostic_payload_authority["acceptance_eligible"] = serde_json::json!(true);
        let diagnostic_payload_authority_bytes = serde_json::to_vec(&diagnostic_payload_authority)
            .expect("encode diagnostic authority mutant");
        write_protected(&replay_diagnostic_path, &diagnostic_payload_authority_bytes);
        let mut rebound_diagnostic_authority = replay_receipt.clone();
        rebound_diagnostic_authority["diagnostics"][0]["digest"] = serde_json::json!(format!(
            "sha256:{}",
            super::sha256_bytes(&diagnostic_payload_authority_bytes)
        ));
        write_replay_receipt(&rebound_diagnostic_authority);
        assert!(
            super::broker_terminal_path_from_log_v2(replay_log.as_bytes(), &root).is_err(),
            "digest-rebound joiner diagnostic payload cannot acquire authority"
        );
        write_protected(&replay_diagnostic_path, &replay_diagnostic_bytes);
        write_replay_receipt(&replay_receipt);
        assert!(
            super::broker_terminal_path_from_log_v2(
                format!("{replay_log}trailing-data\n").as_bytes(),
                &root,
            )
            .is_err(),
            "joiner receipt must be the final complete broker log record"
        );
        assert!(
            super::broker_terminal_path_from_log_v2(
                format!(
                    "{replay_log}evidence={}\n",
                    super::normalize_path(&terminal_path)
                )
                .as_bytes(),
                &root,
            )
            .is_err(),
            "a broker log cannot ambiguously mix joiner and owner evidence"
        );
        let sibling_prefix = format!(
            "evidence={}-other/out/run/build-broker/owner-artifacts-v2/{}/1.{}/terminal.json\n",
            super::normalize_path(&root),
            "4".repeat(64),
            "6".repeat(64),
        );
        assert!(
            super::broker_terminal_path_from_log_v2(sibling_prefix.as_bytes(), &root).is_err(),
            "terminal path prefix collisions must not enter the canonical broker root"
        );

        let mode_path = broker_dir.join("mode.json");
        write_protected(&mode_path, b"{}\n");
        fs::set_permissions(&mode_path, fs::Permissions::from_mode(0o644))
            .expect("weaken fixture mode");
        assert!(
            super::stable_protected_regular_v2(&mode_path, "mode mutant", false).is_err(),
            "group/world-readable terminal must fail closed"
        );
        let link_source = broker_dir.join("hardlink-source.json");
        let link_alias = broker_dir.join("hardlink-alias.json");
        write_protected(&link_source, b"{}\n");
        fs::hard_link(&link_source, &link_alias).expect("create hardlink mutant");
        assert!(
            super::stable_protected_regular_v2(&link_source, "hardlink mutant", false).is_err(),
            "multi-link terminal must fail closed"
        );
        let symlink_path = broker_dir.join("symlink-terminal.json");
        symlink(&terminal_path, &symlink_path).expect("create symlink mutant");
        assert!(
            super::stable_protected_regular_v2(&symlink_path, "symlink mutant", false).is_err(),
            "symlink terminal must fail closed"
        );
        fs::remove_dir_all(&root).expect("remove broker terminal fixture tree");
    }

    #[test]
    fn proc_table_guard_blocks_publication_only_while_the_guard_is_held() {
        for (blocked, body) in [
            (
                true,
                "let mut guard = crate::proc::PROC_TABLE.lock(); begin_introduction(pid);",
            ),
            (
                true,
                "let mut guard = crate::proc::PROC_TABLE.lock(); wake_pid(pid);",
            ),
            (
                true,
                "let mut guard = crate::proc::PROC_TABLE.lock(); set_next(pid);",
            ),
            (
                false,
                "let entry = PROC_TABLE.lock().get_opt(pid); begin_introduction(pid);",
            ),
            (
                false,
                "let guard = PROC_TABLE.lock(); drop(guard); begin_introduction(pid);",
            ),
            (
                false,
                "{ let guard = PROC_TABLE.lock(); guard.get_opt(pid); } begin_introduction(pid);",
            ),
        ] {
            let source = format!("fn publish(pid: u32) {{ {body} }}");
            assert_eq!(
                !super::proc_table_guard_reentrant_publication_issues("fixture.rs", &source)
                    .is_empty(),
                blocked,
                "{body}"
            );
        }
    }

    #[test]
    fn lazy_rust_lexical_tokens_are_the_eager_tokens_of_every_suffix() {
        let corpus = concat!(
            "#[cfg(test)]\npub(in crate::a) const unsafe fn f<'a>(x: &'a [u8; 2]) -> char { 'x' }\n",
            "/* outer /* inner */ still comment */ pub(crate) async fn g() {}\n",
            "#[cfg(not(test))] static S: &str = r#\"raw \" string\"#; // tail\n",
            "let b = b'\\n'; let s = \"esc \\\" quote\"; macro_rules! m { () => {} }\n",
            "enum E { #[cfg(test)] A(u8), B } impl r#Type for X where T: Y, {}\n",
            "pub ( crate",
        );
        for start in (0..=corpus.len()).filter(|start| corpus.is_char_boundary(*start)) {
            let suffix = &corpus[start..];
            let eager = rust_lexical_tokens(suffix);
            let mut forward = super::LazyRustLexicalTokens::new(suffix);
            for index in 0..eager.len() + 2 {
                assert_eq!(
                    forward.get(index),
                    eager.get(index).map(String::as_str),
                    "suffix {start}, token {index}"
                );
            }
            let mut backward = super::LazyRustLexicalTokens::new(suffix);
            for index in (0..eager.len() + 2).rev() {
                assert_eq!(
                    backward.get(index),
                    eager.get(index).map(String::as_str),
                    "suffix {start}, token {index}"
                );
            }
        }
        let mut head = super::LazyRustLexicalTokens::new(corpus);
        assert_eq!(head.get(1), Some("["));
        assert_eq!(head.lexer.index, 2, "only the looked-at tokens are lexed");
    }

    #[test]
    fn cfg_attached_item_boundary_decides_on_the_item_head() {
        use super::CfgAttachedItemBoundary::{BracedOrSemicolon, Flexible, Semicolon};
        for (source, expected) in [
            ("pub(in crate::a) const unsafe fn f() {}", BracedOrSemicolon),
            ("pub const X: u8 = 1; fn later() {}", Semicolon),
            ("pub(crate) static S: u8 = 0;", Semicolon),
            ("unsafe impl Send for X {}", BracedOrSemicolon),
            ("default async fn f() {}", BracedOrSemicolon),
            ("let x = 1;", Semicolon),
            ("use a::b;", Semicolon),
            ("macro_rules! m { () => {} }", BracedOrSemicolon),
            ("pub /* c */ ( crate ) // c\n struct S;", BracedOrSemicolon),
            ("field: u8, next: u8", Flexible),
            ("A(u8), B }", Flexible),
            ("pub (crate", Flexible),
            ("", Flexible),
            ("const", Semicolon),
        ] {
            assert_eq!(
                super::cfg_attached_item_boundary(source),
                expected,
                "{source:?}"
            );
        }
    }

    #[test]
    fn aarch64_descriptor_writer_boundary_rejects_raw_and_out_of_transaction_calls() {
        let foreign = r#"
            fn bypass() {
                replace_user_page_desc_4k_exact_guarded_in_context(ctx, va, old, new, auth);
                write_low_user_block_desc_guarded_in_context(ctx, va, desc, auth);
            }
        "#;
        let issues = collect_aarch64_descriptor_writer_boundary_violations(
            "kernel/src/arch/aarch64/irq.rs",
            foreign,
        );
        assert_eq!(issues.len(), 2, "issues: {issues:?}");

        let raw_primitive = r#"
            pub(crate) unsafe fn write_userhi12_page_desc_4k_guarded_in_context() {}
        "#;
        let issues = collect_aarch64_descriptor_writer_boundary_violations(
            "kernel/src/arch/aarch64/paging.rs",
            raw_primitive,
        );
        assert_eq!(issues.len(), 1, "issues: {issues:?}");
    }

    #[test]
    fn aarch64_descriptor_writer_boundary_allows_only_move_only_transaction_impls() {
        let transaction = r#"
            impl<'authority> AddressSpaceMappingTransactionV1<'authority> {
                fn apply(&mut self) {
                    replace_user_page_desc_4k_exact_guarded_in_context(ctx, va, old, new, auth);
                    replace_low_user_block_desc_2m_exact_guarded_in_context(ctx, va, old, new, auth);
                }
            }
            #[cfg(test)]
            fn raw_test_helper() {
                write_userhi12_page_desc_4k_guarded_in_context();
            }
        "#;
        let issues = collect_aarch64_descriptor_writer_boundary_violations(
            "kernel/src/memory/arch/aarch64.rs",
            transaction,
        );
        assert!(issues.is_empty(), "issues: {issues:?}");
    }

    #[test]
    fn x86_64_requires_an_exact_current_pid_or_zero() {
        assert!(!super::x86_64_uses_unversioned_pid(
            "current_pid().unwrap_or(0)"
        ));
        for source in [
            "set_current_pid(pid)",
            "clear_current_pid()",
            "current_pid().unwrap_or(0); current_pid().unwrap_or(2)",
            "current_pid ().or_else(|| Some(2))",
            "current_pid().unwrap_or_else(|| 2)",
        ] {
            assert!(super::x86_64_uses_unversioned_pid(source), "{source}");
        }
    }

    #[test]
    fn x86_64_page_table_writer_boundary_rejects_foreign_direct_writers() {
        let source = r#"
            fn bypass(mapper: &mut OffsetPageTable, entry: &mut PageTableEntry) {
                let table: &mut PageTable = root_table();
                mapper.map_to(page, frame, flags, allocator);
                mapper.map_to_with_table_flags(page, frame, flags, upper, allocator);
                mapper.update_flags(page, flags);
                mapper.unmap(page);
                entry.set_addr(frame.start_address(), flags);
                entry.set_frame(frame, flags);
                entry.set_flags(flags);
                entry.set_unused();
                table[0] = source[0].clone();
            }
        "#;

        let issues = collect_x86_64_page_table_writer_boundary_violations(
            "kernel/src/arch/x86_64/interrupts.rs",
            source,
        );

        assert_eq!(issues.len(), 9, "issues: {issues:?}");
        for needle in [
            ".map_to(",
            ".map_to_with_table_flags(",
            ".update_flags(",
            ".unmap(",
            ".set_addr(",
            ".set_frame(",
            ".set_flags(",
            ".set_unused(",
        ] {
            assert!(
                issues.iter().any(|issue| issue.contains(needle)),
                "missing rejection for {needle}: {issues:?}"
            );
        }
        assert!(issues.iter().any(|issue| issue.contains("table[index] =")));
    }

    #[test]
    fn x86_64_page_table_writer_boundary_allows_only_canonical_owner_module() {
        let source = r#"
            fn guarded(mapper: &mut OffsetPageTable, entry: &mut PageTableEntry) {
                mapper.map_to(page, frame, flags, allocator);
                mapper.unmap(page);
                entry.set_flags(flags);
            }
        "#;

        let issues = collect_x86_64_page_table_writer_boundary_violations(
            "kernel/src/arch/x86_64/paging/map.rs",
            source,
        );

        assert!(issues.is_empty(), "issues: {issues:?}");
    }

    #[test]
    fn x86_64_page_table_writer_boundary_requires_typed_live_unmap_context() {
        let guarded = r#"
            pub fn munmap(pid: u32, addr: u64, len: usize) -> Result<(), Errno> {
                let authority = acquire_live_page_table_mutation_authority_v1(pid, addr, len)?;
                let (frame, flush) = mapper.unmap(page)?;
                flush.ignore();
                let _receipt = authority.shootdown_page(addr);
                Ok(())
            }
        "#;
        let issues = collect_x86_64_page_table_writer_boundary_violations(
            "kernel/src/memory/arch/x86_64.rs",
            guarded,
        );
        assert!(issues.is_empty(), "issues: {issues:?}");

        let raw_root = guarded.replacen(
            "acquire_live_page_table_mutation_authority_v1(pid, addr, len)",
            "acquire_deferred_page_table_mutation_authority_v1(raw_cr3)",
            1,
        );
        let issues = collect_x86_64_page_table_writer_boundary_violations(
            "kernel/src/memory/arch/x86_64.rs",
            &raw_root,
        );
        assert_eq!(issues.len(), 1, "issues: {issues:?}");
        assert!(issues[0].contains(".unmap("));
    }

    #[test]
    fn x86_64_page_table_writer_boundary_accepts_the_exact_owners() {
        const INITIAL_IMAGE: &str = "kernel/src/arch/x86_64/usermode/tests.rs";
        let initial_image = read_workspace_source(INITIAL_IMAGE);
        let proc_mem = read_workspace_source(super::X86_64_PROC_MEM_PATH);
        let initial_issues =
            collect_x86_64_page_table_writer_boundary_violations(INITIAL_IMAGE, &initial_image);
        assert!(
            initial_issues.is_empty(),
            "initial image issues: {initial_issues:?}"
        );
        let proc_mem_issues = collect_x86_64_page_table_writer_boundary_violations(
            super::X86_64_PROC_MEM_PATH,
            &proc_mem,
        );
        assert!(
            proc_mem_issues.is_empty(),
            "proc-mem issues: {proc_mem_issues:?}"
        );

        let wrong_root = initial_image.replacen(
            "acquire_unpublished_page_table_mutation_authority_v1(&root)",
            "acquire_unpublished_page_table_mutation_authority_v1(&other_root)",
            1,
        );
        assert_ne!(wrong_root, initial_image);
        assert!(
            !collect_x86_64_page_table_writer_boundary_violations(INITIAL_IMAGE, &wrong_root,)
                .is_empty()
        );

        let deferred = proc_mem.replacen("authority.shootdown_page(", "authority.defer_page(", 1);
        assert_ne!(deferred, proc_mem);
        assert!(
            !collect_x86_64_page_table_writer_boundary_violations(
                super::X86_64_PROC_MEM_PATH,
                &deferred,
            )
            .is_empty()
        );
    }

    #[test]
    fn x86_64_page_table_writer_boundary_ignores_text() {
        let text = r#"
            // mapper.unmap(page);
            fn note() { let _ = "entry.set_flags(flags)"; }
        "#;
        assert!(
            collect_x86_64_page_table_writer_boundary_violations(
                "kernel/src/arch/x86_64/interrupts.rs",
                text,
            )
            .is_empty()
        );
    }

    #[test]
    fn with_state_mut_lock_boundary_scanner_rejects_only_effects_inside_the_closure() {
        for (body, effect) in [
            (
                "st.cwd.clear(); let _ = copy_bytes_to_user(dst, &[0]);",
                Some("copy_bytes_to_user"),
            ),
            (
                "st.cwd.clear(); serial_println!(\"leaked\");",
                Some("serial_println"),
            ),
            ("st.cwd.clone()", None),
        ] {
            let source = format!(
                "fn publish(pid: u32, dst: u64) {{ with_state_mut(pid, |st| {{ {body} }}); }}"
            );
            let issues = collect_with_state_mut_lock_boundary_violations("unit.rs", &source);
            assert_eq!(issues.len(), effect.iter().count(), "{body}: {issues:?}");
            assert!(effect.is_none_or(|effect| issues[0].contains(effect)));
        }
    }

    #[test]
    fn boundary_budget_drift_output_names_owner_path_reason_and_action() {
        let line = format_boundary_drift(
            "root_namespace",
            "NamespaceId::root() hotspots",
            "libraryOS/common/src/fs.rs",
            "path_count_growth",
            "libraryOS/common/src/fs.rs grew from 17 to 18",
            count_baseline_migration_action("NamespaceId::root() hotspots"),
            Some(18),
            Some(17),
            Some(76),
            Some(77),
        );
        let payload = line
            .strip_prefix("boundary_drift=")
            .expect("boundary drift prefix");
        let parsed: Value = serde_json::from_str(payload).expect("valid drift json");

        assert_eq!(parsed["schema"], "kagiroi.boundary_policy.drift.v1");
        assert_eq!(parsed["category"], "root_namespace");
        assert_eq!(parsed["owner"], "namespace authority owners");
        assert_eq!(parsed["path"], "libraryOS/common/src/fs.rs");
        assert_eq!(parsed["reason_code"], "path_count_growth");
        assert!(
            parsed["reason"]
                .as_str()
                .unwrap()
                .contains("grew from 17 to 18")
        );
        assert!(
            parsed["required_migration"]
                .as_str()
                .unwrap()
                .contains("explicit namespace authority")
        );
        assert_eq!(parsed["actual_count"], 18);
        assert_eq!(parsed["budget_count"], 17);
    }

    #[test]
    fn aarch64_paging_phys_kva_guard_rejects_raw_pagetable_casts() {
        let src = aarch64_paging_phys_kva_typed_fixture(
            r#"
            fn walk(l2e: u64) {
                let l3 = (l2e & 0x0000_FFFF_FFFF_F000) as *mut PageTable;
                let _ = l3;
            }
        "#,
        );

        let issues = collect_aarch64_paging_phys_kva_issues(&src);
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("forbidden raw PageTable pointer cast")),
            "issues: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("descriptor address bits cast directly")),
            "issues: {issues:?}"
        );
    }

    #[test]
    fn aarch64_paging_phys_kva_guard_rejects_table_descriptor_from_high_half_kva() {
        let src = aarch64_paging_phys_kva_typed_fixture(
            r#"
            fn bad_table_desc(phys: u64) -> u64 {
                (KERNEL_PHYS_OFFSET.wrapping_add(phys) & TABLE_ADDR_MASK) | TABLE
            }
        "#,
        );

        let issues = collect_aarch64_paging_phys_kva_issues(&src);
        assert!(
            issues.iter().any(|issue| issue.contains("high-half KVA")),
            "issues: {issues:?}"
        );
    }

    #[test]
    fn aarch64_paging_phys_kva_guard_accepts_minimal_typed_skeleton() {
        let src = aarch64_paging_phys_kva_typed_fixture("");
        let issues = collect_aarch64_paging_phys_kva_issues(&src);
        assert!(issues.is_empty(), "issues: {issues:?}");
    }

    #[test]
    fn aarch64_paging_phys_kva_guard_rejects_descriptor_scalarization() {
        let src = aarch64_paging_phys_kva_typed_fixture("").replacen(
            "let l1_boot_phys = PhysAddr(0);\n                let _l1_boot = table_const_ptr_from_phys(l1_boot_phys);",
            "let l1_boot_phys = PhysAddr(0).as_u64();\n                let _l1_boot = table_const_ptr_from_phys(PhysAddr::new(l1_boot_phys));",
            1,
        );
        let issues = collect_aarch64_paging_phys_kva_issues(&src);
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("must remain a PhysAddr")),
            "issues: {issues:?}"
        );
    }

    #[test]
    fn kernel_personality_inventory_follows_scoped_modules_and_their_path_attributes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let entry = root.join("lib.rs");
        std::fs::write(
            &entry,
            concat!(
                "#[path = \"first.rs\"]\npub(in crate::compat) mod scoped;\n",
                "#[path = \"second.rs\"]\npub ( in super::scope ) mod another;\n",
                "pub(self) mod r#type;\npub(crate) mod shared;\npub(super) mod parent;\n",
                "pub mod public;\nmod private;\npub(in crate::compat) mod local {}\n",
                "pub(in crate::compat) fn helper() {}\n",
            ),
        )
        .unwrap();
        let names = [
            "first.rs",
            "second.rs",
            "type.rs",
            "shared.rs",
            "parent.rs",
            "public.rs",
            "private.rs",
        ];
        for name in names {
            std::fs::write(root.join(name), "").unwrap();
        }
        let files = super::collect_reachable_module_files(&entry).unwrap();
        let expected = std::iter::once(entry)
            .chain(names.map(|name| root.join(name)))
            .collect::<Vec<_>>();
        assert_eq!(files, expected);
    }

    #[test]
    fn retired_personality_inventory_rejects_reintroduced_files_and_indirect_inputs() {
        assert!(
            super::collect_kernel_linux_personality_line_counts()
                .unwrap()
                .is_empty()
        );
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let old = root.join("kernel/src/compat");
        std::fs::create_dir_all(&old).unwrap();
        assert!(super::retired_personality_files(root).is_err());
        let stray = "kernel/src/compat/unlinked.rs";
        std::fs::write(root.join(stray), "fn hidden() {}\n").unwrap();
        std::fs::write(root.join("kernel/src/compat.rs"), "").unwrap();
        let counts = super::retired_personality_files(root).unwrap();
        assert_eq!(counts.len(), 2);
        assert_eq!(counts[stray], 1);
        assert_eq!(counts["kernel/src/compat.rs"], 0);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("missing"), old.join("alias")).unwrap();
            assert!(super::retired_personality_files(root).is_err());
        }
    }

    #[test]
    fn ambiguous_raw_syscall_inventory_uses_identifier_tokens_only() {
        let diagnostic_corpus = r#"
            // raw_syscall2(SYS_EXO_TEST, 0, 0)
            const RETIRED_EXAMPLE: &str = "raw_syscall4(SYS_EXO_TEST, 0, 0, 0, 0)";
        "#;
        assert!(super::ambiguous_raw_syscall_identifiers(diagnostic_corpus).is_empty());
        assert_eq!(
            super::ambiguous_raw_syscall_identifiers(
                "fn leaked() { unsafe { raw_syscall6(SYS_EXO_TEST, 0, 0, 0, 0, 0, 0); } }"
            ),
            vec!["raw_syscall6".to_string()]
        );
    }

    #[test]
    fn parse_count_manifest_rejects_duplicate_normalized_keys() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let path =
            env::temp_dir().join(format!("boundary-policy-parse-count-manifest-{unique}.txt"));
        fs::write(
            &path,
            "kernel/src/sched/./waitset.rs|10\nkernel/src/sched/waitset.rs|11\n",
        )
        .expect("write duplicate count manifest");

        assert!(
            super::parse_count_manifest(path.to_str().expect("utf8 temp path")).is_err(),
            "normalized duplicate count-manifest keys must fail closed"
        );

        let _ = fs::remove_file(path);
    }

    #[test]
    fn resolve_module_path_maps_raw_identifier_to_plain_path() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let runtime_dir = env::temp_dir().join(format!("boundary-policy-raw-ident-{unique}"));
        fs::create_dir_all(&runtime_dir).expect("create runtime dir");
        let parent = runtime_dir.join("mod.rs");
        fs::write(&parent, "pub(crate) mod r#loop;\n").expect("write parent");
        let child = runtime_dir.join("loop.rs");
        fs::write(&child, "pub fn tick() {}\n").expect("write child");

        let resolved =
            resolve_module_path(Path::new(&parent), "r#loop", None).expect("resolve raw ident");
        assert_eq!(resolved, child);

        let _ = fs::remove_file(parent);
        let _ = fs::remove_file(&child);
        let _ = fs::remove_dir(runtime_dir);
    }

    #[test]
    fn remote_ops_script_boundary_allows_only_exact_scrub_shapes() {
        let shell_scrub = r#"
            unset \
              KAGIROI_REMOTE_OPS_TOKEN \
              KAGIROI_REMOTE_OPS_FIXED_TOKEN \
              KAGIROI_REMOTE_OPS_TOKEN_FILE
        "#;
        assert!(
            super::collect_remote_ops_credential_script_boundary_issues(
                "scripts/setup_linux.sh",
                shell_scrub,
            )
            .is_empty()
        );
    }

    #[test]
    fn remote_ops_script_boundary_rejects_value_observation_and_projection() {
        let canonical = r#"
            unset \
              KAGIROI_REMOTE_OPS_TOKEN \
              KAGIROI_REMOTE_OPS_FIXED_TOKEN \
              KAGIROI_REMOTE_OPS_TOKEN_FILE
        "#;
        for mutation in [
            format!("{canonical}\necho \"$KAGIROI_REMOTE_OPS_TOKEN\"\n"),
            canonical.replace("unset", "export"),
            format!("{canonical}\nexport KAGIROI_REMOTE_OPS_TOKEN_FILE=/tmp/token\n"),
        ] {
            let issues = super::collect_remote_ops_credential_script_boundary_issues(
                "scripts/setup_linux.sh",
                &mutation,
            );
            assert!(!issues.is_empty(), "mutation passed: {mutation}");
        }
    }

    #[test]
    fn remote_ops_script_boundary_gives_retired_broker_scripts_no_exemption() {
        // The scrub shapes the retired bash singleflight wrapper and Python
        // custodian once owned are rejected at their old paths: a reintroduced
        // copy regains neither the ingress nor the scrub exemption.
        let singleflight_scrub = r#"
            if [[ ${KAGIROI_REMOTE_OPS_TOKEN+x} == x ||
                  ${KAGIROI_REMOTE_OPS_FIXED_TOKEN+x} == x ||
                  ${KAGIROI_REMOTE_OPS_TOKEN_FILE+x} == x ]]; then
              present=true
            fi
            unset KAGIROI_REMOTE_OPS_TOKEN KAGIROI_REMOTE_OPS_FIXED_TOKEN KAGIROI_REMOTE_OPS_TOKEN_FILE
        "#;
        let custodian_scrub = r#"
            REMOTE_OPS_ENV_KEYS = (
                "KAGIROI_REMOTE_OPS_TOKEN",
                "KAGIROI_REMOTE_OPS_FIXED_TOKEN",
                "KAGIROI_REMOTE_OPS_TOKEN_FILE",
            )
            for key in REMOTE_OPS_ENV_KEYS:
                environment.pop(key, None)
        "#;
        for (path, source) in [
            ("scripts/kagiroi_build_broker.sh", singleflight_scrub),
            ("scripts/kagiroi_build_singleflight.sh", singleflight_scrub),
            (
                "scripts/kagiroi_build_process_custodian.py",
                custodian_scrub,
            ),
        ] {
            assert!(
                !super::collect_remote_ops_credential_script_boundary_issues(path, source)
                    .is_empty(),
                "{path} regained an exemption"
            );
        }
    }

    #[test]
    fn remote_ops_credential_boundary_accepts_only_exact_debugger_ambient_rejection() {
        let path = "xtask/src/qemu/gdb_capture.rs";
        let source = read_workspace_source(path);
        let inspect = |path, source: &str| {
            super::collect_remote_ops_credential_rust_boundary_issues(&[(path, source)])
        };
        assert!(
            inspect(path, &source).is_empty(),
            "an exact presence-only rejection is not an authority ingress"
        );
        for mutant in [
            source.replacen(
                "std::env::var_os(key).is_none()",
                "std::env::var_os(key).is_some()",
                1,
            ),
            source.replacen(
                "std::env::var_os(key).is_none()",
                "std::env::var_os(key).map(|value| consume(value)).is_none()",
                1,
            ),
            source.replacen("GDB_CAPTURE_AMBIENT_INPUT_FORBIDDEN: {key}", "ignored", 1),
            format!(
                "{source}\nfn ingress() {{ let _ = std::env::var_os(\"KAGIROI_REMOTE_OPS_TOKEN_FILE\"); }}\n"
            ),
            source.replacen("pub(crate) fn prepare(", "pub(crate) fn other(", 1),
            source.replacen(
                "hello_hotload_transaction_probe",
                "unreviewed_transaction_probe",
                1,
            ),
            source.replacen(
                "use anyhow::{Context, Result, ensure};",
                "use unchecked::{Context, Result, ensure};",
                1,
            ),
            format!(
                "{source}\nmod std {{ pub mod env {{ pub fn var_os(_: &str) -> Option<()> {{ None }} }} }}\n"
            ),
            format!(
                "{source}\nfn duplicate() {{ {} }}\n",
                super::GDB_AMBIENT_AUTHORITY_REJECTION_V1
            ),
        ] {
            assert_ne!(mutant, source);
            assert!(
                !inspect(path, &mutant).is_empty(),
                "modified or additional ingress must remain rejected"
            );
        }
        assert!(!inspect("xtask/src/cmd/remote_ops.rs", &source).is_empty());
    }

    #[test]
    fn remote_ops_credential_boundary_accepts_only_exact_broker_semantic_projection_rejection() {
        let path = super::BROKER_SEMANTIC_PROJECTION_PATH_V1;
        let source = read_workspace_source(path);
        let inspect = |path, source: &str| {
            super::collect_remote_ops_credential_rust_boundary_issues(&[(path, source)])
        };
        assert!(
            inspect(path, &source).is_empty(),
            "the reviewed contract pin and presence-only rejection are not an ingress"
        );
        for mutant in [
            source.replacen(
                "value_for_digest = b\"<invalid-remoteops-secret-file-authority>\".to_vec();",
                "value_for_digest = environment[key].as_bytes().to_vec();",
                1,
            ),
            source.replacen(
                "} else if key == \"KAGIROI_REMOTE_OPS_TOKEN_FILE\" && present {",
                "} else if key == \"KAGIROI_REMOTE_OPS_TOKEN_FILE\" && !present {",
                1,
            ),
            source.replacen(
                "\"present\": false,\n            \"validated\": false,",
                "\"present\": true,\n            \"validated\": true,",
                1,
            ),
            source.replacen(
                "pub fn semantic_projection(",
                "pub fn unreviewed_projection(",
                1,
            ),
            format!(
                "{source}\nfn ingress() {{ let _ = std::env::var_os(\"KAGIROI_REMOTE_OPS_TOKEN_FILE\"); }}\n"
            ),
        ] {
            assert_ne!(mutant, source);
            assert!(
                !inspect(path, &mutant).is_empty(),
                "modified or additional broker origin must remain rejected"
            );
        }
        let unpinned = super::rust_source_without_cfg_test_items_preserving_literals(&source);
        let duplicated = format!(
            "{unpinned}\nfn duplicate() {{ let _ = \"KAGIROI_REMOTE_OPS_TOKEN_FILE\"; }}\n"
        );
        assert!(
            super::broker_projection_without_reviewed_rejection_v1(&duplicated).is_none(),
            "an additional occurrence outside the reviewed function must not be neutralized"
        );
        assert!(!inspect("tools/kagiroi_broker/src/other.rs", &source).is_empty());
    }

    #[test]
    fn remote_ops_credential_boundary_accepts_caller_zero_secret_utility() {
        let secret_util = r#"
            #[cfg(test)]
            mod tests {
                const NEGATIVE: &str = "--token KAGIROI_REMOTE_OPS_TOKEN_FILE token_prefix";
            }
        "#;
        let query_dispatch = r#"
            fn handle(auth_token: Option<String>, token_hex: &[u8; 32]) {
                let auth_ok = auth_token.as_deref().map(|token| token_eq(token, token_hex));
                if !auth_ok.unwrap_or(false) {
                    serial_println!("[OPS][AUTH] rejected reason=invalid_credential");
                }
            }
        "#;
        let issues = super::collect_remote_ops_credential_rust_boundary_issues(&[
            (super::REMOTE_OPS_SECRET_UTIL_PATH, secret_util),
            (
                "libraryOS/diagnosticsos/src/remote_ops/prelude_server/query_dispatch.rs",
                query_dispatch,
            ),
        ]);
        assert!(issues.is_empty(), "issues: {issues:?}");
    }

    #[test]
    fn remote_ops_credential_boundary_rejects_fail_open_optionalization() {
        let fail_open_consumer = r#"
            fn authority() {
                let first = RemoteOpsSecretFdAuthorityV1::load_from_env().ok();
                let second = RemoteOpsSecretFdAuthorityV1::load_optional_from_env()
                    .ok();
            }
        "#;
        let issues = super::collect_remote_ops_credential_rust_boundary_issues(&[(
            "xtask/src/cmd/autogenesis/quic.rs",
            fail_open_consumer,
        )]);

        assert_eq!(
            issues
                .iter()
                .filter(|issue| issue.contains("validation result is collapsed"))
                .count(),
            2,
            "issues: {issues:?}"
        );
    }

    #[test]
    fn remote_ops_credential_boundary_rejects_retired_fd_authority_cluster() {
        let retired_secret_util = r#"
            pub struct RemoteOpsSecretFdAuthorityV1;
            impl RemoteOpsSecretFdAuthorityV1 {
                pub fn load_optional_from_env() -> Result<Option<Self>> {
                    Ok(None)
                }
                pub fn reject_credential_reflection_bytes(&self, payload: &[u8]) -> Result<()> {
                    Ok(())
                }
                pub fn reject_credential_reflection_json(&self, value: &Value) -> Result<()> {
                    Ok(())
                }
            }
        "#;
        let issues = super::collect_remote_ops_credential_rust_boundary_issues(&[(
            super::REMOTE_OPS_SECRET_UTIL_PATH,
            retired_secret_util,
        )]);

        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("retired RemoteOps authority marker remains")),
            "issues: {issues:?}"
        );
    }

    #[test]
    fn remote_ops_boundary_rejects_retired_reply_override_resurrection() {
        let retired_reply_override = r#"
            fn detect_reply_ip_v4() {
                let _ = std::env::var("KAGIROI_REMOTE_OPS_REPLY_IP");
            }
        "#;
        let issues = super::collect_remote_ops_credential_rust_boundary_issues(&[(
            "xtask/src/net/reply_ip.rs",
            retired_reply_override,
        )]);

        assert_eq!(
            issues
                .iter()
                .filter(|issue| issue.contains("retired RemoteOps authority marker remains"))
                .count(),
            2,
            "issues: {issues:?}"
        );
    }

    #[test]
    fn remote_ops_credential_boundary_rejects_raw_origins_and_secret_output() {
        let raw_cli = r#"
            const KEY: &str = "KAGIROI_REMOTE_OPS_TOKEN";
            #[derive(Args)]
            struct Probe { #[arg(long)] token: Option<String> }
        "#;
        let leaky_dispatch = r#"
            fn handle(auth_token: Option<String>, token_hex: &[u8; 32]) {
                serial_println!("auth {:?} expected {:?}", auth_token, token_hex);
                serial_println!("[OPS][AUTH] rejected reason=invalid_credential");
            }
        "#;
        let issues = super::collect_remote_ops_credential_rust_boundary_issues(&[
            ("tools/mcp_bridge/src/probe_args.rs", raw_cli),
            (
                "libraryOS/diagnosticsos/src/remote_ops/prelude_server/query_dispatch.rs",
                leaky_dispatch,
            ),
        ]);
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("legacy RemoteOps origin")),
            "issues: {issues:?}"
        );
        assert!(
            issues.iter().any(|issue| issue.contains("raw `--token`")),
            "issues: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("carries credential identifier auth_token")),
            "issues: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("carries credential identifier token_hex")),
            "issues: {issues:?}"
        );
    }

    #[test]
    fn remote_ops_execution_input_contract_rejects_raw_env_projection() {
        let valid = r#"{
            "secret_file_mappings": [],
            "secret_fd_authorities": [{
                "reference_key": "KAGIROI_REMOTE_OPS_TOKEN_FILE",
                "ingress_owner": "BuildFlightBrokerV1",
                "projection_contract": "remoteops.secret_fd_projection.v1",
                "owner_projection": "unlinked_read_only_fd",
                "delegation_scope": "exact_runtime_consumer",
                "payload": "exact_32_ascii_hex_optional_single_lf_or_crlf"
            }]
        }"#;
        assert!(super::collect_remote_ops_execution_input_contract_issues(valid).is_empty());

        let owner_tree = valid.replacen(
            "\"delegation_scope\": \"exact_runtime_consumer\"",
            "\"delegation_scope\": \"owner_process_tree\"",
            1,
        );
        let issues = super::collect_remote_ops_execution_input_contract_issues(&owner_tree);
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("delegation_scope=exact_runtime_consumer")),
            "issues: {issues:?}"
        );

        let legacy = valid.replacen(
            "\"secret_file_mappings\": []",
            "\"secret_file_mappings\": [{\"target_key\": \"KAGIROI_REMOTE_OPS_TOKEN\"}]",
            1,
        );
        let issues = super::collect_remote_ops_execution_input_contract_issues(&legacy);
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("secret_file_mappings must remain empty")),
            "issues: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("legacy raw credential env projection")),
            "issues: {issues:?}"
        );
    }

    #[test]
    fn remote_ops_authenticated_transport_boundary_detects_renamed_legacy_surfaces() {
        for expected in [
            "apps/**/*.rs",
            "crates/**/*.rs",
            "kernel/**/*.rs",
            "libraryOS/**/*.rs",
            "tools/**/*.rs",
            "xtask/src/**/*.rs",
            "scripts/**/*.sh",
            "scripts/**/*.py",
        ] {
            assert!(
                super::REMOTE_OPS_AUTHENTICATED_TRANSPORT_SOURCE_GLOBS.contains(&expected),
                "static negative guard must cover production source root {expected}"
            );
        }

        let accept_all = r#"
            impl rustls::client::danger::ServerCertVerifier for TrustEverything {
                fn verify_server_cert(&self) -> Result<ServerCertVerified, Error> {
                    Ok(ServerCertVerified::assertion())
                }
            }
        "#;
        let fixed_identity = r#"
            const ROTATING_TLS_PRIVATE_KEY: [u8; 32] = [7; 32];
            const EMBEDDED_CERTIFICATE_DER: &[u8] = &[1, 2, 3];
        "#;
        let raw_udp = r#"
            fn dispatch(socket: UdpSocket, authority: Authority) {
                let request = serde_json::json!({
                    "jsonrpc": "2.0",
                    "method": "status",
                    "auth": { "token": authority.credential() }
                });
                socket.send_to(request.to_string().as_bytes(), "127.0.0.1:1");
                socket.recv_from(&mut [0; 32]);
                let host = evidence.get("host_identity_verified");
            }
        "#;
        let observed = super::collect_remote_ops_authenticated_transport_legacy_occurrences(&[
            ("xtask/src/cmd/remote_ops_tls.rs", accept_all),
            (
                "libraryOS/networkos/src/remote_ops_identity.rs",
                fixed_identity,
            ),
            ("xtask/src/cmd/remote_ops_renamed.rs", raw_udp),
        ]);
        let count = |category: &str, path: &str| {
            observed
                .get(&(category.to_string(), path.to_string()))
                .copied()
                .unwrap_or(0)
        };
        assert_eq!(
            count("accept_all_tls_verifier", "xtask/src/cmd/remote_ops_tls.rs"),
            1
        );
        assert_eq!(
            count(
                "fixed_tls_identity",
                "libraryOS/networkos/src/remote_ops_identity.rs"
            ),
            2
        );
        assert_eq!(
            count(
                "raw_authority_wire_field",
                "xtask/src/cmd/remote_ops_renamed.rs"
            ),
            1
        );
        assert_eq!(
            count(
                "json_rpc_udp_remoteops",
                "xtask/src/cmd/remote_ops_renamed.rs"
            ),
            2
        );
        assert_eq!(
            count(
                "guest_identity_claim_promotion",
                "xtask/src/cmd/remote_ops_renamed.rs"
            ),
            1
        );

        let semantic_renamed_surface = r#"
            fn send_control(socket: &UdpSocket) {
                let request = serde_json::json!({
                    "jsonrpc": "2.0",
                    "method": "status",
                    "auth": { "token": authority.credential() }
                });
                socket.send_to(request.to_string().as_bytes(), "127.0.0.1:1");
            }
        "#;
        let unrelated_legacy = r#"
            struct RemoteOpsStatus;
            const MODE: &str = "NetworkUdpDiagnosticV1";
            fn write_release_record() {
                let record = serde_json::json!({"token": "unrelated-release-token"});
            }
        "#;
        let verifier_claim_promotion = r#"
            fn promote_unverified_claim(value: &serde_json::Value) -> bool {
                let request = serde_json::json!({
                    "jsonrpc": "2.0",
                    "method": "status",
                    "auth": { "cap_session": "opaque" }
                });
                value.get("same_run_binding").and_then(serde_json::Value::as_bool) == Some(true)
            }
        "#;
        let unrelated_same_run_claim = r#"
            fn validate_release_receipt(value: &serde_json::Value) -> bool {
                value.get("same_run_binding").and_then(serde_json::Value::as_bool) == Some(true)
            }
        "#;
        let semantic_observed =
            super::collect_remote_ops_authenticated_transport_legacy_occurrences(&[
                ("xtask/src/cmd/control_plane.rs", semantic_renamed_surface),
                ("xtask/src/cmd/network_authority.rs", unrelated_legacy),
                (
                    "xtask/src/cmd/release_input_handoff.rs",
                    verifier_claim_promotion,
                ),
                (
                    "xtask/src/cmd/unrelated_release_receipt.rs",
                    unrelated_same_run_claim,
                ),
            ]);
        assert_eq!(
            semantic_observed.get(&(
                "raw_authority_wire_field".to_string(),
                "xtask/src/cmd/control_plane.rs".to_string(),
            )),
            Some(&1),
            "renamed RemoteOps JSON-RPC authority surfaces remain detectable"
        );
        assert_eq!(
            semantic_observed.get(&(
                "json_rpc_udp_remoteops".to_string(),
                "xtask/src/cmd/control_plane.rs".to_string(),
            )),
            Some(&1),
            "renamed RemoteOps JSON-RPC UDP surfaces remain detectable"
        );
        assert_eq!(
            semantic_observed.get(&(
                "guest_identity_claim_promotion".to_string(),
                "xtask/src/cmd/release_input_handoff.rs".to_string(),
            )),
            Some(&1),
            "guest identity promotion must not depend on a RemoteOps filename"
        );
        assert!(
            semantic_observed.keys().all(|(_, path)| {
                path != "xtask/src/cmd/network_authority.rs"
                    && path != "xtask/src/cmd/unrelated_release_receipt.rs"
            }),
            "unrelated network and same-run proof surfaces must not inflate RemoteOps ceilings"
        );

        let wrapped_remote_ops = r#"
            fn dispatch_via_wrapper() {
                let request = serde_json::json!({
                    "jsonrpc": "2.0",
                    "method": "query.snapshot",
                    "auth": { "cap_session": "opaque" }
                });
                send_control_plane(request);
            }
        "#;
        let connected_udp_remote_ops = r#"
            fn dispatch_connected(socket: UdpSocket) {
                let request = serde_json::json!({
                    "jsonrpc": "2.0",
                    "method": "status",
                    "auth": { "cap_session": "opaque" }
                });
                socket.connect("127.0.0.1:1");
                socket.send(request.to_string().as_bytes());
                socket.recv(&mut [0; 32]);
            }
        "#;
        let moved_libos_remote_ops = r#"
            fn dispatch_libos() {
                let request = serde_json::json!({
                    "jsonrpc": "2.0",
                    "method": "exec",
                    "auth": { "cap_session": "opaque" }
                });
                udp_send_v1(request);
            }
        "#;
        let script_remote_ops = r#"
def dispatch(sock):
    request = {"jsonrpc": "2.0", "method": "status", "auth": {"cap_session": "opaque"}}
    sock.sendto(json.dumps(request), ("127.0.0.1", 1))
        "#;
        let moved_observed =
            super::collect_remote_ops_authenticated_transport_legacy_occurrences(&[
                ("apps/control_plane/src/dispatch.rs", wrapped_remote_ops),
                (
                    "crates/control_plane/src/connected.rs",
                    connected_udp_remote_ops,
                ),
                (
                    "libraryOS/control_plane/src/dispatch.rs",
                    moved_libos_remote_ops,
                ),
                ("scripts/control_plane.py", script_remote_ops),
            ]);
        for path in [
            "apps/control_plane/src/dispatch.rs",
            "crates/control_plane/src/connected.rs",
            "libraryOS/control_plane/src/dispatch.rs",
            "scripts/control_plane.py",
        ] {
            assert!(
                moved_observed
                    .contains_key(&("json_rpc_udp_remoteops".to_string(), path.to_string())),
                "renaming, wrappers, connected UDP, libOS UDP, and scripts must not bypass the static negative guard: {path}"
            );
        }

        let retired_runtime = r#"
            const ALPN: &[u8] = KAGIROI_ROPS_ALPN;
            const SCHEMA: &str = "kagiroi.remote_ops.artifact_control.v1";
            fn dispatch(opcode: NetSockOpcode) {
                if matches!(opcode, NetSockOpcode::QuicControlRecv) {
                    emit(KlogEventId::NetworkQuicIngressPreviewReceipt);
                }
            }
        "#;
        let retired_observed =
            super::collect_remote_ops_authenticated_transport_legacy_occurrences(&[(
                "libraryOS/networkos/src/renamed_control.rs",
                retired_runtime,
            )]);
        for category in [
            "old_rops_alpn",
            "old_quic_control_recv",
            "synthetic_quic_preview_receipt",
            "old_remote_ops_artifact_rpc_schema",
        ] {
            assert_eq!(
                retired_observed.get(&(
                    category.to_string(),
                    "libraryOS/networkos/src/renamed_control.rs".to_string(),
                )),
                Some(&1),
                "retired runtime marker must be caller-zero guarded: {category}"
            );
        }
        let coupling_observed =
            super::collect_remote_ops_authenticated_transport_legacy_occurrences(&[(
                "xtask/src/cmd/run_parts/run_command_impl.rs",
                "fn target(remote_ops_host_port: u16) { let _ = configured_remote_ops_port(); }",
            )]);
        for (category, path) in [
            (
                "raw_remote_ops_host_port",
                "xtask/src/cmd/run_parts/run_command_impl.rs",
            ),
            (
                "configured_remote_ops_port",
                "xtask/src/cmd/run_parts/run_command_impl.rs",
            ),
        ] {
            assert!(
                coupling_observed.contains_key(&(category.to_string(), path.to_string())),
                "retired run coupling must be caller-zero guarded: {category}|{path}"
            );
        }
    }

    #[test]
    fn remote_ops_authenticated_transport_inventory_is_typed_and_does_not_overclaim_scope() {
        let typed = r#"
schema=kagiroi.remoteops.authenticated_transport.legacy_inventory.v1
phase=R1
enforcement=no_growth
role=migration_only
acceptance_eligible=false
release_proof=false
accept_all_tls_verifier|xtask/src/cmd/remote_ops_quic.rs|1|migration_only|false|false
        "#;
        let inventory = super::parse_remote_ops_authenticated_transport_legacy_inventory(typed)
            .expect("typed inventory");
        assert!(!inventory.caller_zero);
        assert!(!inventory.static_subset_verified);

        let occurrence = (
            "accept_all_tls_verifier".to_string(),
            "xtask/src/cmd/remote_ops_quic.rs".to_string(),
        );
        let observed_growth = std::collections::BTreeMap::from([(occurrence.clone(), 2)]);
        assert_eq!(
            super::compare_remote_ops_authenticated_transport_legacy_inventory(
                &inventory,
                &observed_growth
            )
            .len(),
            1,
            "no-growth inventory must reject a new legacy occurrence"
        );

        for invalid in [
            typed.replace("role=migration_only", "role=acceptance"),
            typed.replace("acceptance_eligible=false", "acceptance_eligible=true"),
            typed.replace("release_proof=false", "release_proof=true"),
            typed.replace("migration_only|false|false", "primary|true|true"),
        ] {
            assert!(
                super::parse_remote_ops_authenticated_transport_legacy_inventory(&invalid).is_err()
            );
        }

        let static_subset = typed
            .replace(
                "enforcement=no_growth",
                "enforcement=static_subset_verified",
            )
            .lines()
            .filter(|line| !line.starts_with("accept_all_tls_verifier|"))
            .collect::<Vec<_>>()
            .join("\n");
        let static_inventory =
            super::parse_remote_ops_authenticated_transport_legacy_inventory(&static_subset)
                .expect("static subset inventory");
        assert!(!static_inventory.caller_zero);
        assert!(static_inventory.static_subset_verified);
        assert_eq!(
            super::compare_remote_ops_authenticated_transport_legacy_inventory(
                &static_inventory,
                &std::collections::BTreeMap::from([(occurrence.clone(), 1)]),
            )
            .len(),
            1,
            "static_subset_verified must reject observed configured patterns without claiming semantic repo-wide caller-zero"
        );
        assert!(
            super::parse_remote_ops_authenticated_transport_legacy_inventory(&typed.replace(
                "enforcement=no_growth",
                "enforcement=static_subset_verified"
            ))
            .is_err(),
            "zero-observation static enforcement cannot retain a migration ceiling"
        );

        let r6 = typed
            .replace("phase=R1", "phase=R6")
            .replace("enforcement=no_growth", "enforcement=caller_zero");
        assert!(
            super::parse_remote_ops_authenticated_transport_legacy_inventory(
                &typed.replace("phase=R1", "phase=R6")
            )
            .is_err(),
            "R6 cannot retain no-growth enforcement"
        );
        assert!(
            super::parse_remote_ops_authenticated_transport_legacy_inventory(&r6).is_err(),
            "R6 cannot retain a nonzero migration ceiling"
        );
        let r6_empty = r6
            .lines()
            .filter(|line| !line.starts_with("accept_all_tls_verifier|"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            {
                let r6_inventory =
                    super::parse_remote_ops_authenticated_transport_legacy_inventory(&r6_empty)
                        .expect("R6 caller-zero inventory");
                r6_inventory.caller_zero
                    && super::compare_remote_ops_authenticated_transport_legacy_inventory(
                        &r6_inventory,
                        &std::collections::BTreeMap::from([(occurrence, 1)]),
                    )
                    .len()
                        == 1
            },
            "caller-zero inventory must reject every observed legacy occurrence"
        );
    }
}
