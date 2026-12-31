fn default_virtio_mmio_force_legacy() -> &'static str {
    "off"
}

fn append_initial_export_network_disabled_args(
    run_opts: &RunOptions,
    qemu_args: &mut Vec<String>,
) -> Result<()> {
    if !run_opts.initial_export_capture {
        return Ok(());
    }
    if run_opts.with_net
        || !run_opts.hostfwd_udp.is_empty()
        || run_opts.net_dump.is_some()
        || qemu_args.iter().any(|arg| {
            matches!(arg.as_str(), "-nic" | "-net" | "-netdev")
                || arg.starts_with("-nic=")
                || arg.starts_with("-net=")
                || arg.starts_with("-netdev=")
        })
    {
        bail!("INITIAL_EXPORT_CAPTURE_NETWORK_ARGUMENT_FORBIDDEN");
    }
    // Omitting -netdev would leave QEMU's default user network enabled.
    qemu_args.extend(["-nic".to_string(), "none".to_string()]);
    Ok(())
}

fn resolve_aarch64_qemu_command(run_opts: &RunOptions) -> Result<String> {
    #[cfg(unix)]
    {
        if run_opts.requires_exact_load() {
            let snapshot = run_opts
                .strict_no_build_qemu_executable_snapshot
                .as_ref()
                .context("STRICT_NO_BUILD_QEMU_EXECUTABLE_SNAPSHOT_MISSING")?;
            let selected = run_opts
                .qemu_binary
                .as_deref()
                .context("STRICT_NO_BUILD_QEMU_EXECUTABLE_BINARY_MISSING")?;
            if !Path::new(selected).is_absolute()
                || Path::new(selected) != snapshot.executable.path.as_path()
            {
                bail!("STRICT_NO_BUILD_QEMU_EXECUTABLE_SNAPSHOT_PATH_MISMATCH");
            }
            return Ok(selected.to_string());
        }
        if run_opts.strict_no_build_qemu_executable_snapshot.is_some() {
            bail!("QEMU_EXECUTABLE_SNAPSHOT_OUTSIDE_STRICT_MODE");
        }
    }
    #[cfg(not(unix))]
    if run_opts.requires_exact_load() {
        bail!("STRICT_NO_BUILD_QEMU_EXECUTABLE_SNAPSHOT_UNSUPPORTED_HOST");
    }
    Ok(run_opts
        .qemu_binary
        .clone()
        .unwrap_or_else(|| run_opts.arch.qemu_binary_default().to_string()))
}

fn run_meta_git_commit(
    run_opts: &RunOptions,
    exact_primary_serial: bool,
) -> Result<Option<String>> {
    if exact_primary_serial {
        let head = run_opts
            .prevalidated_workspace_head
            .as_deref()
            .context("EXACT_PRIMARY_SERIAL_PREVALIDATED_WORKSPACE_HEAD_MISSING")?;
        if head.len() != 40
            || !head
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            bail!("EXACT_PRIMARY_SERIAL_PREVALIDATED_WORKSPACE_HEAD_INVALID");
        }
        return Ok(Some(head.to_string()));
    }
    if run_opts.prevalidated_workspace_head.is_some() {
        bail!("PREVALIDATED_WORKSPACE_HEAD_OUTSIDE_EXACT_PRIMARY_SERIAL");
    }
    Ok(git_commit_head())
}

fn qemu_device_arg_is_virtio_gpu(arg: &str) -> bool {
    arg.contains("virtio-gpu")
}

fn aarch64_headless_display_args(
    options: &RunOptions,
    exact_primary_serial: bool,
) -> Option<&'static [&'static str]> {
    if !options.headless {
        return None;
    }
    if exact_primary_serial {
        Some(&["-display", "none"])
    } else {
        Some(&["-display", "none", "-nographic"])
    }
}

fn aarch64_stdin_bridge_enabled(exact_load: bool, requested: bool) -> bool {
    !exact_load && requested
}

fn qemu_dynamic_loader_environment_key_forbidden(key: &std::ffi::OsStr) -> bool {
    let key = key.to_string_lossy();
    key.starts_with("DYLD_") || key.starts_with("LD_")
}

fn remove_qemu_dynamic_loader_environment<I, K, V>(command: &mut Command, environment: I)
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<std::ffi::OsStr>,
{
    for (key, _) in environment {
        if qemu_dynamic_loader_environment_key_forbidden(key.as_ref()) {
            command.env_remove(key.as_ref());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QemuTimedActionFailureStage {
    Initial,
    Runtime,
}

impl QemuTimedActionFailureStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "timed_action_initial",
            Self::Runtime => "timed_action_runtime",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QemuTimedActionFailureReason {
    ShellReadyFailed,
    TimedActionFailed,
}

impl QemuTimedActionFailureReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShellReadyFailed => "shell_ready_failed",
            Self::TimedActionFailed => "timed_action_failed",
        }
    }
}

#[derive(Debug)]
pub struct QemuTimedActionFailure {
    stage: QemuTimedActionFailureStage,
    reason: QemuTimedActionFailureReason,
    qemu_child_spawned: bool,
    qemu_child_resumed: bool,
    qemu_mapped_executable_identity_verified: bool,
    qemu_child_terminal_observed: bool,
}

impl QemuTimedActionFailure {
    fn from_primary(
        primary: &anyhow::Error,
        stage: QemuTimedActionFailureStage,
        qemu_child_resumed: bool,
        qemu_mapped_executable_identity_verified: bool,
        qemu_child_terminal_observed: bool,
    ) -> Self {
        let shell_ready = primary.is::<crate::qemu::autoscript::ShellReadyFailure>();
        Self {
            stage,
            reason: if shell_ready {
                QemuTimedActionFailureReason::ShellReadyFailed
            } else {
                QemuTimedActionFailureReason::TimedActionFailed
            },
            qemu_child_spawned: true,
            qemu_child_resumed,
            qemu_mapped_executable_identity_verified,
            qemu_child_terminal_observed,
        }
    }
}

impl std::fmt::Display for QemuTimedActionFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "QEMU_TIMED_ACTION_FAILURE: stage={} reason={} qemu_child_spawned={} qemu_child_resumed={} qemu_mapped_executable_identity_verified={} qemu_child_terminal_observed={}",
            self.stage.as_str(),
            self.reason.as_str(),
            self.qemu_child_spawned,
            self.qemu_child_resumed,
            self.qemu_mapped_executable_identity_verified,
            self.qemu_child_terminal_observed,
        )
    }
}

impl std::error::Error for QemuTimedActionFailure {}

#[derive(Debug)]
pub struct QemuPostTerminalAuxiliaryFailure {
    stage: &'static str,
    detail: String,
}

impl QemuPostTerminalAuxiliaryFailure {
    pub(crate) fn new(stage: &'static str, error: &anyhow::Error) -> Self {
        Self {
            stage,
            detail: format!("{error:#}"),
        }
    }
}

impl std::fmt::Display for QemuPostTerminalAuxiliaryFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "QEMU_POST_TERMINAL_AUXILIARY_FAILURE: stage={} qemu_child_spawned=true qemu_child_terminal_observed=true detail={}",
            self.stage, self.detail
        )
    }
}

impl std::error::Error for QemuPostTerminalAuxiliaryFailure {}

fn qemu_post_child_closeout_error(
    stage: &'static str,
    error: anyhow::Error,
    child_lifecycle_observation: &QemuChildLifecycleObservation,
    prior_exit_status_observed: bool,
    child_finish_status_observed: bool,
) -> anyhow::Error {
    let terminal_observed = prior_exit_status_observed
        || child_finish_status_observed
        || child_lifecycle_observation.snapshot().1;
    if terminal_observed {
        anyhow::Error::new(QemuPostTerminalAuxiliaryFailure::new(stage, &error))
    } else {
        error
    }
}

fn qemu_timed_action_failure_after_stop(
    primary: anyhow::Error,
    stage: QemuTimedActionFailureStage,
    qemu_child_resumed: bool,
    qemu_mapped_executable_identity_verified: bool,
    stop_result: Result<Option<std::process::ExitStatus>>,
) -> anyhow::Error {
    let terminal_observed = stop_result
        .as_ref()
        .ok()
        .and_then(|status| status.as_ref())
        .is_some();
    let failure = QemuTimedActionFailure::from_primary(
        &primary,
        stage,
        qemu_child_resumed,
        qemu_mapped_executable_identity_verified,
        terminal_observed,
    );
    let primary = primary.context(failure);
    match stop_result {
        Ok(_) => primary,
        Err(cleanup_error) => primary.context(format!(
            "QEMU_TIMED_ACTION_CLEANUP_FAILED while preserving primary failure: {cleanup_error:#}"
        )),
    }
}

fn require_exact_load_qmp_status(
    connection: &mut QmpConnection,
    expected_running: bool,
    allowed_statuses: &[&str],
    contract: &'static str,
) -> Result<()> {
    let response = connection
        .query_status()
        .with_context(|| format!("{contract}_QUERY_STATUS_FAILED"))?;
    let running = response
        .pointer("/return/running")
        .and_then(Value::as_bool)
        .with_context(|| format!("{contract}_RUNNING_MISSING"))?;
    let status = response
        .pointer("/return/status")
        .and_then(Value::as_str)
        .with_context(|| format!("{contract}_STATUS_MISSING"))?;
    if running != expected_running || !allowed_statuses.contains(&status) {
        bail!(
            "{contract}_STATE_INVALID: running={running} status={status} expected_running={expected_running}"
        );
    }
    Ok(())
}

fn strict_exact_load_range(
    physical_address: u64,
    len: u64,
    ram_len: u64,
    contract: &'static str,
) -> Result<(u64, u64)> {
    if len == 0 {
        bail!("{contract}_EMPTY");
    }
    let offset = physical_address
        .checked_sub(STRICT_NO_BUILD_AARCH64_RAM_BASE)
        .with_context(|| format!("{contract}_BELOW_RAM"))?;
    let end = offset
        .checked_add(len)
        .with_context(|| format!("{contract}_OVERFLOW"))?;
    if end > ram_len {
        bail!("{contract}_OUTSIDE_RAM");
    }
    Ok((offset, end))
}

fn strict_exact_load_ranges_do_not_overlap(
    raw_address: u64,
    raw_len: u64,
    loader: Option<(u64, u64)>,
    ram_len: u64,
) -> Result<()> {
    let raw = strict_exact_load_range(
        raw_address,
        raw_len,
        ram_len,
        "STRICT_NO_BUILD_AARCH64_KERNEL_RANGE",
    )?;
    if let Some((loader_address, loader_len)) = loader {
        let loader = strict_exact_load_range(
            loader_address,
            loader_len,
            ram_len,
            "STRICT_NO_BUILD_AARCH64_SPEC_HASH_LOADER_RANGE",
        )?;
        if raw.0 < loader.1 && loader.0 < raw.1 {
            bail!("STRICT_NO_BUILD_AARCH64_LOAD_RANGES_OVERLAP");
        }
    }
    Ok(())
}

fn run_qemu_aarch64(
    release: bool,
    smp: Option<u8>,
    virtio_blk: Option<storage::VirtioBlkConfig>,
    run_opts: &RunOptions,
    network_plan: &QemuNetworkPlan,
    extra_qemu_args: &[String],
    serial_input: bool,
    timed_actions: Vec<TimedAction>,
    exact_primary_serial_runtime: Option<Arc<ExactPrimarySerialRuntimeV1>>,
    child_lifecycle_observation: Arc<QemuChildLifecycleObservation>,
) -> Result<QemuRunOutcome> {
    let exact_primary_serial = exact_primary_serial_runtime.is_some();
    #[cfg(unix)]
    let gpu_probe_requested = run_opts.gpu_probe_run.is_some();
    #[cfg(unix)]
    if run_opts.gpu_visual_capture.is_some() {
        anyhow::ensure!(
            run_opts.initial_export_capture
                && run_opts
                    .gpu_probe_run
                    .as_ref()
                    .is_some_and(|g| g.mode() == abi::gpu_arm::Mode::FrameCycleClose),
            "GPU_VISUAL_MODE_INVALID"
        );
    }

    #[cfg(not(unix))]
    let gpu_probe_requested = false;
    let hello_hotload_debugger = run_opts.initial_export_hello_hotload
        && run_opts.initial_export_capture
        && run_opts
            .gdb_capture
            .as_ref()
            .is_some_and(|config| config.is_hello_hotload_transaction_probe());
    let gpu_debugger = gpu_probe_requested
        && run_opts.initial_export_capture
        && !run_opts.initial_export_hello_hotload
        && run_opts
            .gdb_capture
            .as_ref()
            .is_some_and(|config| config.is_gpu_config_probe());
    if run_opts
        .gdb_capture
        .as_ref()
        .is_some_and(|config| config.is_gpu_config_probe())
        && !gpu_debugger
    {
        bail!("GPU_GDB_EXACT_CAPTURE_CONTEXT_REQUIRED");
    }
    if gpu_debugger && run_opts.timeout != Some(Duration::from_secs(90)) {
        bail!("GPU_GDB_FIXED_BUDGET_REQUIRED");
    }
    if run_opts
        .gdb_capture
        .as_ref()
        .is_some_and(|config| config.is_hello_hotload_transaction_probe())
        && !hello_hotload_debugger
    {
        bail!("HELLO_HOTLOAD_GDB_EXACT_CAPTURE_CONTEXT_REQUIRED");
    }
    #[cfg(unix)]
    if run_opts.gpu_probe_run.is_some()
        && (!run_opts.initial_export_capture || run_opts.initial_export_hello_hotload)
    {
        bail!("GPU_PROBE_EXACT_DIAGNOSTIC_CONTEXT_REQUIRED");
    }
    if run_opts.initial_export_hello_hotload && !run_opts.initial_export_capture {
        bail!("HELLO_HOTLOAD_QEMU_CAPTURE_CONTEXT_REQUIRED");
    }
    if run_opts.initial_export_storage {
        if !run_opts.initial_export_capture
            || !run_opts.pci_iommu_input
            || !virtio_blk.as_ref().is_some_and(|disk| {
                disk.image.is_some()
                    && !disk.readonly
                    && disk.device_id.is_none()
                    && disk.extra.is_none()
            })
        {
            bail!("STORAGE_CAPTURE_QEMU_PROFILE_INVALID");
        }
    } else if virtio_blk
        .as_ref()
        .is_some_and(|disk| disk.write_stop.is_some())
    {
        bail!("STORAGE_WRITE_STOP_REQUIRES_FIXED_STORAGE_CAPTURE");
    } else if run_opts.initial_export_capture && virtio_blk.is_some() {
        bail!("INITIAL_EXPORT_CAPTURE_DISK_NOT_ADMITTED");
    }
    if run_opts.initial_export_capture {
        if !exact_primary_serial
            || !run_opts.headless
            || !run_opts.initial_export_window.permits(
                run_opts.timeout,
                run_opts.initial_export_storage && run_opts.gdb_capture.is_none(),
            )
            || run_opts.with_net
            || !run_opts.hostfwd_udp.is_empty()
            || run_opts.net_dump.is_some()
            || (run_opts.gdb_capture.is_some() && !hello_hotload_debugger && !gpu_debugger)
            || run_opts.dev_hotload.is_some()
        {
            bail!("INITIAL_EXPORT_CAPTURE_QEMU_PROFILE_INVALID");
        }
        if run_opts.initial_export_hello_hotload {
            crate::cmd::hello_hotload_workload::validate_profile(run_opts.arch, false)?;
            crate::cmd::hello_hotload_workload::validate_environment()?;
            if run_opts.timeout != Some(Duration::from_secs(300)) {
                bail!("HELLO_HOTLOAD_QEMU_FIXED_BUDGET_REQUIRED");
            }
        } else {
            crate::cmd::run::validate_capture_profile_environment(
                std::env::vars_os(),
                run_opts.initial_export_dawn_visual,
            )?;
        }
    }
    if exact_primary_serial && !run_opts.requires_exact_load() {
        bail!("EXACT_PRIMARY_SERIAL_EXACT_LOAD_REQUIRED");
    }
    if exact_primary_serial && !run_opts.headless {
        bail!("EXACT_PRIMARY_SERIAL_HEADLESS_REQUIRED");
    }
    if exact_primary_serial && run_opts.serial_pipe_path.is_some() {
        bail!("EXACT_PRIMARY_SERIAL_PIPE_PATH_FORBIDDEN");
    }
    let validated_strict_artifacts = if run_opts.requires_exact_load() {
        let expected = run_opts
            .strict_no_build_aarch64_artifacts
            .as_ref()
            .context("STRICT_NO_BUILD_AARCH64_PREFLIGHT_SNAPSHOT_MISSING")?;
        Some(validate_strict_no_build_aarch64_artifacts(
            expected,
            run_opts.arch,
            release,
        )?)
    } else {
        None
    };
    #[cfg(unix)]
    let mut strict_linked_raw_kernel_binding = None;
    #[cfg(unix)]
    let mut strict_spec_hash_loader_address = None;
    let strict_artifacts = if let Some(validated) = validated_strict_artifacts {
        #[cfg(unix)]
        {
            let (snapshot, binding) =
                StrictNoBuildAarch64LinkedRawKernelBinding::prepare(validated)?;
            let loader_address = binding.loader_address();
            strict_linked_raw_kernel_binding = Some(binding);
            strict_spec_hash_loader_address = Some(loader_address);
            Some(snapshot)
        }
        #[cfg(not(unix))]
        {
            Some(validated.snapshot)
        }
    } else {
        None
    };
    #[cfg(unix)]
    let mut strict_ram_backend_binding = if exact_primary_serial {
        Some(StrictNoBuildAarch64RamBackendBinding::prepare(
            run_opts
                .strict_no_build_aarch64_ram_backend
                .as_ref()
                .context("EXACT_PRIMARY_SERIAL_RAM_BACKEND_SNAPSHOT_MISSING")?,
        )?)
    } else {
        if run_opts.strict_no_build_aarch64_ram_backend.is_some() {
            bail!("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_OUTSIDE_EXACT_PRIMARY_SERIAL");
        }
        None
    };
    let serial_input = serial_input
        || run_opts.serial_pipe_path.is_some()
        || exact_primary_serial_runtime.is_some();
    println!("🚀 QEMU (aarch64 virt) を起動します...");
    let serial_paths = prepare_serial_log_paths("qemu-aarch64");
    let serial_log_path = serial_paths.active;
    let mut serial_capture: Option<SerialCaptureGuard> = None;
    let mut exact_serial_fifo_dump_path: Option<PathBuf> = None;
    let fifo_log_handle = run_opts.serial_fifo_log.clone();
    {
        let mut guard = fifo_log_handle.lock().unwrap();
        guard.take();
    }

    if strict_artifacts.is_none() {
        ensure_fresh_uefi_image(run_opts.arch, release)?;
    }
    let mut kernel_path = strict_artifacts
        .as_ref()
        .map(|snapshot| snapshot.uefi_image.path.clone())
        .unwrap_or_else(|| out_paths::out_uefi_path(run_opts.arch));
    if !kernel_path.exists() {
        bail!(
            "aarch64 カーネルイメージが見つかりません: {}",
            kernel_path.display()
        );
    }

    let mut qemu_cmd = resolve_aarch64_qemu_command(run_opts)?;

    let gic_version = std::env::var("KAGIROI_GIC_VERSION").unwrap_or_else(|_| "3".to_string());
    let host_os = std::env::consts::OS;
    if host_os == "macos"
        && matches!(run_opts.arch, TargetArch::Aarch64)
        && auto_virtio_input_enabled(host_os)
    {
        if std::env::var("KAGIROI_QEMU_INPUT_DISPLAY").is_err() {
            crate::env::mutation::set_var("KAGIROI_QEMU_INPUT_DISPLAY", "video0");
            println!(
                "🧪 macOS/aarch64: 既定の input display を video0 に設定します (KAGIROI_QEMU_INPUT_DISPLAY=video0)"
            );
        }
        if std::env::var("KAGIROI_VIRTIO_POINTER").is_err() {
            crate::env::mutation::set_var("KAGIROI_VIRTIO_POINTER", "mouse");
        }
    }
    let edid_on = qemu_edid_enabled(host_os);
    if !edid_on {
        println!("🧪 EDID を無効化します (KAGIROI_QEMU_EDID=on で有効化)");
    }
    let edid = if edid_on { "on" } else { "off" };
    let fb_w_val = std::env::var("KAGIROI_FB_MIN_W")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(libos_common::display_size::DisplaySize::DEFAULT.width);
    let fb_h_val = std::env::var("KAGIROI_FB_MIN_H")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(libos_common::display_size::DisplaySize::DEFAULT.height);
    let accel_env = std::env::var("KAGIROI_QEMU_ACCEL").ok().unwrap_or_default();
    let accel_hint = extra_qemu_args.join(" ").to_ascii_lowercase();
    let extra_has_accel = has_accel_arg(extra_qemu_args);
    let selected_accel = if extra_has_accel {
        None
    } else if run_opts.requires_exact_load() {
        std::env::var("KAGIROI_QEMU_ACCEL").ok()
    } else {
        select_qemu_accel(host_os, &qemu_cmd)
    };
    let use_hvf = accel_env.to_ascii_lowercase().contains("hvf")
        || accel_hint.contains("hvf")
        || matches!(selected_accel.as_deref(), Some("hvf"));
    if run_opts.requires_exact_load() && (host_os != "macos" || !use_hvf) {
        bail!("STRICT_NO_BUILD_AARCH64_MACOS_HVF_REQUIRED");
    }
    // The desktop consumes its BootInfo DTB from x0. QEMU's generic ELF
    // loader enters this bare-metal image with x0=0, including under TCG.
    // Its raw Arm kernel boot path passes the generated machine description.
    let desktop_tcg = run_opts.desktop && selected_accel.as_deref() == Some("tcg");
    let detached_archive = strict_artifacts.is_none()
        && !use_hvf
        && !desktop_tcg
        && crate::util::boot_archive::from_path(&kernel_path)?.is_some();
    if use_hvf || desktop_tcg || detached_archive {
        kernel_path = match strict_artifacts.as_ref() {
            Some(_snapshot) => {
                #[cfg(unix)]
                {
                    strict_linked_raw_kernel_binding
                        .as_ref()
                        .context("STRICT_NO_BUILD_AARCH64_KERNEL_LINKED_SNAPSHOT_MISSING")?
                        .projected_path()
                }
                #[cfg(not(unix))]
                {
                    bail!("STRICT_NO_BUILD_AARCH64_EXACT_FD_UNSUPPORTED_HOST")
                }
            }
            None => ensure_raw_kernel_image(&kernel_path)?,
        };
    }
    let smp_count = {
        let explicit_or_env = smp.or_else(|| {
            std::env::var("KAGIROI_QEMU_SMP")
                .ok()
                .and_then(|v| v.trim().parse::<u8>().ok())
        });
        explicit_or_env.unwrap_or(4).max(1)
    };
    let ram_profile = run_opts
        .strict_no_build_aarch64_ram_backend
        .as_ref()
        .map(|ram| ram.profile)
        .unwrap_or_else(|| {
            // A live CLI and a compiler run beside the initialized desktop and
            // share the one-GiB development rootfs. A Windows desktop also
            // hosts Wine services and private, relocated PE image pages.
            Aarch64VmRam::development(
                crate::cmd::build::dawn_browser_engines(),
                crate::cmd::build::dawn_codex_workspace_requested(),
                std::env::var_os("KAGIROI_CODEX_NATIVE_PACKAGE").is_some(),
                crate::cmd::build::windows_desktop_layout(run_opts.desktop),
            )
        });
    if ram_profile == Aarch64VmRam::ColdOsBuild {
        anyhow::ensure!(
            run_opts.initial_export_capture
                && run_opts.initial_export_storage
                && run_opts.initial_export_window.is_cold_image(),
            "COLD_OS_BUILD_RAM_REQUIRES_PRIVATE_BUILD"
        );
    }
    let mut qemu_args: Vec<String> = vec![
        "-machine".into(),
        format!("virt,gic-version={}", gic_version),
        "-smp".into(),
        smp_count.to_string(),
        "-m".into(),
        ram_profile.mib().to_string(),
        "-kernel".into(),
        kernel_path.display().to_string(),
        "-no-reboot".into(),
    ];
    let mut exact_primary_serial_plan = if exact_primary_serial_runtime.is_some() {
        Some(exact_serial_chardev::ExactPrimarySerialChardevPlanV1::new()?)
    } else {
        None
    };
    #[cfg(unix)]
    let mut exact_load_qmp_plan = if exact_primary_serial {
        Some(exact_load_qmp::ExactLoadQmpPlanV1::new()?)
    } else {
        None
    };
    #[cfg(unix)]
    let mut private_channels = if exact_primary_serial {
        None
    } else {
        Some(desktop_channels::PrivateChannels::new()?)
    };
    #[cfg(not(unix))]
    bail!("PRIVATE_QMP_UNSUPPORTED_HOST");
    let mut host_view_lane = None;
    #[cfg(unix)]
    if let (Some(channels), true) = (private_channels.as_mut(), run_opts.host_view.is_some()) {
        if serial_input {
            bail!("DESKTOP_WORKBENCH_OWNS_SERIAL_INPUT");
        }
        let (args, lane) = channels.open_serial_input(&serial_log_path)?;
        qemu_args.extend(args);
        host_view_lane = Some(lane);
    }
    if !serial_input && host_view_lane.is_none() {
        qemu_args.push("-serial".into());
        qemu_args.push(format!("file:{}", serial_log_path.display()));
    }
    if !has_cpu_arg(extra_qemu_args) {
        let cpu_override = std::env::var("KAGIROI_QEMU_CPU").ok();
        let cpu = cpu_override.unwrap_or_else(|| {
            if use_hvf {
                "host".to_string()
            } else {
                "cortex-a72".to_string()
            }
        });
        qemu_args.push("-cpu".to_string());
        qemu_args.push(cpu);
    }

    // Modern virtio-mmio (v2) を有効化（DisplayOS の virtio-mmio トランスポート向け）。
    let legacy_forced = qemu_args
        .iter()
        .chain(extra_qemu_args.iter())
        .any(|s| s.contains("virtio-mmio.force-legacy"));
    if !legacy_forced {
        // aarch64 virtio-mmio 全体を legacy に倒すと、GPU/input/network まで巻き込む。
        // blk は device 単位で disable-modern=on を既定付与して扱うため、
        // global force-legacy の既定は off に保つ。
        let legacy_value = default_virtio_mmio_force_legacy();
        qemu_args.push("-global".to_string());
        qemu_args.push(format!("virtio-mmio.force-legacy={}", legacy_value));
    }

    qemu_args.extend(network_plan.no_nic_args().iter().map(|arg| arg.to_string()));
    if network_plan.managed_netdev {
        let mut netdev = network_plan.user_netdev();
        if let Some(path) = crate::qemu::callback::selected(extra_qemu_args)? {
            for port in [1455, 1456] {
                netdev.push_str(&format!(
                    ",guestfwd=tcp:10.0.2.100:{port}-cmd:/usr/bin/nc -U {}",
                    path.display()
                ));
            }
            let launch = path.with_file_name("launch.sock");
            netdev.push_str(&format!(
                ",guestfwd=tcp:10.0.2.100:1457-cmd:/usr/bin/nc -U {}",
                launch.display()
            ));
        }
        if let Some(path) = crate::qemu::callback::drawing_peer(extra_qemu_args)? {
            if path
                .to_str()
                .is_some_and(|s| s.starts_with("/tmp/kagiroi-index-fixture-"))
            {
                netdev.push_str(",restrict=on");
            }
            netdev.push_str(&format!(
                ",guestfwd=tcp:10.0.2.100:1458-cmd:/usr/bin/nc -U {}",
                path.display()
            ));
        }
        netdev.push_str(&network_plan.hostfwd_options());
        qemu_args.push("-netdev".to_string());
        qemu_args.push(netdev);
        if let Some(dump) = run_opts.net_dump.as_ref() {
            qemu_args.push("-object".to_string());
            qemu_args.push(format!(
                "filter-dump,id=net0dump,netdev=net0,file={}",
                dump.display()
            ));
        }
        qemu_args.push("-device".to_string());
        // NetworkOS consumes modern PCI registers. Keep the NIC behind
        // the same non-bypass IOMMU as the other desktop PCI devices.
        let nic = if run_opts.desktop && run_opts.pci_iommu_input {
            if extra_qemu_args
                .iter()
                .any(|arg| arg.starts_with("virtio-blk-pci,drive=desktop-disk,"))
            {
                "virtio-net-pci,id=desktop-net,netdev=net0,addr=0x5,romfile=,vectors=0,iommu_platform=on,disable-legacy=on"
            } else {
                "virtio-net-pci,id=desktop-net,netdev=net0,addr=0x6,romfile=,vectors=0,iommu_platform=on,disable-legacy=on"
            }
        } else {
            "virtio-net-device,netdev=net0,bus=virtio-mmio-bus.1"
        };
        qemu_args.push(nic.to_string());
    }

    let has_gpu = qemu_args
        .iter()
        .chain(extra_qemu_args.iter())
        .any(|s| qemu_device_arg_is_virtio_gpu(s));
    if !has_gpu || gpu_probe_requested {
        qemu_args.push("-device".to_string());
        qemu_args.push(format!(
            "virtio-gpu-device,id=video0,bus=virtio-mmio-bus.2,edid={},xres={},yres={}",
            edid, fb_w_val, fb_h_val
        ));
    }

    let input_args: Vec<_> = qemu_args
        .iter()
        .chain(extra_qemu_args.iter())
        .cloned()
        .collect();
    // Fixed exact-load profiles may own the PCI set. The Dawn diagnostic
    // needs its IOMMU bindings to activate graphics and sends no input.
    #[cfg(unix)]
    let keyboard_program = run_opts.fixed_key_input.is_some();
    #[cfg(not(unix))]
    let keyboard_program = false;
    let dawn_visual = run_opts.initial_export_dawn_visual;
    if dawn_visual {
        anyhow::ensure!(
            run_opts.initial_export_capture && run_opts.pci_iommu_input && !keyboard_program,
            "DAWN_VISUAL_QEMU_PROFILE_INVALID"
        );
    }
    validate_pci_iommu_input_runner_args(
        &input_args,
        run_opts.pci_iommu_input,
        run_opts.requires_exact_load()
            && !(keyboard_program || dawn_visual || run_opts.initial_export_storage),
    )?;
    let mut virtio_input_active = qemu_args.iter().chain(extra_qemu_args.iter()).any(|s| {
        s.contains("virtio-keyboard-device")
            || s.contains("virtio-mouse-device")
            || s.contains("virtio-tablet-device")
    }) || run_opts.pci_iommu_input;
    if automatic_input_transports(
        run_opts.pci_iommu_input,
        auto_virtio_input_enabled(host_os),
        false,
    )
    .0 && !virtio_input_active
    {
        let mmio_display_suffix_kbd = input_display_suffix_mmio(host_os);
        let virtio_kbd = virtio_kbd_enabled();
        let virtio_ptr = virtio_pointer_enabled();
        let mmio_display_suffix_ptr = input_display_suffix_mmio(host_os);
        if virtio_kbd {
            qemu_args.push("-device".to_string());
            let mut dev = "virtio-keyboard-device,id=virtio-kbd0,bus=virtio-mmio-bus.3".to_string();
            if let Some(ref suffix) = mmio_display_suffix_kbd {
                dev.push_str(suffix);
            }
            qemu_args.push(dev);
        }

        if virtio_ptr {
            let kind = virtio_pointer_kind(host_os);
            qemu_args.push("-device".to_string());
            let mut dev = format!(
                "virtio-{}-device,id=virtio-{}0,bus=virtio-mmio-bus.4",
                kind, kind
            );
            if let Some(ref suffix) = mmio_display_suffix_ptr {
                dev.push_str(suffix);
            }
            qemu_args.push(dev);
        }
        virtio_input_active = virtio_kbd || virtio_ptr;
    }

    let usb_input = automatic_input_transports(
        run_opts.pci_iommu_input,
        false,
        auto_usb_input_enabled(host_os, virtio_input_active),
    )
    .1;
    let usb_kbd = usb_kbd_enabled(usb_input);
    let usb_ptr = usb_ptr_enabled(usb_input);
    let usb_any = usb_kbd || usb_ptr;
    if usb_any {
        let has_usb_ctrl = qemu_args.iter().chain(extra_qemu_args.iter()).any(|s| {
            s == "-usb"
                || s.contains("qemu-xhci")
                || s.contains("nec-usb-xhci")
                || s.contains("usb-ehci")
        });
        if !has_usb_ctrl {
            qemu_args.push("-device".to_string());
            qemu_args.push("qemu-xhci".to_string());
        }
        if usb_ptr {
            qemu_args.extend(
                ["-device", "usb-tablet,id=usbptr0"]
                    .iter()
                    .map(|s| s.to_string()),
            );
        }
        if usb_kbd {
            qemu_args.extend(
                ["-device", "usb-kbd,id=usbkbd0"]
                    .iter()
                    .map(|s| s.to_string()),
            );
        }
        if virtio_input_active {
            println!(
                "🧪 usb input enabled (kbd={} ptr={}, virtio-input と併用)",
                usb_kbd as u8, usb_ptr as u8
            );
        } else {
            println!(
                "🧪 usb input enabled (kbd={} ptr={})",
                usb_kbd as u8, usb_ptr as u8
            );
        }
    } else {
        println!(
            "🧪 USB 入力を無効化します (KAGIROI_USB_INPUT/KAGIROI_USB_KBD/KAGIROI_USB_PTR で有効)"
        );
    }

    // Phase 0.5: inject spec_hash + loader blob (IOMMU flags included) when needed.
    let has_fw_cfg =
        has_spec_hash_fw_cfg_arg(&qemu_args) || has_spec_hash_fw_cfg_arg(extra_qemu_args);
    let has_loader =
        has_spec_hash_loader_arg(&qemu_args) || has_spec_hash_loader_arg(extra_qemu_args);
    let fido_port = extra_qemu_args.windows(2).any(|pair| {
        pair[0] == "-fw_cfg" && pair[1] == "name=opt/kagiroi/fido_transport,string=mmio6-port1-v1"
    });
    let fido_probe = extra_qemu_args.windows(2).any(|pair| {
        pair[0] == "-fw_cfg" && pair[1] == "name=opt/kagiroi/fido_probe,string=init-getinfo-v1"
    });
    if fido_probe && !fido_port {
        bail!("FIDO diagnostic requires the explicitly selected FIDO console");
    }
    if fido_port && (has_loader || run_opts.requires_exact_load()) {
        bail!("FIDO port requires the desktop loader generated for this run");
    }
    let spec_path = PathBuf::from("gen/spec_hash.hex");
    let spec_hex = if spec_path.exists() {
        fs::read_to_string(&spec_path)
            .ok()
            .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    if !has_fw_cfg {
        if let Some(hex) = spec_hex.as_deref() {
            println!("🔒 SPEC_HASH: fw_cfg opt/kagiroi/spec_hash (string) enabled");
            qemu_args.push("-fw_cfg".to_string());
            qemu_args.push(format!("name=opt/kagiroi/spec_hash,string={}", hex));
        } else if spec_path.exists() {
            println!("⚠️ SPEC_HASH: gen/spec_hash.hex read failed; skip fw_cfg string");
        }
    }
    let unix_epoch_seconds = host_unix_epoch_seconds();
    inject_unix_epoch_seconds_fw_cfg_arg_with(&mut qemu_args, extra_qemu_args, unix_epoch_seconds);
    #[cfg(unix)]
    let mut strict_linked_spec_hash_loader_binding = None;
    if !has_loader {
        let iommu_on = has_fw_cfg_flag(&qemu_args, "kagiroi/iommu_on")
            || has_fw_cfg_flag(extra_qemu_args, "kagiroi/iommu_on");
        let iommu_backend_virtio = has_fw_cfg_flag(&qemu_args, "kagiroi/iommu_backend_virtio")
            || has_fw_cfg_flag(extra_qemu_args, "kagiroi/iommu_backend_virtio");
        // SPEC_HASH itself can be provided via fw_cfg string only. The auxiliary
        // loader blob is required for the aarch64 loader-only IOMMU flags.
        let need_loader =
            fido_port || iommu_on || iommu_backend_virtio || unix_epoch_seconds.is_some();
        if need_loader {
            if spec_hex.is_none() && spec_path.exists() {
                println!("⚠️ SPEC_HASH: gen/spec_hash.hex read failed; loader blob only");
            }
            #[cfg(unix)]
            let (loader_path, loader_sym_addr) = if run_opts.requires_exact_load() {
                let loader_sym_addr = strict_spec_hash_loader_address
                    .context("STRICT_NO_BUILD_AARCH64_LOADER_ADDRESS_MISSING")?;
                let binding = StrictNoBuildLinkedSpecHashLoaderBinding::prepare(
                    spec_hex.as_deref(),
                    iommu_on,
                    iommu_backend_virtio,
                    unix_epoch_seconds,
                )?;
                let loader_path = binding.projected_path().to_path_buf();
                strict_linked_spec_hash_loader_binding = Some(binding);
                (loader_path, loader_sym_addr)
            } else {
                let loader = write_spec_hash_loader_blob(
                    spec_hex.as_deref(),
                    iommu_on,
                    iommu_backend_virtio,
                    unix_epoch_seconds,
                    fido_port,
                    fido_probe,
                )?;
                let loader_sym_addr = if is_elf_file(&kernel_path) {
                    resolve_spec_hash_loader_addr(&kernel_path)?
                } else {
                    let elf_path = kernel_elf_path(run_opts.arch, release);
                    if !elf_path.exists() {
                        bail!(
                            "spec_hash loader: ELF が見つかりません (raw しかない?): {}",
                            elf_path.display()
                        );
                    }
                    resolve_spec_hash_loader_addr(&elf_path)?
                };
                (loader, loader_sym_addr)
            };
            #[cfg(not(unix))]
            let (loader_path, loader_sym_addr) = {
                let loader = write_spec_hash_loader_blob(
                    spec_hex.as_deref(),
                    iommu_on,
                    iommu_backend_virtio,
                    unix_epoch_seconds,
                    fido_port,
                    fido_probe,
                )?;
                let loader_sym_addr = if is_elf_file(&kernel_path) {
                    resolve_spec_hash_loader_addr(&kernel_path)?
                } else {
                    let elf_path = kernel_elf_path(run_opts.arch, release);
                    if !elf_path.exists() {
                        bail!(
                            "spec_hash loader: ELF が見つかりません (raw しかない?): {}",
                            elf_path.display()
                        );
                    }
                    resolve_spec_hash_loader_addr(&elf_path)?
                };
                (loader, loader_sym_addr)
            };
            println!(
                "🔒 SPEC_HASH: loader addr=0x{:x} file={}",
                loader_sym_addr,
                loader_path.display()
            );
            qemu_args.push("-device".to_string());
            #[cfg(unix)]
            if let Some(binding) = strict_linked_spec_hash_loader_binding.as_ref() {
                qemu_args.push(strict_linked_spec_hash_loader_arg(loader_sym_addr, binding));
            } else {
                qemu_args.push(format!(
                    "loader,addr=0x{:x},file={},force-raw=on",
                    loader_sym_addr,
                    loader_path.display()
                ));
            }
            #[cfg(not(unix))]
            qemu_args.push(format!(
                "loader,addr=0x{:x},file={},force-raw=on",
                loader_sym_addr,
                loader_path.display()
            ));
        }
    }

    if let Some(hotload) = run_opts.dev_hotload.as_ref() {
        println!(
            "🔥 dev-service-hotload: service={} addr=0x{:x} capsule={} elf_sha256={}",
            hotload.service,
            hotload.physical_address,
            hotload.capsule_path.display(),
            hotload.elf_sha256
        );
        qemu_args.push("-device".to_string());
        qemu_args.push(format!(
            "loader,addr=0x{:x},file={},force-raw=on",
            hotload.physical_address,
            hotload.capsule_path.display()
        ));
    }

    if let Some(plan) = exact_primary_serial_plan.as_mut() {
        plan.append_qemu_args(&mut qemu_args)?;
        let log_dir = ensure_log_dir();
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_else(|_| Duration::from_secs(0))
            .as_micros();
        let dump_path = log_dir.join(format!("serial.exact-{}-{ts}.log", std::process::id()));
        {
            let mut guard = fifo_log_handle.lock().unwrap();
            *guard = Some(dump_path.clone());
        }
        exact_serial_fifo_dump_path = Some(dump_path);
    } else if fido_port && !fido_probe {
        // User verification may include account input and a PIN. The GUI
        // remains interactive; the guest UART has no host reader or file.
        qemu_args.extend(["-serial", "null"].map(String::from));
    } else if serial_input {
        if let Some(pipe_path) = run_opts.serial_pipe_path.as_ref() {
            let resolved_path = if pipe_path.is_absolute() {
                pipe_path.clone()
            } else {
                std::env::current_dir()?.join(pipe_path)
            };
            if let Some(parent) = resolved_path.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!(
                        "serial pipe 用ディレクトリの作成に失敗しました: {}",
                        parent.display()
                    )
                })?;
            }
            for suffix in ["in", "out"] {
                let mut candidate = resolved_path.clone();
                candidate.set_extension(suffix);
                if candidate.exists() {
                    let _ = fs::remove_file(&candidate);
                }
                #[cfg(unix)]
                {
                    let c_path = CString::new(candidate.as_os_str().as_bytes())
                        .expect("serial pipe path to CString");
                    let ret = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
                    if ret != 0 {
                        let err = io::Error::last_os_error();
                        println!(
                            "⚠️ serial pipe mkfifo 失敗 ({}): {}",
                            candidate.display(),
                            err
                        );
                    }
                }
            }
            let mut out_path = resolved_path.clone();
            out_path.set_extension("out");
            let log_path = serial_log_path.clone();
            let fifo_dump_path = {
                let log_dir = ensure_log_dir();
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_else(|_| Duration::from_secs(0))
                    .as_micros();
                log_dir.join(format!("serial.fifo-{}-{ts}.log", std::process::id()))
            };
            {
                let mut guard = fifo_log_handle.lock().unwrap();
                *guard = Some(fifo_dump_path.clone());
            }
            serial_capture = Some(start_serial_capture(
                out_path,
                log_path,
                fifo_dump_path.clone(),
            )?);
            let chardev_arg = format!(
                "pipe,id={},path={}",
                SERIAL_RINGBUF_ID,
                resolved_path.display()
            );
            qemu_args.extend(["-chardev", &chardev_arg].iter().map(|s| s.to_string()));
            qemu_args.extend(
                ["-serial", &format!("chardev:{}", SERIAL_RINGBUF_ID)]
                    .iter()
                    .map(|s| s.to_string()),
            );
        } else {
            let ringbuf_arg = format!(
                "ringbuf,id={},size={},logfile={}",
                SERIAL_RINGBUF_ID,
                SERIAL_RINGBUF_SIZE,
                serial_log_path.display()
            );
            let serial_arg = format!("chardev:{}", SERIAL_RINGBUF_ID);
            qemu_args.extend(["-chardev", &ringbuf_arg].iter().map(|s| s.to_string()));
            qemu_args.extend(["-serial", &serial_arg].iter().map(|s| s.to_string()));
        }
    }

    // On aarch64, we still want true headless operation even when serial_input (FIFO) is enabled
    // for autoscript / RemoteOps bring-up. Combine `-display none -nographic` with serial pipe.
    let use_headless = run_opts.headless;
    let use_gui = !run_opts.headless;
    // VNC has no local QEMU window to focus. Launching System Events here can
    // leave an orphaned osascript after the guest has already stopped.
    let local_window_backend = !display_backend_override(run_opts)
        .as_deref()
        .is_some_and(|backend| backend.starts_with("vnc"));
    if host_os == "macos" && use_gui && local_window_backend {
        let target_w = fb_w_val;
        let target_h = fb_h_val;
        let auto_click = std::env::var("KAGIROI_QEMU_AUTO_CLICK")
            .ok()
            .map(|v| {
                let val = v.trim().to_ascii_lowercase();
                !(val == "0" || val == "off" || val == "false")
            })
            .unwrap_or(true);
        let click_x = 100 + (target_w / 2);
        let click_y = 80 + (target_h / 2);
        let qemu_process_name = qemu_cmd.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(600));
            let script = format!(
                r#"tell application "System Events"
    repeat 50 times
        set targetProc to missing value
        try
            set targetProc to first process whose name contains "{qemu_process_name}"
        end try
        if targetProc is missing value then
            try
                set targetProc to first process whose name contains "QEMU"
            end try
        end if
        if targetProc is not missing value then
            tell targetProc
                try
                    set frontmost to true
                    set size of window 1 to {{{{ {}, {} }}}}
                    set position of window 1 to {{100, 80}}
                    delay 0.1
                    if {} then
                        try
                            click at {{{}, {}}}
                        end try
                    end if
                end try
            end tell
            exit repeat
        end if
        delay 0.1
    end repeat
end tell"#,
                target_w, target_h, auto_click as u8, click_x, click_y
            );
            match Command::new("osascript").arg("-e").arg(script).status() {
                Ok(status) if !status.success() => {
                    println!(
                        "⚠️ macOS のウィンドウ自動前面化/クリックに失敗しました (osascript status={}). Accessibility を有効にするか、このメッセージを無視して手動で操作してください。",
                        status.code().unwrap_or(-1)
                    );
                }
                Err(err) => {
                    println!(
                        "⚠️ macOS のウィンドウ自動前面化/クリック呼び出しに失敗しました: {}",
                        err
                    );
                }
                _ => {}
            }
        });
    }
    if host_os == "macos" && use_gui && use_hvf && virtio_input_active {
        // macOS/HVF の QMP input-send-event は display デバイス宛てが安定するため、
        // 既定は video0 に寄せる。
        let input_display_disabled = std::env::var("KAGIROI_QEMU_INPUT_DISPLAY")
            .ok()
            .map(|v| {
                let v = v.trim().to_ascii_lowercase();
                v.is_empty() || v == "none" || v == "off"
            })
            .unwrap_or(false);
        if input_display_disabled {
            let pointer_kind = virtio_pointer_kind(host_os);
            if std::env::var("KAGIROI_QMP_INPUT_DEVICE").is_err() {
                crate::env::mutation::set_var("KAGIROI_QMP_INPUT_DEVICE", "virtio-kbd0");
            }
            if std::env::var("KAGIROI_QMP_INPUT_DEVICE_KEY").is_err() {
                crate::env::mutation::set_var("KAGIROI_QMP_INPUT_DEVICE_KEY", "virtio-kbd0");
            }
            if std::env::var("KAGIROI_QMP_INPUT_DEVICE_POINTER").is_err() {
                let dev = if pointer_kind == "mouse" {
                    "virtio-mouse0"
                } else {
                    "virtio-tablet0"
                };
                crate::env::mutation::set_var("KAGIROI_QMP_INPUT_DEVICE_POINTER", dev);
            }
        } else {
            if std::env::var("KAGIROI_QMP_INPUT_DEVICE").is_err() {
                crate::env::mutation::set_var("KAGIROI_QMP_INPUT_DEVICE", "video0");
            }
            if std::env::var("KAGIROI_QMP_INPUT_DEVICE_KEY").is_err() {
                crate::env::mutation::set_var("KAGIROI_QMP_INPUT_DEVICE_KEY", "video0");
            }
            if std::env::var("KAGIROI_QMP_INPUT_DEVICE_POINTER").is_err() {
                crate::env::mutation::set_var("KAGIROI_QMP_INPUT_DEVICE_POINTER", "video0");
            }
            if std::env::var("KAGIROI_QMP_INPUT_HEAD").is_err() {
                crate::env::mutation::set_var("KAGIROI_QMP_INPUT_HEAD", "0");
            }
        }
        // NOTE: macOS/HVF では head を付けた input-send-event が
        // qemu-fixed-text-console 経由でクラッシュする事例があるため、
        // 既定では head を付与しない（必要なら環境変数で明示）。
        if aarch64_stdin_bridge_enabled(run_opts.requires_exact_load(), true)
            && std::env::var("KAGIROI_STDIN_BRIDGE").is_err()
        {
            crate::env::mutation::set_var("KAGIROI_STDIN_BRIDGE", "1");
        }
    }
    // Exact captures send through their owned serial or fixed-input port.
    // Keep interactive defaults out of the environment of a subsequent boot.
    if host_os == "macos" && use_headless && use_hvf && virtio_input_active && !exact_primary_serial
    {
        let pointer_kind = virtio_pointer_kind(host_os);
        if std::env::var("KAGIROI_QMP_INPUT_DEVICE").is_err() {
            crate::env::mutation::set_var("KAGIROI_QMP_INPUT_DEVICE", "virtio-kbd0");
        }
        if std::env::var("KAGIROI_QMP_INPUT_DEVICE_KEY").is_err() {
            crate::env::mutation::set_var("KAGIROI_QMP_INPUT_DEVICE_KEY", "virtio-kbd0");
        }
        if std::env::var("KAGIROI_QMP_INPUT_DEVICE_POINTER").is_err() {
            let dev = if pointer_kind == "mouse" {
                "virtio-mouse0"
            } else {
                "virtio-tablet0"
            };
            crate::env::mutation::set_var("KAGIROI_QMP_INPUT_DEVICE_POINTER", dev);
        }
        if aarch64_stdin_bridge_enabled(run_opts.requires_exact_load(), true)
            && std::env::var("KAGIROI_STDIN_BRIDGE").is_err()
        {
            crate::env::mutation::set_var("KAGIROI_STDIN_BRIDGE", "1");
        }
    }
    if let Some(args) = aarch64_headless_display_args(run_opts, exact_primary_serial) {
        qemu_args.extend(args.iter().map(|s| s.to_string()));
    } else {
        let display_backend = if let Some(override_backend) = display_backend_override(run_opts) {
            override_backend
        } else if host_os == "macos" {
            let default_full_grab = default_full_grab(host_os, virtio_input_active, usb_any);
            cocoa_display_arg_with_gl(default_full_grab, run_opts.screendump_active)
        } else {
            "sdl".to_string()
        };
        qemu_args.extend(["-display", &display_backend].iter().map(|s| s.to_string()));
    }

    let mut gdb_capture = run_opts
        .gdb_capture
        .as_ref()
        .map(|config| {
            crate::qemu::gdb_capture::CaptureSession::prepare(config, release, run_opts.timeout)
        })
        .transpose()?;
    if let Some(capture) = gdb_capture.as_mut() {
        if let Some(executable) = capture.bind_bootstrap_qemu(&qemu_cmd)? {
            qemu_cmd = executable
                .to_str()
                .context("GDB_CAPTURE_BOOTSTRAP_QEMU_PATH_INVALID")?
                .to_owned();
        }
        qemu_args.extend(capture.qemu_args());
    }

    if !extra_qemu_args.is_empty() {
        println!("🧪 追加QEMU引数: {}", extra_qemu_args.join(" "));
        qemu_args.extend(extra_qemu_args.iter().cloned());
    }

    // Reserve fixed PCI slots (IOMMU and input) before QEMU assigns a free
    // address to the optional disk, including on the ordinary run entry.
    if let Some(cfg) = virtio_blk.as_ref() {
        storage::apply_virtio_blk_profile(
            cfg,
            &mut qemu_args,
            run_opts.arch,
            run_opts.pci_iommu_input,
        );
    }

    if !extra_has_accel {
        if let Some(accel) = selected_accel.as_deref() {
            println!("🧪 QEMU accel: {}", accel);
            qemu_args.push("-accel".to_string());
            qemu_args.push(accel.to_string());
        }
    }

    let mut guest_execution_epoch = None;
    #[cfg(unix)]
    if exact_primary_serial {
        strict_ram_backend_binding
            .as_ref()
            .context("EXACT_PRIMARY_SERIAL_RAM_BACKEND_BINDING_MISSING")?
            .rewrite_qemu_args(&mut qemu_args)?;
        exact_load_qmp_plan
            .as_mut()
            .context("EXACT_LOAD_QMP_PLAN_MISSING")?
            .append_qemu_args(&mut qemu_args)?;
    }

    #[cfg(unix)]
    if let Some(channels) = private_channels.as_ref() {
        qemu_args.extend(channels.qmp_args());
        println!("🧭 QMP: この起動のプロセスだけが持つ接続（ポートもファイルもありません）");
    }

    append_initial_export_network_disabled_args(run_opts, &mut qemu_args)?;

    println!("QEMU command: {qemu_cmd} {}", qemu_args.join(" "));

    let ts_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let run_id = format!("{:?}-{}", run_opts.arch, ts_unix_ms);
    if let Some(log_dir) = serial_log_path.parent() {
        if let Some(hotload) = run_opts.dev_hotload.as_ref() {
            match serde_json::to_string(hotload) {
                Ok(json) => {
                    crate::env::mutation::set_var("KAGIROI_DEV_HOTLOAD_RUN_META_JSON", json)
                }
                Err(err) => println!("WARN: failed to serialize dev hotload run meta ({err})"),
            }
        } else {
            crate::env::mutation::remove_var("KAGIROI_DEV_HOTLOAD_RUN_META_JSON");
        }
        let meta = RunMeta {
            run_id: run_id.clone(),
            boot_id: format!("boot-{:?}-{}", run_opts.arch, ts_unix_ms),
            git_commit: run_meta_git_commit(run_opts, exact_primary_serial)?,
            ts_unix_ms,
            arch: format!("{:?}", run_opts.arch),
            qemu_binary: qemu_cmd.clone(),
            qemu_args: qemu_args.clone(),
            serial_log: serial_log_path.display().to_string(),
        };
        write_run_meta(log_dir, &meta);
    }

    let stderr_path = run_opts
        .qemu_stderr_log
        .as_ref()
        .cloned()
        .or_else(|| std::env::var("KAGIROI_QEMU_STDERR").ok().map(PathBuf::from));
    let stderr = if let Some(path) = stderr_path.as_ref() {
        println!("🧾 QEMU stderr log: {}", path.display());
        Some(Stdio::from(
            std::fs::File::create(path).context("stderr log file create failed")?,
        ))
    } else {
        None
    };

    let strict_qemu_mapped_executable_verifier = if run_opts.requires_exact_load() {
        Some(
            qemu_mapped_executable::QemuMappedExecutableVerifierV2::prepare(
                &run_opts
                    .strict_no_build_qemu_executable_snapshot
                    .as_ref()
                    .context("STRICT_NO_BUILD_QEMU_EXECUTABLE_SNAPSHOT_MISSING")?
                    .executable,
            )?,
        )
    } else {
        None
    };
    #[cfg(unix)]
    let strict_qemu_executable_binding = if run_opts.requires_exact_load() {
        Some(StrictNoBuildQemuExecutableBinding::prepare(
            run_opts
                .strict_no_build_qemu_executable_snapshot
                .as_ref()
                .context("STRICT_NO_BUILD_QEMU_EXECUTABLE_SNAPSHOT_MISSING")?,
        )?)
    } else {
        None
    };
    let mut qemu_command = Command::new(qemu_cmd.as_str());
    if run_opts.requires_exact_load() {
        remove_qemu_dynamic_loader_environment(&mut qemu_command, std::env::vars_os());
    }
    qemu_command.args(&qemu_args);
    #[cfg(unix)]
    if let Some(binding) = strict_linked_raw_kernel_binding.as_ref() {
        binding.revalidate_before_spawn()?;
    }
    #[cfg(unix)]
    if let Some(binding) = strict_ram_backend_binding.as_mut() {
        binding.bind_to_command(&mut qemu_command)?;
    }
    #[cfg(unix)]
    if let Some(binding) = strict_qemu_executable_binding {
        binding.bind_to_command(&mut qemu_command)?;
    }
    #[cfg(unix)]
    let mut exact_primary_serial_session = if let Some(plan) = exact_primary_serial_plan.as_mut() {
        let session = plan.bind_to_command(&mut qemu_command)?;
        let reader = session.try_clone_reader()?;
        let fifo_dump_path = exact_serial_fifo_dump_path
            .clone()
            .context("EXACT_PRIMARY_SERIAL_CAPTURE_PATH_MISSING")?;
        serial_capture = Some(start_exact_serial_capture(
            reader,
            serial_log_path.clone(),
            fifo_dump_path,
        )?);
        Some(session)
    } else {
        None
    };
    #[cfg(unix)]
    let mut exact_load_qmp_host = if let Some(plan) = exact_load_qmp_plan.as_mut() {
        Some(plan.bind_to_command(&mut qemu_command)?)
    } else {
        None
    };
    #[cfg(unix)]
    let private_qmp_host = private_channels
        .take()
        .map(|channels| channels.bind_to_command(&mut qemu_command));
    #[cfg(not(unix))]
    if exact_primary_serial_plan.is_some() {
        bail!("EXACT_PRIMARY_SERIAL_UNSUPPORTED_HOST");
    }
    qemu_command.stdout(Stdio::inherit());
    qemu_command.stderr(stderr.unwrap_or_else(Stdio::inherit));
    let one_shot_qemu_command = qemu_child::QemuChildCommand::new(qemu_command)
        .with_lifecycle_observation(child_lifecycle_observation.clone());
    let one_shot_qemu_command = if run_opts.requires_exact_load()
        || exact_primary_serial_runtime.is_some()
        || gdb_capture.is_some()
    {
        one_shot_qemu_command.require_process_start_identity()
    } else {
        one_shot_qemu_command
    };
    let mut child = one_shot_qemu_command
        .spawn()
        .context("QEMU (aarch64) の起動に失敗しました")?;
    #[cfg(target_os = "macos")]
    if run_opts.desktop && use_gui && !run_opts.requires_exact_load() {
        child.keep_desktop_active();
    }
    let mut qemu_child_resumed = !run_opts.requires_exact_load();
    let mut strict_process_identity = None;
    if run_opts.requires_exact_load() {
        let (process_id, process_start_identity) = {
            let (process_id, process_start_identity) = child.exact_process_start_identity()?;
            (process_id, process_start_identity.to_string())
        };
        let verified_stopped_qemu = strict_qemu_mapped_executable_verifier
            .as_ref()
            .context("STRICT_NO_BUILD_QEMU_MAPPED_EXECUTABLE_VERIFIER_MISSING")?
            .verify_and_hold_stopped(process_id, &process_start_identity)
            .context("STRICT_NO_BUILD_QEMU_MAPPED_EXECUTABLE_IDENTITY_INVALID")?;
        verified_stopped_qemu
            .resume()
            .context("STRICT_NO_BUILD_QEMU_MAPPED_EXECUTABLE_RESUME_FAILED")?;
        qemu_child_resumed = true;
        strict_process_identity = Some((process_id, process_start_identity));
    }

    let mut qmp_connection = if exact_primary_serial {
        #[cfg(unix)]
        {
            Some(
                exact_load_qmp_host
                    .take()
                    .context("EXACT_LOAD_QMP_HOST_SESSION_MISSING")?
                    .into_connection_with_tick(|| {
                        if let Some(status) = child
                            .try_wait()
                            .context("EXACT_LOAD_QMP_HANDSHAKE_LIVENESS_CHECK_FAILED")?
                        {
                            bail!("EXACT_LOAD_QMP_QEMU_EXITED_DURING_HANDSHAKE: status={status}");
                        }
                        Ok(())
                    })?,
            )
        }
        #[cfg(not(unix))]
        {
            bail!("EXACT_LOAD_QMP_UNSUPPORTED_HOST")
        }
    } else {
        #[cfg(unix)]
        {
            let host = private_qmp_host.context("PRIVATE_QMP_HOST_MISSING")?;
            match QmpConnection::from_connected_unix_with_timeout_and_tick(
                host,
                qmp_establish_timeout_for_args(&qemu_args),
                || match child.try_wait()? {
                    Some(status) => bail!("QEMU exited before QMP was ready: {status}"),
                    None => Ok(()),
                },
            ) {
                Ok(conn) => Some(conn),
                Err(err) => {
                    println!("⚠️ QMP 接続を確立できませんでした: {err}");
                    None
                }
            }
        }
        #[cfg(not(unix))]
        {
            None
        }
    };

    if exact_primary_serial {
        #[cfg(unix)]
        {
            let exact_gate = (|| -> Result<()> {
                if let Some(status) = child
                    .try_wait()
                    .context("EXACT_LOAD_QMP_PRE_VERIFY_LIVENESS_CHECK_FAILED")?
                {
                    bail!("EXACT_LOAD_QMP_QEMU_EXITED_BEFORE_VERIFY: status={status}");
                }
                let connection = qmp_connection
                    .as_mut()
                    .context("EXACT_LOAD_QMP_CONNECTION_MISSING")?;
                require_exact_load_qmp_status(
                    connection,
                    false,
                    &["prelaunch", "paused"],
                    "EXACT_LOAD_QMP_PRE_VERIFY",
                )?;

                let raw = strict_linked_raw_kernel_binding
                    .as_ref()
                    .context("STRICT_NO_BUILD_AARCH64_KERNEL_LINKED_SNAPSHOT_MISSING")?;
                raw.revalidate_linked_identity()?;
                let mut loader_expected = match strict_linked_spec_hash_loader_binding.as_ref() {
                    Some(binding) => {
                        binding.revalidate_linked()?;
                        Some((
                            strict_spec_hash_loader_address
                                .context("STRICT_NO_BUILD_AARCH64_LOADER_ADDRESS_MISSING")?,
                            binding.expected_bytes()?,
                        ))
                    }
                    None => None,
                };
                let ram = strict_ram_backend_binding
                    .as_ref()
                    .context("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_BINDING_MISSING")?;
                ram.revalidate_retained()?;
                strict_exact_load_ranges_do_not_overlap(
                    STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
                    raw.expected_len(),
                    loader_expected
                        .as_ref()
                        .map(|(address, bytes)| (*address, bytes.len() as u64)),
                    ram_profile.bytes(),
                )?;
                let (process_id, process_start_identity) = strict_process_identity
                    .as_ref()
                    .context("EXACT_LOAD_QMP_PROCESS_IDENTITY_MISSING")?;
                let raw_load_witness = ram.verify_private_load_at(
                    raw.private_identity(),
                    STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
                    *process_id,
                    process_start_identity,
                    "STRICT_NO_BUILD_AARCH64_KERNEL_RAM",
                )?;
                if let Some((address, expected)) = loader_expected.as_ref() {
                    ram.verify_bytes_at(
                        *address,
                        expected,
                        "STRICT_NO_BUILD_AARCH64_SPEC_HASH_LOADER_RAM",
                    )?;
                }
                if let Some((_, expected)) = loader_expected.as_mut() {
                    expected.fill(0);
                }
                require_exact_load_qmp_status(
                    connection,
                    false,
                    &["prelaunch", "paused"],
                    "EXACT_LOAD_QMP_POST_VERIFY",
                )?;
                let initial_export_authority = strict_linked_raw_kernel_binding
                    .as_mut()
                    .context("STRICT_NO_BUILD_AARCH64_KERNEL_LINKED_SNAPSHOT_MISSING")?
                    .consume_after_verified_load(
                        raw_load_witness,
                        *process_id,
                        process_start_identity,
                    )?;
                if let Some(gpu) = run_opts.gpu_probe_run.as_ref() {
                    gpu.admit_paused(
                        initial_export_authority
                            .as_ref()
                            .context("GPU_PROBE_LOADED_KERNEL_OWNER_REQUIRED")?,
                        *process_id,
                        process_start_identity,
                        connection,
                    )?;
                }
                if let Some(binding) = strict_linked_spec_hash_loader_binding.as_mut() {
                    binding.consume_after_verified_load()?;
                }
                ram.revalidate_retained()?;
                // The exact hello-hotload diagnostic lets LLDB install its source-bound
                // breakpoint while the verified guest is still paused. The
                // retained process/session is live; no guest progress is claimed.
                // Its original budget includes debugger setup and every ACK.
                if !hello_hotload_debugger && !gpu_debugger {
                    connection
                        .send_execute_with_response("cont", None, "cont", Duration::from_secs(5))
                        .context("EXACT_LOAD_QMP_CONT_FAILED")?;
                    require_exact_load_qmp_status(
                        connection,
                        true,
                        &["running"],
                        "EXACT_LOAD_QMP_POST_CONT",
                    )?;
                }
                if let Some(status) = child
                    .try_wait()
                    .context("EXACT_LOAD_QMP_POST_CONT_LIVENESS_CHECK_FAILED")?
                {
                    bail!("EXACT_LOAD_QMP_QEMU_EXITED_AFTER_CONT: status={status}");
                }
                let (process_id, process_start_identity) = strict_process_identity
                    .as_ref()
                    .context("EXACT_LOAD_QMP_PROCESS_IDENTITY_MISSING")?;
                let execution_epoch = exact_primary_serial_runtime
                    .as_ref()
                    .context("EXACT_PRIMARY_SERIAL_RUNTIME_MISSING")?
                    .install_started(
                        exact_primary_serial_session
                            .take()
                            .context("EXACT_PRIMARY_SERIAL_SESSION_MISSING")?,
                        *process_id,
                        process_start_identity,
                        true,
                        initial_export_authority,
                    )?;
                guest_execution_epoch = Some(execution_epoch);
                Ok(())
            })();
            if let Err(error) = exact_gate {
                if let Err(cleanup_error) =
                    stop_qemu_with_reason(&mut child, &mut qmp_connection, "exact-load-gate-failed")
                {
                    return Err(
                        error.context(format!("EXACT_LOAD_QMP_CLEANUP_FAILED: {cleanup_error:#}"))
                    );
                }
                return Err(error);
            }
        }
        #[cfg(not(unix))]
        bail!("EXACT_LOAD_QMP_UNSUPPORTED_HOST");
    }

    let start = guest_execution_epoch.unwrap_or_else(Instant::now);

    let mut stdin_rx: Option<mpsc::Receiver<String>> = None;
    if aarch64_stdin_bridge_enabled(
        run_opts.requires_exact_load(),
        stdin_bridge_enabled(host_os, use_gui),
    ) {
        println!("⌨️ stdin bridge: 標準入力を QMP 経由で送信します (終了: Ctrl+D)");
        let (tx, rx) = mpsc::channel::<String>();
        stdin_rx = Some(rx);
        std::thread::spawn(move || {
            let mut buf = String::new();
            let stdin = std::io::stdin();
            loop {
                buf.clear();
                if stdin.read_line(&mut buf).is_err() {
                    break;
                }
                if buf.is_empty() {
                    break;
                }
                if tx.send(buf.clone()).is_err() {
                    break;
                }
            }
        });
    }

    let mut timed_state = TimedActionState::new(timed_actions);
    if let Err(err) = timed_state.run_initial(&mut qmp_connection) {
        let stop_result = stop_qemu_with_reason(
            &mut child,
            &mut qmp_connection,
            "fatal-timed-action-initial",
        );
        return Err(qemu_timed_action_failure_after_stop(
            err,
            QemuTimedActionFailureStage::Initial,
            qemu_child_resumed,
            run_opts.requires_exact_load(),
            stop_result,
        ));
    }
    if let Some(capture) = gdb_capture.as_mut() {
        let (pid, start_identity) = child.exact_process_start_identity()?;
        let start_identity = start_identity.to_owned();
        let fixed_workload = run_opts
            .gdb_capture
            .as_ref()
            .is_some_and(|config| config.fixed_autoscript().is_some());
        // The debugger waits for a workload breakpoint. Drive the same owned
        // timed state while waiting, otherwise its trigger can never execute.
        // Special QMP census capture and fixed workloads are mutually exclusive.
        let result = if fixed_workload || hello_hotload_debugger || gpu_debugger {
            capture.capture(pid, &start_identity, start, None, || {
                timed_state.run_due(start.elapsed(), &mut qmp_connection)?;
                Ok(child.try_wait()?.is_none())
            })
        } else {
            capture.capture(pid, &start_identity, start, qmp_connection.as_mut(), || {
                Ok(child.try_wait()?.is_none())
            })
        };
        if let Err(error) = result {
            let stop_result =
                stop_qemu_with_reason(&mut child, &mut qmp_connection, "gdb-capture-failed");
            stop_result.context("GDB capture failed and QEMU stop failed")?;
            return Err(error);
        }
        if fixed_workload {
            stop_qemu_with_reason(&mut child, &mut qmp_connection, "gdb-workload-observed")?;
        }
    }

    let host_view_feeder = match (run_opts.host_view.as_ref(), host_view_lane) {
        (Some(options), Some(lane)) => Some(crate::cmd::desktop_host_view::HostViewFeeder::start(
            lane, options, &run_id,
        )?),
        _ => None,
    };

    let mut trace_stopper = SerialTraceStopper::from_env();

    let mut timed_out = false;
    let exit_status = if let Some(limit) = run_opts.timeout {
        println!("[TIMEOUT] watchdog armed: {}s", limit.as_secs());
        loop {
            if let Some(st) = child.try_wait().context("QEMUの終了待ちに失敗しました")?
            {
                break Some(st);
            }
            if let (Some(feeder), Some(qmp)) = (host_view_feeder.as_ref(), qmp_connection.as_mut())
            {
                feeder.observe_resets(qmp)?;
            }
            let elapsed = start.elapsed();
            if let Some(rx) = stdin_rx.as_ref() {
                while let Ok(line) = rx.try_recv() {
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Some(conn) = qmp_connection.as_mut() {
                        match conn.send_line_qcode(trimmed) {
                            Ok(()) => println!("⌨️ stdin->QMP: {}", trimmed),
                            Err(err) => println!("⚠️ stdin->QMP 送信失敗 ({err})"),
                        }
                    } else {
                        println!("⚠️ stdin->QMP: 接続が無いため送信できません: {}", trimmed);
                    }
                }
            }
            if let Err(err) = timed_state.run_due(elapsed, &mut qmp_connection) {
                let stop_result =
                    stop_qemu_with_reason(&mut child, &mut qmp_connection, "fatal-timed-action");
                return Err(qemu_timed_action_failure_after_stop(
                    err,
                    QemuTimedActionFailureStage::Runtime,
                    qemu_child_resumed,
                    run_opts.requires_exact_load(),
                    stop_result,
                ));
            }
            if let (Some(visuals), Some(qmp), Some(runtime), Some(timeout)) = (
                run_opts.gpu_visual_capture.as_ref(),
                qmp_connection.as_mut(),
                exact_primary_serial_runtime.as_ref(),
                run_opts.timeout,
            ) {
                let observed = visuals
                    .lock()
                    .map_err(|_| anyhow::anyhow!("GPU_VISUAL_OBSERVER_POISONED"))
                    .and_then(|mut visual| visual.tick(qmp, runtime, timeout));
                if let Err(error) = observed {
                    let stopped = stop_qemu_with_reason(
                        &mut child,
                        &mut qmp_connection,
                        "gpu-visual-observation-unknown",
                    );
                    return Err(qemu_timed_action_failure_after_stop(
                        error,
                        QemuTimedActionFailureStage::Runtime,
                        qemu_child_resumed,
                        run_opts.requires_exact_load(),
                        stopped,
                    ));
                }
            }
            #[cfg(unix)]
            if let (Some(port), Some(qmp)) =
                (run_opts.fixed_key_input.as_ref(), qmp_connection.as_mut())
            {
                if let Err(error) = port.service(qmp) {
                    let stopped = stop_qemu_with_reason(
                        &mut child,
                        &mut qmp_connection,
                        "fixed-key-input-unknown",
                    );
                    return Err(qemu_timed_action_failure_after_stop(
                        error,
                        QemuTimedActionFailureStage::Runtime,
                        qemu_child_resumed,
                        run_opts.requires_exact_load(),
                        stopped,
                    ));
                }
            }
            if let Some(stopper) = trace_stopper.as_mut() {
                if let Some(reason) = stopper.scan_path(&serial_log_path)? {
                    println!("🟢 serial trace stop pattern detected: {reason}");
                    break stop_qemu_with_reason(
                        &mut child,
                        &mut qmp_connection,
                        format!("serial-trace-stop:{reason}").as_str(),
                    )?;
                }
            }
            if elapsed >= limit {
                timed_out = true;
                println!("⏱️ QEMU をタイムアウトで停止します...");
                break stop_qemu_with_reason(&mut child, &mut qmp_connection, "timeout")?;
            }
            thread::sleep(Duration::from_millis(100));
        }
    } else {
        loop {
            if let Some(st) = child.try_wait().context("QEMUの終了待ちに失敗しました")?
            {
                break Some(st);
            }
            if let (Some(feeder), Some(qmp)) = (host_view_feeder.as_ref(), qmp_connection.as_mut())
            {
                feeder.observe_resets(qmp)?;
            }
            let elapsed = start.elapsed();
            if let Some(rx) = stdin_rx.as_ref() {
                while let Ok(line) = rx.try_recv() {
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Some(conn) = qmp_connection.as_mut() {
                        match conn.send_line_qcode(trimmed) {
                            Ok(()) => println!("⌨️ stdin->QMP: {}", trimmed),
                            Err(err) => println!("⚠️ stdin->QMP 送信失敗 ({err})"),
                        }
                    } else {
                        println!("⚠️ stdin->QMP: 接続が無いため送信できません: {}", trimmed);
                    }
                }
            }
            if let Err(err) = timed_state.run_due(elapsed, &mut qmp_connection) {
                let stop_result =
                    stop_qemu_with_reason(&mut child, &mut qmp_connection, "fatal-timed-action");
                return Err(qemu_timed_action_failure_after_stop(
                    err,
                    QemuTimedActionFailureStage::Runtime,
                    qemu_child_resumed,
                    run_opts.requires_exact_load(),
                    stop_result,
                ));
            }
            if let (Some(visuals), Some(qmp), Some(runtime), Some(timeout)) = (
                run_opts.gpu_visual_capture.as_ref(),
                qmp_connection.as_mut(),
                exact_primary_serial_runtime.as_ref(),
                run_opts.timeout,
            ) {
                let observed = visuals
                    .lock()
                    .map_err(|_| anyhow::anyhow!("GPU_VISUAL_OBSERVER_POISONED"))
                    .and_then(|mut visual| visual.tick(qmp, runtime, timeout));
                if let Err(error) = observed {
                    let stopped = stop_qemu_with_reason(
                        &mut child,
                        &mut qmp_connection,
                        "gpu-visual-observation-unknown",
                    );
                    return Err(qemu_timed_action_failure_after_stop(
                        error,
                        QemuTimedActionFailureStage::Runtime,
                        qemu_child_resumed,
                        run_opts.requires_exact_load(),
                        stopped,
                    ));
                }
            }
            #[cfg(unix)]
            if let (Some(port), Some(qmp)) =
                (run_opts.fixed_key_input.as_ref(), qmp_connection.as_mut())
            {
                if let Err(error) = port.service(qmp) {
                    let stopped = stop_qemu_with_reason(
                        &mut child,
                        &mut qmp_connection,
                        "fixed-key-input-unknown",
                    );
                    return Err(qemu_timed_action_failure_after_stop(
                        error,
                        QemuTimedActionFailureStage::Runtime,
                        qemu_child_resumed,
                        run_opts.requires_exact_load(),
                        stopped,
                    ));
                }
            }
            if let Some(stopper) = trace_stopper.as_mut() {
                if let Some(reason) = stopper.scan_path(&serial_log_path)? {
                    println!("🟢 serial trace stop pattern detected: {reason}");
                    break stop_qemu_with_reason(
                        &mut child,
                        &mut qmp_connection,
                        format!("serial-trace-stop:{reason}").as_str(),
                    )?;
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
    };

    drop(host_view_feeder);
    // Reap/custody-close QEMU before joining the capture worker. Capture
    // closeout is bounded, but a capture error must never bypass child reap.
    let child_finish_result = child.finish();
    let serial_capture_result = if let Some(capture) = serial_capture {
        capture.finish()
    } else {
        Ok(())
    };
    let fifo_dump_path = {
        let guard = fifo_log_handle.lock().unwrap();
        guard.clone()
    };
    let sanitize_result = sanitize_serial_logs(&serial_log_path, fifo_dump_path.as_deref());

    let prior_exit_status_observed = exit_status.is_some();
    let child_finish_status_observed = child_finish_result.is_ok();
    let post_child_closeout_error = |stage: &'static str, error: anyhow::Error| {
        qemu_post_child_closeout_error(
            stage,
            error,
            &child_lifecycle_observation,
            prior_exit_status_observed,
            child_finish_status_observed,
        )
    };
    serial_capture_result
        .map_err(|error| post_child_closeout_error("serial_capture_finish", error))?;
    sanitize_result.map_err(|error| post_child_closeout_error("serial_sanitize", error))?;
    let owned_exit_status = child_finish_result
        .map_err(|error| post_child_closeout_error("child_custody_finish", error))?;
    if let Some(observed) = exit_status {
        debug_assert_eq!(observed, owned_exit_status);
    }
    Ok(QemuRunOutcome {
        status: Some(owned_exit_status),
        timed_out,
        duration: start.elapsed(),
        mapped_executable_identity_verified: run_opts.requires_exact_load(),
    })
}

#[cfg(test)]
mod typed_timed_action_failure_tests {
    use super::*;

    #[test]
    fn shell_ready_primary_is_preserved_as_exact_timed_action_failure() {
        let primary = anyhow::Error::new(crate::qemu::autoscript::ShellReadyFailure::new(
            crate::qemu::autoscript::ShellReadyFailureKind::MarkerNotObserved,
            "cmd-ack(serial)",
            "route 0",
        ))
        .context("timed-action wrapper");
        let error = qemu_timed_action_failure_after_stop(
            primary,
            QemuTimedActionFailureStage::Runtime,
            true,
            true,
            Ok(None),
        );
        let failure = error
            .downcast_ref::<QemuTimedActionFailure>()
            .expect("typed timed-action failure");

        assert_eq!(failure.stage, QemuTimedActionFailureStage::Runtime);
        assert_eq!(
            failure.reason,
            QemuTimedActionFailureReason::ShellReadyFailed
        );
        assert!(failure.qemu_child_spawned && failure.qemu_child_resumed);
        assert!(!failure.qemu_child_terminal_observed);
        assert!(
            error
                .downcast_ref::<crate::qemu::autoscript::ShellReadyFailure>()
                .is_some(),
            "typed shell-ready cause must remain in the error chain"
        );
    }

    #[test]
    fn non_shell_failure_remains_typed_without_string_classification() {
        let error = qemu_timed_action_failure_after_stop(
            anyhow::anyhow!("synthetic action failure containing shell_ready_failed text"),
            QemuTimedActionFailureStage::Initial,
            true,
            true,
            Ok(None),
        );
        let failure = error
            .downcast_ref::<QemuTimedActionFailure>()
            .expect("typed timed-action failure");

        assert_eq!(
            failure.reason,
            QemuTimedActionFailureReason::TimedActionFailed,
            "diagnostic text must not classify the typed reason"
        );
    }

    #[test]
    fn qemu_child_lifecycle_terminal_witness_upgrades_finish_receipt_error() {
        let observation = QemuChildLifecycleObservation::default();
        observation.mark_spawned();
        observation.mark_terminal_observed();
        let error = qemu_post_child_closeout_error(
            "child_custody_finish",
            anyhow::anyhow!("forced terminal receipt failure"),
            &observation,
            false,
            false,
        );
        let failure = error
            .downcast_ref::<QemuPostTerminalAuxiliaryFailure>()
            .expect("terminal witness must type the post-finish receipt failure");

        assert_eq!(failure.stage, "child_custody_finish");
    }
}

#[cfg(test)]
mod aarch64_force_legacy_tests {
    use super::{
        RunOptions, aarch64_stdin_bridge_enabled, default_virtio_mmio_force_legacy,
        qemu_device_arg_is_virtio_gpu, remove_qemu_dynamic_loader_environment, run_meta_git_commit,
    };
    use std::process::Command;

    #[test]
    fn screendump_headless_uses_no_window_even_with_a_display_override() {
        let mut options = RunOptions {
            headless: true,
            screendump_active: true,
            display_backend: Some("cocoa".into()),
            ..RunOptions::default()
        };
        assert_eq!(
            super::aarch64_headless_display_args(&options, false).unwrap(),
            ["-display", "none", "-nographic"]
        );
        assert_eq!(
            super::aarch64_headless_display_args(&options, true).unwrap(),
            ["-display", "none"]
        );
        options.headless = false;
        assert!(super::aarch64_headless_display_args(&options, false).is_none());
    }

    #[test]
    fn initial_export_disables_default_network_and_rejects_composed_network_options() {
        let opts = RunOptions {
            initial_export_capture: true,
            ..RunOptions::default()
        };
        let mut args = vec!["-machine".to_string(), "virt".to_string()];
        super::append_initial_export_network_disabled_args(&opts, &mut args).unwrap();
        assert_eq!(&args[2..], ["-nic", "none"]);
        assert!(super::append_initial_export_network_disabled_args(&opts, &mut args).is_err());
        for input in [
            vec!["-netdev", "user,id=n0"],
            vec!["-nic=user"],
            vec!["-net", "user"],
            vec!["-netdev=socket,id=n0"],
        ] {
            let mut args: Vec<String> = input.into_iter().map(str::to_string).collect();
            let before = args.clone();
            assert!(super::append_initial_export_network_disabled_args(&opts, &mut args).is_err());
            assert_eq!(args, before);
        }
        let network = RunOptions {
            with_net: true,
            ..opts.clone()
        };
        assert!(
            super::append_initial_export_network_disabled_args(&network, &mut Vec::new()).is_err()
        );
        let mut unrelated = vec!["-netdev".into(), "user,id=n0".into()];
        super::append_initial_export_network_disabled_args(&RunOptions::default(), &mut unrelated)
            .unwrap();
        assert_eq!(unrelated, ["-netdev", "user,id=n0"]);
    }

    #[test]
    fn default_force_legacy_stays_off() {
        assert_eq!(default_virtio_mmio_force_legacy(), "off");
    }

    #[test]
    fn aarch64_runner_default_memory_is_2gib() {
        use super::WindowsLayout::{Arm64Browser, Arm64Chrome, Standard};
        assert_eq!(super::Aarch64VmRam::Standard.mib(), 2048);
        assert_eq!(super::Aarch64VmRam::DawnDevelopment.mib(), 4096);
        assert_eq!(
            super::Aarch64VmRam::development(Some("chromium"), false, true, Standard).mib(),
            6144
        );
        assert_eq!(
            super::Aarch64VmRam::development(Some("chromium"), false, false, Standard).mib(),
            4096
        );
        assert_eq!(
            super::Aarch64VmRam::development(Some("firefox"), false, true, Standard).mib(),
            4096
        );
        assert_eq!(
            super::Aarch64VmRam::development(None, false, true, Standard).mib(),
            2048
        );
        assert_eq!(
            super::Aarch64VmRam::development(None, false, false, Arm64Browser).mib(),
            4096
        );
        assert_eq!(
            super::Aarch64VmRam::development(None, false, false, Standard).mib(),
            2048
        );
        assert_eq!(
            super::Aarch64VmRam::development(None, false, false, Arm64Chrome).mib(),
            6144
        );
    }

    #[test]
    fn aarch64_runner_treats_vulkan_transport_devices_as_gpu_override() {
        assert!(qemu_device_arg_is_virtio_gpu(
            "virtio-gpu-rutabaga,blob=true,hostmem=256M"
        ));
        assert!(qemu_device_arg_is_virtio_gpu("virtio-gpu-venus"));
        assert!(qemu_device_arg_is_virtio_gpu("virtio-gpu-device,id=video0"));
        assert!(!qemu_device_arg_is_virtio_gpu("virtio-keyboard-device"));
    }

    #[test]
    fn pci_iommu_input_disables_automatic_mmio_and_usb_without_changing_fixed_profiles() {
        let default = RunOptions::default();
        assert!(!default.pci_iommu_input);
        assert_eq!(
            super::automatic_input_transports(true, true, true),
            (false, false)
        );
        assert_eq!(
            super::automatic_input_transports(false, true, true),
            (true, true)
        );
        assert_eq!(
            super::automatic_input_transports(false, false, true),
            (false, true)
        );
    }

    #[test]
    fn a_verified_load_never_connects_the_host_stdin() {
        assert!(!aarch64_stdin_bridge_enabled(true, true));
        assert!(!aarch64_stdin_bridge_enabled(false, false));
        assert!(aarch64_stdin_bridge_enabled(false, true));
    }

    #[test]
    fn exact_primary_serial_run_meta_requires_only_prevalidated_workspace_head() {
        let valid = RunOptions {
            prevalidated_workspace_head: Some("a".repeat(40)),
            ..RunOptions::default()
        };
        assert_eq!(
            run_meta_git_commit(&valid, true).expect("prevalidated exact HEAD"),
            Some("a".repeat(40))
        );
        let missing = RunOptions::default();
        assert!(run_meta_git_commit(&missing, true).is_err());
        let uppercase = RunOptions {
            prevalidated_workspace_head: Some("A".repeat(40)),
            ..RunOptions::default()
        };
        assert!(run_meta_git_commit(&uppercase, true).is_err());
        assert!(run_meta_git_commit(&valid, false).is_err());
    }

    #[test]
    fn strict_qemu_child_removes_dynamic_loader_injection_environment() {
        let mut command = Command::new("qemu-system-aarch64");
        remove_qemu_dynamic_loader_environment(
            &mut command,
            [
                ("DYLD_INSERT_LIBRARIES", "/tmp/inject.dylib"),
                ("LD_PRELOAD", "/tmp/inject.so"),
                ("PATH", "/usr/bin"),
            ],
        );
        for forbidden in ["DYLD_INSERT_LIBRARIES", "LD_PRELOAD"] {
            let state = command
                .get_envs()
                .find(|(key, _)| *key == std::ffi::OsStr::new(forbidden))
                .map(|(_, value)| value);
            assert!(matches!(state, Some(None)), "{forbidden} must be removed");
        }
        assert!(
            command
                .get_envs()
                .all(|(key, _)| key != std::ffi::OsStr::new("PATH")),
            "unrelated child environment remains inherited",
        );
    }

    #[test]
    fn physical_account_signin_discards_uart_before_fifo_or_file_capture() {
        let source = include_str!("aarch64_runner.rs");
        let branch = source
            .split_once("} else if fido_port && !fido_probe {")
            .unwrap()
            .1
            .split_once("} else if serial_input {")
            .unwrap()
            .0;
        assert!(branch.contains("qemu_args.extend([\"-serial\", \"null\"].map(String::from))"));
        assert!(!branch.contains("capture"));
    }
}

#[cfg(all(test, unix))]
mod strict_no_build_aarch64_tests {
    use super::strict_no_build_raw_projection_tests::synthetic_aarch64_elf;
    use super::{
        Aarch64VmRam, RunOptions, SPEC_HASH_LOADER_LEN, STRICT_FD_TEST_LOCK,
        STRICT_LINKED_SNAPSHOT_COPY_BYTES_READ, STRICT_LINKED_SNAPSHOT_POST_COPY_BYTES_READ,
        STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES, STRICT_NO_BUILD_AARCH64_RAM_BASE,
        STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS, StrictNoBuildAarch64ArtifactSnapshot,
        StrictNoBuildAarch64LinkedRawKernelBinding, StrictNoBuildAarch64RamBackendBinding,
        StrictNoBuildAarch64ValidatedArtifacts, StrictNoBuildLinkedSpecHashLoaderBinding,
        StrictNoBuildQemuExecutableBinding, StrictNoBuildVerifiedLoadWitness,
        capture_strict_no_build_aarch64_artifacts_at, capture_strict_no_build_aarch64_ram_backend,
        open_strict_no_build_artifact, prepare_qemu_executable_private_snapshot,
        qemu_executable_identity_from_metadata, resolve_aarch64_qemu_command,
        resolve_strict_spec_hash_loader_addr_from_verified_file,
        strict_exact_load_ranges_do_not_overlap, strict_linked_spec_hash_loader_arg,
        validate_strict_no_build_aarch64_artifacts_at,
    };
    use sha2::{Digest, Sha256};
    use std::fs::{self, File, FileTimes, OpenOptions};
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
    use std::path::Path;
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::Ordering as AtomicOrdering;
    use std::time::{Duration, Instant, SystemTime};

    static STRICT_ENV_TEST_LOCK: crate::env::mutation::TestEnvLock =
        crate::env::mutation::TestEnvLock::new();

    fn lock_strict_fd_tests() -> std::sync::MutexGuard<'static, ()> {
        STRICT_FD_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    macro_rules! assert_not_impl_any {
        ($type:ty: $($trait:path),+ $(,)?) => {
            const _: fn() = || {
                trait AmbiguousIfImpl<A> {
                    fn some_item() {}
                }
                impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
                $(
                    {
                        #[allow(dead_code)]
                        struct Invalid;
                        impl<T: ?Sized + $trait> AmbiguousIfImpl<Invalid> for T {}
                    }
                )+
                let _ = <$type as AmbiguousIfImpl<_>>::some_item;
            };
        };
    }

    assert_not_impl_any!(StrictNoBuildAarch64LinkedRawKernelBinding: Clone, Copy);
    assert_not_impl_any!(StrictNoBuildVerifiedLoadWitness: Clone, Copy);

    fn write_artifact(path: &Path, bytes: &[u8], modified_secs: u64) {
        fs::write(path, bytes).expect("write artifact");
        File::options()
            .write(true)
            .open(path)
            .expect("open artifact")
            .set_times(
                FileTimes::new()
                    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(modified_secs)),
            )
            .expect("set artifact time");
    }

    fn validated_raw_artifact(path: &Path) -> StrictNoBuildAarch64ValidatedArtifacts {
        let raw = open_strict_no_build_artifact(path, "raw_kernel_image")
            .expect("open exact raw artifact");
        let identity = raw.identity.clone();
        StrictNoBuildAarch64ValidatedArtifacts {
            snapshot: StrictNoBuildAarch64ArtifactSnapshot {
                guest_build: false,
                kernel_elf: identity.clone(),
                uefi_image: identity.clone(),
                raw_kernel_image: identity,
            },
            raw_kernel_file: raw.file,
            loader_address: 0x8040_0000,
            initial_export_authority: None,
        }
    }

    fn qemu_executable_identity(path: &Path) -> super::QemuExecutableIdentity {
        let payload = fs::read(path).expect("read QEMU fixture");
        qemu_executable_identity_from_metadata(
            path.to_path_buf(),
            &fs::symlink_metadata(path).expect("QEMU fixture metadata"),
            format!("sha256:{:x}", Sha256::digest(payload)),
        )
    }

    fn private_qemu_fixture_dir() -> tempfile::TempDir {
        let physical_temp_root =
            fs::canonicalize(std::env::temp_dir()).expect("resolve a symlink-free temporary root");
        let temp = tempfile::Builder::new()
            .prefix("kagiroi-qemu-executable-")
            .tempdir_in(physical_temp_root)
            .expect("private QEMU fixture directory");
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))
            .expect("private snapshot root");
        temp
    }

    fn write_private_qemu_executable_fixture(
        root: &Path,
        name: &str,
        payload: &[u8],
    ) -> std::path::PathBuf {
        let path = root.join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(&path)
            .expect("create private regular QEMU fixture");
        file.write_all(payload).expect("write QEMU fixture");
        file.sync_all().expect("sync QEMU fixture");
        drop(file);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o500)).expect("seal QEMU fixture");
        let metadata = fs::symlink_metadata(&path).expect("sealed QEMU fixture metadata");
        assert!(metadata.file_type().is_file());
        assert!(!metadata.file_type().is_symlink());
        assert_eq!(metadata.uid(), unsafe { libc::geteuid() });
        assert_eq!(metadata.mode() & 0o777, 0o500);
        assert_eq!(metadata.nlink(), 1);
        path
    }

    #[test]
    fn qemu_executable_snapshot_is_private_exact_and_preexec_bound() {
        let temp = private_qemu_fixture_dir();
        let source_path = write_private_qemu_executable_fixture(
            temp.path(),
            "qemu-source",
            b"synthetic-qemu-executable",
        );
        let source = qemu_executable_identity(&source_path);
        let snapshot_path = fs::canonicalize(temp.path())
            .expect("canonical root")
            .join("qemu-executable.snapshot");
        let snapshot = prepare_qemu_executable_private_snapshot(
            temp.path(),
            &source,
            &snapshot_path,
            "QemuExecutablePrivateSnapshotV1",
        )
        .expect("prepare exact QEMU snapshot");
        assert_eq!(snapshot.executable.path, snapshot_path);
        assert_eq!(snapshot.executable.sha256, source.sha256);
        assert_eq!(snapshot.executable.mode, 0o500);
        assert_eq!(snapshot.executable.link_count, 1);
        let missing_binary = RunOptions {
            initial_export_capture: true,
            strict_no_build_qemu_executable_snapshot: Some(snapshot.clone()),
            ..RunOptions::default()
        };
        assert!(resolve_aarch64_qemu_command(&missing_binary).is_err());
        let wrong_binary = RunOptions {
            qemu_binary: Some("qemu-system-aarch64".to_string()),
            ..missing_binary.clone()
        };
        assert!(resolve_aarch64_qemu_command(&wrong_binary).is_err());
        let exact_binary = RunOptions {
            qemu_binary: Some(snapshot_path.display().to_string()),
            ..missing_binary
        };
        assert_eq!(
            resolve_aarch64_qemu_command(&exact_binary).expect("resolve exact QEMU snapshot"),
            snapshot_path.display().to_string()
        );
        let binding = StrictNoBuildQemuExecutableBinding::prepare(&snapshot)
            .expect("bind exact QEMU snapshot");
        assert!(!super::strict_no_build_fixed_fd_reserved(
            binding.descriptor.as_raw_fd()
        ));
        assert!(
            super::strict_no_build_fd_is_close_on_exec(binding.descriptor.as_raw_fd())
                .expect("snapshot CLOEXEC")
        );

        fs::set_permissions(&snapshot_path, fs::Permissions::from_mode(0o700))
            .expect("mutate snapshot mode");
        StrictNoBuildQemuExecutableBinding::prepare(&snapshot)
            .expect_err("snapshot mutation must fail closed");
    }

    #[test]
    fn qemu_executable_snapshot_rejects_digest_symlink_inode_swap_and_collision() {
        for case in ["digest", "symlink", "inode-swap", "collision"] {
            let temp = private_qemu_fixture_dir();
            let source_path = write_private_qemu_executable_fixture(
                temp.path(),
                "qemu-source",
                b"same-qemu-bytes",
            );
            let mut source = qemu_executable_identity(&source_path);
            let snapshot_path = fs::canonicalize(temp.path())
                .expect("canonical root")
                .join("qemu-executable.snapshot");
            match case {
                "digest" => source.sha256 = format!("sha256:{}", "0".repeat(64)),
                "symlink" => {
                    let link = temp.path().join("qemu-link");
                    symlink(&source_path, &link).expect("QEMU symlink");
                    source.path = link;
                }
                "inode-swap" => {
                    let old = temp.path().join("qemu-old");
                    fs::rename(&source_path, old).expect("move original inode");
                    fs::write(&source_path, b"same-qemu-bytes").expect("write replacement inode");
                    fs::set_permissions(&source_path, fs::Permissions::from_mode(0o500))
                        .expect("seal replacement inode");
                }
                "collision" => {
                    fs::write(&snapshot_path, b"occupied").expect("occupy snapshot");
                    fs::set_permissions(&snapshot_path, fs::Permissions::from_mode(0o500))
                        .expect("seal occupied snapshot");
                }
                _ => unreachable!(),
            }
            prepare_qemu_executable_private_snapshot(
                temp.path(),
                &source,
                &snapshot_path,
                "QemuExecutablePrivateSnapshotV1",
            )
            .expect_err("QEMU custody negative must fail closed");
            let residue = fs::read_dir(temp.path())
                .expect("read snapshot root")
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(".tmp"))
                .count();
            assert_eq!(residue, 0, "temporary snapshot residue for {case}");
        }
    }

    #[test]
    fn strict_no_build_rejects_missing_uefi_without_repair() {
        let temp = tempfile::tempdir().expect("tempdir");
        let kernel = temp.path().join("kagiroi_kernel");
        let uefi = temp.path().join("uefi-aarch64.img");
        let raw = temp.path().join("uefi-aarch64.bin");
        write_artifact(&kernel, b"kernel-A", 100);
        write_artifact(&raw, b"raw-A", 300);

        let error = capture_strict_no_build_aarch64_artifacts_at(&kernel, &uefi, &raw)
            .expect_err("missing UEFI must fail closed");
        assert!(
            error
                .to_string()
                .contains("STRICT_NO_BUILD_AARCH64_ARTIFACT_MISSING: uefi_image")
        );
        assert!(!uefi.exists(), "strict check must not synthesize UEFI");
    }

    #[test]
    fn strict_no_build_rejects_older_or_mutated_uefi() {
        let temp = tempfile::tempdir().expect("tempdir");
        let kernel = temp.path().join("kagiroi_kernel");
        let uefi = temp.path().join("uefi-aarch64.img");
        let raw = temp.path().join("uefi-aarch64.bin");
        write_artifact(&kernel, b"kernel-A", 200);
        write_artifact(&uefi, b"kernel-A", 100);
        write_artifact(&raw, b"raw-A", 300);
        let stale = capture_strict_no_build_aarch64_artifacts_at(&kernel, &uefi, &raw)
            .expect_err("older UEFI must fail closed");
        assert!(
            stale
                .to_string()
                .contains("STRICT_NO_BUILD_AARCH64_UEFI_STALE")
        );

        write_artifact(&uefi, b"kernel-B", 250);
        let mutated = capture_strict_no_build_aarch64_artifacts_at(&kernel, &uefi, &raw)
            .expect_err("mutated UEFI must fail closed");
        assert!(
            mutated
                .to_string()
                .contains("STRICT_NO_BUILD_AARCH64_UEFI_MUTATED")
        );
    }

    #[test]
    fn strict_no_build_rejects_artifact_change_after_preflight() {
        let temp = tempfile::tempdir().expect("tempdir");
        let kernel = temp.path().join("kagiroi_kernel");
        let uefi = temp.path().join("uefi-aarch64.img");
        let raw = temp.path().join("uefi-aarch64.bin");
        write_artifact(&kernel, b"kernel-A", 100);
        write_artifact(&uefi, b"kernel-A", 200);
        write_artifact(&raw, b"raw-A", 300);
        let snapshot = capture_strict_no_build_aarch64_artifacts_at(&kernel, &uefi, &raw)
            .expect("fresh snapshot");

        write_artifact(&raw, b"raw-B", 300);
        let error = validate_strict_no_build_aarch64_artifacts_at(&snapshot, &kernel, &uefi, &raw)
            .expect_err("post-preflight mutation must fail closed");
        assert!(
            error
                .to_string()
                .contains("STRICT_NO_BUILD_AARCH64_ARTIFACT_CHANGED_AFTER_PREFLIGHT")
        );
    }

    #[test]
    fn strict_no_build_rejects_symlink_and_same_content_same_mtime_atomic_replacement() {
        let temp = tempfile::tempdir().expect("tempdir");
        let raw = temp.path().join("uefi-aarch64.bin");
        let symlink = temp.path().join("raw-link.bin");
        write_artifact(&raw, b"exact-raw", 300);
        std::os::unix::fs::symlink(&raw, &symlink).expect("create symlink");
        let symlink_error = open_strict_no_build_artifact(&symlink, "raw_kernel_image")
            .expect_err("symlink must fail closed");
        assert!(symlink_error.to_string().contains("ARTIFACT_TYPE_INVALID"));

        let kernel = temp.path().join("kagiroi_kernel");
        let uefi = temp.path().join("uefi-aarch64.img");
        write_artifact(&kernel, b"kernel-A", 100);
        write_artifact(&uefi, b"kernel-A", 200);
        let snapshot = capture_strict_no_build_aarch64_artifacts_at(&kernel, &uefi, &raw)
            .expect("capture exact identities");
        let replacement = temp.path().join("replacement.bin");
        write_artifact(&replacement, b"exact-raw", 300);
        fs::rename(&replacement, &raw).expect("atomic replacement");
        let replacement_error =
            validate_strict_no_build_aarch64_artifacts_at(&snapshot, &kernel, &uefi, &raw)
                .expect_err("same bytes and mtime on another inode must fail closed");
        assert!(
            replacement_error
                .to_string()
                .contains("ARTIFACT_CHANGED_AFTER_PREFLIGHT")
        );
    }

    #[test]
    fn exact_linked_kernel_snapshot_is_verified_then_consumed() {
        let _lock = lock_strict_fd_tests();
        STRICT_LINKED_SNAPSHOT_COPY_BYTES_READ.store(0, AtomicOrdering::Relaxed);
        STRICT_LINKED_SNAPSHOT_POST_COPY_BYTES_READ.store(0, AtomicOrdering::Relaxed);
        let temp = tempfile::tempdir().expect("tempdir");
        let raw = temp.path().join("uefi-aarch64.bin");
        write_artifact(&raw, b"exact-linked-qemu-kernel", 300);
        let validated = validated_raw_artifact(&raw);
        let (_snapshot, mut binding) =
            StrictNoBuildAarch64LinkedRawKernelBinding::prepare(validated)
                .expect("prepare linked raw snapshot");
        assert_eq!(
            STRICT_LINKED_SNAPSHOT_COPY_BYTES_READ.load(AtomicOrdering::Relaxed),
            binding.expected_len(),
            "the private kernel owner must be created by exactly one copy+digest pass",
        );
        binding
            .revalidate_before_spawn()
            .expect("revalidate exact kernel path before spawn");
        let private_path = binding.private.path.clone();
        let private_metadata = fs::symlink_metadata(&private_path).expect("linked raw metadata");
        assert_eq!(private_metadata.nlink(), 1);
        assert_eq!(private_metadata.mode() & 0o777, 0o400);
        fs::write(&raw, b"mutated-source").expect("mutate original source");
        binding
            .revalidate_linked_identity()
            .expect("private linked snapshot remains exact");
        assert_eq!(
            STRICT_LINKED_SNAPSHOT_POST_COPY_BYTES_READ.load(AtomicOrdering::Relaxed),
            0,
            "kernel custody after the one-pass copy must use identity plus RAM witness",
        );
        let witness = StrictNoBuildVerifiedLoadWitness {
            ram_identity: validated_raw_artifact(&raw).snapshot.raw_kernel_image,
            private_identity: binding.private_identity().clone(),
            physical_address: STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
            qemu_process_id: 42,
            qemu_process_start_identity: "test-start".to_string(),
        };
        binding
            .consume_after_verified_load(witness, 42, "test-start")
            .expect("consume verified linked snapshot");
        assert!(!private_path.exists());
        assert_eq!(
            binding
                .private
                .file
                .metadata()
                .expect("retained raw")
                .nlink(),
            0
        );
        assert!(binding.revalidate_linked_identity().is_err());
        assert_eq!(
            STRICT_LINKED_SNAPSHOT_POST_COPY_BYTES_READ.load(AtomicOrdering::Relaxed),
            0,
        );
    }

    #[test]
    fn exact_linked_loader_is_verified_then_consumed() {
        let _lock = lock_strict_fd_tests();
        let mut binding = StrictNoBuildLinkedSpecHashLoaderBinding::prepare(
            Some("0123456789abcdef"),
            true,
            false,
            Some(1_700_000_000),
        )
        .expect("prepare linked strict loader");
        let path = binding.projected_path().to_path_buf();
        let expected = binding.expected_bytes().expect("loader bytes");
        assert_eq!(expected.len(), SPEC_HASH_LOADER_LEN);
        assert!(expected.starts_with(b"kagiroi_loader=1\n"));
        assert_eq!(
            fs::symlink_metadata(&path)
                .expect("loader metadata")
                .nlink(),
            1
        );
        let argument = strict_linked_spec_hash_loader_arg(0x8040_0000, &binding);
        assert!(argument.contains(path.to_string_lossy().as_ref()));
        binding.revalidate_linked().expect("linked loader exact");
        binding
            .consume_after_verified_load()
            .expect("consume linked loader");
        assert!(!path.exists());
        assert_eq!(
            binding
                .private
                .file
                .metadata()
                .expect("retained loader")
                .nlink(),
            0
        );
    }

    #[test]
    fn exact_linked_kernel_path_supports_independent_qemu_multi_open() {
        let _lock = lock_strict_fd_tests();
        let temp = tempfile::tempdir().expect("tempdir");
        let raw = temp.path().join("uefi-aarch64.bin");
        let payload = (0_u16..=255)
            .map(|value| (value & 0xff) as u8)
            .collect::<Vec<_>>();
        write_artifact(&raw, &payload, 300);
        let validated = validated_raw_artifact(&raw);
        let (_snapshot, binding) = StrictNoBuildAarch64LinkedRawKernelBinding::prepare(validated)
            .expect("prepare linked raw snapshot");
        let projected = binding.projected_path();
        assert_eq!(projected, binding.private.path);
        assert!(!projected.starts_with("/dev/fd"));

        let mut elf_probe = File::open(&projected).expect("ELF probe open");
        let mut elf_header = [0_u8; 16];
        elf_probe
            .read_exact(&mut elf_header)
            .expect("ELF header probe");
        assert_eq!(elf_header.as_slice(), &payload[..16]);

        let mut uimage_probe = File::open(&projected).expect("uImage probe open");
        let mut uimage_header = [0_u8; 64];
        uimage_probe
            .read_exact(&mut uimage_header)
            .expect("uImage header probe");
        assert_eq!(uimage_header.as_slice(), &payload[..64]);

        let mut gzip_probe = File::open(&projected).expect("gzip probe open");
        let mut gzip_bytes = Vec::new();
        gzip_probe
            .read_to_end(&mut gzip_bytes)
            .expect("gzip full-file probe");
        assert_eq!(gzip_bytes, payload);

        let private_identity = binding.private_identity().clone();
        let mut raw_loader = File::open(&projected).expect("raw loader open");
        let mut raw_bytes = Vec::new();
        raw_loader
            .read_to_end(&mut raw_bytes)
            .expect("raw full-file load");
        assert_eq!(raw_bytes, payload);

        binding
            .revalidate_before_spawn()
            .expect("revalidate linked snapshot before spawn");
        let mut command = Command::new("/usr/bin/stat");
        let format = if cfg!(target_os = "macos") {
            ["-f", "%i:%z"]
        } else {
            ["-c", "%i:%s"]
        };
        command.args(format).arg(&projected);
        let output = command.output().expect("inspect linked kernel path");
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).expect("stat utf8").trim(),
            format!("{}:{}", private_identity.inode, private_identity.len),
        );
    }

    #[test]
    fn exact_linked_kernel_rejects_post_copy_metadata_content_and_path_drift() {
        let _lock = lock_strict_fd_tests();
        const PAYLOAD: &[u8] = b"post-copy-private-kernel";

        for case in ["hardlink", "mode", "same-bytes-write", "path-swap"] {
            let temp = tempfile::tempdir().expect("tempdir");
            let raw = temp.path().join("uefi-aarch64.bin");
            write_artifact(&raw, PAYLOAD, 300);
            let validated = validated_raw_artifact(&raw);
            let (_snapshot, binding) =
                StrictNoBuildAarch64LinkedRawKernelBinding::prepare(validated)
                    .expect("prepare linked raw snapshot");
            let private_path = binding.private.path.clone();

            crate::util::test_files::next_file_time();
            match case {
                "hardlink" => {
                    fs::hard_link(
                        &private_path,
                        binding.private.directory.path().join("snapshot-alias.bin"),
                    )
                    .expect("add hardlink");
                }
                "mode" => {
                    fs::set_permissions(&private_path, fs::Permissions::from_mode(0o600))
                        .expect("change private mode");
                }
                "same-bytes-write" => {
                    fs::set_permissions(&private_path, fs::Permissions::from_mode(0o600))
                        .expect("make private snapshot writable");
                    fs::write(&private_path, PAYLOAD).expect("rewrite identical bytes");
                    fs::set_permissions(&private_path, fs::Permissions::from_mode(0o400))
                        .expect("restore private mode");
                }
                "path-swap" => {
                    let moved = binding
                        .private
                        .directory
                        .path()
                        .join("snapshot-original.bin");
                    fs::rename(&private_path, moved).expect("move exact private inode");
                    fs::write(&private_path, PAYLOAD).expect("write same-bytes replacement");
                    fs::set_permissions(&private_path, fs::Permissions::from_mode(0o400))
                        .expect("seal replacement");
                }
                _ => unreachable!(),
            }

            assert!(
                binding.revalidate_linked_identity().is_err(),
                "{case} drift must fail closed without a content-cache fallback",
            );
        }
    }

    #[test]
    fn exact_linked_kernel_rejects_wrong_or_replayed_load_witness() {
        let _lock = lock_strict_fd_tests();
        let temp = tempfile::tempdir().expect("tempdir");
        let raw = temp.path().join("uefi-aarch64.bin");
        write_artifact(&raw, b"witness-scoped-exact-kernel", 300);
        let validated = validated_raw_artifact(&raw);
        let (_snapshot, mut binding) =
            StrictNoBuildAarch64LinkedRawKernelBinding::prepare(validated)
                .expect("prepare linked raw snapshot");
        let private_path = binding.private.path.clone();
        binding
            .revalidate_before_spawn()
            .expect("revalidate exact kernel path before spawn");

        let wrong_scope = StrictNoBuildVerifiedLoadWitness {
            ram_identity: validated_raw_artifact(&raw).snapshot.raw_kernel_image,
            private_identity: binding.private_identity().clone(),
            physical_address: STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
            qemu_process_id: 9,
            qemu_process_start_identity: "qemu-a".to_string(),
        };
        assert!(
            binding
                .consume_after_verified_load(wrong_scope, 10, "qemu-a")
                .is_err()
        );
        assert!(private_path.exists(), "wrong witness must not unlink");

        let mut wrong_identity = binding.private_identity().clone();
        wrong_identity.sha256[0] ^= 1;
        let wrong_digest_owner = StrictNoBuildVerifiedLoadWitness {
            ram_identity: validated_raw_artifact(&raw).snapshot.raw_kernel_image,
            private_identity: wrong_identity,
            physical_address: STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
            qemu_process_id: 10,
            qemu_process_start_identity: "qemu-a".to_string(),
        };
        assert!(
            binding
                .consume_after_verified_load(wrong_digest_owner, 10, "qemu-a")
                .is_err()
        );
        assert!(private_path.exists(), "wrong owner must not unlink");

        let valid = StrictNoBuildVerifiedLoadWitness {
            ram_identity: validated_raw_artifact(&raw).snapshot.raw_kernel_image,
            private_identity: binding.private_identity().clone(),
            physical_address: STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
            qemu_process_id: 10,
            qemu_process_start_identity: "qemu-a".to_string(),
        };
        binding
            .consume_after_verified_load(valid, 10, "qemu-a")
            .expect("consume exact witness once");
        assert!(!private_path.exists());
        let replay = StrictNoBuildVerifiedLoadWitness {
            ram_identity: validated_raw_artifact(&raw).snapshot.raw_kernel_image,
            private_identity: binding.private_identity().clone(),
            physical_address: STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
            qemu_process_id: 10,
            qemu_process_start_identity: "qemu-a".to_string(),
        };
        assert!(
            binding
                .consume_after_verified_load(replay, 10, "qemu-a")
                .is_err()
        );
    }

    fn initial_export_authority_page_fixture()
    -> abi::initial_image_export::InitialImageExportAuthorityPageV1 {
        use abi::initial_image_export::*;
        use abi::mapping_lease::*;
        use abi::proof::Digest256;
        let request = libos_common::artifact_stream::display_initial_image_export_request_v1();
        let mut page = InitialImageExportAuthorityPageV1 {
            magic: INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_MAGIC_V1,
            version: 1,
            size: 4096,
            creator_pid: 1,
            target_full_pid: 2,
            target_root: 0x4010_0000,
            root_generation: 19,
            address_revision: 3,
            address_space_incarnation: 4,
            export_generation: 5,
            creation_input_digest: Digest256::from_bytes([9; 32]),
            export_identity_digest: Digest256::from_bytes([7; 32]),
            region_count: 7,
            event_count: 2,
            scalar_count: 4,
            projection: InitialImageExportResourceProjectionV1 {
                resource_id: 0x8000_0010,
                rights: abi::capability::Rights::R.bits(),
            },
            events: core::array::from_fn(|i| InitialImageExportEventProjectionV1 {
                resource_id: 0xd000_0011 + i as u32,
                rights: (abi::capability::Rights::R
                    | abi::capability::Rights::W
                    | abi::capability::Rights::S)
                    .bits(),
                generation: 6 + i as u64,
            }),
            scalar_cells: InitialImageExportScalarCellsV1 {
                creation_admission_pa: 0x4008_0200,
                proc_pid_pa: 0x4008_0100,
                proc_root_pa: 0x4008_0108,
                proc_address_revision_pa: 0x4008_0110,
            },
            mapping_request: MappingLeaseBindRequestV1 {
                version: 1,
                header_len: 32,
                range_count: 7,
                client_request_id: 8,
                ..Default::default()
            },
            mapping_receipt: MappingLeaseReceiptV1 {
                version: 1,
                size: 96,
                lease_id: 9,
                client_request_id: 8,
                address_space_incarnation: 4,
                mapping_epoch: 10,
                range_count: 7,
                page_count: 134,
                span_count: 7,
                required_span_count: 7,
                ..Default::default()
            },
            regions: core::array::from_fn(|i| {
                let requested = request.regions[i];
                let byte_len = requested.byte_len;
                InitialImageExportRegionProjectionV1 {
                    index: i as u16,
                    writer_domain: requested.writer_domain,
                    guest_perms: requested.guest_perms,
                    start_va: requested.start_va,
                    byte_len,
                    allocation_generation: i as u64 + 1,
                    physical_base: 0x4020_0000 + i as u64 * 0x100000,
                    page_count: (byte_len / 4096) as u32,
                    ..Default::default()
                }
            }),
            ..Default::default()
        };
        for region in &mut page.regions {
            region.extent_digest = initial_image_export_extent_digest_v1(region);
        }
        let ranges = page.regions.map(|r| MappingLeaseRangeV1 {
            start_va: r.start_va,
            byte_len: r.byte_len,
            required_perms: r.guest_perms,
            reserved0: 0,
        });
        let spans = page.regions.map(|r| MappingLeasePhysicalSpanV1 {
            range_index: u32::from(r.index),
            first_page_index: 0,
            physical_base: r.physical_base,
            page_count: r.page_count,
            actual_perms: r.guest_perms,
        });
        page.mapping_receipt.receipt_digest = mapping_lease_receipt_digest_v1(
            &page.mapping_request,
            &ranges,
            &page.mapping_receipt,
            &spans,
        )
        .unwrap();
        validate_initial_image_export_authority_page_v1(&page).unwrap();
        page
    }

    #[test]
    fn cold_build_backend_requires_its_exact_ram_size() {
        let temp = tempfile::tempdir().unwrap();
        let backend = temp.path().join("build-ram");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&backend)
            .unwrap();
        use super::{Aarch64VmRam, capture_aarch64_ram_backend_for_profile};
        assert_eq!(Aarch64VmRam::Standard.mib(), 2048);
        assert_eq!(Aarch64VmRam::ColdOsBuild.mib(), 8192);
        for profile in [Aarch64VmRam::Standard, Aarch64VmRam::ColdOsBuild] {
            file.set_len(profile.bytes()).unwrap();
            let observed = capture_aarch64_ram_backend_for_profile(&backend, profile).unwrap();
            assert_eq!(observed.profile, profile);
            assert_eq!(
                capture_strict_no_build_aarch64_ram_backend(&backend).is_ok(),
                profile == Aarch64VmRam::Standard
            );
        }
        file.set_len(Aarch64VmRam::ColdOsBuild.bytes() - 4096)
            .unwrap();
        assert!(
            capture_aarch64_ram_backend_for_profile(&backend, Aarch64VmRam::ColdOsBuild).is_err()
        );
    }

    #[test]
    fn exact_ram_backend_binding_verifies_loaded_ranges_on_retained_inode() {
        let _lock = lock_strict_fd_tests();
        let temp = tempfile::tempdir().expect("tempdir");
        let backend = temp.path().join("ram.bin");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(&backend)
            .expect("create sparse RAM backend");
        file.set_len(STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES)
            .expect("size sparse RAM backend");
        file.sync_all().expect("sync RAM backend");
        drop(file);

        let snapshot = capture_strict_no_build_aarch64_ram_backend(&backend)
            .expect("capture exact RAM backend");
        let binding = StrictNoBuildAarch64RamBackendBinding::prepare(&snapshot)
            .expect("prepare exact RAM backend binding");
        let raw = b"loaded-raw-kernel";
        let loader = b"loaded-spec-hash-loader";
        binding
            .retained
            .write_all_at(
                raw,
                STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS - super::STRICT_NO_BUILD_AARCH64_RAM_BASE,
            )
            .expect("seed loaded raw range");
        let loader_address = 0x8040_0000;
        binding
            .retained
            .write_all_at(
                loader,
                loader_address - super::STRICT_NO_BUILD_AARCH64_RAM_BASE,
            )
            .expect("seed loaded loader range");
        binding
            .verify_digest_at(
                STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
                raw.len() as u64,
                Sha256::digest(raw).into(),
                "TEST_RAW_RAM",
            )
            .expect("verify loaded raw range");
        binding
            .verify_bytes_at(loader_address, loader, "TEST_LOADER_RAM")
            .expect("verify loaded loader range");
        assert!(
            binding
                .verify_bytes_at(loader_address, b"wrong", "TEST_WRONG_RAM")
                .is_err()
        );

        let moved = temp.path().join("ram-original.bin");
        fs::rename(&backend, &moved).expect("move bound RAM inode");
        let replacement = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&backend)
            .expect("create replacement RAM path");
        replacement
            .set_len(STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES)
            .expect("size replacement RAM path");
        assert!(
            binding
                .verify_bytes_at(loader_address, loader, "TEST_RETAINED_RAM")
                .is_ok(),
            "verification remains bound to the inherited inode, not the replaced path",
        );
    }

    #[test]
    fn exact_ram_digest_mismatch_cannot_mint_kernel_load_witness() {
        let _lock = lock_strict_fd_tests();
        let temp = tempfile::tempdir().expect("tempdir");
        let raw = temp.path().join("uefi-aarch64.bin");
        const EXPECTED: &[u8] = b"ram-witness-kernel";
        const WRONG: &[u8] = b"RAM-witness-kernel";
        assert_eq!(EXPECTED.len(), WRONG.len());
        write_artifact(&raw, EXPECTED, 300);

        let backend = temp.path().join("ram.bin");
        let backend_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(&backend)
            .expect("create sparse RAM backend");
        backend_file
            .set_len(STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES)
            .expect("size sparse RAM backend");
        backend_file
            .write_all_at(
                WRONG,
                STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS - STRICT_NO_BUILD_AARCH64_RAM_BASE,
            )
            .expect("seed wrong RAM bytes");
        backend_file.sync_all().expect("sync RAM backend");
        drop(backend_file);

        let ram_snapshot = capture_strict_no_build_aarch64_ram_backend(&backend)
            .expect("capture exact RAM backend");
        let ram = StrictNoBuildAarch64RamBackendBinding::prepare(&ram_snapshot)
            .expect("prepare exact RAM backend binding");
        let validated = validated_raw_artifact(&raw);
        let (_snapshot, kernel) = StrictNoBuildAarch64LinkedRawKernelBinding::prepare(validated)
            .expect("prepare exact kernel owner");
        let private_path = kernel.private.path.clone();
        kernel
            .revalidate_before_spawn()
            .expect("revalidate exact kernel path before spawn");

        assert!(
            ram.verify_private_load_at(
                kernel.private_identity(),
                STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
                42,
                "test-qemu-start",
                "TEST_RAW_RAM_WITNESS",
            )
            .is_err(),
            "wrong actual RAM bytes must not produce a load witness",
        );
        assert!(
            private_path.exists(),
            "failed RAM proof must not unlink custody"
        );
    }

    #[test]
    fn exact_ram_backend_pre_exec_identity_fence_allows_unchanged_inode() {
        let _lock = lock_strict_fd_tests();
        let temp = tempfile::tempdir().expect("tempdir");
        let backend = temp.path().join("ram.bin");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(&backend)
            .expect("create sparse RAM backend");
        file.set_len(STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES)
            .expect("size sparse RAM backend");
        file.sync_all().expect("sync RAM backend");
        drop(file);

        let snapshot = capture_strict_no_build_aarch64_ram_backend(&backend)
            .expect("capture exact RAM backend");
        let mut binding = StrictNoBuildAarch64RamBackendBinding::prepare(&snapshot)
            .expect("prepare exact RAM backend binding");
        let mut qemu_args = vec![format!(
            "memory-backend-file,id=kagiroi-ram,mem-path={},size={}",
            backend.display(),
            STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES,
        )];
        binding
            .rewrite_qemu_args(&mut qemu_args)
            .expect("rewrite exact RAM backend argument");
        assert_eq!(
            qemu_args,
            vec![format!(
                "memory-backend-file,id=kagiroi-ram,mem-path=/dev/fd/194,size={}",
                STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES,
            )],
        );
        let mut command = Command::new("/usr/bin/true");
        binding
            .bind_to_command(&mut command)
            .expect("bind exact RAM backend");
        assert!(
            command
                .status()
                .expect("pass exact RAM backend pre-exec fence")
                .success()
        );
    }

    #[test]
    fn qemu_executable_pre_exec_identity_fence_allows_unchanged_snapshot() {
        let temp = private_qemu_fixture_dir();
        let source_path = write_private_qemu_executable_fixture(
            temp.path(),
            "qemu-source",
            b"synthetic-qemu-executable",
        );
        let source = qemu_executable_identity(&source_path);
        let snapshot_path = fs::canonicalize(temp.path())
            .expect("canonical root")
            .join("qemu-executable.snapshot");
        let snapshot = prepare_qemu_executable_private_snapshot(
            temp.path(),
            &source,
            &snapshot_path,
            "QemuExecutablePrivateSnapshotV1",
        )
        .expect("prepare exact QEMU snapshot");
        let binding = StrictNoBuildQemuExecutableBinding::prepare(&snapshot)
            .expect("bind exact QEMU snapshot");
        let mut command = Command::new("/usr/bin/true");
        binding
            .bind_to_command(&mut command)
            .expect("install QEMU executable pre-exec fence");
        assert!(
            command
                .status()
                .expect("pass QEMU executable pre-exec fence")
                .success()
        );
    }

    #[test]
    fn exact_load_ranges_reject_overlap_and_out_of_ram() {
        assert!(
            strict_exact_load_ranges_do_not_overlap(
                STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
                0x1000,
                Some((0x5000_0000, SPEC_HASH_LOADER_LEN as u64)),
                STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES,
            )
            .is_ok()
        );
        assert!(
            strict_exact_load_ranges_do_not_overlap(
                STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
                0x2000,
                Some((STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS + 0x1000, 0x1000)),
                STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES,
            )
            .is_err()
        );
        assert!(
            strict_exact_load_ranges_do_not_overlap(
                STRICT_NO_BUILD_AARCH64_RAM_BASE,
                STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES + 1,
                None,
                STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES,
            )
            .is_err()
        );
    }

    #[test]
    fn strict_missing_loader_symbol_cannot_use_ambient_address_fallback() {
        let _env_lock = STRICT_ENV_TEST_LOCK.lock().expect("strict env test lock");
        let temp = tempfile::tempdir().expect("tempdir");
        let kernel = temp.path().join("kernel-without-loader-symbol");
        let (elf, _) = synthetic_aarch64_elf();
        write_artifact(&kernel, &elf, 300);
        let mut exact = open_strict_no_build_artifact(&kernel, "kernel_elf")
            .expect("open exact ELF without loader symbol");
        let previous = std::env::var_os("KAGIROI_SPEC_HASH_LOADER_ADDR");
        crate::env::mutation::set_var("KAGIROI_SPEC_HASH_LOADER_ADDR", "0xdeadbeef");
        let result = resolve_strict_spec_hash_loader_addr_from_verified_file(
            &mut exact.file,
            &exact.identity,
        );
        if let Some(previous) = previous {
            crate::env::mutation::set_var("KAGIROI_SPEC_HASH_LOADER_ADDR", previous);
        } else {
            crate::env::mutation::remove_var("KAGIROI_SPEC_HASH_LOADER_ADDR");
        }
        let error = result.expect_err("ambient address must not rescue missing exact ELF symbol");
        let rendered = error.to_string();
        assert_eq!(
            rendered,
            "STRICT_NO_BUILD_AARCH64_EL1_STACK_CONTRACT_INVALID"
        );
        let causes = error.chain().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            causes,
            vec![
                "STRICT_NO_BUILD_AARCH64_EL1_STACK_CONTRACT_INVALID".to_string(),
                "AARCH64_EL1_STACK_SYMBOL_MISSING: __el1_stacks_start".to_string(),
            ],
            "unexpected strict missing-symbol error chain"
        );
        assert!(
            causes.iter().all(|cause| !cause.contains("0xdeadbeef")),
            "ambient loader address leaked into strict error chain: {causes:?}"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn initial_export_exact_load_lease_handoff_is_used_by_joined_capture_worker()
    -> anyhow::Result<()> {
        use super::exact_serial_chardev::{
            EXACT_SERIAL_TEST_LOCK_V1, ExactPrimarySerialChardevPlanV1, ExactPrimarySerialRuntimeV1,
        };
        use abi::initial_image_export::*;
        use std::sync::atomic::AtomicBool;
        let _fd_lock = lock_strict_fd_tests();
        let _serial_lock = EXACT_SERIAL_TEST_LOCK_V1
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir()?;
        let (backend_path, _arguments, mut cleanup) =
            crate::cmd::initial_export::prepare_initial_export_capture(
                dir.path(),
                Aarch64VmRam::Standard,
            )?;
        let snapshot = capture_strict_no_build_aarch64_ram_backend(&backend_path)?;
        let ram = StrictNoBuildAarch64RamBackendBinding::prepare(&snapshot)?;
        let elf_bytes = super::initial_export_authority::tests::fixture();
        let elf_path = dir.path().join("kernel.elf");
        let raw_path = dir.path().join("kernel.raw");
        fs::write(&elf_path, &elf_bytes)?;
        fs::write(&raw_path, &elf_bytes[0x200..0x700])?;
        let mut validated = validated_raw_artifact(&raw_path);
        validated.snapshot.kernel_elf =
            open_strict_no_build_artifact(&elf_path, "kernel_elf")?.identity;
        validated.initial_export_authority = super::initial_export_authority::resolve_optional(
            &elf_bytes,
            validated.snapshot.kernel_elf.sha256,
        )?;
        let (_, mut kernel) = StrictNoBuildAarch64LinkedRawKernelBinding::prepare(validated)?;
        let offset = STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS - STRICT_NO_BUILD_AARCH64_RAM_BASE;
        ram.retained.write_all_at(&[1], offset)?;
        assert!(
            ram.verify_private_load_at(
                kernel.private_identity(),
                STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
                42,
                "fixture-start",
                "TEST_EXPORT_LOAD"
            )
            .is_err()
        );
        ram.retained
            .write_all_at(&elf_bytes[0x200..0x700], offset)?;
        let witness = ram.verify_private_load_at(
            kernel.private_identity(),
            STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
            42,
            "fixture-start",
            "TEST_EXPORT_LOAD",
        )?;
        let loaded = kernel
            .consume_after_verified_load(witness, 42, "fixture-start")?
            .expect("verified fixture contains all three symbols");
        assert!(!kernel.private.path.exists());
        let mut plan = ExactPrimarySerialChardevPlanV1::new()?;
        let mut args = Vec::new();
        plan.append_qemu_args(&mut args)?;
        // Build the existing session fixture without spawning any executable.
        let mut command = Command::new("unused-host-test-command");
        command.args(&args);
        let session = plan.bind_to_command(&mut command)?;
        let runtime = ExactPrimarySerialRuntimeV1::new();
        runtime.install_started(session, 42, "fixture-start", true, Some(loaded))?;
        let stop = Arc::new(AtomicBool::new(false));
        let started = runtime.wait_started(Instant::now() + Duration::from_secs(1), &stop)?;

        let other_dir = tempfile::tempdir()?;
        let (_, _, other_cleanup) = crate::cmd::initial_export::prepare_initial_export_capture(
            other_dir.path(),
            Aarch64VmRam::Standard,
        )?;
        assert!(
            other_cleanup
                .initial_export_reader_custody()?
                .bind(started.clone())
                .is_err(),
            "same-length different retained inode is not the loaded RAM"
        );
        let mut reader = cleanup
            .initial_export_reader_custody()?
            .bind(started.clone())?
            .unwrap();
        // A copied/invalid publisher body must not be treated as an authority page.
        ram.retained.write_all_at(&1_u64.to_le_bytes(), offset)?;
        assert!(reader.observe().is_err());
        ram.retained.write_all_at(&0_u64.to_le_bytes(), offset)?;
        assert_eq!(reader.observe()?.diagnostic()["state"], "unpublished");
        let page = initial_export_authority_page_fixture();
        let anchor = InitialImageExportAuthorityAnchorV1 {
            publication: INITIAL_IMAGE_EXPORT_AUTHORITY_PUBLISHED_V1,
            magic: INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_MAGIC_V1,
            version: 1,
            size: 128,
            authority_page_pa: page.regions[6].physical_base,
            authority_page_len: 4096,
            export_generation: page.export_generation,
            export_identity_digest: page.export_identity_digest,
            authority_page_digest: initial_image_export_authority_page_digest_v1(&page).unwrap(),
            ..Default::default()
        };
        ram.retained.write_all_at(
            &initial_image_export_authority_page_bytes_v1(&page).unwrap(),
            anchor.authority_page_pa - STRICT_NO_BUILD_AARCH64_RAM_BASE,
        )?;
        ram.retained.write_all_at(
            &initial_image_export_authority_anchor_bytes_v1(&anchor).unwrap(),
            offset,
        )?;
        // Publication is visible but creation is still closed: no successful observation.
        assert_eq!(
            reader.observe()?.diagnostic()["state"],
            "closed_or_changing"
        );
        let committed = u64::from(page.target_full_pid)
            | (u64::from(abi::proc::ENV_CREATION_PHASE_COMMITTED) << 32);
        for (physical, value) in [
            (page.scalar_cells.proc_root_pa, page.target_root),
            (
                page.scalar_cells.proc_address_revision_pa,
                page.address_revision,
            ),
            (page.scalar_cells.creation_admission_pa, committed),
        ] {
            ram.retained.write_all_at(
                &value.to_le_bytes(),
                physical - STRICT_NO_BUILD_AARCH64_RAM_BASE,
            )?;
        }
        ram.retained.write_all_at(
            &page.target_full_pid.to_le_bytes(),
            page.scalar_cells.proc_pid_pa - STRICT_NO_BUILD_AARCH64_RAM_BASE,
        )?;
        assert_eq!(reader.observe()?.diagnostic()["state"], "observed");
        ram.retained.write_all_at(
            &0_u64.to_le_bytes(),
            page.scalar_cells.proc_address_revision_pa - STRICT_NO_BUILD_AARCH64_RAM_BASE,
        )?;
        assert_eq!(
            reader.observe()?.diagnostic()["state"],
            "closed_or_changing"
        );
        ram.retained.write_all_at(
            &page.address_revision.to_le_bytes(),
            page.scalar_cells.proc_address_revision_pa - STRICT_NO_BUILD_AARCH64_RAM_BASE,
        )?;
        crate::cmd::initial_export::exercise_initial_export_capture_fixture(
            reader,
            &ram.retained,
            dir.path(),
            || runtime.mark_stopped(),
        )?;
        assert!(
            cleanup
                .initial_export_reader_custody()?
                .bind(started)
                .is_err()
        );
        drop(ram);
        let receipt = cleanup.closeout("host_fixture_joined", false, None, None, true, true)?;
        assert!(!receipt.blocked());
        assert_eq!(fs::metadata(backend_path)?.len(), 0);
        Ok(())
    }
}
