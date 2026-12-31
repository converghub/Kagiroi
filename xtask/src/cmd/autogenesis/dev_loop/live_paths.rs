//! Dev-loop live verification paths (#131 phase 2).
//!
//! The live path follows the change's impact:
//! - hello_world: hotload the pinned candidate capsule through the mailbox,
//!   observe baseline -> candidate -> restored and the DiagnosticsOS receipt
//!   over XChan2, then verify the VM snapshot restore in a fresh attempt;
//! - DisplayOS: the target image is built from the current source; boot it in
//!   a fresh attempt, run the presentable-surface window and its Contract VM
//!   audit, then verify the VM snapshot restore;
//! - StorageOS on the standard storage image: bind both the save boot and the
//!   readback boot to the running target's exact image, then verify restore;
//! - target / dev-loop / hotload / QEMU controllers: the target lifecycle
//!   contract (start receipt, restore attempt with re-verified Kernel load and
//!   a fresh-boot receipt);
//! - the shared LibOS runtime (`libos-common`), alone or with those
//!   controllers in the same scenario: the start receipt, then the hello
//!   hotload trip above, whose DiagnosticsOS receipt crosses the shared
//!   DiagnosticsOS -> DisplayOS channel. It closes only on the structured
//!   guest records of the target built from the current source, and only
//!   says that the shared IPC / Diagnostics path works there;
//! - the storage-channel Kernel/ABI and StorageOS: boot the current AArch64
//!   image, exercise save and reboot readback, and restore the target. When
//!   the LinuxCompat API participates the image producer must bind every
//!   guest build unit, placement and the exact booted kernel;
//! - a frontier Kernel / ABI change (#262), alone or with the shared LibOS
//!   runtime, the LinuxCompat API and the controllers: the current-source
//!   storage image boots fresh, reads back a saved file across a reboot of the
//!   same bytes, restores and is stopped; a separately built hello target of the same
//!   source runs the shared LibOS trip, restores and is reclaimed. The x86_64
//!   compile and the Kernel host tests are bound to this cycle's receipts;
//!   x86_64 specific sources stay typed blocked. A changed Linux process
//!   library or package mount also needs the Linux ARM64 conditions measured
//!   on a separately built desktop image of the same source (`linux_abi`);
//! - a supported shelf recipe must install and remove its exact package on a
//!   freshly built desktop disk and complete the persistent target lifecycle;
//! - for other package-scoped libOS / application rules the graph and
//!   dep-info remain a lower bound. A missing producer binding is recorded
//!   and keeps the requirement blocked.
//! - anything else stays typed blocked (`LIVE_VERIFICATION_PATH_MISSING`).
//!
//! Raw guest records keep their own false flags. The value built here is a
//! local development verdict only: `verification_scope` and
//! `evidence_authority` say so, and `release_proof` stays false.
use super::dev_loop_guest_linkage::{GuestBuildGraph, LinkageError};
use super::*;
use std::collections::BTreeSet;

#[path = "archive_exec.rs"]
mod archive_exec;
#[path = "browser_proc_ipc.rs"]
mod browser_proc_ipc;
#[path = "dawn_shared.rs"]
mod dawn_shared;
#[path = "dawn_timing.rs"]
mod dawn_timing;
#[path = "desktop_witness.rs"]
mod desktop_witness;
#[path = "fixed_hello_capture.rs"]
mod fixed_hello_capture;
#[path = "futex_workspace.rs"]
mod futex_workspace;
#[path = "kernel_abi_runtime.rs"]
mod kernel_abi_runtime;
#[path = "linux_abi.rs"]
mod linux_abi;
#[path = "native_proc_ipc.rs"]
mod native_proc_ipc;
#[path = "orchestrator_storage.rs"]
mod orchestrator_storage;
#[path = "self_host_runtime.rs"]
mod self_host_runtime;
#[path = "service_continuity.rs"]
mod service_continuity;
#[path = "shelf_install.rs"]
mod shelf_install;
#[path = "storage_kernel_abi.rs"]
mod storage_kernel_abi;
#[path = "storage_root_graphics.rs"]
mod storage_root_graphics;

pub(super) const DEV_LOOP_LIVE_SELECTION_SCHEMA: &str =
    "kagiroi.autogenesis.dev_loop_live_selection.v1";
const HELLO_GUEST_RECEIPT_SCHEMA: &str = "kagiroi.autogenesis.hello_hotload_guest_receipt.v1";
const HELLO_WINDOW_TIMEOUT: Duration = Duration::from_secs(300);
const PRESENTABLE_WINDOW_TIMEOUT: Duration = Duration::from_secs(180);

/// Controller rules whose live contract is the persistent target lifecycle.
const TARGET_LIFECYCLE_RULES: &[&str] = &[
    "autogenesis-live-controller",
    "autogenesis-target-artifact-stream-receipt",
    "autogenesis-target-live-attempt",
    "autogenesis-target-owned-process",
    "autogenesis-hotload-controller",
    "autogenesis-dev-loop-controller",
    "autogenesis-preflight-controller",
    "development-cycle-controller",
    "qmp-transport-file",
    "qmp-transport-tree",
];

/// Both manifest rules select the same shared guest IPC / Diagnostics check.
/// The console rule also selects its own host protocol tests.
const SHARED_LIBOS_RUNTIME_RULES: &[&str] = &["libos-common", "libos-virtio-console-remoteops"];
const SHARED_LIBOS_RUNTIME_SCENARIO: &str = "frontier-plus-domain-check";
/// What an accepted shared-LibOS live check says, and nothing more.
pub(super) const SHARED_LIBOS_RUNTIME_GUARANTEE_SCOPE: &str =
    "the shared IPC / Diagnostics path works in the guest built from this source generation";

/// Impact classes whose rule covers many packages at once; for these the
/// build graph, not the rule, decides whether a guest image is affected.
const PACKAGE_SCOPED_LIVE_CLASSES: &[&str] = &["libos-runtime", "guest-application"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DevLoopLivePath {
    BrowserProcIpc,
    HelloWorldHotload,
    DisplayosBoot,
    DawnTiming,
    DawnShared,
    StorageReadback,
    OrchestratorStorage,
    NativeProcIpc,
    FutexWorkspace,
    ServiceContinuity,
    ShelfInstall,
    StorageKernelAbi,
    StorageKernelAbiRootGraphics,
    KernelAbiRuntime,
    OrchestratorStorageRootGraphics,
    RootGraphics,
    DisplayosRootGraphics,
    TargetLifecycle,
    SharedLibosRuntime,
    SelfHostImage,
    SwapSupervisor,
    SelfHostCompilerRuntime,
    SelfHostOrchestrator,
    OrchestratorArchiveExec,
    Missing,
}

impl DevLoopLivePath {
    fn as_str(self) -> &'static str {
        match self {
            Self::BrowserProcIpc => "browser_wasm_proc_ipc",
            Self::HelloWorldHotload => DEV_LOOP_LIVE_PATH_HELLO_WORLD,
            Self::DisplayosBoot => DEV_LOOP_LIVE_PATH_DISPLAYOS,
            Self::DawnTiming => "dawn_boot_timing_restore",
            Self::DawnShared => "dawn_shared_virgl_readback_restore",
            Self::StorageReadback => "storage_save_reboot_readback",
            Self::OrchestratorStorage => "orchestrator_input_storage_restore",
            Self::ServiceContinuity => "service_checkpoint_reboot_resume",
            Self::ShelfInstall => "shelf_install_remove_restore",
            Self::FutexWorkspace => "futex_workspace_disk_restore",
            Self::NativeProcIpc => "native_proc_ipc_overlap_restore",
            Self::StorageKernelAbi => "storage_kernel_abi_fresh_boot_readback_restore",
            Self::StorageKernelAbiRootGraphics => {
                "storage_kernel_abi_root_graphics_readback_restore"
            }
            Self::KernelAbiRuntime => "kernel_abi_fresh_boot_storage_shared_runtime_restore",
            Self::OrchestratorStorageRootGraphics => {
                "orchestrator_root_graphics_input_storage_restore"
            }
            Self::RootGraphics => "root_graphics_observation_restore",
            Self::DisplayosRootGraphics => "displayos_root_graphics_presentable_restore",
            Self::TargetLifecycle => "persistent_target_lifecycle",
            Self::SharedLibosRuntime => "shared_libos_runtime",
            Self::SelfHostImage => "self_host_image_cold_boot_readback_restore",
            Self::SwapSupervisor => "swap_supervisor_handoff_rollback_and_restore",
            Self::SelfHostCompilerRuntime => "self_host_compiler_runtime_and_restore",
            Self::SelfHostOrchestrator => "self_host_embedded_orchestrator_and_restore",
            Self::OrchestratorArchiveExec => "orchestrator_archive_exec_sink_and_closeout",
            Self::Missing => "missing",
        }
    }

    fn guarantee_scope(self) -> Option<&'static str> {
        match self {
            Self::BrowserProcIpc => Some(
                "Chromium and WebKit execute this source generation’s Wasm kernel, adopt and reap its process reply exactly once, and reject the stale generation",
            ),
            Self::DawnShared => Some(
                "the same-source fixed PCI VirGL guest presents the embedded probe window and cursor from shared DMA pages, and the normal guest exports the boot timing ABI and restores",
            ),
            Self::DawnTiming => Some(
                "the current-source guest exports the new Dawn timing ABI through the shared KLog2 writer, the host verifies its acknowledged cold-boot interval, and the target restores",
            ),
            Self::StorageReadback => Some(
                "on the current-source aarch64 storage image a saved file is read back on a second boot from the same disk, and the owned target restores",
            ),
            Self::ServiceContinuity => Some(
                "the current AArch64 image creates a named tool, checkpoints on disk, resumes it on a fresh boot without input, reads the committed result on another boot and restores the target",
            ),
            Self::ShelfInstall => Some(
                "the same-source desktop installs the exact signed shelf package, removes it on the same disk and the persistent target restores",
            ),
            Self::FutexWorkspace => Some(
                "one guest requeues and wakes a blocked child and preserves its results through disk-backed truncation and overwrite; the standard target restores",
            ),
            Self::NativeProcIpc => Some(
                "two native IPC children notify and exit exactly once around an overlapping rejected request, and the target restores",
            ),
            Self::OrchestratorStorage => Some(
                "on the current-source aarch64 standard storage image the OrchestratorOS input operation, storage save and readback, and target restore complete",
            ),
            Self::StorageKernelAbi => Some(
                "the current AArch64 Kernel and storage-channel ABI boot with StorageOS; the service saves and reads its file across a fresh reboot and the owned target restores",
            ),
            Self::RootGraphics => Some(
                "the current AArch64 image's Root receives the PCI GPU GET_DISPLAY_INFO response, DiagnosticsOS relays it and DisplayOS exports it to the acknowledged KLog2 window, and the target restores",
            ),
            Self::DisplayosRootGraphics => Some(
                "the current AArch64 image exports the Root PCI GET_DISPLAY_INFO response and passes the DisplayOS presentable-surface audit and restore",
            ),
            Self::OrchestratorStorageRootGraphics => Some(
                "the current AArch64 image exports the Root PCI GET_DISPLAY_INFO response, completes the keyboard operation, saves and reads back from disk across a reboot, and restores",
            ),
            Self::StorageKernelAbiRootGraphics => Some(
                "the current AArch64 Kernel and storage ABI boot with StorageOS, export the Root PCI GET_DISPLAY_INFO response, save and read back from disk across a reboot, and restore",
            ),
            Self::SelfHostImage => Some(
                "the current-source seed and guest image packer produced a verified OS image, its exact bytes boot and pass StorageOS write/readback across two fresh boots, and the development target restores",
            ),
            Self::SelfHostCompilerRuntime => Some(
                "the source-bound guest-built AArch64 image boots twice, persists a file, contains the produced services and runs a fresh compiler and child; the standard target exercises root graphics, shared IPC and restore",
            ),
            Self::SwapSupervisor => Some(
                "the selected guest supervisor changes image and rolls back a failed successor while one worker commits six operations, the resulting image passes two independent boots and disk readback, and the development target restores",
            ),
            Self::SelfHostOrchestrator => Some(
                "the produced OrchestratorOS ELF contains the guest-packed DisplayOS image, its K1 boots twice, and the standard target completes keyboard, storage and restore checks",
            ),
            Self::KernelAbiRuntime => Some(kernel_abi_runtime::GUARANTEE_SCOPE),
            Self::OrchestratorArchiveExec => Some(
                "the exact build-gated OrchestratorOS sink admits the pinned archive probe, its typed child output is acknowledged, and that guest terminates",
            ),
            Self::SharedLibosRuntime => Some(SHARED_LIBOS_RUNTIME_GUARANTEE_SCOPE),
            _ => None,
        }
    }

    fn verification_scope(self) -> &'static str {
        "local_development_fast_path"
    }
}

/// DisplayOS source rules whose live contract is the current-source DisplayOS
/// boot and its presentable-surface audit.
const DISPLAYOS_SOURCE_RULES: &[&str] = &[
    "live-improvement-selector",
    "dawn-composite-shader",
    "dawn-boot-frag-shader",
    "dawn-grain-frag-shader",
    "dawn-grain-vert-shader",
    "dawn-shell-frag-shader",
    "dawn-shell-vert-shader",
    "dawn-window-frag-shader",
    "dawn-window-vert-shader",
    "dawn-spatial-programs",
    "dawn-spatial-world",
    "dawn-daybreak-geometry",
    "dawn-daybreak-camera",
    "dawn-daybreak-cpu",
    "dawn-daybreak-folds",
    "dawn-daybreak-sky",
    "dawn-spatial-internet",
    "displayos",
    // The Japanese input tables and their generators: DisplayOS embeds the
    // dictionary they make (assets/ime/dawn-ime.dict).
    "displayos-ime-generator",
    "displayos-ime-mozc-generator",
    "displayos-ime-mozc-tables",
    "displayos-ime-mozc-tests",
    "displayos-ime-quality",
    "displayos-presentable-surface-oracle",
    "displayos-presentable-surface-stop-judgement",
    "displayos-terminal-backing",
    "displayos-fixed-presentable-surface-probe",
];

fn displayos_rule(rule: &str) -> bool {
    DISPLAYOS_SOURCE_RULES.contains(&rule)
}

/// Rules with their own live contract (hotload, DisplayOS boot, target
/// lifecycle, the shared LibOS runtime).
fn dedicated_rule(rule: &str) -> bool {
    rule == "hello-world"
        || SWAP_INPUTS.iter().any(|(name, _)| rule == *name)
        || rule == "orchestratoros"
        || rule == "storageos"
        || displayos_rule(rule)
        || SHARED_LIBOS_RUNTIME_RULES.contains(&rule)
        || TARGET_LIFECYCLE_RULES.contains(&rule)
}

const SWAP_INPUTS: &[(&str, &str)] = &[
    ("live-swap-supervisor", "apps/live_swap/swapd.py"),
    ("live-swap-supervisor-tests", "apps/live_swap/test_swapd.py"),
    ("live-swap-recorder", "apps/live_swap/dawn_session.py"),
    ("live-swap-bundle", "apps/live_swap/bundle.py"),
];

fn package_scoped(item: &LiveItem) -> bool {
    !dedicated_rule(&item.rule) && PACKAGE_SCOPED_LIVE_CLASSES.contains(&item.class.as_str())
}

/// One live-requiring classification of the change.
#[derive(Clone, Debug)]
struct LiveItem {
    rule: String,
    class: String,
    path: String,
}

fn live_items(impact: &Value, scenario: &str) -> Vec<LiveItem> {
    impact
        .get("classifications")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| {
            item.get("scenario").and_then(Value::as_str) == Some(scenario)
                && item.get("requires_live").and_then(Value::as_bool) == Some(true)
        })
        .map(|item| {
            let text = |key: &str| {
                item.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            LiveItem {
                rule: text("manifest_rule_id"),
                class: text("class"),
                path: text("path"),
            }
        })
        .collect()
}

struct LiveSelection {
    path: DevLoopLivePath,
    rules: BTreeSet<String>,
    blocking: Option<&'static str>,
    blocking_detail: Option<String>,
    guest_linkage: Value,
}

/// The live path for the live-requiring items of one scenario. Dedicated
/// rules keep their own contract; package-scoped rules are decided by the
/// guest build graph (loaded only when such a rule is present); any other
/// rule, an empty selection or an unresolved linkage stays typed blocked.
fn select_live_path(
    scenario: &str,
    items: &[LiveItem],
    load_graph: impl FnOnce() -> std::result::Result<GuestBuildGraph, LinkageError>,
) -> LiveSelection {
    let rules = items
        .iter()
        .map(|item| item.rule.clone())
        .collect::<BTreeSet<_>>();
    let selection = |path: DevLoopLivePath, blocking: Option<&'static str>, linkage: Value| {
        let blocking = blocking
            .or((path == DevLoopLivePath::Missing).then_some("LIVE_VERIFICATION_PATH_MISSING"));
        LiveSelection {
            path,
            rules: rules.clone(),
            blocking,
            blocking_detail: None,
            guest_linkage: linkage,
        }
    };
    if scenario == "swap-supervisor-handoff" {
        let supported = !items.is_empty()
            && items.iter().all(|i| {
                i.class == "guest-application"
                    && SWAP_INPUTS.contains(&(i.rule.as_str(), i.path.as_str()))
            });
        return selection(
            if supported {
                DevLoopLivePath::SwapSupervisor
            } else {
                DevLoopLivePath::Missing
            },
            None,
            Value::Null,
        );
    }
    if scenario == "browser-proc-ipc"
        && !items.is_empty()
        && items.iter().all(browser_proc_ipc::supports)
    {
        return selection(DevLoopLivePath::BrowserProcIpc, None, Value::Null);
    }
    if !items.is_empty()
        && items.iter().all(|item| {
            matches!(
                (scenario, item.rule.as_str()),
                ("build-orchestration-regression", "self-host-kernel-inputs")
                    | ("workspace-tool-tests", "self-host-guest-image-pack")
            )
        })
    {
        return selection(DevLoopLivePath::SelfHostImage, None, Value::Null);
    }
    if let Some(path) = device_service_path(scenario, items) {
        return selection(path, None, Value::Null);
    }
    let dedicated = items
        .iter()
        .filter(|item| dedicated_rule(&item.rule))
        .map(|item| item.rule.clone())
        .collect::<BTreeSet<_>>();
    let scoped = items
        .iter()
        .filter(|item| package_scoped(item))
        .map(|item| item.path.clone())
        .collect::<BTreeSet<_>>();
    let other = items
        .iter()
        .any(|item| !dedicated_rule(&item.rule) && !package_scoped(item));
    if items.is_empty() || other {
        // Name what has no live contract, so the requirement keeps its reason.
        let mut blocked = selection(DevLoopLivePath::Missing, None, Value::Null);
        blocked.blocking_detail = Some(if items.is_empty() {
            format!("no live-requiring item in scenario {scenario}")
        } else {
            items
                .iter()
                .filter(|item| !dedicated_rule(&item.rule) && !package_scoped(item))
                .map(|item| format!("{}:{}", item.rule, item.path))
                .collect::<Vec<_>>()
                .join(", ")
        });
        return blocked;
    }
    if scoped.is_empty() {
        let mut chosen = selection(classify_rules(scenario, &dedicated), None, Value::Null);
        if chosen.path == DevLoopLivePath::Missing {
            chosen.blocking_detail = Some(format!(
                "no live path for rules {} in scenario {scenario}",
                dedicated.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        return chosen;
    }
    let graph = match load_graph() {
        Ok(graph) => graph,
        Err(error) => {
            let mut blocked = selection(DevLoopLivePath::Missing, Some(error.code), Value::Null);
            blocked.blocking_detail = Some(error.detail);
            return blocked;
        }
    };
    // The derivation only shows some of the guest binaries a change reaches;
    // without a producer binding it never proves the set complete, so the
    // requirement stays typed blocked with the derivation recorded.
    let linkage = graph.derive(&scoped);
    selection(
        DevLoopLivePath::Missing,
        Some(linkage.blocking_reason),
        linkage.record,
    )
}

/// Additional device contracts for services whose fresh observers require the
/// physical PCI response. A normal keyboard or presentable-surface run alone
/// never covers these paths.
fn device_service_path(scenario: &str, items: &[LiveItem]) -> Option<DevLoopLivePath> {
    if items.is_empty() {
        return None;
    }
    match scenario {
        "hotload-orchestratoros" if items.iter().all(|item| item.rule == "orchestratoros"
            && (orchestrator_storage::standard_profile_operation(&item.path) || orchestrator_storage::root_graphics_path(&item.path))) => {
            let standard = items.iter().any(|item| orchestrator_storage::standard_profile_operation(&item.path));
            let gpu = items.iter().any(|item| orchestrator_storage::root_graphics_path(&item.path));
            match (standard, gpu) {
                (true,true) => Some(DevLoopLivePath::OrchestratorStorageRootGraphics),
                (true,false) => Some(DevLoopLivePath::OrchestratorStorage),
                (false,true) => Some(DevLoopLivePath::RootGraphics),
                _ => None,
            }
        }
        "xchan2-artifact-stream"
            if items.iter().all(|item| item.rule == "diagnosticsos" && matches!(item.path.as_str(),
                "libraryOS/diagnosticsos/src/input_receiver.rs" | "libraryOS/diagnosticsos/src/root_graphics_relay.rs"))
                && items.iter().any(|item| item.path == "libraryOS/diagnosticsos/src/root_graphics_relay.rs") => Some(DevLoopLivePath::RootGraphics),
        "hotload-displayos-dawn" if items.iter().all(|item| displayos_rule(&item.rule))
            && items.iter().any(|item| item.path == "libraryOS/displayos/src/drivers/input/virtio_input/root_graphics_observation.rs") => Some(DevLoopLivePath::DisplayosRootGraphics),
        _ => None,
    }
}

fn classify_rules(scenario: &str, rules: &BTreeSet<String>) -> DevLoopLivePath {
    if rules.is_empty() {
        DevLoopLivePath::Missing
    } else if scenario == "hotload-hello-world" && rules.iter().all(|rule| rule == "hello-world") {
        DevLoopLivePath::HelloWorldHotload
    } else if scenario == "hotload-displayos-dawn" && rules.iter().all(|rule| displayos_rule(rule))
    {
        DevLoopLivePath::DisplayosBoot
    } else if scenario == "storage-write-check" && rules.iter().all(|rule| rule == "storageos") {
        DevLoopLivePath::StorageReadback
    } else if scenario == SHARED_LIBOS_RUNTIME_SCENARIO
        && rules
            .iter()
            .any(|rule| SHARED_LIBOS_RUNTIME_RULES.contains(&rule.as_str()))
        && rules.iter().all(|rule| {
            SHARED_LIBOS_RUNTIME_RULES.contains(&rule.as_str())
                || TARGET_LIFECYCLE_RULES.contains(&rule.as_str())
        })
    {
        // The shared path runs the lifecycle's start-receipt and restore
        // checks itself, so supported controllers of the same scenario ride
        // along; any other rule (kernel, ABI, unknown) stays Missing.
        DevLoopLivePath::SharedLibosRuntime
    } else if rules
        .iter()
        .all(|rule| TARGET_LIFECYCLE_RULES.contains(&rule.as_str()))
    {
        DevLoopLivePath::TargetLifecycle
    } else {
        DevLoopLivePath::Missing
    }
}

/// The cycle's impact report is only a hint for the base revision: the
/// changed paths are recomputed from git and must match before any rule is
/// trusted.
fn cycle_bound_impact(
    args: &DevLoopArgs,
    git: &Value,
) -> Option<std::result::Result<Value, &'static str>> {
    std::env::var("KAGIROI_DEVELOPMENT_CYCLE_ID")
        .ok()
        .filter(|cycle| !cycle.trim().is_empty())?;
    // Inside a cycle there is no fallback: a missing report or an unexpected
    // layout blocks instead of reading the working tree against HEAD.
    Some((|| {
        let live_dir = args
            .artifact_dir
            .parent()
            .filter(|dir| dir.file_name().and_then(|name| name.to_str()) == Some("live"))
            .ok_or("LIVE_IMPACT_CYCLE_LAYOUT_INVALID")?;
        let cycle_dir = live_dir
            .parent()
            .ok_or("LIVE_IMPACT_CYCLE_LAYOUT_INVALID")?;
        let report = read_json(&cycle_dir.join("impact/autogenesis-impact-report.json"))
            .map_err(|_| "LIVE_IMPACT_REPORT_UNAVAILABLE")?;
        let base = report
            .get("base")
            .and_then(Value::as_str)
            .ok_or("LIVE_IMPACT_BASE_MISSING")?;
        let recomputed = autogenesis_impact_report_value_with_base(git, base);
        let paths = |value: &Value| {
            value
                .get("changed_paths")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<BTreeSet<_>>()
                })
                .unwrap_or_default()
        };
        if paths(&recomputed) != paths(&report) || paths(&recomputed).is_empty() {
            return Err("LIVE_IMPACT_BINDING_MISMATCH");
        }
        Ok(recomputed)
    })())
}

/// Rules of every changed path that requires live verification, in any
/// scenario (an explicit service must cover all of them).
fn changed_live_rules(impact: &Value) -> BTreeSet<String> {
    impact
        .get("classifications")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("requires_live").and_then(Value::as_bool) == Some(true))
        .filter_map(|item| item.get("manifest_rule_id").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// An explicit service only verifies the current source when the working tree
/// has no live-relevant change outside that service; otherwise its trip would
/// not cover what changed.
fn explicit_service_selection(
    service: &str,
    changed_live_rules: BTreeSet<String>,
) -> (DevLoopLivePath, BTreeSet<String>, Option<&'static str>) {
    let (path, service_rule) = match service {
        "hello_world" => (DevLoopLivePath::HelloWorldHotload, "hello-world"),
        "displayos" => (DevLoopLivePath::DisplayosBoot, "displayos"),
        _ => (DevLoopLivePath::Missing, ""),
    };
    let covered = |rule: &String| {
        if service_rule == "displayos" {
            displayos_rule(rule)
        } else {
            rule == service_rule
        }
    };
    if path != DevLoopLivePath::Missing && !changed_live_rules.iter().all(covered) {
        return (
            DevLoopLivePath::Missing,
            changed_live_rules,
            Some("LIVE_EXPLICIT_SERVICE_IMPACT_MISMATCH"),
        );
    }
    (path, BTreeSet::from([service.to_string()]), None)
}

fn current_live_impact(
    args: &DevLoopArgs,
    git: &Value,
) -> std::result::Result<(Value, &'static str), &'static str> {
    match cycle_bound_impact(args, git) {
        Some(result) => result.map(|impact| (impact, "cycle_base_recomputed")),
        None => match &args.base_commit {
            Some(base) => {
                standalone_impact(git, base).map(|impact| (impact, "explicit_base_recomputed"))
            }
            None => Ok((autogenesis_impact_report_value(git), "working_tree_vs_head")),
        },
    }
}

/// The frontier Kernel / ABI path only takes what the narrower contracts
/// before it in `dev_loop_live_selection_value` leave; the target profile
/// follows the same order.
fn kernel_abi_claims(impact: &Value, items: &[LiveItem]) -> bool {
    !futex_workspace::requested(items)
        && !dawn_shared::requested(items)
        && !dawn_timing::requested(items)
        && !storage_kernel_abi::requested(impact, items)
        && self_host_runtime::runtime(impact, items).is_none()
        && kernel_abi_runtime::requested(items)
}

/// Independent captures consumed before the normal desktop target starts.
/// Only live items in the same scenario can form a combined request.
pub(super) fn guest_preparations(impact: &Value) -> Value {
    let items = live_items(impact, SHARED_LIBOS_RUNTIME_SCENARIO);
    let mut captures = Vec::new();
    if shelf_install::requested(&items) {
        captures.push("shelf-trial");
    } else if !service_continuity::requested(&items) {
        if futex_workspace::requested(&items) {
            captures.push("futex-workspace");
        } else if dawn_shared::requested(&items) {
            captures.push("dawn-shared");
        } else if archive_exec::requested(&items)
            && kernel_abi_claims(impact, &items)
            && kernel_abi_runtime::supports(&items)
        {
            captures.push("archive-exec");
        }
        if !futex_workspace::requested(&items)
            && !dawn_shared::requested(&items)
            && linux_abi::requested(&items)
            && kernel_abi_claims(impact, &items)
            && kernel_abi_runtime::supports(&items)
        {
            captures.push("linux-abi");
        }
    }
    if !captures.contains(&"archive-exec")
        && impact["base"].as_str().is_some_and(|base| {
            archive_exec::orchestrator_probe(base, &live_items(impact, "hotload-orchestratoros"))
        })
    {
        captures.push("archive-exec");
    }
    json!(captures)
}

fn explicit_display_profile(impact: &Value) -> Option<DevLoopLivePath> {
    device_service_path(
        "hotload-displayos-dawn",
        &live_items(impact, "hotload-displayos-dawn"),
    )
}

pub(super) fn selected_device_profile_required(args: &DevLoopArgs, git: &Value) -> bool {
    if let Some(service) = args.hotload_service.as_deref() {
        return service.trim() == "displayos"
            && explicit_display_profile(&autogenesis_impact_report_value(git))
                == Some(DevLoopLivePath::DisplayosRootGraphics);
    }
    if !matches!(
        args.scenario.as_str(),
        SHARED_LIBOS_RUNTIME_SCENARIO | "xchan2-artifact-stream" | "hotload-displayos-dawn"
    ) {
        return false;
    }
    current_live_impact(args, git).is_ok_and(|(impact, _)| {
        let items = live_items(&impact, &args.scenario);
        if args.scenario == SHARED_LIBOS_RUNTIME_SCENARIO {
            service_continuity::requested(&items)
                || storage_kernel_abi::supports(&impact, &items)
                || self_host_runtime::runtime(&impact, &items).is_some()
                || (kernel_abi_claims(&impact, &items) && kernel_abi_runtime::supports(&items))
        } else {
            device_service_path(&args.scenario, &items).is_some()
        }
    })
}

pub(super) fn dev_loop_live_selection_value(
    args: &DevLoopArgs,
    git: &Value,
    target: Option<&Value>,
    gates: Option<(&Value, &Path)>,
) -> (DevLoopLivePath, Value) {
    if let Some(service) = args.hotload_service.as_deref().map(str::trim) {
        let impact = autogenesis_impact_report_value(git);
        let (path, rules, blocking) =
            explicit_service_selection(service, changed_live_rules(&impact));
        let path = if path == DevLoopLivePath::DisplayosBoot {
            explicit_display_profile(&impact).unwrap_or(path)
        } else {
            path
        };
        let blocking = blocking
            .or((path == DevLoopLivePath::Missing).then_some("LIVE_VERIFICATION_PATH_MISSING"));
        let selection = LiveSelection {
            path,
            rules,
            blocking,
            blocking_detail: None,
            guest_linkage: Value::Null,
        };
        return (
            path,
            live_selection_json(args, "explicit_service", &selection),
        );
    }
    let (impact, source) = match current_live_impact(args, git) {
        Ok(impact) => impact,
        Err(reason) => {
            let selection = LiveSelection {
                path: DevLoopLivePath::Missing,
                rules: BTreeSet::new(),
                blocking: Some(reason),
                blocking_detail: None,
                guest_linkage: Value::Null,
            };
            return (
                DevLoopLivePath::Missing,
                live_selection_json(
                    args,
                    if args.base_commit.is_some() {
                        "explicit_base_recomputed"
                    } else {
                        "cycle_base_recomputed"
                    },
                    &selection,
                ),
            );
        }
    };
    let items = live_items(&impact, &args.scenario);
    let selection = if args.scenario == SHARED_LIBOS_RUNTIME_SCENARIO
        && service_continuity::requested(&items)
    {
        LiveSelection {
            path: DevLoopLivePath::ServiceContinuity,
            rules: items.iter().map(|item| item.rule.clone()).collect(),
            blocking: None,
            blocking_detail: None,
            guest_linkage: json!({"input_kind":"installed_newc_members"}),
        }
    } else if args.scenario == SHARED_LIBOS_RUNTIME_SCENARIO && shelf_install::requested(&items) {
        LiveSelection {
            path: DevLoopLivePath::ShelfInstall,
            rules: items.iter().map(|item| item.rule.clone()).collect(),
            blocking: None,
            blocking_detail: None,
            guest_linkage: json!({"base":impact["base"]}),
        }
    } else if args.scenario == SHARED_LIBOS_RUNTIME_SCENARIO && futex_workspace::requested(&items) {
        LiveSelection {
            path: DevLoopLivePath::FutexWorkspace,
            rules: items.iter().map(|item| item.rule.clone()).collect(),
            blocking: None,
            blocking_detail: None,
            guest_linkage: json!({"base":impact["base"]}),
        }
    } else if args.scenario == SHARED_LIBOS_RUNTIME_SCENARIO && dawn_shared::requested(&items) {
        dawn_shared::select(&items, gates.map(|(report, _)| report))
    } else if args.scenario == SHARED_LIBOS_RUNTIME_SCENARIO && dawn_timing::requested(&items) {
        dawn_timing::select(&items, gates.map(|(report, _)| report))
    } else if args.scenario == SHARED_LIBOS_RUNTIME_SCENARIO
        && storage_kernel_abi::requested(&impact, &items)
    {
        storage_kernel_abi::select(
            &items,
            target,
            &source_generation(),
            gates,
            crate::cmd::build::storage_placements::verify,
        )
    } else if args.scenario == SHARED_LIBOS_RUNTIME_SCENARIO
        && let Some(profile) = self_host_runtime::runtime(&impact, &items)
    {
        self_host_runtime::selection(profile, &items, gates, &source_generation())
    } else if args.scenario == SHARED_LIBOS_RUNTIME_SCENARIO && kernel_abi_claims(&impact, &items) {
        let mut selection = kernel_abi_runtime::select(
            &items,
            target,
            &source_generation(),
            gates,
            crate::cmd::build::storage_placements::verify,
        );
        if archive_exec::requested(&items) && selection.path == DevLoopLivePath::KernelAbiRuntime {
            selection.guest_linkage["archive_exec_base"] = impact["base"].clone();
        }
        if linux_abi::requested(&items) && selection.path == DevLoopLivePath::KernelAbiRuntime {
            selection.guest_linkage["linux_abi_base"] = impact["base"].clone();
        }
        selection
    } else if args.scenario == "hotload-orchestratoros"
        && let Some(base) = impact["base"].as_str()
        && archive_exec::orchestrator_probe(base, &items)
    {
        LiveSelection {
            path: DevLoopLivePath::OrchestratorArchiveExec,
            rules: items.iter().map(|item| item.rule.clone()).collect(),
            blocking: None,
            blocking_detail: None,
            guest_linkage: json!({"archive_exec_base": base}),
        }
    } else if args.scenario == "hotload-orchestratoros"
        && native_proc_ipc::requested(&impact, &items)
    {
        LiveSelection {
            path: DevLoopLivePath::NativeProcIpc,
            rules: items.iter().map(|item| item.rule.clone()).collect(),
            blocking: None,
            blocking_detail: None,
            guest_linkage: Value::Null,
        }
    } else if args.scenario == "hotload-orchestratoros"
        && let Some(base) = impact["base"].as_str()
        && orchestrator_storage::linked_boot_slots(base, &items)
    {
        LiveSelection {
            path: DevLoopLivePath::OrchestratorStorage,
            rules: items.iter().map(|item| item.rule.clone()).collect(),
            blocking: None,
            blocking_detail: None,
            guest_linkage: json!({"linked_boot_slots_base": base}),
        }
    } else if args.scenario == "hotload-orchestratoros"
        && orchestrator_storage::shared_browser_launch(&impact, &items)
    {
        LiveSelection {
            path: DevLoopLivePath::OrchestratorStorage,
            rules: items.iter().map(|item| item.rule.clone()).collect(),
            blocking: None,
            blocking_detail: None,
            guest_linkage: Value::Null,
        }
    } else if args.scenario == "hotload-orchestratoros"
        && self_host_runtime::shared_orchestrator(&impact, &items)
    {
        self_host_runtime::shared_orchestrator_selection(&items, gates, &source_generation())
    } else if args.scenario == "hotload-orchestratoros"
        && self_host_runtime::orchestrator(&impact, &items)
    {
        LiveSelection {
            path: DevLoopLivePath::SelfHostOrchestrator,
            rules: items.iter().map(|i| i.rule.clone()).collect(),
            blocking: None,
            blocking_detail: None,
            guest_linkage: Value::Null,
        }
    } else {
        select_live_path(
            &args.scenario,
            &items,
            super::dev_loop_guest_linkage::load_guest_build_graph,
        )
    };
    let mut record = live_selection_json(args, source, &selection);
    if source == "cycle_base_recomputed"
        && let Some(base) = impact["base"].as_str()
        && standalone_base_commit(Path::new("."), base).is_ok()
    {
        record["base_commit"] = json!(base);
    }
    (selection.path, record)
}

/// Reasons that hold whatever target the requirement would get: no path covers
/// its rules or paths, so nothing has to start to know it (#262).
const STRUCTURALLY_UNSUPPORTED: &[&str] = &[
    "LIVE_VERIFICATION_PATH_MISSING",
    "LIVE_STORAGE_KERNEL_ABI_PATH_UNSUPPORTED",
    kernel_abi_runtime::PATH_UNSUPPORTED,
];

/// The selection of one cycle requirement before any target exists. It is a
/// record, never a verdict: a requirement found structurally unsupported is
/// not started, and every other requirement is selected again against its own
/// target. A target-dependent check here reports `LIVE_TARGET_SESSION_MISSING`.
pub(super) fn dev_loop_live_preselection(
    args: &DevLoopArgs,
    git: &Value,
    gates: Option<(&Value, &Path)>,
    merge_generation: Option<&str>,
) -> Value {
    let (path, mut selection) = dev_loop_live_selection_value(args, git, None, gates);
    // Only an absent registration before starting a target is a coverage gap.
    // An unreadable or malformed registration must still reach the real check.
    if let Some(generation) = merge_generation
        && selection["blocking_reason"] == "not_applicable"
        && matches!(
            path,
            DevLoopLivePath::SelfHostImage
                | DevLoopLivePath::SwapSupervisor
                | DevLoopLivePath::SelfHostCompilerRuntime
                | DevLoopLivePath::SelfHostOrchestrator
        )
        && matches!(
            crate::storage::guest_boot_trial::dev_evidence::founder_unregistered(
                generation,
                path == DevLoopLivePath::SwapSupervisor
            ),
            Ok(true)
        )
    {
        selection["founder_unregistered"] = json!(true);
        selection["blocking_reason"] = json!("SELF_HOST_DEV_FOUNDER_NOT_REGISTERED");
    }
    let structural = path == DevLoopLivePath::Missing
        && selection["blocking_reason"]
            .as_str()
            .is_some_and(|reason| STRUCTURALLY_UNSUPPORTED.contains(&reason));
    selection["preselection"] = json!(true);
    selection["target_started"] = json!(false);
    selection["structurally_unsupported"] = json!(structural);
    selection["acceptance_eligible"] = json!(false);
    selection
}

fn live_selection_json(args: &DevLoopArgs, source: &str, selection: &LiveSelection) -> Value {
    let mut value = json!({
        "schema": DEV_LOOP_LIVE_SELECTION_SCHEMA,
        "scenario": args.scenario,
        "path": selection.path.as_str(),
        "impact_source": source,
        "rules": selection.rules,
        "target_lifecycle_rules": TARGET_LIFECYCLE_RULES,
        "package_scoped_live_classes": PACKAGE_SCOPED_LIVE_CLASSES,
        "guest_linkage": selection.guest_linkage,
        "release_proof": false,
        "acceptance_eligible": selection.blocking.is_none(),
        "blocking_reason": selection.blocking.unwrap_or("not_applicable"),
        "failure_detail": selection.blocking_detail,
    });
    if let Some(base) = &args.base_commit {
        value["base_commit"] = json!(base);
    }
    if let Some(scope) = selection.path.guarantee_scope() {
        value["guarantee_scope"] = json!(scope);
    }
    value
}

struct LiveOutcome {
    accepted: bool,
    blocking_reason: String,
    failure_detail: Option<String>,
    evidence: Value,
    restore_anchor: Value,
}

fn failed(
    failure: super::target_artifact_stream_receipt::ReceiptFailure,
    evidence: Value,
) -> LiveOutcome {
    LiveOutcome {
        accepted: false,
        blocking_reason: failure.code,
        failure_detail: failure.detail,
        evidence,
        restore_anchor: Value::Null,
    }
}

fn source_generation() -> String {
    super::target_runtime::current_source_generation().unwrap_or_default()
}

/// A live verification speaks for the current source only when the target
/// image was built from it: an existing `--target` built from another
/// generation is refused instead of restored and audited.
fn target_source_binding(
    target: &Value,
    current: &str,
) -> std::result::Result<(), (String, String)> {
    let built = target
        .get("build_source_generation")
        .and_then(Value::as_str)
        .unwrap_or("");
    // A target whose start was not accepted (failed before or after spawn,
    // for example a refused readiness receipt) cannot be verified; report its
    // own start failure rather than a later symptom.
    if target
        .get("persistent_process_live")
        .and_then(Value::as_bool)
        != Some(true)
    {
        let reason = target
            .get("blocking_reason")
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty() && *reason != "not_applicable")
            .unwrap_or("PERSISTENT_TARGET_START_NOT_ACCEPTED");
        return Err((
            "LIVE_TARGET_START_NOT_ACCEPTED".to_string(),
            reason.to_string(),
        ));
    }
    if current.is_empty() {
        return Err((
            "LIVE_SOURCE_GENERATION_UNAVAILABLE".to_string(),
            format!("built={built}"),
        ));
    }
    if built != current {
        return Err((
            "LIVE_TARGET_SOURCE_GENERATION_MISMATCH".to_string(),
            format!("built={built} current={current}"),
        ));
    }
    Ok(())
}

fn restore_verification(
    target_path: &Path,
    target: &Value,
    seq: u64,
    previous: &str,
) -> std::result::Result<Value, super::target_artifact_stream_receipt::ReceiptFailure> {
    let mut attempt =
        super::target_live_attempt::begin_target_attempt(target_path, target, seq, Some(previous))?;
    let receipt = attempt.run_two_chunk_window()?;
    Ok(json!({
        "attempt": attempt.record,
        "fresh_boot_receipt": receipt,
        "vm_snapshot_restore_verified": true,
    }))
}

fn hello_world_hotload(target_path: &Path, target: &Value, source: &str) -> LiveOutcome {
    use libos_common::hello_hotload as wire;
    let inputs_record = target
        .get("hello_hotload_inputs")
        .cloned()
        .unwrap_or(Value::Null);
    if inputs_record.get("available").and_then(Value::as_bool) != Some(true) {
        return failed(
            super::target_artifact_stream_receipt::ReceiptFailure::code(
                "HELLO_HOTLOAD_TARGET_INPUTS_UNAVAILABLE",
            ),
            json!({"hello_hotload_inputs": inputs_record}),
        );
    }
    let features = inputs_record
        .get("build_features")
        .cloned()
        .unwrap_or(Value::Null);
    let has = |key: &str, feature: &str| {
        features
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| value.split(',').any(|item| item.trim() == feature))
    };
    if !has("DISPLAYOS_FEATURES", "hello-hotload")
        || !has("ORCHESTRATOROS_FEATURES", "hello-hotload")
        || !has("ORCHESTRATOROS_FEATURES", "embed-display-kex")
        || features.get("HELLO_WORLD_FEATURES").and_then(Value::as_str) != Some("")
    {
        return failed(
            super::target_artifact_stream_receipt::ReceiptFailure::code(
                "HELLO_HOTLOAD_FEATURE_COMBINATION_INVALID",
            ),
            json!({"hello_hotload_inputs": inputs_record}),
        );
    }
    let mut attempt =
        match super::target_live_attempt::begin_target_attempt(target_path, target, 1, None) {
            Ok(attempt) => attempt,
            Err(failure) => return failed(failure, json!({"hello_hotload_inputs": inputs_record})),
        };
    let source = source.to_string();
    let capsule_path = inputs_record
        .pointer("/capsule/path")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (inputs, display_digest) =
        match crate::cmd::hello_hotload_workload::native_inputs_with_display(
            Path::new(capsule_path),
            &source,
            &attempt.attempt_id,
        ) {
            Ok(inputs) => inputs,
            Err(error) => {
                return failed(
                    super::target_artifact_stream_receipt::ReceiptFailure::detail(
                        "HELLO_HOTLOAD_INPUTS_INVALID",
                        format!("{error:#}"),
                    ),
                    json!({"attempt": attempt.record}),
                );
            }
        };
    // The capsule, manifest, candidate and baseline must be the ones the
    // target image was built and recorded with.
    let digest_of = |pointer: &str| {
        inputs_record
            .pointer(pointer)
            .and_then(Value::as_str)
            .and_then(|value| value.strip_prefix("sha256:").or(Some(value)))
            .unwrap_or_default()
            .to_string()
    };
    let request = inputs.request;
    let correspondence = json!({
        "capsule": hex::encode(request.capsule) == digest_of("/capsule/sha256"),
        "manifest": hex::encode(request.manifest) == digest_of("/manifest/sha256"),
        "candidate_image": hex::encode(request.candidate_image) == digest_of("/candidate_reference_elf/sha256"),
        "displayos_elf": hex::encode(display_digest) == digest_of("/displayos_elf/sha256"),
        "baseline_image": hex::encode(request.baseline_image) == digest_of("/baseline_kex/verified_image_digest"),
        "source_generation": format!("sha256:{}", hex::encode(request.source)) == source,
        "attempt_nonce": format!("sha256:{}", hex::encode(request.nonce)) == attempt.attempt_id,
    });
    if correspondence
        .as_object()
        .is_some_and(|items| items.values().any(|value| value != &json!(true)))
    {
        return failed(
            super::target_artifact_stream_receipt::ReceiptFailure::code(
                "HELLO_HOTLOAD_INPUT_CORRESPONDENCE_MISMATCH",
            ),
            json!({"attempt": attempt.record, "correspondence": correspondence}),
        );
    }
    let window = match kagiroi_artifact_stream_host::hello_hotload::Window::new(inputs) {
        Ok(window) => window,
        Err(error) => {
            return failed(
                super::target_artifact_stream_receipt::ReceiptFailure::detail(
                    "HELLO_HOTLOAD_WINDOW_INVALID",
                    format!("{error:#}"),
                ),
                json!({"attempt": attempt.record}),
            );
        }
    };
    let operation = match attempt.run_operation_window(window, HELLO_WINDOW_TIMEOUT) {
        Ok(operation) => operation,
        Err(failure) => {
            return failed(
                failure,
                json!({"attempt": attempt.record, "correspondence": correspondence}),
            );
        }
    };
    let audit = match super::target_live_attempt::presentable_surface_audit(&operation.chunk_dir) {
        Ok(audit) => audit,
        Err(failure) => {
            return failed(
                failure,
                json!({"attempt": attempt.record, "window_report": operation.report_path}),
            );
        }
    };
    let guest = operation
        .report
        .get("hello_hotload")
        .cloned()
        .unwrap_or(Value::Null);
    let decode = |text: Option<&str>| text.and_then(|text| hex::decode(text).ok());
    let phases = guest
        .get("phase_wire_hex")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| decode(item.as_str()))
                .filter(|bytes| bytes.len() == std::mem::size_of::<wire::PhaseObserved>())
                .map(|bytes| unsafe {
                    std::ptr::read_unaligned(bytes.as_ptr().cast::<wire::PhaseObserved>())
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let receipt = decode(
        guest
            .get("diagnostics_receipt_wire_hex")
            .and_then(Value::as_str),
    )
    .filter(|bytes| bytes.len() == std::mem::size_of::<wire::DiagnosticsReceipt>())
    .map(|bytes| unsafe {
        std::ptr::read_unaligned(bytes.as_ptr().cast::<wire::DiagnosticsReceipt>())
    });
    let phases_array: Option<[wire::PhaseObserved; 3]> = phases.clone().try_into().ok();
    let image_order_ok = phases.len() == 3
        && phases[0].phase == 1
        && phases[0].active_image_digest.0 == request.baseline_image
        && phases[1].phase == 2
        && phases[1].active_image_digest.0 == request.candidate_image
        && phases[2].phase == 3
        && phases[2].active_image_digest.0 == request.baseline_image
        && phases.iter().all(|phase| phase.valid(&request));
    let receipt_ok = receipt.is_some_and(|receipt| {
        receipt.request_digest == request.digest()
            && receipt.status == 0
            && receipt.consumed_sequence == 1
            && receipt.producer_pid == libos_common::spawn_policy::DIAGNOSTICSOS_PID
            && phases_array
                .as_ref()
                .and_then(|phases| wire::phases_digest(&request, phases))
                == Some(receipt.phases_digest)
    });
    let request_bound = guest.get("request_wire_hex").and_then(Value::as_str)
        == Some(hex::encode(request.encode()).as_str());
    let trip_ok = guest.get("hello_trip_observed").and_then(Value::as_bool) == Some(true)
        && guest.get("command_parsed").and_then(Value::as_bool) == Some(true)
        && guest.get("copied").and_then(Value::as_bool) == Some(true);
    let hello_receipt = json!({
        "schema": HELLO_GUEST_RECEIPT_SCHEMA,
        "target_run_id": attempt.bound_run_id(),
        "attempt_id": attempt.attempt_id,
        "source_generation": source,
        "request_digest": hex::encode(request.digest()),
        "request": {
            "source": hex::encode(request.source), "run": hex::encode(request.run),
            "nonce": hex::encode(request.nonce), "capsule": hex::encode(request.capsule),
            "manifest": hex::encode(request.manifest), "candidate_image": hex::encode(request.candidate_image),
            "baseline_image": hex::encode(request.baseline_image),
        },
        "input_correspondence": correspondence,
        "phases": phases.iter().map(|phase| json!({
            "phase": phase.phase,
            "active_image_digest": hex::encode(phase.active_image_digest.0),
            "pid": phase.execution.pid,
            "exit_status": phase.execution.exit_status,
        })).collect::<Vec<_>>(),
        "hello_image_restore_verified": image_order_ok,
        "diagnostics_receipt": receipt.map(|receipt| json!({
            "producer_pid": receipt.producer_pid, "status": receipt.status,
            "consumed_sequence": receipt.consumed_sequence,
            "phases_digest": hex::encode(receipt.phases_digest),
        })),
        "diagnostics_receipt_chunk": guest.get("diagnostics_receipt_chunk"),
        "window_report": {"path": path_str(&operation.report_path), "sha256": operation.report_sha256},
        "presentable_surface_audit": {"gate": "wayland.presentable_surface.v1", "verdict": audit.get("verdict")},
        "producer": "DiagnosticsOS via DisplayOS KLog2 XChan2 stream",
        "role": "raw_guest_record",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    });
    let _ = write_json(
        &attempt.dir.join("hello-hotload-guest-receipt.json"),
        &hello_receipt,
    );
    if !(image_order_ok && receipt_ok && request_bound && trip_ok) {
        return failed(
            super::target_artifact_stream_receipt::ReceiptFailure::code(
                "HELLO_HOTLOAD_GUEST_RECEIPT_INVALID",
            ),
            json!({"attempt": attempt.record, "hello_guest_receipt": hello_receipt}),
        );
    }
    let restore = match restore_verification(target_path, target, 2, &attempt.attempt_id) {
        Ok(restore) => restore,
        Err(failure) => {
            return failed(
                failure,
                json!({"attempt": attempt.record, "hello_guest_receipt": hello_receipt}),
            );
        }
    };
    LiveOutcome {
        accepted: true,
        blocking_reason: "not_applicable".to_string(),
        failure_detail: None,
        restore_anchor: restore
            .pointer("/attempt/attempt_id")
            .cloned()
            .unwrap_or(Value::Null),
        evidence: json!({
            "operation_attempt": attempt.record,
            "hello_guest_receipt": hello_receipt,
            "restore_verification": restore,
        }),
    }
}

fn displayos_boot(target_path: &Path, target: &Value) -> LiveOutcome {
    use kagiroi_artifact_stream_host::initial_export_stream::{
        InitialExportPresentableSurfaceProbeV1, InitialExportPresentableSurfaceWindowV1,
    };
    let mut attempt =
        match super::target_live_attempt::begin_target_attempt(target_path, target, 1, None) {
            Ok(attempt) => attempt,
            Err(failure) => return failed(failure, Value::Null),
        };
    // The fixed KEX does not load the Linux socket personality. Bind the
    // shared-ring operation before dispatch; keep the same ACK, surface
    // audit and target restore requirements, with no transport fallback.
    let window = InitialExportPresentableSurfaceWindowV1::for_probe(
        InitialExportPresentableSurfaceProbeV1::SharedRingChannel,
    );
    let operation = match attempt.run_operation_window(window, PRESENTABLE_WINDOW_TIMEOUT) {
        Ok(operation) => operation,
        Err(failure) => return failed(failure, json!({"attempt": attempt.record})),
    };
    let audit = match super::target_live_attempt::presentable_surface_audit(&operation.chunk_dir) {
        Ok(audit) => audit,
        Err(failure) => {
            return failed(
                failure,
                json!({"attempt": attempt.record, "window_report": operation.report_path}),
            );
        }
    };
    let surface = json!({
        "attempt_id": attempt.attempt_id,
        "target_run_id": attempt.bound_run_id(),
        "kernel_elf_sha256": target.pointer("/artifact_stream/paused_kernel_load/kernel_elf_sha256"),
        "window_report": {"path": path_str(&operation.report_path), "sha256": operation.report_sha256},
        "presentable_surface_audit": audit,
        "role": "raw_guest_record",
        "acceptance_eligible": false,
        "release_proof": false,
    });
    let restore = match restore_verification(target_path, target, 2, &attempt.attempt_id) {
        Ok(restore) => restore,
        Err(failure) => {
            return failed(
                failure,
                json!({"attempt": attempt.record, "presentable_surface": surface}),
            );
        }
    };
    LiveOutcome {
        accepted: true,
        blocking_reason: "not_applicable".to_string(),
        failure_detail: None,
        restore_anchor: restore
            .pointer("/attempt/attempt_id")
            .cloned()
            .unwrap_or(Value::Null),
        evidence: json!({
            "operation_attempt": attempt.record,
            "presentable_surface": surface,
            "restore_verification": restore,
        }),
    }
}

fn verified_storage_image<'a>(
    target: &'a Value,
    source: &'a str,
) -> std::result::Result<
    crate::cmd::run::InitialExportTargetImage<'a>,
    super::target_artifact_stream_receipt::ReceiptFailure,
> {
    use super::target_artifact_stream_receipt::{
        ReceiptFailure, is_lower_hex_64, target_session_guest_receipt_verified,
    };
    target_source_binding(target, source)
        .map_err(|(code, detail)| ReceiptFailure::detail(&code, detail))?;
    if !target_session_guest_receipt_verified(target) {
        return Err(ReceiptFailure::code(
            "PERSISTENT_TARGET_START_RECEIPT_NOT_VERIFIED",
        ));
    }
    if target["profile"] != "qemu-aarch64-storage" {
        return Err(ReceiptFailure::code("STORAGE_TARGET_PROFILE_MISMATCH"));
    }
    let paused = &target["artifact_stream"]["paused_kernel_load"];
    let (Some(kernel), Some(snapshot)) = (
        paused["kernel_elf_sha256"]
            .as_str()
            .filter(|value| is_lower_hex_64(value)),
        paused["artifact_binding_digest"]
            .as_str()
            .filter(|value| value.strip_prefix("sha256:").is_some_and(is_lower_hex_64)),
    ) else {
        return Err(ReceiptFailure::code("STORAGE_TARGET_IMAGE_BINDING_MISSING"));
    };
    Ok(crate::cmd::run::InitialExportTargetImage {
        source_generation: source,
        kernel_sha256: kernel,
        artifact_snapshot_digest: snapshot,
    })
}

/// Boot the same image on a fresh private disk, save and read it on a
/// second boot, then restore the persistent target and verify its receipt.
fn run_storage_capture<T>(capture: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let _profile = super::target_runtime::scoped_storage_image_environment()?;
    futures::executor::block_on(capture)
}

fn storage_readback(
    args: &DevLoopArgs,
    target_path: &Path,
    target: &Value,
    source: &str,
    service: bool,
) -> LiveOutcome {
    use super::target_artifact_stream_receipt::ReceiptFailure;
    use crate::storage::persist_reboot::{
        STORAGE_PERSIST_REPORT_FILE, StoragePersistArgs, StoragePersistScenario,
        run_storage_persist_owned,
    };
    let image = match verified_storage_image(target, source) {
        Ok(image) => image,
        Err(failure) => return failed(failure, Value::Null),
    };
    let members = if service {
        let raw = target
            .pointer("/artifact_stream/paused_kernel_load/raw_kernel_sha256")
            .and_then(Value::as_str);
        match crate::cmd::build::storage_placements::guest_services(image.kernel_sha256, raw) {
            Ok(proof) => Some(proof),
            Err(error) => {
                return failed(
                    ReceiptFailure::detail("SERVICE_ROOTFS_BINDING_FAILED", format!("{error:#}")),
                    Value::Null,
                );
            }
        }
    } else {
        None
    };
    let dir = args.artifact_dir.join(if service {
        "service-continuity"
    } else {
        "storage-readback"
    });
    let args = StoragePersistArgs {
        arch: crate::env::arch::TargetArch::Aarch64,
        qemu_binary: None,
        release: false,
        no_build: true,
        scenario: if service {
            StoragePersistScenario::ServiceContinuity
        } else {
            StoragePersistScenario::Readback
        },
        artifact_dir: dir.clone(),
        timeout_secs: 120,
    };
    let captured = run_storage_capture(run_storage_persist_owned(args, Some(&image)));
    let report = match captured {
        Ok(report) => report,
        Err(error) => {
            return failed(
                ReceiptFailure::detail("STORAGE_GUEST_READBACK_FAILED", format!("{error:#}")),
                json!({"storage_report": file_digest_evidence(&dir.join(STORAGE_PERSIST_REPORT_FILE))}),
            );
        }
    };
    let receipt = file_digest_evidence(&dir.join(STORAGE_PERSIST_REPORT_FILE));
    let expected_digest = serde_json::to_vec_pretty(&report)
        .map(|bytes| format!("sha256:{}", hex::encode(Sha256::digest(bytes))));
    if !expected_digest.is_ok_and(|digest| receipt["digest"].as_str() == Some(&digest)) {
        return failed(
            ReceiptFailure::code("STORAGE_READBACK_REPORT_CHANGED"),
            receipt,
        );
    }
    let mut outcome = target_lifecycle(target_path, target);
    if let Some(members) = members {
        outcome.evidence["service_image"] = members;
    }
    outcome.evidence["storage_readback"] = json!({
        "storage_run_id": report["run_id"], "source_generation": source,
        "kernel_elf_sha256": image.kernel_sha256, "artifact_snapshot_digest": image.artifact_snapshot_digest,
        "storage_report": receipt,
        "phases": report["phases"], "acceptance_eligible": false, "release_proof": false,
    });
    outcome
}

fn target_lifecycle(target_path: &Path, target: &Value) -> LiveOutcome {
    if !super::target_artifact_stream_receipt::target_session_guest_receipt_verified(target) {
        return failed(
            super::target_artifact_stream_receipt::ReceiptFailure::code(
                "PERSISTENT_TARGET_START_RECEIPT_NOT_VERIFIED",
            ),
            Value::Null,
        );
    }
    let mut attempt =
        match super::target_live_attempt::begin_target_attempt(target_path, target, 1, None) {
            Ok(attempt) => attempt,
            Err(failure) => return failed(failure, Value::Null),
        };
    let receipt = match attempt.run_two_chunk_window() {
        Ok(receipt) => receipt,
        Err(failure) => return failed(failure, json!({"attempt": attempt.record})),
    };
    LiveOutcome {
        accepted: true,
        blocking_reason: "not_applicable".to_string(),
        failure_detail: None,
        restore_anchor: json!(attempt.attempt_id),
        evidence: json!({
            "start_receipt_verified": true,
            "restore_verification": {
                "attempt": attempt.record,
                "fresh_boot_receipt": receipt,
                "vm_snapshot_restore_verified": true,
            },
        }),
    }
}

// The storage target supplies the PCI GPU receipt. Its standard image does
// not embed the pinned hello hotload capsule. Exercise shared IPC on a
// separately owned hello target, retaining both actual restore receipts.
fn hello_target_args(args: &DevLoopArgs, dir: &str) -> DevLoopArgs {
    DevLoopArgs {
        target: None,
        ensure_target: true,
        base_commit: None,
        hotload_service: Some("hello_world".into()),
        scenario: "hotload-hello-world".into(),
        artifact_dir: args.artifact_dir.join(dir),
        ..args.clone()
    }
}

fn compiler_runtime_target_checks(
    args: &DevLoopArgs,
    storage_path: &Path,
    storage: &Value,
    source: &str,
    rules: &[String],
) -> LiveOutcome {
    let primary = target_lifecycle(storage_path, storage);
    if !primary.accepted {
        return primary;
    }
    with_hello_target(
        args,
        "compiler-runtime-hello",
        "COMPILER_RUNTIME",
        storage,
        source,
        rules,
        primary,
    )
}

/// After an accepted check of the storage target (`primary`), build and start
/// a hello target from the same source, run the shared LibOS trip on it, then
/// stop it. The outcome keeps the storage target's restore anchor and both
/// targets' records; failure codes start with `code_prefix`.
fn with_hello_target(
    args: &DevLoopArgs,
    dir: &str,
    code_prefix: &str,
    storage: &Value,
    source: &str,
    rules: &[String],
    primary: LiveOutcome,
) -> LiveOutcome {
    use super::target_artifact_stream_receipt::ReceiptFailure;
    let code = |suffix: &str| format!("{code_prefix}_{suffix}");
    let hello = hello_target_args(args, dir);
    if let Err(error) = fs::create_dir(&hello.artifact_dir) {
        return failed(
            ReceiptFailure::detail(&code("HELLO_DIRECTORY"), error.to_string()),
            primary.evidence,
        );
    }
    let session = hello.artifact_dir.join("target/target-session.json");
    let operation = (|| -> Result<LiveOutcome> {
        let path = ensure_or_read_dev_loop_target(&hello, &git_provenance()?)?
            .with_context(|| code("HELLO_TARGET_MISSING"))?;
        anyhow::ensure!(path == session, code("HELLO_TARGET_PATH"));
        let target = read_target_session(&path);
        target_source_binding(&target, source)
            .map_err(|(code, detail)| anyhow::anyhow!("{code}: {detail}"))?;
        anyhow::ensure!(
            target["run_id"].as_str().is_some_and(|id| !id.is_empty())
                && target["run_id"] != storage["run_id"],
            code("HELLO_SESSION_REUSED")
        );
        let baseline = preflight_baseline_probe_value(Some(&path), &hello.baseline);
        anyhow::ensure!(
            baseline["acceptance_eligible"] == true,
            "{}: {}",
            code("HELLO_BASELINE"),
            baseline["blocking_reason"]
        );
        let mut outcome = shared_libos_runtime(&path, &target, source, rules);
        outcome.evidence["hello_target_run_id"] = target["run_id"].clone();
        outcome.evidence["hello_target_build_source_generation"] =
            target["build_source_generation"].clone();
        outcome.evidence["hello_target_kernel_elf_sha256"] = target
            .pointer("/artifact_stream/paused_kernel_load/kernel_elf_sha256")
            .cloned()
            .unwrap_or(Value::Null);
        Ok(outcome)
    })();
    let mut outcome = operation.unwrap_or_else(|error| {
        failed(
            ReceiptFailure::detail(&code("HELLO_TARGET_FAILED"), format!("{error:#}")),
            json!({}),
        )
    });
    match stop_dev_loop_ensured_target(&hello, Some(&session)) {
        Ok(Some(closeout)) => outcome.evidence["hello_target_closeout"] = closeout,
        Ok(None) if !outcome.accepted => (),
        cleanup => {
            return failed(
                ReceiptFailure::detail(&code("HELLO_CLOSEOUT_MISSING"), format!("{cleanup:?}")),
                json!({"hello_operation":outcome.evidence,"storage_target":primary.evidence}),
            );
        }
    }
    outcome.evidence["storage_target"] = json!({"run_id":storage["run_id"],"verification":primary.evidence,
        "restore_anchor":primary.restore_anchor});
    if outcome.accepted {
        outcome.evidence["hello_restore_anchor"] = outcome.restore_anchor;
        outcome.restore_anchor = primary.restore_anchor;
    }
    outcome
}

/// The shared LibOS runtime: the start receipt the lifecycle path checks,
/// then the hello hotload trip (baseline -> candidate -> restored images, the
/// DiagnosticsOS receipt that crosses the shared DiagnosticsOS -> DisplayOS
/// channel, the presentable-surface audit and a restored fresh attempt). The
/// start receipt and the restored attempt are also the lifecycle conditions of
/// any controller rule that rides along. Acceptance re-reads the structured
/// records those steps produce, so a step that did not run cannot close it.
fn shared_libos_runtime(
    target_path: &Path,
    target: &Value,
    source: &str,
    controller_rules: &[String],
) -> LiveOutcome {
    let scope = json!({
        "guarantee_scope": SHARED_LIBOS_RUNTIME_GUARANTEE_SCOPE,
        "controller_rules": controller_rules,
    });
    if !super::target_artifact_stream_receipt::target_session_guest_receipt_verified(target) {
        return failed(
            super::target_artifact_stream_receipt::ReceiptFailure::code(
                "PERSISTENT_TARGET_START_RECEIPT_NOT_VERIFIED",
            ),
            json!({"start_receipt_verified": false, "shared_libos": scope}),
        );
    }
    let mut outcome = hello_world_hotload(target_path, target, source);
    let mut evidence = match std::mem::take(&mut outcome.evidence) {
        Value::Object(items) => Value::Object(items),
        other => json!({"hello_hotload": other}),
    };
    evidence["start_receipt_verified"] = json!(true);
    evidence["shared_libos"] = scope;
    if outcome.accepted {
        let target_run_id = target
            .get("run_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Err(code) = shared_libos_evidence_complete(&evidence, source, target_run_id) {
            outcome = failed(
                super::target_artifact_stream_receipt::ReceiptFailure::code(code),
                Value::Null,
            );
        }
    }
    outcome.evidence = evidence;
    outcome
}

/// Every record the shared path's steps produce, bound to this source and
/// this target run: the start receipt; the DiagnosticsOS receipt (producer
/// identity, request and phases digests, consumed sequence) with the restored
/// image order; the presentable-surface audit; and the fresh restored attempt
/// after the operation, with its own fresh-boot receipt.
fn shared_libos_evidence_complete(
    evidence: &Value,
    source: &str,
    target_run_id: &str,
) -> std::result::Result<(), &'static str> {
    use super::target_artifact_stream_receipt::is_lower_hex_64;
    let text = |pointer: &str| evidence.pointer(pointer).and_then(Value::as_str);
    let flag = |pointer: &str| evidence.pointer(pointer).and_then(Value::as_bool);
    let number = |pointer: &str| evidence.pointer(pointer).and_then(Value::as_u64);
    if flag("/start_receipt_verified") != Some(true) {
        return Err("SHARED_LIBOS_START_RECEIPT_NOT_VERIFIED");
    }
    if text("/hello_guest_receipt/schema") != Some(HELLO_GUEST_RECEIPT_SCHEMA)
        || !source.starts_with("sha256:")
        || text("/hello_guest_receipt/source_generation") != Some(source)
    {
        return Err("SHARED_LIBOS_GUEST_RECEIPT_SOURCE_UNBOUND");
    }
    let operation_attempt = text("/operation_attempt/attempt_id");
    if target_run_id.is_empty()
        || text("/hello_guest_receipt/target_run_id") != Some(target_run_id)
        || text("/operation_attempt/run_id") != Some(target_run_id)
        || operation_attempt.is_none()
        || text("/hello_guest_receipt/attempt_id") != operation_attempt
        || flag("/hello_guest_receipt/acceptance_eligible") != Some(false)
        || flag("/hello_guest_receipt/release_proof") != Some(false)
    {
        return Err("SHARED_LIBOS_GUEST_RECEIPT_RUN_UNBOUND");
    }
    if number("/hello_guest_receipt/diagnostics_receipt/producer_pid")
        != Some(u64::from(libos_common::spawn_policy::DIAGNOSTICSOS_PID))
        || number("/hello_guest_receipt/diagnostics_receipt/status") != Some(0)
        || number("/hello_guest_receipt/diagnostics_receipt/consumed_sequence") != Some(1)
        || !text("/hello_guest_receipt/diagnostics_receipt/phases_digest")
            .is_some_and(is_lower_hex_64)
        || !text("/hello_guest_receipt/request_digest").is_some_and(is_lower_hex_64)
        || flag("/hello_guest_receipt/hello_image_restore_verified") != Some(true)
    {
        return Err("SHARED_LIBOS_DIAGNOSTICS_RECEIPT_INCOMPLETE");
    }
    if text("/hello_guest_receipt/presentable_surface_audit/gate")
        != Some("wayland.presentable_surface.v1")
        || text("/hello_guest_receipt/presentable_surface_audit/verdict") != Some("pass")
    {
        return Err("SHARED_LIBOS_PRESENTABLE_SURFACE_AUDIT_MISSING");
    }
    let restore_attempt = text("/restore_verification/attempt/attempt_id");
    if flag("/restore_verification/vm_snapshot_restore_verified") != Some(true)
        || text("/restore_verification/attempt/run_id") != Some(target_run_id)
        || text("/restore_verification/attempt/previous_attempt_id") != operation_attempt
        || restore_attempt.is_none()
        || restore_attempt == operation_attempt
        || text("/restore_verification/fresh_boot_receipt/attempt_id") != restore_attempt
    {
        return Err("SHARED_LIBOS_RESTORE_NOT_VERIFIED");
    }
    Ok(())
}

/// Selection and live verification for one dev-loop run. Without a hotload
/// request there is no live verdict; an external guest receipt file is no
/// longer an input (its producer does not exist).
pub(super) fn dev_loop_live_value(
    args: &DevLoopArgs,
    run_id: &str,
    git: &Value,
    target_path: Option<&Path>,
    target: Option<&Value>,
    gates: Option<(&Value, &Path)>,
) -> (Value, Value) {
    let blocked = |reason: &str| {
        let selection = json!({
            "schema": DEV_LOOP_LIVE_SELECTION_SCHEMA,
            "scenario": args.scenario,
            "path": "not_selected",
            "release_proof": false,
            "acceptance_eligible": false,
            "blocking_reason": reason,
        });
        let live = json!({
            "schema": DEV_LOOP_LIVE_VERIFICATION_SCHEMA,
            "run_id": run_id,
            "scenario": args.scenario,
            "path": "not_selected",
            "verification_scope": "local_development_fast_path",
            "evidence_authority": "local_verification_only",
            "raw_evidence_acceptance_eligible": false,
            "strict_acceptance": false,
            "release_proof": false,
            "hotload_is_release_proof": false,
            "diagnostic_only_exclusions": ["screenshots", "serial logs", "serial grep", "host stdout", "Codex self-report", "mailbox host echo"],
            "rollback_or_restore_anchor": Value::Null,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": reason,
        });
        (selection, live)
    };
    if !dev_loop_hotload_enabled(args) {
        return blocked("LIVE_VERIFICATION_NOT_REQUESTED");
    }
    let (path, selection) = dev_loop_live_selection_value(args, git, target, gates);
    let live = run_dev_loop_live_verification(args, run_id, target_path, target, path, &selection);
    (selection, live)
}

pub(super) fn run_dev_loop_live_verification(
    args: &DevLoopArgs,
    run_id: &str,
    target_path: Option<&Path>,
    target: Option<&Value>,
    path: DevLoopLivePath,
    selection: &Value,
) -> Value {
    live_verification_value(
        args,
        run_id,
        target_path,
        target,
        path,
        selection,
        &source_generation(),
    )
}

fn live_verification_value(
    args: &DevLoopArgs,
    run_id: &str,
    target_path: Option<&Path>,
    target: Option<&Value>,
    path: DevLoopLivePath,
    selection: &Value,
    current_generation: &str,
) -> Value {
    let binding = target
        .map(|target| target_source_binding(target, current_generation))
        .unwrap_or(Ok(()));
    let outcome = match (path, target_path, target) {
        (DevLoopLivePath::OrchestratorArchiveExec, _, _) => {
            archive_exec::verify_orchestrator(current_generation, selection)
        }
        (DevLoopLivePath::Missing, _, _) => LiveOutcome {
            accepted: false,
            blocking_reason: selection
                .get("blocking_reason")
                .and_then(Value::as_str)
                .unwrap_or("LIVE_VERIFICATION_PATH_MISSING")
                .to_string(),
            failure_detail: selection
                .get("failure_detail")
                .and_then(Value::as_str)
                .map(str::to_string),
            evidence: Value::Null,
            restore_anchor: Value::Null,
        },
        (_, Some(_), Some(_)) if binding.is_err() => {
            let (blocking_reason, detail) = binding.clone().err().unwrap_or_default();
            LiveOutcome {
                accepted: false,
                blocking_reason,
                failure_detail: Some(detail),
                evidence: Value::Null,
                restore_anchor: Value::Null,
            }
        }
        (_, Some(target_path), Some(target)) => match path {
            DevLoopLivePath::SelfHostImage
            | DevLoopLivePath::SwapSupervisor
            | DevLoopLivePath::SelfHostCompilerRuntime
            | DevLoopLivePath::SelfHostOrchestrator => {
                use crate::storage::guest_boot_trial::dev_evidence::{self, ImageCheck};
                let check = match path {
                    DevLoopLivePath::SwapSupervisor => ImageCheck::SwapSupervisor,
                    DevLoopLivePath::SelfHostCompilerRuntime => ImageCheck::CompilerRuntime {
                        clone_observation: selection["guest_linkage"]["compiler_clone_observation"]
                            == true,
                    },
                    DevLoopLivePath::SelfHostOrchestrator => ImageCheck::EmbeddedServices {
                        shared: selection["guest_linkage"]["orchestrator_build_revision"].as_u64()
                            == Some(2),
                    },
                    _ => ImageCheck::Boot,
                };
                let witness = run_storage_capture(dev_evidence::verify(
                    current_generation,
                    &args.artifact_dir.join("self-host-image-trial"),
                    check,
                ));
                match witness {
                    Ok(trial) => {
                        let mut outcome = match check {
                            ImageCheck::CompilerRuntime { .. } => {
                                storage_root_graphics::with_root_graphics(
                                    args,
                                    target,
                                    current_generation,
                                    || {
                                        compiler_runtime_target_checks(
                                            args,
                                            target_path,
                                            target,
                                            current_generation,
                                            &self_host_runtime::controller_rules(selection),
                                        )
                                    },
                                )
                            }
                            ImageCheck::EmbeddedServices { .. } => orchestrator_storage::verify(
                                args,
                                target_path,
                                target,
                                current_generation,
                            ),
                            ImageCheck::Boot | ImageCheck::SwapSupervisor => {
                                target_lifecycle(target_path, target)
                            }
                        };
                        outcome.evidence["self_host_image_trial"] = trial;
                        outcome
                    }
                    Err(error) => failed(
                        super::target_artifact_stream_receipt::ReceiptFailure::detail(
                            "SELF_HOST_IMAGE_TRIAL_UNVERIFIED",
                            format!("{error:#}"),
                        ),
                        Value::Null,
                    ),
                }
            }
            DevLoopLivePath::HelloWorldHotload => {
                hello_world_hotload(target_path, target, current_generation)
            }
            DevLoopLivePath::DisplayosBoot => displayos_boot(target_path, target),
            DevLoopLivePath::BrowserProcIpc => browser_proc_ipc::verify(args, current_generation),
            DevLoopLivePath::DawnTiming => dawn_timing::verify(target_path, target),
            DevLoopLivePath::DawnShared => {
                dawn_shared::verify(target_path, target, current_generation, selection)
            }
            DevLoopLivePath::StorageReadback
            | DevLoopLivePath::StorageKernelAbi
            | DevLoopLivePath::ServiceContinuity => storage_readback(
                args,
                target_path,
                target,
                current_generation,
                path == DevLoopLivePath::ServiceContinuity,
            ),
            DevLoopLivePath::ShelfInstall => shelf_install::verify(
                target_path,
                target,
                current_generation,
                &selection["guest_linkage"]["base"],
            ),
            DevLoopLivePath::FutexWorkspace => futex_workspace::verify(
                target_path,
                target,
                current_generation,
                &selection["guest_linkage"]["base"],
            ),
            DevLoopLivePath::NativeProcIpc => {
                native_proc_ipc::verify(args, target_path, target, current_generation)
            }
            DevLoopLivePath::OrchestratorStorage => {
                if let Some(base) = selection["guest_linkage"]["linked_boot_slots_base"].as_str() {
                    orchestrator_storage::verify_linked_boot_slots(
                        args,
                        target_path,
                        target,
                        current_generation,
                        base,
                    )
                } else {
                    orchestrator_storage::verify(args, target_path, target, current_generation)
                }
            }
            DevLoopLivePath::RootGraphics => {
                storage_root_graphics::with_root_graphics(args, target, current_generation, || {
                    target_lifecycle(target_path, target)
                })
            }
            DevLoopLivePath::DisplayosRootGraphics => {
                storage_root_graphics::with_root_graphics(args, target, current_generation, || {
                    displayos_boot(target_path, target)
                })
            }
            DevLoopLivePath::OrchestratorStorageRootGraphics => {
                storage_root_graphics::with_root_graphics(args, target, current_generation, || {
                    orchestrator_storage::verify(args, target_path, target, current_generation)
                })
            }
            DevLoopLivePath::StorageKernelAbiRootGraphics => {
                storage_root_graphics::with_root_graphics(args, target, current_generation, || {
                    storage_readback(args, target_path, target, current_generation, false)
                })
            }
            DevLoopLivePath::KernelAbiRuntime => {
                kernel_abi_runtime::verify(args, target_path, target, current_generation, selection)
            }
            DevLoopLivePath::TargetLifecycle => target_lifecycle(target_path, target),
            DevLoopLivePath::SharedLibosRuntime => {
                let controller_rules = selection
                    .get("rules")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|rule| TARGET_LIFECYCLE_RULES.contains(rule))
                    .map(str::to_string)
                    .collect::<Vec<_>>();
                shared_libos_runtime(target_path, target, current_generation, &controller_rules)
            }
            DevLoopLivePath::Missing | DevLoopLivePath::OrchestratorArchiveExec => {
                unreachable!("handled above")
            }
        },
        _ => LiveOutcome {
            accepted: false,
            blocking_reason: "LIVE_TARGET_SESSION_MISSING".to_string(),
            failure_detail: None,
            evidence: Value::Null,
            restore_anchor: Value::Null,
        },
    };
    let mut value = json!({
        "schema": DEV_LOOP_LIVE_VERIFICATION_SCHEMA,
        "run_id": run_id,
        "scenario": args.scenario,
        "path": path.as_str(),
        "selection": selection,
        "target_session": target_path.map(path_str),
        "target_run_id": target.and_then(|target| target.get("run_id")).cloned().unwrap_or(Value::Null),
        "source_generation": current_generation,
        "target_build_source_generation": target
            .and_then(|target| target.get("build_source_generation"))
            .cloned()
            .unwrap_or(Value::Null),
        "evidence": outcome.evidence,
        "verification_scope": path.verification_scope(),
        "evidence_authority": "local_verification_only",
        "raw_evidence_acceptance_eligible": false,
        "strict_acceptance": false,
        "release_proof": false,
        "hotload_is_release_proof": false,
        "diagnostic_only_exclusions": [
            "screenshots",
            "serial logs",
            "serial grep",
            "host stdout",
            "Codex self-report",
            "mailbox host echo"
        ],
        "rollback_or_restore_anchor": outcome.restore_anchor,
        "acceptance_eligible": outcome.accepted,
        "role": if outcome.accepted { "local_development_verification" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": outcome.blocking_reason,
        "failure_detail": outcome.failure_detail,
    });
    if let Some(scope) = path.guarantee_scope() {
        value["guarantee_scope"] = json!(scope);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::super::dev_loop_guest_linkage::DepInfoScan;
    use super::*;
    use std::collections::BTreeMap;

    const GENERATION: &str =
        "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    // Recheck the Cargo -> capture boundary with an existing verified image.
    // This boots the supplied image twice and never registers it for a new source.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    #[ignore = "requires a verified S3 Task, its build directory, a fresh output and the guest slot"]
    fn cargo_storage_capture_boots_a_supplied_guest_image() {
        let checkout = crate::env::env_utils::try_workspace_root().unwrap();
        if std::env::current_dir().unwrap() != checkout {
            // Cargo starts unit tests in the member directory. Run just this
            // test in the CLI's working directory, without changing another test's cwd.
            let status = Command::new(std::env::current_exe().unwrap())
                .current_dir(checkout)
                .args([
                    "--ignored",
                    "cargo_storage_capture_boots_a_supplied_guest_image",
                ])
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let _environment = crate::env::mutation::TestEnvLock::new().lock().unwrap();
        let path = |key| PathBuf::from(std::env::var_os(key).expect(key));
        let loader = std::env::var_os("DYLD_FALLBACK_LIBRARY_PATH").expect("run through Cargo");
        assert!(super::super::target_runtime::cargo_gave_this_dyld_fallback_path(&loader));
        let task = path("KAGIROI_SELF_HOST_TRIAL_TASK");
        let build = path("KAGIROI_SELF_HOST_TRIAL_BUILD");
        let output = path("KAGIROI_SELF_HOST_TRIAL_OUTPUT");
        run_storage_capture(crate::storage::guest_boot_trial::run(
            &task,
            &build,
            &output,
            false,
            crate::env::arch::TargetArch::Aarch64,
            None,
        ))
        .expect("independent storage readback");
        assert_eq!(std::env::var_os("DYLD_FALLBACK_LIBRARY_PATH"), Some(loader));
    }

    /// A guest service `svc` links `libos_common`; `browseros` is linked by
    /// no guest root.
    fn fixture_graph() -> std::result::Result<GuestBuildGraph, LinkageError> {
        let package = |id: &str, dir: &str| json!({"id": id, "name": id, "source": null, "manifest_path": format!("/ws/{dir}/Cargo.toml"), "targets": [{"name": id, "kind": ["bin"]}]});
        let metadata = json!({
            "workspace_root": "/ws",
            "packages": [
                package("svc", "libraryOS/svc"),
                package("libos_common", "libraryOS/common"),
                package("browseros", "libraryOS/browseros"),
            ],
            "resolve": {"nodes": [
                {"id": "svc", "deps": [{"pkg": "libos_common", "dep_kinds": [{"kind": null}]}]},
                {"id": "libos_common", "deps": []},
                {"id": "browseros", "deps": [{"pkg": "libos_common", "dep_kinds": [{"kind": null}]}]},
            ]},
        });
        let scan = DepInfoScan {
            artifacts: BTreeMap::from([(
                "aarch64-unknown-none/dev/svc".to_string(),
                BTreeSet::from(["libraryOS/svc/src/main.rs".to_string()]),
            )]),
            ..DepInfoScan::default()
        };
        GuestBuildGraph::from_metadata(&metadata, &["svc"], scan, json!({"fixture": true}))
    }

    fn item(rule: &str, class: &str, path: &str) -> LiveItem {
        LiveItem {
            rule: rule.to_string(),
            class: class.to_string(),
            path: path.to_string(),
        }
    }

    fn unlinked_item() -> LiveItem {
        item(
            "libraryos-broad",
            "libos-runtime",
            "libraryOS/browseros/src/workstation_base.rs",
        )
    }

    fn guest_item() -> LiveItem {
        item(
            "libraryos-broad",
            "libos-runtime",
            "libraryOS/svc/src/main.rs",
        )
    }

    fn controller_item() -> LiveItem {
        item(
            "autogenesis-dev-loop-controller",
            "autogenesis-live-controller",
            "xtask/src/cmd/autogenesis/dev_loop/run.rs",
        )
    }

    fn unused_graph() -> std::result::Result<GuestBuildGraph, LinkageError> {
        panic!("the guest build graph is only loaded for package-scoped rules")
    }

    const SCENARIO: &str = "frontier-plus-domain-check";

    fn test_args() -> DevLoopArgs {
        DevLoopArgs {
            base_commit: None,
            target: None,
            ensure_target: false,
            baseline: "dawn-ready".to_string(),
            scenario: SCENARIO.to_string(),
            artifact_dir: PathBuf::from("out/test/live-paths"),
            hotload: "changed".to_string(),
            hotload_service: None,
            hotload_require_guest_receipt: true,
            strict: false,
        }
    }

    fn selection_value(items: &[LiveItem]) -> (DevLoopLivePath, Value) {
        let selection = select_live_path(SCENARIO, items, fixture_graph);
        (
            selection.path,
            live_selection_json(&test_args(), "test", &selection),
        )
    }

    /// A package-scoped change is never closed on the derivation alone:
    /// whether the graph links it into a guest or not, the selection stays
    /// typed blocked and carries the derivation.
    #[test]
    fn package_scoped_rules_stay_blocked_with_the_derivation_recorded() {
        for items in [
            vec![unlinked_item()],
            vec![guest_item()],
            vec![guest_item(), unlinked_item()],
            vec![unlinked_item(), controller_item()],
            vec![guest_item(), controller_item()],
        ] {
            let (path, selection) = selection_value(&items);
            assert_eq!(path, DevLoopLivePath::Missing);
            assert_eq!(
                selection["blocking_reason"],
                "LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING"
            );
            assert_eq!(selection["acceptance_eligible"], false);
            assert_eq!(
                selection["guest_linkage"]["schema"],
                super::super::dev_loop_guest_linkage::GUEST_LINKAGE_SCHEMA
            );
            assert_eq!(selection["guest_linkage"]["consumer_set_complete"], false);
            let value = live_verification_value(
                &test_args(),
                "run",
                None,
                None,
                path,
                &selection,
                GENERATION,
            );
            assert_eq!(value["acceptance_eligible"], false);
            assert_eq!(
                value["blocking_reason"],
                "LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING"
            );
        }
        // What the graph did find is recorded, not concluded.
        let (_, selection) = selection_value(&[guest_item()]);
        assert_eq!(
            selection["guest_linkage"]["guest_binaries_known_to_link_change"],
            json!(["svc"])
        );
        let (_, selection) = selection_value(&[unlinked_item()]);
        assert_eq!(
            selection["guest_linkage"]["guest_binaries_known_to_link_change"],
            json!([])
        );
    }

    #[test]
    fn unscoped_rules_empty_selections_and_unresolved_graphs_stay_blocked() {
        // A rule outside the package-scoped classes blocks without the graph.
        let selection = select_live_path(
            SCENARIO,
            &[
                unlinked_item(),
                item("kernel-source", "kernel-abi-runtime", "kernel/src/lib.rs"),
            ],
            unused_graph,
        );
        assert_eq!(selection.path, DevLoopLivePath::Missing);
        assert_eq!(selection.blocking, Some("LIVE_VERIFICATION_PATH_MISSING"));
        let selection = select_live_path(SCENARIO, &[], unused_graph);
        assert_eq!(selection.path, DevLoopLivePath::Missing);
        assert_eq!(selection.blocking, Some("LIVE_VERIFICATION_PATH_MISSING"));
        let selection = select_live_path(SCENARIO, &[unlinked_item()], || {
            Err(LinkageError {
                code: "LIVE_GUEST_LINKAGE_METADATA_UNAVAILABLE",
                detail: "offline".to_string(),
            })
        });
        assert_eq!(selection.path, DevLoopLivePath::Missing);
        assert_eq!(
            selection.blocking,
            Some("LIVE_GUEST_LINKAGE_METADATA_UNAVAILABLE")
        );
        let selection = select_live_path(
            SCENARIO,
            &[item(
                "libraryos-broad",
                "libos-runtime",
                "libraryOS/README.md",
            )],
            fixture_graph,
        );
        assert_eq!(selection.path, DevLoopLivePath::Missing);
        assert_eq!(
            selection.blocking,
            Some("LIVE_GUEST_LINKAGE_PATH_UNATTRIBUTED")
        );
        let value = live_verification_value(
            &test_args(),
            "run",
            None,
            None,
            selection.path,
            &live_selection_json(&test_args(), "test", &selection),
            GENERATION,
        );
        assert_eq!(value["acceptance_eligible"], false);
        assert_eq!(
            value["blocking_reason"],
            "LIVE_GUEST_LINKAGE_PATH_UNATTRIBUTED"
        );
    }

    #[test]
    fn live_verification_requires_the_target_built_from_the_current_source() {
        let current = format!("sha256:{}", "c".repeat(64));
        let other = format!("sha256:{}", "d".repeat(64));
        let live = |generation: &str| json!({"persistent_process_live": true, "build_source_generation": generation});
        assert!(target_source_binding(&live(&current), &current).is_ok());
        let (reason, _) = target_source_binding(&live(&other), &current)
            .expect_err("another generation is refused");
        assert_eq!(reason, "LIVE_TARGET_SOURCE_GENERATION_MISMATCH");
        let (reason, _) =
            target_source_binding(&json!({"persistent_process_live": true}), &current)
                .expect_err("an unbound target is refused");
        assert_eq!(reason, "LIVE_TARGET_SOURCE_GENERATION_MISMATCH");
        let (reason, detail) = target_source_binding(
            &json!({"persistent_process_live": false, "blocking_reason": "PERSISTENT_TARGET_START_FAILED"}),
            &current,
        )
        .expect_err("a failed start is reported as such");
        assert_eq!(reason, "LIVE_TARGET_START_NOT_ACCEPTED");
        assert_eq!(detail, "PERSISTENT_TARGET_START_FAILED");
        let (reason, _) = target_source_binding(&live(&current), "")
            .expect_err("an unknown current generation is refused");
        assert_eq!(reason, "LIVE_SOURCE_GENERATION_UNAVAILABLE");
        // A readiness refusal keeps its PID and build generation; it is still
        // reported as the start failure it is.
        let (reason, detail) = target_source_binding(
            &json!({
                "persistent_process_live": false,
                "build_source_generation": current,
                "blocking_reason": "PERSISTENT_TARGET_ARTIFACT_STREAM_GUEST_RECEIPT_MISSING",
            }),
            &current,
        )
        .expect_err("a refused readiness is a start failure");
        assert_eq!(reason, "LIVE_TARGET_START_NOT_ACCEPTED");
        assert_eq!(
            detail,
            "PERSISTENT_TARGET_ARTIFACT_STREAM_GUEST_RECEIPT_MISSING"
        );
    }

    #[test]
    fn explicit_service_must_cover_every_live_relevant_change() {
        let (path, _, blocking) = explicit_service_selection("hello_world", rules(&[]));
        assert_eq!(path, DevLoopLivePath::HelloWorldHotload);
        assert_eq!(blocking, None);
        let (path, _, blocking) =
            explicit_service_selection("hello_world", rules(&["hello-world"]));
        assert_eq!(path, DevLoopLivePath::HelloWorldHotload);
        assert_eq!(blocking, None);
        let (path, changed, blocking) =
            explicit_service_selection("hello_world", rules(&["hello-world", "kernel"]));
        assert_eq!(path, DevLoopLivePath::Missing);
        assert_eq!(blocking, Some("LIVE_EXPLICIT_SERVICE_IMPACT_MISMATCH"));
        assert!(changed.contains("kernel"));
        let (path, _, blocking) = explicit_service_selection("displayos", rules(&["hello-world"]));
        assert_eq!(path, DevLoopLivePath::Missing);
        assert_eq!(blocking, Some("LIVE_EXPLICIT_SERVICE_IMPACT_MISMATCH"));
        let (path, _, blocking) = explicit_service_selection("networkos", rules(&[]));
        assert_eq!(path, DevLoopLivePath::Missing);
        assert_eq!(blocking, None);
    }

    fn rules(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn live_path_follows_impact_rules_and_blocks_unknown_targets() {
        assert_eq!(
            classify_rules("hotload-hello-world", &rules(&["hello-world"])),
            DevLoopLivePath::HelloWorldHotload
        );
        assert_eq!(
            classify_rules("hotload-displayos-dawn", &rules(&["displayos"])),
            DevLoopLivePath::DisplayosBoot
        );
        assert_eq!(
            classify_rules(
                "frontier-plus-domain-check",
                &rules(&[
                    "autogenesis-live-controller",
                    "autogenesis-dev-loop-controller"
                ])
            ),
            DevLoopLivePath::TargetLifecycle
        );
        assert_eq!(
            classify_rules("qmp-backend-tests", &rules(&["qmp-transport-tree"])),
            DevLoopLivePath::TargetLifecycle
        );
        // A controller change mixed with an unverified domain never closes on the lifecycle alone.
        assert_eq!(
            classify_rules(
                "frontier-plus-domain-check",
                &rules(&["autogenesis-live-controller", "kernel-source"])
            ),
            DevLoopLivePath::Missing
        );
        assert_eq!(
            classify_rules("storage-write-check", &rules(&["storageos"])),
            DevLoopLivePath::StorageReadback
        );
        assert_eq!(
            classify_rules("storage-write-check", &rules(&["storageos", "abi"])),
            DevLoopLivePath::Missing
        );
        for (scenario, rule) in [
            ("storage-write-check", "libos-common"),
            ("hotload-orchestratoros", "orchestratoros"),
            ("xchan2-artifact-stream", "networkos"),
            ("frontier-plus-domain-check", "abi"),
            ("frontier-plus-domain-check", "apps-broad"),
            ("hotload-hello-world", "displayos"),
        ] {
            assert_eq!(
                classify_rules(scenario, &rules(&[rule])),
                DevLoopLivePath::Missing,
                "{scenario}/{rule}"
            );
        }
        assert_eq!(
            classify_rules("hotload-hello-world", &BTreeSet::new()),
            DevLoopLivePath::Missing
        );
    }

    /// #262: a requirement without a live path names what is uncovered, and a
    /// preselection treats only those no-path reasons as final.
    #[test]
    fn missing_paths_name_the_uncovered_rules_and_only_they_skip_a_target() {
        let orchestrator = item(
            "orchestratoros",
            "orchestratoros",
            "libraryOS/orchestratoros/src/spawn_server.rs",
        );
        let selection = select_live_path("hotload-orchestratoros", &[orchestrator], unused_graph);
        assert_eq!(selection.path, DevLoopLivePath::Missing);
        assert_eq!(selection.blocking, Some("LIVE_VERIFICATION_PATH_MISSING"));
        assert_eq!(
            selection.blocking_detail.as_deref(),
            Some("no live path for rules orchestratoros in scenario hotload-orchestratoros")
        );
        let provider = item(
            "dawn-tools-dawn-provider",
            "qmp-transport",
            "scripts/kagiroi_dawn_provider.py",
        );
        let qmp = item(
            "qmp-transport-file",
            "qmp-transport",
            "xtask/src/qemu/qmp.rs",
        );
        let selection = select_live_path("qmp-backend-tests", &[provider, qmp], unused_graph);
        assert_eq!(selection.blocking, Some("LIVE_VERIFICATION_PATH_MISSING"));
        assert_eq!(
            selection.blocking_detail.as_deref(),
            Some("dawn-tools-dawn-provider:scripts/kagiroi_dawn_provider.py")
        );
        for reason in STRUCTURALLY_UNSUPPORTED {
            assert!(reason.ends_with("_MISSING") || reason.ends_with("_UNSUPPORTED"));
        }
        // Reasons that depend on a target, a gate or a graph never skip one.
        for reason in [
            "LIVE_TARGET_SESSION_MISSING",
            "LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING",
            "LIVE_KERNEL_ABI_GATE_RECEIPT_MISSING",
            "LIVE_IMPACT_BINDING_MISMATCH",
        ] {
            assert!(!STRUCTURALLY_UNSUPPORTED.contains(&reason), "{reason}");
        }
    }

    fn shared_libos_args() -> DevLoopArgs {
        DevLoopArgs {
            base_commit: None,
            target: None,
            ensure_target: true,
            baseline: "dawn-ready".to_string(),
            scenario: SHARED_LIBOS_RUNTIME_SCENARIO.to_string(),
            artifact_dir: PathBuf::from("out/test/live-paths-shared-libos"),
            hotload: "changed".to_string(),
            hotload_service: None,
            hotload_require_guest_receipt: true,
            strict: false,
        }
    }

    #[test]
    fn shared_libos_runtime_refuses_a_target_not_built_from_the_current_source() {
        let args = shared_libos_args();
        let selection = live_selection_json(
            &args,
            "cycle_base_recomputed",
            &LiveSelection {
                path: DevLoopLivePath::SharedLibosRuntime,
                rules: rules(&["libos-common"]),
                blocking: None,
                blocking_detail: None,
                guest_linkage: Value::Null,
            },
        );
        assert_eq!(
            selection["guarantee_scope"],
            SHARED_LIBOS_RUNTIME_GUARANTEE_SCOPE
        );
        let path = Path::new("out/test/live-paths-shared-libos/target-session.json");
        let mut target =
            super::super::target_artifact_stream_receipt::tests::ready_session_fixture();
        target["build_source_generation"] = json!(format!("sha256:{}", "d".repeat(64)));
        let value = run_dev_loop_live_verification(
            &args,
            "run",
            Some(path),
            Some(&target),
            DevLoopLivePath::SharedLibosRuntime,
            &selection,
        );
        assert_eq!(value["path"], "shared_libos_runtime");
        assert_eq!(value["acceptance_eligible"], false);
        assert!(
            matches!(
                value["blocking_reason"].as_str(),
                Some(
                    "LIVE_TARGET_SOURCE_GENERATION_MISMATCH" | "LIVE_SOURCE_GENERATION_UNAVAILABLE"
                )
            ),
            "{value}"
        );
        assert_eq!(value["evidence"], Value::Null, "nothing ran: {value}");
        assert_eq!(
            value["guarantee_scope"],
            SHARED_LIBOS_RUNTIME_GUARANTEE_SCOPE
        );
        assert_eq!(value["release_proof"], false);
        target["persistent_process_live"] = json!(false);
        target["blocking_reason"] = json!("PERSISTENT_TARGET_START_FAILED");
        let value = run_dev_loop_live_verification(
            &args,
            "run",
            Some(path),
            Some(&target),
            DevLoopLivePath::SharedLibosRuntime,
            &selection,
        );
        assert_eq!(value["blocking_reason"], "LIVE_TARGET_START_NOT_ACCEPTED");
        assert_eq!(value["evidence"], Value::Null);
    }

    #[test]
    fn shared_libos_runtime_checks_the_start_receipt_then_enters_the_hello_trip() {
        let path = Path::new("out/test/live-paths-shared-libos/target-session.json");
        let controllers = vec!["autogenesis-dev-loop-controller".to_string()];
        let source = format!("sha256:{}", "c".repeat(64));
        let ready = super::super::target_artifact_stream_receipt::tests::ready_session_fixture();

        // No verified start receipt: refused before any attempt.
        let mut unverified = ready.clone();
        unverified["artifact_stream"]["guest_receipt_verified"] = json!(false);
        let outcome = shared_libos_runtime(path, &unverified, &source, &controllers);
        assert!(!outcome.accepted);
        assert_eq!(
            outcome.blocking_reason,
            "PERSISTENT_TARGET_START_RECEIPT_NOT_VERIFIED"
        );
        assert_eq!(outcome.evidence["start_receipt_verified"], false);
        assert_eq!(outcome.evidence.get("operation_attempt"), None);

        // A verified start receipt leads into the hello trip's own checks.
        let outcome = shared_libos_runtime(path, &ready, &source, &controllers);
        assert_eq!(
            outcome.blocking_reason,
            "HELLO_HOTLOAD_TARGET_INPUTS_UNAVAILABLE"
        );
        assert_eq!(outcome.evidence["start_receipt_verified"], true);
        assert_eq!(
            outcome.evidence["shared_libos"]["guarantee_scope"],
            SHARED_LIBOS_RUNTIME_GUARANTEE_SCOPE
        );
        assert_eq!(
            outcome.evidence["shared_libos"]["controller_rules"],
            json!(controllers)
        );
        let mut with_inputs = ready.clone();
        with_inputs["hello_hotload_inputs"] = json!({
            "available": true,
            "build_features": {
                "DISPLAYOS_FEATURES": "",
                "ORCHESTRATOROS_FEATURES": "embed-display-kex,hello-hotload",
                "HELLO_WORLD_FEATURES": "",
            },
        });
        let outcome = shared_libos_runtime(path, &with_inputs, &source, &controllers);
        assert_eq!(
            outcome.blocking_reason,
            "HELLO_HOTLOAD_FEATURE_COMBINATION_INVALID"
        );
        with_inputs["hello_hotload_inputs"]["build_features"]["DISPLAYOS_FEATURES"] =
            json!("hello-hotload");
        // The fixture has no baseline: the trip stops at its own attempt start.
        let outcome = shared_libos_runtime(path, &with_inputs, &source, &controllers);
        assert!(!outcome.accepted);
        assert!(
            outcome.blocking_reason.starts_with("TARGET_ATTEMPT_"),
            "{}",
            outcome.blocking_reason
        );
        assert_eq!(outcome.restore_anchor, Value::Null);
    }

    fn complete_shared_libos_evidence(source: &str, run: &str) -> Value {
        let operation = format!("sha256:{}", "a".repeat(64));
        let restore = format!("sha256:{}", "b".repeat(64));
        json!({
            "start_receipt_verified": true,
            "operation_attempt": {"run_id": run, "attempt_id": operation, "previous_attempt_id": null},
            "hello_guest_receipt": {
                "schema": HELLO_GUEST_RECEIPT_SCHEMA,
                "target_run_id": run,
                "attempt_id": operation,
                "source_generation": source,
                "request_digest": "1".repeat(64),
                "hello_image_restore_verified": true,
                "diagnostics_receipt": {
                    "producer_pid": libos_common::spawn_policy::DIAGNOSTICSOS_PID,
                    "status": 0,
                    "consumed_sequence": 1,
                    "phases_digest": "2".repeat(64),
                },
                "presentable_surface_audit": {"gate": "wayland.presentable_surface.v1", "verdict": "pass"},
                "role": "raw_guest_record",
                "acceptance_eligible": false,
                "release_proof": false,
            },
            "restore_verification": {
                "attempt": {"run_id": run, "attempt_id": restore, "previous_attempt_id": operation},
                "fresh_boot_receipt": {"attempt_id": restore, "run_id": run},
                "vm_snapshot_restore_verified": true,
            },
        })
    }

    #[test]
    fn shared_libos_acceptance_requires_every_guest_record() {
        let source = format!("sha256:{}", "c".repeat(64));
        let run = "autogenesis-target-fixture";
        let complete = complete_shared_libos_evidence(&source, run);
        assert_eq!(
            shared_libos_evidence_complete(&complete, &source, run),
            Ok(())
        );
        let cases: &[(&str, Value, &str)] = &[
            (
                "/start_receipt_verified",
                json!(false),
                "SHARED_LIBOS_START_RECEIPT_NOT_VERIFIED",
            ),
            (
                "/hello_guest_receipt/source_generation",
                json!(format!("sha256:{}", "e".repeat(64))),
                "SHARED_LIBOS_GUEST_RECEIPT_SOURCE_UNBOUND",
            ),
            (
                "/hello_guest_receipt/schema",
                json!("other"),
                "SHARED_LIBOS_GUEST_RECEIPT_SOURCE_UNBOUND",
            ),
            (
                "/hello_guest_receipt/target_run_id",
                json!("another-run"),
                "SHARED_LIBOS_GUEST_RECEIPT_RUN_UNBOUND",
            ),
            (
                "/operation_attempt/run_id",
                json!("another-run"),
                "SHARED_LIBOS_GUEST_RECEIPT_RUN_UNBOUND",
            ),
            (
                "/hello_guest_receipt/attempt_id",
                json!(format!("sha256:{}", "f".repeat(64))),
                "SHARED_LIBOS_GUEST_RECEIPT_RUN_UNBOUND",
            ),
            (
                "/hello_guest_receipt/acceptance_eligible",
                json!(true),
                "SHARED_LIBOS_GUEST_RECEIPT_RUN_UNBOUND",
            ),
            (
                "/hello_guest_receipt/diagnostics_receipt/producer_pid",
                json!(2),
                "SHARED_LIBOS_DIAGNOSTICS_RECEIPT_INCOMPLETE",
            ),
            (
                "/hello_guest_receipt/diagnostics_receipt/status",
                json!(1),
                "SHARED_LIBOS_DIAGNOSTICS_RECEIPT_INCOMPLETE",
            ),
            (
                "/hello_guest_receipt/diagnostics_receipt/consumed_sequence",
                json!(2),
                "SHARED_LIBOS_DIAGNOSTICS_RECEIPT_INCOMPLETE",
            ),
            (
                "/hello_guest_receipt/diagnostics_receipt/phases_digest",
                Value::Null,
                "SHARED_LIBOS_DIAGNOSTICS_RECEIPT_INCOMPLETE",
            ),
            (
                "/hello_guest_receipt/request_digest",
                json!("not-a-digest"),
                "SHARED_LIBOS_DIAGNOSTICS_RECEIPT_INCOMPLETE",
            ),
            (
                "/hello_guest_receipt/hello_image_restore_verified",
                json!(false),
                "SHARED_LIBOS_DIAGNOSTICS_RECEIPT_INCOMPLETE",
            ),
            (
                "/hello_guest_receipt/diagnostics_receipt",
                Value::Null,
                "SHARED_LIBOS_DIAGNOSTICS_RECEIPT_INCOMPLETE",
            ),
            (
                "/hello_guest_receipt/presentable_surface_audit/verdict",
                json!("fail"),
                "SHARED_LIBOS_PRESENTABLE_SURFACE_AUDIT_MISSING",
            ),
            (
                "/hello_guest_receipt/presentable_surface_audit",
                Value::Null,
                "SHARED_LIBOS_PRESENTABLE_SURFACE_AUDIT_MISSING",
            ),
            (
                "/restore_verification/vm_snapshot_restore_verified",
                json!(false),
                "SHARED_LIBOS_RESTORE_NOT_VERIFIED",
            ),
            (
                "/restore_verification/attempt/run_id",
                json!("another-run"),
                "SHARED_LIBOS_RESTORE_NOT_VERIFIED",
            ),
            (
                "/restore_verification/attempt/previous_attempt_id",
                Value::Null,
                "SHARED_LIBOS_RESTORE_NOT_VERIFIED",
            ),
            (
                "/restore_verification/fresh_boot_receipt",
                Value::Null,
                "SHARED_LIBOS_RESTORE_NOT_VERIFIED",
            ),
            (
                "/restore_verification",
                Value::Null,
                "SHARED_LIBOS_RESTORE_NOT_VERIFIED",
            ),
        ];
        for (pointer, replacement, expected) in cases {
            let mut evidence = complete.clone();
            *evidence.pointer_mut(pointer).expect(pointer) = replacement.clone();
            assert_eq!(
                shared_libos_evidence_complete(&evidence, &source, run),
                Err(*expected),
                "{pointer}"
            );
        }
        // The restored attempt must be a fresh one, not the operation attempt itself.
        let mut evidence = complete.clone();
        evidence["restore_verification"]["attempt"]["attempt_id"] =
            evidence["operation_attempt"]["attempt_id"].clone();
        evidence["restore_verification"]["fresh_boot_receipt"]["attempt_id"] =
            evidence["operation_attempt"]["attempt_id"].clone();
        assert_eq!(
            shared_libos_evidence_complete(&evidence, &source, run),
            Err("SHARED_LIBOS_RESTORE_NOT_VERIFIED")
        );
        // An unbound current source never closes it.
        assert_eq!(
            shared_libos_evidence_complete(&complete, "", run),
            Err("SHARED_LIBOS_GUEST_RECEIPT_SOURCE_UNBOUND")
        );
    }

    #[test]
    fn missing_live_path_is_typed_blocked_and_never_release_proof() {
        let args = DevLoopArgs {
            base_commit: None,
            target: None,
            ensure_target: false,
            baseline: "dawn-ready".to_string(),
            scenario: "hotload-orchestratoros".to_string(),
            artifact_dir: PathBuf::from("out/test/live-paths"),
            hotload: "changed".to_string(),
            hotload_service: Some("orchestratoros".to_string()),
            hotload_require_guest_receipt: true,
            strict: false,
        };
        let (path, selection) = dev_loop_live_selection_value(&args, &json!({}), None, None);
        assert_eq!(path, DevLoopLivePath::Missing);
        let value = run_dev_loop_live_verification(&args, "run", None, None, path, &selection);
        assert_eq!(value["acceptance_eligible"], false);
        assert_eq!(value["blocking_reason"], "LIVE_VERIFICATION_PATH_MISSING");
        assert_eq!(value["release_proof"], false);
        assert_eq!(value["raw_evidence_acceptance_eligible"], false);
        assert_eq!(value["evidence_authority"], "local_verification_only");
    }
}
