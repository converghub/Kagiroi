use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::cmd::build::{build_boot_image_async, build_kernel_async, build_user_programs_async};
use crate::cmd::verify::summarize_serial_log;
use crate::env::arch::TargetArch;
use crate::env::env_utils::parse_res_string;
use crate::env::image_build_profile::{
    AccelerationHints, ImageBootService, ImageBuildEnvRestore, ImageBuildEnvironment,
    ImageBuildRequest, resolve_framebuffer_profile, resolve_image_build_profile,
};
use crate::paths::out_paths;
use crate::qemu::autoscript::build_qmp_timed_actions;
use crate::qemu::qmp::TimedActionKind;
use crate::qemu::run::{
    DEFAULT_SCREENDUMP_DELAY_SECS, QemuRunOutcome, RunOptions, RunQemuInput,
    ensure_virtio_keyboard_arg, ensure_virtio_mouse_arg, run_qemu,
};
use crate::storage::virtio_blk::VirtioBlkConfig;
use crate::util::capture::{
    ScreendumpSequence, convert_fb_raw_to_png, convert_screendump_to_png, count_unique_files,
    parse_fb_info_from_serial, prepare_screendump_sequence_paths,
};

#[derive(Clone, Debug)]
pub struct RunContext {
    pub qemu_gdb_capture: Option<PathBuf>,
    pub arch: TargetArch,
    pub qemu_binary: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RunCommandArgs {
    pub release: bool,
    pub serial_input: bool,
    pub smp: Option<u8>,
    pub no_build: bool,
    pub qemu_debug: bool,
    pub res: Option<String>,
    pub display_backend: Option<String>,
    pub virtio_blk: Option<PathBuf>,
    pub virtio_blk_extra: Option<String>,
    pub with_net: bool,
    pub net_isolated: bool,
    pub hostfwd_udp: Vec<u16>,
    pub net_dump: Option<PathBuf>,
    pub virtio_input: bool,
    pub pci_iommu_input: bool,
    /// The interactive desktop profile (`run --desktop`): a person uses
    /// the shell, so nothing is typed into it on their behalf.
    pub desktop: bool,
    /// `run --desktop --workbench`: the desktop shows what this Mac's work
    /// server recorded.
    pub host_view: Option<crate::cmd::desktop_host_view::HostViewOptions>,
    pub iommu: bool,
    pub qemu_extra: Vec<String>,
    pub headless: bool,
    pub timeout: Option<u64>,
    pub summary: bool,
    pub qmp_exec: Vec<String>,
    pub screendump_seq: Option<PathBuf>,
    pub screendump_interval: Option<u64>,
    pub screendump_count: Option<u32>,
    pub autoscript: Option<String>,
    pub autoscript_delay: Option<u64>,
    pub auto_unlock: bool,
    pub qmp_cmd: Vec<String>,
    // 次の4つに値を入れる指定はもう無く、常に既定値になる。`qemu/gdb_capture.rs` が
    // 既定値であることを確かめていて、boundary-policy がそのファイルの内容を固定して
    // いるので、固定を直す時に一緒に消す。
    pub auto: bool,
    pub storage_preset: bool,
    pub verify_serial: bool,
    pub verify_scenario: Vec<String>,
}

pub(crate) fn initial_export_capture_args(timeout_secs: u64) -> RunCommandArgs {
    RunCommandArgs {
        release: false,
        serial_input: false,
        smp: None,
        no_build: true,
        qemu_debug: false,
        res: None,
        verify_serial: false,
        display_backend: None,
        verify_scenario: Vec::new(),
        virtio_blk: None,
        virtio_blk_extra: None,
        with_net: false,
        net_isolated: false,
        hostfwd_udp: Vec::new(),
        net_dump: None,
        virtio_input: false,
        pci_iommu_input: false,
        desktop: false,
        host_view: None,
        iommu: true,
        qemu_extra: Vec::new(),
        headless: true,
        timeout: Some(timeout_secs),
        auto: false,
        storage_preset: false,
        summary: false,
        qmp_exec: Vec::new(),
        screendump_seq: None,
        screendump_interval: None,
        screendump_count: None,
        autoscript: None,
        autoscript_delay: None,
        auto_unlock: false,
        qmp_cmd: Vec::new(),
    }
}

/// Only the named full-image build can construct the extended window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InitialExportCaptureWindow {
    cold_image: bool,
}

impl InitialExportCaptureWindow {
    pub(crate) const fn is_cold_image(self) -> bool {
        self.cold_image
    }

    const STANDARD: Self = Self { cold_image: false };
    const COLD_KERNEL_IMAGE: Self = Self { cold_image: true };

    pub(crate) fn permits(self, timeout: Option<std::time::Duration>, cold_profile: bool) -> bool {
        if self.cold_image {
            return cold_profile
                && timeout == Some(std::time::Duration::from_secs(COLD_IMAGE_CAPTURE_SECS));
        }
        matches!(timeout, Some(limit) if (10..=7200).contains(&limit.as_secs()))
    }
}

// The final two minutes are reserved for the Task and the enclosing broker.
const COLD_IMAGE_CAPTURE_SECS: u64 =
    kagiroi_task_runtime::guest_build::COLD_KERNEL_IMAGE_TASK_MS / 1000 - 30;

/// The display of an initial-export capture, and the arguments the common
/// validator checks. Only the Dawn scanout capture may name a size with
/// `--res`: it reads the image at whatever size the guest was built for. The
/// other captures compare fixed records and keep refusing the option.
pub(crate) fn initial_export_capture_display(
    args: &RunCommandArgs,
    dawn_visual: bool,
) -> Result<(libos_common::display_size::DisplaySize, RunCommandArgs)> {
    use libos_common::display_size::DisplaySize;
    let mut checked = args.clone();
    let Some(text) = args.res.as_deref().filter(|_| dawn_visual) else {
        return Ok((DisplaySize::DEFAULT, checked));
    };
    let display = DisplaySize::parse(text).with_context(|| {
        format!("DAWN_VISUAL_DISPLAY_SIZE_INVALID: --res expects <width>x<height>, got {text:?}")
    })?;
    crate::cmd::desktop_run::check_size(display.width, display.height)?;
    checked.res = None;
    Ok((display, checked))
}

/// Local diagnostic selector only. Does not grant host containment or mint LoadedV1.
pub(crate) fn validate_initial_export_capture_invocation(
    ctx: &RunContext,
    args: &RunCommandArgs,
    artifact_dir: &Path,
    codex_native_package: Option<&Path>,
    dev_service_hotload_present: bool,
    debugger: Option<&crate::qemu::gdb_capture::CaptureConfig>,
) -> Result<()> {
    validate_initial_export_capture_with_window(
        ctx,
        args,
        artifact_dir,
        codex_native_package,
        dev_service_hotload_present,
        debugger,
        InitialExportCaptureWindow::STANDARD,
    )
}

fn validate_initial_export_capture_with_window(
    ctx: &RunContext,
    args: &RunCommandArgs,
    artifact_dir: &Path,
    codex_native_package: Option<&Path>,
    dev_service_hotload_present: bool,
    debugger: Option<&crate::qemu::gdb_capture::CaptureConfig>,
    window: InitialExportCaptureWindow,
) -> Result<()> {
    macro_rules! require_capture {
        ($condition:expr, $field:literal) => {
            if !($condition) {
                bail!("initial_export_capture_invocation_invalid: {}", $field);
            }
        };
    }
    require_capture!(ctx.arch == TargetArch::Aarch64, "arch");
    require_capture!(
        ctx.qemu_gdb_capture.is_none() && debugger.is_none()
            || ctx.qemu_gdb_capture.is_some()
                && debugger.is_some_and(
                    |d| d.is_hello_hotload_transaction_probe() || d.is_gpu_config_probe()
                ),
        "qemu_gdb_capture"
    );
    require_capture!(ctx.qemu_binary.is_none(), "qemu_binary");
    require_capture!(!artifact_dir.as_os_str().is_empty(), "artifact_dir");
    require_capture!(!args.release && args.no_build, "no_build");
    require_capture!(codex_native_package.is_none(), "codex_native_package");
    require_capture!(!dev_service_hotload_present, "dev_service_hotload");
    require_capture!(!args.with_net, "with_net");
    require_capture!(args.headless, "headless");
    // Five seconds are reserved for structured QMP quit and child reap.
    let timeout_valid = window.permits(
        args.timeout.map(std::time::Duration::from_secs),
        debugger.is_none() && ctx.qemu_gdb_capture.is_none(),
    );
    require_capture!(timeout_valid, "timeout");
    require_capture!(args.iommu, "iommu");
    require_capture!(!args.serial_input, "serial_input");
    require_capture!(args.smp.is_none(), "smp");
    require_capture!(!args.qemu_debug, "qemu_debug");
    require_capture!(args.res.is_none(), "res");
    require_capture!(args.display_backend.is_none(), "display_backend");
    require_capture!(args.virtio_blk.is_none(), "virtio_blk");
    require_capture!(args.virtio_blk_extra.is_none(), "virtio_blk_extra");
    require_capture!(!args.net_isolated, "net_isolated");
    require_capture!(args.hostfwd_udp.is_empty(), "hostfwd_udp");
    require_capture!(args.net_dump.is_none(), "net_dump");
    require_capture!(!args.virtio_input, "virtio_input");
    require_capture!(!args.pci_iommu_input, "pci_iommu_input");
    require_capture!(!args.desktop, "desktop");
    require_capture!(args.host_view.is_none(), "workbench");
    require_capture!(args.qemu_extra.is_empty(), "qemu_extra");
    require_capture!(!args.summary, "summary");
    require_capture!(args.qmp_exec.is_empty(), "qmp_exec");
    require_capture!(args.screendump_seq.is_none(), "screendump_seq");
    require_capture!(args.screendump_interval.is_none(), "screendump_interval");
    require_capture!(args.screendump_count.is_none(), "screendump_count");
    require_capture!(
        args.autoscript.as_deref().is_none_or(str::is_empty),
        "autoscript"
    );
    require_capture!(args.autoscript_delay.is_none(), "autoscript_delay");
    require_capture!(!args.auto_unlock, "auto_unlock");
    require_capture!(args.qmp_cmd.is_empty(), "qmp_cmd");
    Ok(())
}

const SELF_HOST_S1A_HELLO_FEATURE: &str = "self-host-s1a-probe";
const SELF_HOST_S2B_CANDIDATE_FEATURE: &str = "self-host-s2b-candidate-probe";
const SELF_HOST_S2B_HELLO_FEATURE: &str = "self-host-s2b-probe";
const SELF_HOST_S3_HELLO_FEATURE: &str = "self-host-s3-probe";
const SELF_HOST_S2A_HELLO_FEATURE: &str = "self-host-s2a-probe";
const SELF_HOST_S1B_HELLO_FEATURE: &str = "self-host-s1b-probe";
const SELF_HOST_M0B_HELLO_FEATURE: &str = "self-host-m0b-probe";
const HOME_PERSIST_HELLO_FEATURE: &str = "home-persist-probe";
const ARCHIVE_EXEC_HELLO_FEATURE: &str = "archive-exec-probe";
/// Selects which embedded app the fixed hello observation launches. The
/// accepted values are `proc-ipc` (`spawn ipc`, the process IPC app, twice)
/// and `proc-ipc-repeated` (the same, many more times in the one boot).
const INITIAL_EXPORT_HELLO_WORKLOAD_ENV: &str = "KAGIROI_INITIAL_EXPORT_HELLO_WORKLOAD";
const SELF_HOST_S0_HELLO_FEATURE: &str = "self-host-s0-probe";

pub fn validate_initial_export_capture_environment<I, K, V>(environment: I) -> Result<()>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<std::ffi::OsStr>,
    V: AsRef<std::ffi::OsStr>,
{
    validate_capture_profile_environment(environment, false)
}

pub fn validate_capture_profile_environment<I, K, V>(environment: I, dawn: bool) -> Result<()>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<std::ffi::OsStr>,
    V: AsRef<std::ffi::OsStr>,
{
    let mut diagnostic_class = false;
    for (key, value) in environment {
        let key = key.as_ref().to_string_lossy();
        if key == "KAGIROI_BUILD_BROKER_EXECUTION_CLASS" {
            if value.as_ref() != std::ffi::OsStr::new("authority-free-local-diagnostic") {
                bail!("initial_export_capture_execution_class_invalid");
            }
            diagnostic_class = true;
        } else if dawn && key == "DISPLAYOS_FEATURES" {
            let value = value.as_ref();
            anyhow::ensure!(
                value.is_empty() || value == "shell-wasm-panels" || value == "dawn-virgl",
                "DAWN_DISPLAY_FEATURE_NOT_ADMITTED"
            );
        } else if !dawn
            && key == "DISPLAYOS_FEATURES"
            && value.as_ref() == std::ffi::OsStr::new("self-host-service-trial")
        {
            // Only the disposable hello capture accepts a service trial.
        } else if key == "HELLO_WORLD_FEATURES"
            && [
                SELF_HOST_S0_HELLO_FEATURE,
                SELF_HOST_M0B_HELLO_FEATURE,
                HOME_PERSIST_HELLO_FEATURE,
                ARCHIVE_EXEC_HELLO_FEATURE,
                SELF_HOST_S1A_HELLO_FEATURE,
                SELF_HOST_S1B_HELLO_FEATURE,
                SELF_HOST_S2A_HELLO_FEATURE,
                SELF_HOST_S2B_HELLO_FEATURE,
                SELF_HOST_S2B_CANDIDATE_FEATURE,
                SELF_HOST_S3_HELLO_FEATURE,
            ]
            .iter()
            .any(|v| value.as_ref() == std::ffi::OsStr::new(v))
        {
            // The caller must additionally select the fixed hello observation.
        } else if let Some(expected) = capture_profile_environment_value(&key) {
            if value.as_ref() != std::ffi::OsStr::new(expected) {
                bail!("initial_export_capture_profile_environment_invalid: {key}");
            }
        } else if capture_policy_environment_forbidden(&key)
            || key.starts_with("KAGIROI_CODEX_")
            || key.starts_with("KAGIROI_REMOTE_OPS_")
            || key == "KAGIROI_AUTOSCRIPT"
            || key.starts_with("CODEX_AUTH")
            || key.ends_with("_TOKEN")
            || key.ends_with("_TOKEN_FILE")
            || key.ends_with("_API_KEY")
            || key.ends_with("_PASSWORD")
            || key.ends_with("_SECRET")
        {
            // Never render the value or attempt an auth read/handoff.
            bail!("initial_export_capture_environment_forbidden: {key}");
        }
    }
    if !diagnostic_class {
        bail!("initial_export_capture_execution_class_missing");
    }
    Ok(())
}

/// The one build profile a bounded capture runs, and the environment that would
/// change it: the caller cannot select another device, feature or output there.
pub(crate) const CAPTURE_ORCHESTRATOROS_FEATURES: &str = "embed-display-kex";
pub(crate) const CAPTURE_KERNEL_FEATURES: &str =
    "aarch64-run-orchestrator,aarch64-use-virtual-timer";

fn capture_profile_environment_value(key: &str) -> Option<&'static str> {
    match key {
        "KAGIROI_QEMU_ACCEL" => Some("hvf"),
        "ORCHESTRATOROS_FEATURES" => Some(CAPTURE_ORCHESTRATOROS_FEATURES),
        "KAGIROI_KERNEL_FEATURES" | "KAGIROI_FEATURES" => Some(CAPTURE_KERNEL_FEATURES),
        "KAGIROI_AARCH64_RUN_ORCHESTRATOR"
        | "KAGIROI_AARCH64_RUN_DISPLAYOS"
        | "KAGIROI_AARCH64_USE_VIRTUAL_TIMER"
        | "KAGIROI_FAST_BUILD" => Some("1"),
        _ => None,
    }
}

fn capture_policy_environment_forbidden(key: &str) -> bool {
    key.starts_with("DYLD_")
        || key.starts_with("LD_")
        || key.starts_with("KAGIROI_AUTOSCRIPT_")
        || key.starts_with("KAGIROI_QMP_")
        || key.starts_with("KAGIROI_QEMU_")
        || key.starts_with("QEMU_")
        || matches!(
            key,
            "KAGIROI_GIC_VERSION"
                | "KAGIROI_SPEC_HASH_LOADER_ADDR"
                | "KAGIROI_SERIAL_TRACE_STOP_PATTERNS"
                | "KAGIROI_STDIN_BRIDGE"
                | "KAGIROI_AUTOSPAWN_NET"
                | "KAGIROI_NET_AUTOSPAWN_SKIP_WAIT"
                | "KAGIROI_FB_MIN_W"
                | "KAGIROI_FB_MIN_H"
                | "KAGIROI_UI_SCALE_QUARTERS"
                | "KAGIROI_AUTO_VIRTIO_INPUT"
                | "KAGIROI_VIRTIO_POINTER"
                | "KAGIROI_VIRTIO_KBD"
                | "KAGIROI_VIRTIO_PTR"
                | "KAGIROI_USB_INPUT"
                | "KAGIROI_USB_KBD"
                | "KAGIROI_USB_PTR"
                | "KAGIROI_PMEMSAVE_BASE"
                | "KAGIROI_SCREENDUMP_SEQ_PMEMSAVE"
                | "KAGIROI_NO_AUTOPOWEROFF"
                | "KAGIROI_SHELL_READY_WAIT"
                | "KAGIROI_DEFAULT_ROUTE_RING"
                | "KAGIROI_AUTO_FENCE_ROUTE"
                | "KAGIROI_AARCH64_RUN_ORCHESTRATOR"
                | "KAGIROI_AARCH64_RUN_DISPLAYOS"
                | "KAGIROI_AARCH64_USE_VIRTUAL_TIMER"
                | "KAGIROI_AARCH64_SKIP_TIMER"
                | "KAGIROI_FAST_BOOT"
                | "KAGIROI_FAST_BUILD"
                | "KAGIROI_BOOTSTRAP_NETWORK"
                | "KAGIROI_BOOTSTRAP_DIAGNOSTICS"
                | "KAGIROI_DEV_SERVICE_HOTLOAD"
                | "DISPLAYOS_FEATURES"
                | "DISPLAYOS_NO_DEFAULT_FEATURES"
                | "NETWORKOS_FEATURES"
                | "NETWORKOS_NO_DEFAULT_FEATURES"
                | "HELLO_WORLD_FEATURES"
                | "DIAGNOSTICSOS_FEATURES"
                | "CODEX_APP_SERVER_PORT"
                | "KAGIROI_OUT_DIR"
                | "CARGO_TARGET_DIR"
        )
}

pub(crate) fn capture_profile_required_environment() -> [(&'static str, &'static str); 7] {
    [
        ("KAGIROI_QEMU_ACCEL", "hvf"),
        ("ORCHESTRATOROS_FEATURES", CAPTURE_ORCHESTRATOROS_FEATURES),
        ("KAGIROI_KERNEL_FEATURES", CAPTURE_KERNEL_FEATURES),
        ("KAGIROI_FEATURES", CAPTURE_KERNEL_FEATURES),
        ("KAGIROI_AARCH64_RUN_ORCHESTRATOR", "1"),
        ("KAGIROI_AARCH64_RUN_DISPLAYOS", "1"),
        ("KAGIROI_AARCH64_USE_VIRTUAL_TIMER", "1"),
    ]
}

fn ensure_kernel_feature_enabled(feature: &str) {
    let primary = std::env::var("KAGIROI_KERNEL_FEATURES").ok();
    let alias = std::env::var("KAGIROI_FEATURES").ok();
    let Some(joined) = crate::env::image_build_profile::append_kernel_feature(
        primary.as_deref(),
        alias.as_deref(),
        feature,
    ) else {
        return;
    };
    crate::env::mutation::set_var("KAGIROI_KERNEL_FEATURES", &joined);
    crate::env::mutation::set_var("KAGIROI_FEATURES", &joined);
    println!("🧩 kernel feature auto-enable: {}", feature);
}

fn remove_kernel_feature_enabled(feature: &str) {
    let current = std::env::var("KAGIROI_KERNEL_FEATURES")
        .ok()
        .or_else(|| std::env::var("KAGIROI_FEATURES").ok())
        .unwrap_or_default();
    let mut removed = false;
    let mut features: Vec<String> = current
        .split(',')
        .map(|raw| raw.trim())
        .filter(|value| {
            if value.is_empty() {
                return false;
            }
            if *value == feature {
                removed = true;
                return false;
            }
            true
        })
        .map(|s| s.to_string())
        .collect();
    if !removed {
        return;
    }
    features.sort();
    features.dedup();
    let joined = features.join(",");
    crate::env::mutation::set_var("KAGIROI_KERNEL_FEATURES", &joined);
    crate::env::mutation::set_var("KAGIROI_FEATURES", &joined);
    println!("🧩 kernel feature auto-disable: {}", feature);
}

fn normalize_qmp_screendump_device(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lowered = trimmed.to_ascii_lowercase();
    if matches!(
        lowered.as_str(),
        "none" | "off" | "false" | "0" | "auto" | "default"
    ) {
        return None;
    }
    Some(trimmed.to_string())
}

fn qmp_screendump_target() -> (Option<String>, Option<u32>) {
    let device = match std::env::var("KAGIROI_QMP_SCREENDUMP_DEVICE") {
        Ok(raw) => normalize_qmp_screendump_device(&raw),
        Err(_) => Some("video0".to_string()),
    };
    let head = std::env::var("KAGIROI_QMP_SCREENDUMP_HEAD")
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok());
    (device, head)
}

#[cfg(test)]
mod capture_invocation_tests {
    use super::*;

    fn context() -> RunContext {
        RunContext {
            qemu_gdb_capture: None,
            arch: TargetArch::Aarch64,
            qemu_binary: None,
        }
    }

    fn args() -> RunCommandArgs {
        RunCommandArgs {
            release: false,
            serial_input: false,
            smp: None,
            no_build: true,
            qemu_debug: false,
            res: None,
            verify_serial: false,
            display_backend: None,
            verify_scenario: Vec::new(),
            virtio_blk: None,
            virtio_blk_extra: None,
            with_net: true,
            net_isolated: false,
            hostfwd_udp: Vec::new(),
            net_dump: None,
            virtio_input: false,
            pci_iommu_input: false,
            desktop: false,
            host_view: None,
            iommu: true,
            qemu_extra: Vec::new(),
            headless: true,
            timeout: Some(1500),
            auto: false,
            storage_preset: false,
            summary: false,
            qmp_exec: Vec::new(),
            screendump_seq: None,
            screendump_interval: None,
            screendump_count: None,
            autoscript: None,
            autoscript_delay: None,
            auto_unlock: false,
            qmp_cmd: Vec::new(),
        }
    }

    #[test]
    fn cold_image_window_is_fixed_and_preserves_the_standard_capture_limit() {
        use kagiroi_task_runtime::guest_build::{GuestBuildWorkload, KERNEL_IMAGE_WALL_LIMIT_MS};
        let ctx = context();
        let mut args = args();
        args.with_net = false;
        let dir = Path::new("out/review/cold-kernel-image");
        let cold = |a: &RunCommandArgs| {
            super::validate_initial_export_capture_with_window(
                &ctx,
                a,
                dir,
                None,
                false,
                None,
                super::InitialExportCaptureWindow::COLD_KERNEL_IMAGE,
            )
        };
        let standard = |a: &RunCommandArgs| {
            super::validate_initial_export_capture_invocation(&ctx, a, dir, None, false, None)
        };
        args.timeout = Some(7200);
        assert!(standard(&args).is_ok());
        assert!(cold(&args).is_err());
        let seconds = super::self_host_s1b_task::volume_timeout(GuestBuildWorkload::KernelImage);
        args.timeout = Some(seconds);
        assert!(cold(&args).is_ok());
        assert!(
            !super::InitialExportCaptureWindow::COLD_KERNEL_IMAGE
                .permits(Some(std::time::Duration::from_secs(seconds)), false,)
        );
        assert!(
            !super::InitialExportCaptureWindow::COLD_KERNEL_IMAGE.permits(
                Some(std::time::Duration::from_millis(seconds * 1000 + 1)),
                true,
            )
        );
        assert!(standard(&args).is_err());
        for other in [seconds - 1, seconds + 1] {
            args.timeout = Some(other);
            assert!(cold(&args).is_err());
        }
        assert_eq!(seconds + 120, KERNEL_IMAGE_WALL_LIMIT_MS / 1000);
        assert_eq!(
            abi::linux_workspace::EXTENDED_DISK_LIFETIME_TICKS + 60_000,
            seconds * 1000
        );
        assert_eq!(
            abi::linux_workspace::max_lifetime_ticks(
                abi::linux_workspace::MAX_TEMP_WORKSPACE_BYTES
            ),
            3_600_000
        );
        assert_eq!(
            super::self_host_s1b_task::volume_timeout(GuestBuildWorkload::GenerationProbe),
            750
        );
    }

    #[test]
    fn initial_export_capture_rejects_mixed_authority_and_unbounded_invocations() {
        let ctx = context();
        let mut args = args();
        args.with_net = false;
        let dir = Path::new("out/review/surface-capture-probe");
        let valid = |c: &RunContext, a: &RunCommandArgs| {
            super::validate_initial_export_capture_invocation(c, a, dir, None, false, None)
        };
        assert!(valid(&ctx, &args).is_ok());
        for mutate in [
            (|a: &mut RunCommandArgs| a.with_net = true) as fn(&mut RunCommandArgs),
            |a| a.autoscript = Some("codex --send".into()),
            |a| a.timeout = None,
            |a| a.timeout = Some(0),
            |a| a.timeout = Some(7201),
            |a| a.headless = false,
            |a| a.no_build = false,
            |a| a.qemu_extra.push("-netdev".into()),
            |a| a.qmp_cmd.push("quit".into()),
        ] {
            let mut bad = args.clone();
            mutate(&mut bad);
            assert!(valid(&ctx, &bad).is_err());
        }
        for mutate in [
            (|c: &mut RunContext| c.qemu_binary = Some("custom-qemu".into()))
                as fn(&mut RunContext),
            |c| c.qemu_gdb_capture = Some(PathBuf::from("gdb.json")),
            |c| c.arch = TargetArch::X86_64,
        ] {
            let mut bad = ctx.clone();
            mutate(&mut bad);
            assert!(valid(&bad, &args).is_err());
        }
        assert!(
            super::validate_initial_export_capture_invocation(
                &ctx,
                &args,
                dir,
                Some(Path::new("package.tgz")),
                false,
                None
            )
            .is_err()
        );
        assert!(
            super::validate_initial_export_capture_invocation(&ctx, &args, dir, None, true, None)
                .is_err()
        );
    }

    #[test]
    fn only_the_dawn_scanout_capture_takes_a_display_size() {
        use libos_common::display_size::DisplaySize;
        let mut args = super::initial_export_capture_args(180);
        // No size: the default display, and the arguments are checked as given.
        for dawn in [false, true] {
            let (display, checked) = super::initial_export_capture_display(&args, dawn).unwrap();
            assert_eq!(display, DisplaySize::DEFAULT);
            assert!(checked.res.is_none());
        }
        // The Dawn capture uses the shared desktop size budget, including
        // 1440p and the published 3840x2160 ceiling.
        for (text, width, height) in [
            ("1920x1080", 1920, 1080),
            ("2560x1440", 2560, 1440),
            ("3840x2160", 3840, 2160),
        ] {
            args.res = Some(text.into());
            let (display, checked) = super::initial_export_capture_display(&args, true).unwrap();
            assert_eq!(display, DisplaySize::new(width, height).unwrap());
            assert!(checked.res.is_none());
            // Any other capture keeps the option, which its validator refuses.
            let (display, checked) = super::initial_export_capture_display(&args, false).unwrap();
            assert_eq!(display, DisplaySize::DEFAULT);
            assert_eq!(checked.res.as_deref(), Some(text));
        }
        for (text, reason) in [
            ("1920", "DAWN_VISUAL_DISPLAY_SIZE_INVALID"),
            ("1920x1080x1", "DAWN_VISUAL_DISPLAY_SIZE_INVALID"),
            ("0x1080", "DAWN_VISUAL_DISPLAY_SIZE_INVALID"),
            ("3841x2160", "DESKTOP_SIZE_UNSUPPORTED"),
            ("3840x2161", "DESKTOP_SIZE_UNSUPPORTED"),
        ] {
            args.res = Some(text.into());
            let error = super::initial_export_capture_display(&args, true)
                .unwrap_err()
                .to_string();
            assert!(error.starts_with(reason), "{text}: {error}");
        }
    }

    #[test]
    fn initial_export_capture_environment_has_no_class_or_secret_fallback() {
        let class = (
            "KAGIROI_BUILD_BROKER_EXECUTION_CLASS",
            "authority-free-local-diagnostic",
        );
        assert!(super::validate_initial_export_capture_environment([class]).is_ok());
        assert!(
            super::validate_initial_export_capture_environment(Vec::<(&str, &str)>::new()).is_err()
        );
        let profile = super::capture_profile_required_environment()
            .into_iter()
            .chain([class, ("KAGIROI_QEMU_ACCEL", "hvf"), ("UNRELATED", "value")]);
        assert!(super::validate_initial_export_capture_environment(profile).is_ok());
        assert!(
            super::validate_initial_export_capture_environment([(class.0, "qemu-guest-contained")])
                .is_err()
        );
        for key in [
            "KAGIROI_CODEX_NATIVE_PACKAGE",
            "KAGIROI_REMOTE_OPS_TOKEN_FILE",
            "OPENAI_API_KEY",
            "KAGIROI_AUTOSCRIPT",
            // A caller cannot inject a library, a device or another output, nor another profile.
            "KAGIROI_QEMU_ACCEL",
            "QEMU_AUDIO_DRV",
            "KAGIROI_QMP_INPUT_PROBE",
            "KAGIROI_STDIN_BRIDGE",
            "KAGIROI_AUTOSCRIPT_SPAWN_NET",
            "DYLD_INSERT_LIBRARIES",
            "LD_PRELOAD",
            "NETWORKOS_FEATURES",
            "KAGIROI_OUT_DIR",
            "CARGO_TARGET_DIR",
            "ORCHESTRATOROS_FEATURES",
            "KAGIROI_KERNEL_FEATURES",
            "KAGIROI_AARCH64_RUN_DISPLAYOS",
        ] {
            assert!(
                super::validate_initial_export_capture_environment([class, (key, "forbidden")])
                    .is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn initial_export_capture_admits_only_the_fixed_self_host_hello_feature() {
        let class = (
            "KAGIROI_BUILD_BROKER_EXECUTION_CLASS",
            "authority-free-local-diagnostic",
        );
        let accepted = ("HELLO_WORLD_FEATURES", super::SELF_HOST_S0_HELLO_FEATURE);
        let mixed = (
            "HELLO_WORLD_FEATURES",
            "self-host-s0-probe,hello-hotload-candidate",
        );
        assert!(super::validate_initial_export_capture_environment([class, accepted]).is_ok());
        assert!(super::validate_initial_export_capture_environment([class, mixed]).is_err());
    }

    #[test]
    fn gdb_capture_rejects_mixed_authority_tasks_and_launch_profiles() {
        let mut ctx = context();
        ctx.qemu_gdb_capture = Some(PathBuf::from("capture.json"));
        let mut args = args();
        args.no_build = false;
        args.with_net = false;
        args.timeout = Some(30);
        let validate = crate::qemu::gdb_capture::validate_invocation;
        validate(&ctx, &args).expect("nonsecret diagnostic capture");
        for timeout in [30, 31, 180, 7200] {
            let mut bounded = args.clone();
            bounded.timeout = Some(timeout);
            validate(&ctx, &bounded).expect("explicit bounded diagnostic budget");
        }
        for timeout in [None, Some(0), Some(29), Some(7201), Some(u64::MAX)] {
            let mut invalid = args.clone();
            invalid.timeout = timeout;
            assert!(validate(&ctx, &invalid).is_err());
        }
        for mutate in [
            |a: &mut RunCommandArgs| a.with_net = true,
            |a: &mut RunCommandArgs| a.no_build = true,
            |a: &mut RunCommandArgs| a.virtio_blk = Some("disk.raw".into()),
            |a: &mut RunCommandArgs| a.virtio_blk_extra = Some("readonly=off".into()),
            |a: &mut RunCommandArgs| a.hostfwd_udp.push(1234),
            |a: &mut RunCommandArgs| a.net_dump = Some("network.pcap".into()),
            |a: &mut RunCommandArgs| a.qemu_extra.push("-incoming".into()),
            |a: &mut RunCommandArgs| a.qmp_cmd.push("cont".into()),
            |a: &mut RunCommandArgs| a.qmp_exec.push("0:cont".into()),
        ] {
            let mut changed = args.clone();
            mutate(&mut changed);
            assert!(validate(&ctx, &changed).is_err());
        }
        ctx.qemu_binary = Some("custom-qemu".into());
        assert!(validate(&ctx, &args).is_err());
    }
}
