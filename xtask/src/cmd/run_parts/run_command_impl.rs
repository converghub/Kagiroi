fn push_autoscript_segment(commands: &mut Vec<String>, segment: &mut String) {
    let trimmed = segment.trim();
    if !trimmed.is_empty() {
        commands.push(trimmed.to_string());
    }
    segment.clear();
}

fn split_autoscript_commands(text: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut segment = String::new();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escaped = false;

    for ch in text.chars() {
        if escaped {
            segment.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' => {
                segment.push(ch);
                escaped = true;
            }
            '\'' if !in_double_quote => {
                in_single_quote = !in_single_quote;
                segment.push(ch);
            }
            '"' if !in_single_quote => {
                in_double_quote = !in_double_quote;
                segment.push(ch);
            }
            ';' | '\n' | '\r' if !in_single_quote && !in_double_quote => {
                push_autoscript_segment(&mut commands, &mut segment);
            }
            _ => segment.push(ch),
        }
    }

    push_autoscript_segment(&mut commands, &mut segment);
    commands
}

fn env_bool_default(var: &str, default: bool) -> bool {
    std::env::var(var)
        .ok()
        .map(|value| {
            let normalized = value.trim().to_ascii_lowercase();
            !(normalized == "0"
                || normalized == "false"
                || normalized == "off"
                || normalized == "no")
        })
        .unwrap_or(default)
}

fn run_stdin_bridge_enabled(ambient: Option<&str>) -> bool {
    ambient
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "on" | "true" | "yes"
            )
        })
        .unwrap_or(false)
}

fn default_run_stdin_bridge_value(host_os: &str) -> &'static str {
    if host_os == "macos" { "1" } else { "0" }
}

fn autoscript_command_ack_enabled() -> bool {
    env_bool_default("KAGIROI_AUTOSCRIPT_CMD_ACK", true)
}

const AUTOSCRIPT_ACK_TIMEOUT_MIN_SECS: u64 = 30;
const AUTOSCRIPT_ACK_TIMEOUT_MAX_SECS: u64 = 240;
const AUTOSCRIPT_ACK_TIMEOUT_CHARS_PER_STEP: u64 = 16;
const AUTOSCRIPT_ACK_TIMEOUT_STEP_SECS: u64 = 20;
const AUTOSCRIPT_ACK_TIMEOUT_BASE_CHARS: u64 = 64;

fn autoscript_command_ack_timeout_default_secs(command: &str) -> u64 {
    let command_len = command.trim().chars().count() as u64;
    if command_len <= AUTOSCRIPT_ACK_TIMEOUT_BASE_CHARS {
        return AUTOSCRIPT_ACK_TIMEOUT_MIN_SECS;
    }
    let extra_chars = command_len.saturating_sub(AUTOSCRIPT_ACK_TIMEOUT_BASE_CHARS);
    let extra_steps = extra_chars.div_ceil(AUTOSCRIPT_ACK_TIMEOUT_CHARS_PER_STEP);
    AUTOSCRIPT_ACK_TIMEOUT_MIN_SECS
        .saturating_add(extra_steps.saturating_mul(AUTOSCRIPT_ACK_TIMEOUT_STEP_SECS))
        .min(AUTOSCRIPT_ACK_TIMEOUT_MAX_SECS)
}

fn autoscript_command_ack_timeout_for(command: &str) -> Duration {
    let secs = std::env::var("KAGIROI_AUTOSCRIPT_ACK_TIMEOUT_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or_else(|| autoscript_command_ack_timeout_default_secs(command));
    Duration::from_secs(secs)
}

fn autoscript_command_ack_attempts() -> u32 {
    std::env::var("KAGIROI_AUTOSCRIPT_ACK_ATTEMPTS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(1)
}

fn autoscript_command_first_token(command: &str) -> Option<String> {
    command
        .split_whitespace()
        .next()
        .map(|token| token.trim_matches(|ch| ch == '"' || ch == '\''))
        .filter(|token| !token.is_empty())
        .map(|token| token.to_string())
}

fn autoscript_command_ack_patterns(command: &str) -> Vec<String> {
    let Some(tok0) = autoscript_command_first_token(command) else {
        return Vec::new();
    };
    if tok0 == "spawn"
        && (command.contains("codex_app_server")
            || command.contains("codex-app-server")
            || command.contains(" codex"))
    {
        return vec!["[CODEX_APP_SERVER] health endpoint armed".to_string()];
    }
    let mut patterns = vec![
        format!("[SHELL] cmd tok0={tok0}"),
        format!("[SHELL] exec {tok0} args="),
    ];
    match tok0.as_str() {
        "import" => {
            patterns.push("[SHELL] import ".to_string());
        }
        "storage" => {
            patterns.push("[FS] storage bootstrap finish done=1".to_string());
            patterns.push("[SHELL] storage bootstrap phase first".to_string());
        }
        "spawn" => {
            patterns.push("[ORCH][SPAWN]".to_string());
        }
        "codex-cli-preflight" => {
            patterns.push("[SHELL][CODEX_CLI_PREFLIGHT] bounded_probe_complete".to_string());
        }
        _ => {}
    }
    patterns
}

const GENERIC_HEADLESS_AUTOSCRIPT_DEFAULT: &str = "route 0\nstorage bootstrap\n";

fn implicit_autoscript_default(serial_input: bool, headless: bool) -> Option<&'static str> {
    (!serial_input && headless).then_some(GENERIC_HEADLESS_AUTOSCRIPT_DEFAULT)
}

fn exact_lower_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    })
}

pub(crate) fn canonical_broker_source_generation() -> Result<String> {
    let output = std::process::Command::new("out/broker/bin/kagiroi-broker")
        .arg("--print-source-generation")
        .output()
        .context("BuildFlightBrokerV1 source generation query failed")?;
    if !output.status.success() {
        bail!(
            "BuildFlightBrokerV1 source generation query exited {:?}",
            output.status.code()
        );
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .context("BuildFlightBrokerV1 source generation JSON invalid")?;
    let digest = value
        .get("digest")
        .and_then(serde_json::Value::as_str)
        .context("BuildFlightBrokerV1 source generation digest missing")?;
    if !exact_lower_sha256_digest(digest) {
        bail!("BuildFlightBrokerV1 source generation digest malformed");
    }
    Ok(digest.to_string())
}

fn normalize_csv_features(raw: &str) -> String {
    crate::env::image_build_profile::normalize_csv_features(raw)
}

fn normalize_scalar_env(key: &str) -> String {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
        .unwrap_or_default()
}

fn apply_auto_unlock_delay_override(
    autoscript_delay_value: &mut Option<u64>,
    summary_poweroff_defaulted: bool,
) -> bool {
    if autoscript_delay_value.is_none() || summary_poweroff_defaulted {
        *autoscript_delay_value = Some(5);
    }
    summary_poweroff_defaulted
}

fn env_flag_default_true(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            )
        })
        .unwrap_or(true)
}

fn current_kernel_feature_signature() -> String {
    let raw = std::env::var("KAGIROI_KERNEL_FEATURES")
        .ok()
        .or_else(|| std::env::var("KAGIROI_FEATURES").ok())
        .unwrap_or_default();
    normalize_csv_features(&raw)
}

fn selected_dev_hotload_service(
    arch: TargetArch,
) -> Option<crate::cmd::dev_hotload::DevHotloadService> {
    crate::cmd::dev_hotload::selected_service_from_env(arch)
        .ok()
        .flatten()
}

fn file_state_signature(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(meta) => {
            let modified_ns = meta
                .modified()
                .ok()
                .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            format!("present:{}:{modified_ns}", meta.len())
        }
        Err(_) => "missing".to_string(),
    }
}

fn is_aarch64_msr_cntp_tval_el0(window: &[u8]) -> bool {
    matches!(window, [rt, 0xe2, 0x1b, 0xd5] if *rt < 32)
}

fn is_aarch64_msr_cntv_tval_el0(window: &[u8]) -> bool {
    matches!(window, [rt, 0xe3, 0x1b, 0xd5] if *rt < 32)
}

fn bounded_memchr(bytes: &[u8], needle: u8) -> Option<usize> {
    #[cfg(unix)]
    {
        if bytes.is_empty() {
            return None;
        }
        // SAFETY: `bytes` is valid for exactly `bytes.len()` bytes. `memchr`
        // either returns null or a pointer within that bounded region.
        let found = unsafe {
            libc::memchr(
                bytes.as_ptr().cast::<libc::c_void>(),
                needle as libc::c_int,
                bytes.len(),
            )
        };
        if found.is_null() {
            None
        } else {
            // SAFETY: the non-null result is within `bytes`, as guaranteed by
            // `memchr`; the offset is therefore non-negative and in bounds.
            Some(unsafe { found.cast::<u8>().offset_from(bytes.as_ptr()) as usize })
        }
    }
    #[cfg(not(unix))]
    {
        bytes.iter().position(|byte| *byte == needle)
    }
}

fn scan_aarch64_timer_source_bytes(
    bytes: &[u8],
    has_physical_tval: &mut bool,
    has_virtual_tval: &mut bool,
) -> bool {
    let mut cursor = 0;
    while cursor < bytes.len() {
        let Some(relative) = bounded_memchr(&bytes[cursor..], 0xd5) else {
            break;
        };
        let terminal = cursor + relative;
        if terminal >= 3 {
            let window = &bytes[terminal - 3..=terminal];
            *has_physical_tval |= is_aarch64_msr_cntp_tval_el0(window);
            *has_virtual_tval |= is_aarch64_msr_cntv_tval_el0(window);
            if *has_physical_tval && *has_virtual_tval {
                return true;
            }
        }
        cursor = terminal + 1;
    }
    false
}

fn aarch64_kernel_timer_source_signature(kernel_elf: &Path) -> String {
    let mut file = match File::open(kernel_elf) {
        Ok(file) => file,
        Err(_) => return "missing".to_string(),
    };
    let mut has_physical_tval = false;
    let mut has_virtual_tval = false;
    let mut tail_len = 0usize;
    let mut scan_buffer = [0u8; 8195];

    loop {
        let read = match file.read(&mut scan_buffer[tail_len..tail_len + 8192]) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => return "unreadable".to_string(),
        };
        let scan_len = tail_len + read;
        if scan_aarch64_timer_source_bytes(
            &scan_buffer[..scan_len],
            &mut has_physical_tval,
            &mut has_virtual_tval,
        ) {
            return "mixed".to_string();
        }
        tail_len = scan_len.min(3);
        scan_buffer.copy_within(scan_len - tail_len..scan_len, 0);
    }

    match (has_physical_tval, has_virtual_tval) {
        (true, false) => "physical".to_string(),
        (false, true) => "virtual".to_string(),
        (true, true) => "mixed".to_string(),
        (false, false) => "unknown".to_string(),
    }
}

fn kernel_features_require_virtual_timer() -> bool {
    current_kernel_feature_signature()
        .split(',')
        .any(|feature| feature == "aarch64-use-virtual-timer")
}

#[derive(Clone, Debug)]
struct UserArtifactState {
    cargo_path: PathBuf,
    kex_path: PathBuf,
}

impl UserArtifactState {
    fn embeddable_present(&self) -> bool {
        self.cargo_path.exists()
    }

    fn runnable_present(&self) -> bool {
        self.embeddable_present() || self.kex_path.exists()
    }

    fn state_signature(&self) -> String {
        format!(
            "cargo={};kex={}",
            file_state_signature(&self.cargo_path),
            file_state_signature(&self.kex_path)
        )
    }
}

fn user_artifact_state(program: &str, arch: TargetArch, release: bool) -> UserArtifactState {
    let profile = crate::env::build_env::cargo_profile_dir(release);
    let cargo_path = out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join(profile)
        .join(program);
    let kex_profile = if release { "release" } else { "dev-fast" };
    let kex_path = PathBuf::from("gen")
        .join("kex")
        .join(arch.user_target())
        .join(kex_profile)
        .join(format!("{program}.kex"));
    UserArtifactState {
        cargo_path,
        kex_path,
    }
}

/// Bytes `pmemsave` reads when no size is given: the 16 MiB the fixed
/// display always used, or the whole framebuffer of a larger one.
fn default_pmemsave_bytes() -> u64 {
    const FLOOR: u64 = 16 * 1024 * 1024;
    let environment = ImageBuildEnvironment::capture();
    let profile = resolve_framebuffer_profile(
        environment.framebuffer_width.as_deref(),
        environment.framebuffer_height.as_deref(),
        None,
    );
    pmemsave_bytes_for(
        profile.width.parse().ok().zip(profile.height.parse().ok()),
        FLOOR,
    )
}

fn pmemsave_bytes_for(size: Option<(u32, u32)>, floor: u64) -> u64 {
    size.and_then(|(width, height)| libos_common::display_size::DisplaySize::new(width, height))
        .map_or(floor, |display| display.bgra_bytes().max(floor))
}

fn framebuffer_build_state_signature(arch: TargetArch) -> String {
    if arch == TargetArch::Aarch64 {
        let environment = ImageBuildEnvironment::capture();
        let framebuffer = resolve_framebuffer_profile(
            environment.framebuffer_width.as_deref(),
            environment.framebuffer_height.as_deref(),
            None,
        );
        format!(
            "framebuffer_min_width={:?}\nframebuffer_min_height={:?}\n",
            framebuffer.width, framebuffer.height
        )
    } else {
        String::new()
    }
}

fn user_build_state_signature(arch: TargetArch, release: bool) -> String {
    let selected_hotload = selected_dev_hotload_service(arch);
    let framebuffer_state = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::Orchestratoros)
    ) {
        String::new()
    } else {
        let mut state = framebuffer_build_state_signature(arch);
        if arch == TargetArch::Aarch64 {
            // DisplayOS embeds the scale. The same pixel grid can boot at 1x or 2x.
            // Include 1x too, so a stamp predating scale tracking cannot match.
            use libos_common::display_scale::{BUILD_ENV, DisplayScale};
            let scale = std::env::var_os(BUILD_ENV);
            let quarters = match scale.as_deref() {
                None => DisplayScale::ONE.quarters(),
                Some(value) => value
                    .to_str()
                    .and_then(|v| DisplayScale::from_build_env(Some(v)))
                    .map_or(0, |scale| scale.quarters()),
            };
            state.push_str(&format!("ui_scale_quarters={quarters}\n"));
        }
        state
    };
    let hello = user_artifact_state("hello_world", arch, release);
    let codex_app_server = user_artifact_state("codex_app_server", arch, release);
    let displayos = user_artifact_state("displayos", arch, release);
    let orchestrator = user_artifact_state("orchestratoros", arch, release);
    let hello_features = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::HelloWorld)
    ) {
        "external-dev-hotload".to_string()
    } else {
        normalize_csv_features(&std::env::var("HELLO_WORLD_FEATURES").unwrap_or_default())
    };
    let displayos_features = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::Displayos)
    ) {
        "external-dev-hotload".to_string()
    } else {
        normalize_csv_features(&std::env::var("DISPLAYOS_FEATURES").unwrap_or_default())
    };
    let orchestratoros_features = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::Orchestratoros)
    ) {
        "external-dev-hotload".to_string()
    } else {
        normalize_csv_features(&std::env::var("ORCHESTRATOROS_FEATURES").unwrap_or_default())
    };
    let hello_artifact = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::HelloWorld)
    ) {
        "external-dev-hotload".to_string()
    } else {
        hello.state_signature()
    };
    let displayos_artifact = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::Displayos)
    ) {
        "external-dev-hotload".to_string()
    } else {
        displayos.state_signature()
    };
    let orchestrator_artifact = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::Orchestratoros)
    ) {
        "external-dev-hotload".to_string()
    } else {
        orchestrator.state_signature()
    };
    format!(
        concat!(
            "arch={}\n",
            "release={}\n",
            "displayos_features={}\n",
            "displayos_no_default={}\n",
            "networkos_features={}\n",
            "hello_world_features={}\n",
            "diagnosticsos_features={}\n",
            "codex_app_server_port={}\n",
            "orchestratoros_features={}\n",
            "hello_world_artifact={}\n",
            "codex_app_server_artifact={}\n",
            "displayos_artifact={}\n",
            "orchestratoros_artifact={}\n",
            "fast_boot={}\n",
            "fast_build={}\n",
            "{}"
        ),
        arch.user_target(),
        if release { "1" } else { "0" },
        displayos_features,
        normalize_scalar_env("DISPLAYOS_NO_DEFAULT_FEATURES"),
        normalize_csv_features(&std::env::var("NETWORKOS_FEATURES").unwrap_or_default()),
        hello_features,
        normalize_csv_features(&std::env::var("DIAGNOSTICSOS_FEATURES").unwrap_or_default()),
        normalize_scalar_env("CODEX_APP_SERVER_PORT"),
        orchestratoros_features,
        hello_artifact,
        codex_app_server.state_signature(),
        displayos_artifact,
        orchestrator_artifact,
        normalize_scalar_env("KAGIROI_FAST_BOOT"),
        normalize_scalar_env("KAGIROI_FAST_BUILD"),
        framebuffer_state,
    )
}

fn kernel_build_state_signature(arch: TargetArch, release: bool) -> String {
    let framebuffer_state = framebuffer_build_state_signature(arch);
    let profile = crate::env::build_env::cargo_profile_dir(release);
    let kernel_elf = out_paths::resolve_cargo_target_dir()
        .join(arch.kernel_target())
        .join(profile)
        .join("kagiroi_kernel");
    let kernel_timer_source = if matches!(arch, TargetArch::Aarch64) {
        aarch64_kernel_timer_source_signature(&kernel_elf)
    } else {
        "n/a".to_string()
    };
    let hello = user_artifact_state("hello_world", arch, release);
    let codex_app_server = user_artifact_state("codex_app_server", arch, release);
    let displayos = user_artifact_state("displayos", arch, release);
    let orchestrator = user_artifact_state("orchestratoros", arch, release);
    let selected_hotload = selected_dev_hotload_service(arch);
    let hello_artifact = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::HelloWorld)
    ) {
        "external-dev-hotload".to_string()
    } else {
        hello.state_signature()
    };
    let displayos_artifact = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::Displayos)
    ) {
        "external-dev-hotload".to_string()
    } else {
        displayos.state_signature()
    };
    let orchestrator_artifact = if matches!(
        selected_hotload.as_ref(),
        Some(crate::cmd::dev_hotload::DevHotloadService::Orchestratoros)
    ) {
        "external-dev-hotload".to_string()
    } else {
        orchestrator.state_signature()
    };
    let run_orchestrator = if matches!(arch, TargetArch::Aarch64) {
        if env_flag_default_true("KAGIROI_AARCH64_RUN_ORCHESTRATOR") {
            "1"
        } else {
            "0"
        }
    } else {
        "n/a"
    };
    let run_displayos = if matches!(arch, TargetArch::Aarch64) {
        if env_flag_default_true("KAGIROI_AARCH64_RUN_DISPLAYOS") {
            "1"
        } else {
            "0"
        }
    } else {
        "n/a"
    };
    format!(
        concat!(
            "arch={}\n",
            "release={}\n",
            "kernel_features={}\n",
            "dev_service_hotload={}\n",
            "run_orchestrator={}\n",
            "run_displayos={}\n",
            "codex_app_server_port={}\n",
            "kernel_artifact={}\n",
            "kernel_timer_source={}\n",
            "hello_world_artifact={}\n",
            "codex_app_server_artifact={}\n",
            "displayos_artifact={}\n",
            "orchestrator_artifact={}\n",
            "fast_boot={}\n",
            "fast_build={}\n",
            "{}"
        ),
        arch.kernel_target(),
        if release { "1" } else { "0" },
        current_kernel_feature_signature(),
        selected_hotload
            .as_ref()
            .map(|service| service.as_str())
            .unwrap_or("off"),
        run_orchestrator,
        run_displayos,
        normalize_scalar_env("CODEX_APP_SERVER_PORT"),
        file_state_signature(&kernel_elf),
        kernel_timer_source,
        hello_artifact,
        codex_app_server.state_signature(),
        displayos_artifact,
        orchestrator_artifact,
        normalize_scalar_env("KAGIROI_FAST_BOOT"),
        normalize_scalar_env("KAGIROI_FAST_BUILD"),
        framebuffer_state,
    )
}

fn is_sha256_uri(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    })
}

/// A capture reads the images of exactly one build profile, on the one host it
/// supports: Apple silicon with Hypervisor.framework.
fn require_capture_build_profile(arch: TargetArch, release: bool) -> Result<()> {
    if arch != TargetArch::Aarch64 || release {
        bail!("INITIAL_EXPORT_CAPTURE_PROFILE_TARGET_INVALID");
    }
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        bail!("INITIAL_EXPORT_CAPTURE_PROFILE_HOST_INVALID");
    }
    for (key, expected) in capture_profile_required_environment() {
        if std::env::var(key).ok().as_deref() != Some(expected) {
            bail!("INITIAL_EXPORT_CAPTURE_PROFILE_ENV_INVALID: {key}");
        }
    }
    if std::env::var("KAGIROI_FAST_BUILD").ok().as_deref() != Some("1") {
        bail!("INITIAL_EXPORT_CAPTURE_PROFILE_ENV_INVALID: KAGIROI_FAST_BUILD");
    }
    if crate::cmd::dev_hotload::selected_service_from_env(arch)?.is_some() {
        bail!("INITIAL_EXPORT_CAPTURE_PROFILE_DEV_HOTLOAD_FORBIDDEN");
    }
    if crate::env::build_env::cargo_profile_dir(release) != "dev-fast" {
        bail!("INITIAL_EXPORT_CAPTURE_PROFILE_CARGO_PROFILE_INVALID");
    }
    Ok(())
}

fn no_build_state_stamp_path(kind: &str, arch: TargetArch, release: bool) -> PathBuf {
    let profile = crate::env::build_env::cargo_profile_dir(release);
    out_paths::resolve_cache_dir().join(format!(
        "run-no-build-{kind}-{}-{profile}.stamp",
        arch.user_target()
    ))
}

fn read_no_build_state_stamp(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn write_no_build_state_stamp(path: &Path, state: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "no-build スタンプ用ディレクトリの作成に失敗: {}",
                parent.display()
            )
        })?;
    }
    fs::write(path, state)
        .with_context(|| format!("no-build スタンプ書き込みに失敗: {}", path.display()))
}

fn write_no_build_state_stamps_after_auto_correction(
    user_state_stamp_path: &Path,
    kernel_state_stamp_path: &Path,
    user_state: &str,
    kernel_state: &str,
    rebuilt_user: bool,
    rebuilt_kernel: bool,
) -> Result<()> {
    if rebuilt_user {
        write_no_build_state_stamp(user_state_stamp_path, user_state)?;
    }
    if rebuilt_kernel {
        write_no_build_state_stamp(kernel_state_stamp_path, kernel_state)?;
    }
    Ok(())
}

/// Record only stages actually completed by the normal build-all CLI, while
/// its effective image profile is still installed. This is not a strict stamp.
pub(crate) fn record_completed_build_run_state(arch: TargetArch, release: bool) -> Result<()> {
    write_no_build_state_stamp(
        &no_build_state_stamp_path("user", arch, release),
        &user_build_state_signature(arch, release),
    )?;
    write_no_build_state_stamp(
        &no_build_state_stamp_path("kernel", arch, release),
        &kernel_build_state_signature(arch, release),
    )
}

const NO_BUILD_USER_STAMP_MISMATCH_REASON: &str = "ユーザーland成果物の設定が前回ビルドと不一致";
const NO_BUILD_KERNEL_STAMP_MISMATCH_REASON: &str = "カーネル成果物の設定が前回ビルドと不一致";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NoBuildPreflightReport {
    pub user_state_changed: bool,
    pub kernel_state_changed: bool,
    pub user_state_stamp_missing: bool,
    pub kernel_state_stamp_missing: bool,
    pub need_user_build: bool,
    pub need_dev_hotload_build: bool,
    pub need_kernel_build: bool,
    pub need_boot_build: bool,
    pub reasons: Vec<String>,
}

impl NoBuildPreflightReport {
    pub(crate) fn needs_rebuild(&self) -> bool {
        self.need_user_build
            || self.need_dev_hotload_build
            || self.need_kernel_build
            || self.need_boot_build
    }
}

fn no_build_preflight_report_with_expected_states(
    arch: TargetArch,
    release: bool,
    expected_user_state: Option<&str>,
    expected_kernel_state: Option<&str>,
) -> Result<NoBuildPreflightReport> {
    let profile = crate::env::build_env::cargo_profile_dir(release);
    let cargo_target_dir = out_paths::resolve_cargo_target_dir();
    let kernel_elf = cargo_target_dir
        .join(arch.kernel_target())
        .join(profile)
        .join("kagiroi_kernel");
    let uefi_image = out_paths::out_uefi_path(arch);
    let user_state = user_build_state_signature(arch, release);
    let kernel_state = kernel_build_state_signature(arch, release);
    let dev_hotload_service = crate::cmd::dev_hotload::selected_service_from_env(arch)?;
    let user_state_stamp_path = no_build_state_stamp_path("user", arch, release);
    let kernel_state_stamp_path = no_build_state_stamp_path("kernel", arch, release);
    let previous_user_state = expected_user_state
        .map(str::to_string)
        .or_else(|| read_no_build_state_stamp(&user_state_stamp_path));
    let previous_kernel_state = expected_kernel_state
        .map(str::to_string)
        .or_else(|| read_no_build_state_stamp(&kernel_state_stamp_path));
    let user_state_stamp_missing = previous_user_state.is_none();
    let kernel_state_stamp_missing = previous_kernel_state.is_none();
    let user_state_changed = previous_user_state
        .as_deref()
        .map(|prev| prev != user_state)
        .unwrap_or(true);
    let kernel_state_changed = previous_kernel_state
        .as_deref()
        .map(|prev| prev != kernel_state)
        .unwrap_or(true);

    let mut need_user_build = user_state_changed;
    let mut reasons: Vec<String> = Vec::new();
    if user_state_changed {
        reasons.push(NO_BUILD_USER_STAMP_MISMATCH_REASON.to_string());
    }
    if kernel_state_changed {
        reasons.push(NO_BUILD_KERNEL_STAMP_MISMATCH_REASON.to_string());
    }
    if !kernel_elf.exists() {
        reasons.push(format!("kernel ELF 不足: {}", kernel_elf.display()));
    }
    let kernel_timer_source_incompatible = matches!(arch, TargetArch::Aarch64)
        && kernel_features_require_virtual_timer()
        && !matches!(
            aarch64_kernel_timer_source_signature(&kernel_elf).as_str(),
            "virtual" | "mixed"
        );
    if kernel_timer_source_incompatible {
        reasons.push(format!(
            "kernel ELF timer source incompatible with aarch64-use-virtual-timer: {}",
            kernel_elf.display()
        ));
    }
    if !uefi_image.exists() {
        reasons.push(format!("UEFI イメージ不足: {}", uefi_image.display()));
    }
    if matches!(arch, TargetArch::Aarch64) {
        let auto_orchestrator = env_flag_default_true("KAGIROI_AARCH64_RUN_ORCHESTRATOR");
        let auto_displayos = env_flag_default_true("KAGIROI_AARCH64_RUN_DISPLAYOS");
        let hello = user_artifact_state("hello_world", arch, release);
        let orchestrator = user_artifact_state("orchestratoros", arch, release);
        let displayos = user_artifact_state("displayos", arch, release);
        let boot_service = if auto_orchestrator {
            Some(crate::cmd::dev_hotload::DevHotloadService::Orchestratoros)
        } else if auto_displayos {
            Some(crate::cmd::dev_hotload::DevHotloadService::Displayos)
        } else {
            Some(crate::cmd::dev_hotload::DevHotloadService::HelloWorld)
        };
        let boot_service_hotloaded = dev_hotload_service.as_ref() == boot_service.as_ref();
        let embeddable_service_present = if boot_service_hotloaded {
            true
        } else {
            match boot_service.as_ref() {
                Some(crate::cmd::dev_hotload::DevHotloadService::Orchestratoros) => {
                    orchestrator.embeddable_present()
                }
                Some(crate::cmd::dev_hotload::DevHotloadService::Displayos) => {
                    displayos.embeddable_present()
                }
                Some(crate::cmd::dev_hotload::DevHotloadService::HelloWorld) => {
                    hello.embeddable_present()
                }
                None => true,
            }
        };
        if !embeddable_service_present {
            need_user_build = true;
            if matches!(
                boot_service.as_ref(),
                Some(crate::cmd::dev_hotload::DevHotloadService::Orchestratoros)
            ) && !orchestrator.embeddable_present()
            {
                if orchestrator.runnable_present() {
                    reasons.push("orchestratoros.kex のみ存在し埋め込み用 ELF が不足".to_string());
                } else {
                    reasons.push("orchestratoros 成果物が不足".to_string());
                }
            }
            if matches!(
                boot_service.as_ref(),
                Some(crate::cmd::dev_hotload::DevHotloadService::Displayos)
            ) && !displayos.embeddable_present()
            {
                if displayos.runnable_present() {
                    reasons.push("displayos.kex のみ存在し埋め込み用 ELF が不足".to_string());
                } else {
                    reasons.push("displayos 成果物が不足".to_string());
                }
            }
            if matches!(
                boot_service.as_ref(),
                Some(crate::cmd::dev_hotload::DevHotloadService::HelloWorld)
            ) && !hello.embeddable_present()
            {
                if hello.runnable_present() {
                    reasons.push("hello_world.kex のみ存在し埋め込み用 ELF が不足".to_string());
                } else {
                    reasons.push("hello_world 成果物が不足".to_string());
                }
            }
        }
    }

    let mut need_dev_hotload_build = false;
    if let Some(service) = dev_hotload_service {
        let freshness = crate::cmd::dev_hotload::capsule_freshness_report(arch, release, service)?;
        if !freshness.fresh {
            need_dev_hotload_build = true;
            reasons.extend(freshness.reasons);
        }
    }

    let need_kernel_build = !kernel_elf.exists()
        || kernel_state_changed
        || need_user_build
        || kernel_timer_source_incompatible;
    let need_boot_build = !uefi_image.exists() || need_kernel_build;

    Ok(NoBuildPreflightReport {
        user_state_changed,
        kernel_state_changed,
        user_state_stamp_missing,
        kernel_state_stamp_missing,
        need_user_build,
        need_dev_hotload_build,
        need_kernel_build,
        need_boot_build,
        reasons,
    })
}

pub(crate) fn no_build_preflight_report(
    arch: TargetArch,
    release: bool,
) -> Result<NoBuildPreflightReport> {
    no_build_preflight_report_with_expected_states(arch, release, None, None)
}

struct ActiveRunLease {
    path: PathBuf,
}

const DEFAULT_ACTIVE_RUN_LEASE_RETENTION_SECS: u64 = 60 * 60;

impl Drop for ActiveRunLease {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_file(&self.path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "WARN: active run lease cleanup failed: {} ({err})",
                    self.path.display()
                );
            }
        }
    }
}

fn now_unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn active_run_lease_retention() -> Duration {
    let secs = std::env::var("KAGIROI_ACTIVE_RUN_LEASE_RETENTION_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_ACTIVE_RUN_LEASE_RETENTION_SECS);
    Duration::from_secs(secs)
}

fn active_run_lease_pid(value: &serde_json::Value) -> Option<u32> {
    let pid = value.get("pid")?.as_u64()?;
    u32::try_from(pid).ok()
}

#[cfg(unix)]
fn active_run_lease_pid_is_live(pid: u32) -> bool {
    let Ok(raw_pid) = i32::try_from(pid) else {
        return false;
    };
    if raw_pid <= 0 {
        return false;
    }
    let result = unsafe { libc::kill(raw_pid, 0) };
    if result == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn active_run_lease_pid_is_live(_pid: u32) -> bool {
    true
}

fn active_run_lease_is_stale(path: &Path, now: SystemTime, retention: Duration) -> bool {
    if let Ok(text) = fs::read_to_string(path) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(pid) = active_run_lease_pid(&value) {
                return !active_run_lease_pid_is_live(pid);
            }
        }
    }
    if retention.is_zero() {
        return false;
    }
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .map(|age| age >= retention)
        .unwrap_or(false)
}

fn cleanup_stale_active_run_leases(active_dir: &Path) -> Result<usize> {
    if !active_dir.exists() {
        return Ok(0);
    }
    let now = SystemTime::now();
    let retention = active_run_lease_retention();
    let mut removed = 0usize;
    for entry in fs::read_dir(active_dir)
        .with_context(|| format!("active run dir 読取失敗: {}", active_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("run-")
            || path.extension().and_then(|ext| ext.to_str()) != Some("json")
        {
            continue;
        }
        if !active_run_lease_is_stale(&path, now, retention) {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => removed = removed.saturating_add(1),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("stale active run lease 削除失敗: {}", path.display())
                });
            }
        }
    }
    Ok(removed)
}

fn canonical_artifact_path(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

fn collect_current_kex_heads(arch: TargetArch, release: bool) -> Vec<String> {
    let dir = crate::cmd::kex::kex_dir_for_build(arch, release);
    let mut heads = Vec::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return heads;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("kex") {
            heads.push(canonical_artifact_path(&path));
        }
    }
    heads.sort();
    heads
}

fn write_active_run_lease(
    arch: TargetArch,
    release: bool,
    run_opts: &RunOptions,
    virtio_cfg: Option<&VirtioBlkConfig>,
) -> Result<ActiveRunLease> {
    let profile = crate::env::build_env::cargo_profile_dir(release);
    let cargo_target_dir = out_paths::resolve_cargo_target_dir();
    let kernel_elf = cargo_target_dir
        .join(arch.kernel_target())
        .join(profile)
        .join("kagiroi_kernel");
    let uefi_image = out_paths::out_uefi_path(arch);
    let active_dir = out_paths::resolve_run_dir().join("active");
    fs::create_dir_all(&active_dir)
        .with_context(|| format!("active run dir 作成失敗: {}", active_dir.display()))?;
    let stale_removed = cleanup_stale_active_run_leases(&active_dir)?;
    if stale_removed > 0 {
        println!("🧹 stale active run lease cleanup removed={stale_removed}");
    }
    let pid = std::process::id();
    let created_unix_ms = now_unix_ms();
    let lease_path = active_dir.join(format!("run-{pid}-{created_unix_ms}.json"));
    let virtio_blk = virtio_cfg
        .and_then(|cfg| cfg.image.as_ref())
        .map(|path| canonical_artifact_path(path));
    let serial_pipe = run_opts
        .serial_pipe_path
        .as_ref()
        .map(|path| canonical_artifact_path(path));
    let serial_fifo_log = run_opts
        .serial_fifo_log
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|path| canonical_artifact_path(path)));
    let dev_hotload = run_opts.dev_hotload.as_ref().map(|cfg| {
        serde_json::json!({
            "service": cfg.service,
            "arch": cfg.arch,
            "physical_address": format!("0x{:x}", cfg.physical_address),
            "capsule_path": canonical_artifact_path(&cfg.capsule_path),
            "manifest_path": canonical_artifact_path(&cfg.manifest_path),
            "capsule_sha256": cfg.capsule_sha256,
            "elf_sha256": cfg.elf_sha256,
            "elf_offset": cfg.elf_offset,
            "elf_bytes": cfg.elf_bytes
        })
    });
    let lease = serde_json::json!({
        "schema": "kagiroi.active-run-lease.v1",
        "pid": pid,
        "created_unix_ms": created_unix_ms,
        "arch": arch.user_target(),
        "kernel_target": arch.kernel_target(),
        "profile": profile,
        "release": release,
        "artifacts": {
            "kernel_elf": canonical_artifact_path(&kernel_elf),
            "uefi_image": canonical_artifact_path(&uefi_image),
            "kex_heads": collect_current_kex_heads(arch, release),
            "virtio_blk": virtio_blk,
            "serial_pipe": serial_pipe,
            "serial_fifo_log": serial_fifo_log,
            "dev_hotload": dev_hotload
        }
    });
    let text = serde_json::to_string_pretty(&lease)?;
    fs::write(&lease_path, text)
        .with_context(|| format!("active run lease 書き込み失敗: {}", lease_path.display()))?;
    println!("🧾 active run lease: {}", lease_path.display());
    Ok(ActiveRunLease { path: lease_path })
}

#[cfg(not(unix))]
fn read_stable_qemu_failure_file(_path: &Path, _maximum: u64) -> Result<Vec<u8>> {
    bail!("direct QEMU failure evidence requires Unix file custody")
}

fn write_qemu_run_outcome(
    logs_dir: &Path,
    timed_out: bool,
    duration: Duration,
    exit_status: Option<i32>,
    unavailable_reason: Option<String>,
) {
    let path = logs_dir.join("qemu-run-outcome.json");
    let payload = serde_json::json!({
        "timed_out": timed_out,
        "duration_secs": duration.as_secs_f64(),
        "exit_status": exit_status,
        "unavailable_reason": unavailable_reason,
    });
    match serde_json::to_string_pretty(&payload) {
        Ok(text) => {
            if let Err(err) = fs::write(&path, text) {
                println!(
                    "WARN: qemu run outcome snapshot の書き込みに失敗しました: {} ({err})",
                    path.display()
                );
            }
        }
        Err(err) => {
            println!(
                "WARN: qemu run outcome のシリアライズに失敗しました: {}",
                err
            );
        }
    }
}

#[cfg(unix)]
fn run_initial_export_capture_worker<T>(
    finished: &AtomicBool,
    capture: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(capture))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("INITIAL_EXPORT_CAPTURE_WORKER_PANICKED")));
    // Publish only after the capture body and its borrowed RAM readers have
    // unwound. This signals termination, never successful capture or cleanup.
    finished.store(true, Ordering::Release);
    result
}

/// The persistent target's source and exact boot artifacts. Compare with the
/// live owner's freshly prepared context before submitting any guest operation.
pub(crate) struct InitialExportTargetImage<'a> {
    pub(crate) source_generation: &'a str,
    pub(crate) kernel_sha256: &'a str,
    pub(crate) artifact_snapshot_digest: &'a str,
}

impl InitialExportTargetImage<'_> {
    pub(crate) fn verify_prepared(&self, expected: &Value) -> Result<()> {
        anyhow::ensure!(
            is_sha256_uri(self.source_generation)
                && self.kernel_sha256.len() == 64
                && self
                    .kernel_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
                && is_sha256_uri(self.artifact_snapshot_digest)
                && expected["source_generation"].as_str() == Some(self.source_generation)
                && expected["kernel_sha256"].as_str() == Some(self.kernel_sha256)
                && expected["artifact_snapshot_digest"].as_str()
                    == Some(self.artifact_snapshot_digest),
            "INITIAL_EXPORT_TARGET_IMAGE_MISMATCH"
        );
        Ok(())
    }
}

/// Bounded token-free diagnostic. This bypasses all Codex/GuestCommand/network orchestration.
/// Only the live owner constructs this result, after capture and owned cleanup.
/// There is deliberately no Deserialize or public constructor.
pub(crate) struct FreshInitialExportCapture {
    expected: Value,
    record: Value,
    storage_event: Option<kagiroi_proof::runtime_chunk::RuntimeEvent>,
    storage_write_stop: Option<crate::storage::persist_stop::StorageWriteStopWitness>,
}
impl FreshInitialExportCapture {
    pub(crate) fn expected(&self) -> &Value {
        &self.expected
    }
    pub(crate) fn record(&self) -> &Value {
        &self.record
    }
    pub(crate) fn take_storage_event(
        &mut self,
    ) -> Option<kagiroi_proof::runtime_chunk::RuntimeEvent> {
        self.storage_event.take()
    }

    pub(crate) fn take_storage_write_stop(
        &mut self,
    ) -> Option<crate::storage::persist_stop::StorageWriteStopWitness> {
        self.storage_write_stop.take()
    }
}

fn dawn_scanout_matches_ready_run(scanout: &Value, ready: &Value) -> bool {
    let scanout = &scanout["binding"];
    let ready = &ready["binding"];
    [
        ("qemu_pid", "qemu_process_id"),
        (
            "process_start_identity_digest",
            "qemu_process_start_identity_digest",
        ),
        ("kernel_sha256", "kernel_sha256"),
        ("endpoint_binding_digest", "endpoint_binding_digest"),
    ]
    .into_iter()
    .all(|(image_key, ready_key)| {
        scanout
            .get(image_key)
            .zip(ready.get(ready_key))
            .is_some_and(|(image_value, ready_value)| {
                !image_value.is_null() && image_value == ready_value
            })
    })
}

pub async fn guest_build_volume(
    source: crate::storage::guest_boot_trial::SourceCase,
    codegen_only: bool,
    arch: TargetArch,
    qemu_binary: Option<String>,
    artifact_dir: PathBuf,
) -> Result<()> {
    use kagiroi_task_runtime::guest_build::GuestBuildWorkload;
    anyhow::ensure!(
        arch == TargetArch::Aarch64
            && std::env::var("STORAGEOS_FEATURES").as_deref() == Ok("self-host-image-volume"),
        "BUILD_VOLUME_PROFILE_INVALID"
    );
    let workload = match std::env::var("HELLO_WORLD_FEATURES").as_deref() {
        Ok(SELF_HOST_S2B_HELLO_FEATURE | SELF_HOST_S2B_CANDIDATE_FEATURE) => {
            GuestBuildWorkload::DiagnosticsServiceBuild
        }
        Ok(SELF_HOST_S3_HELLO_FEATURE) => GuestBuildWorkload::KernelImage,
        _ => anyhow::bail!("BUILD_VOLUME_PROFILE_INVALID"),
    };
    let ctx = RunContext {
        arch,
        qemu_binary,
        qemu_gdb_capture: None,
    };
    use crate::storage::guest_boot_trial::{ImageBuildMode, SourceCase};
    anyhow::ensure!(
        !codegen_only
            || (workload == GuestBuildWorkload::KernelImage && source == SourceCase::Original),
        "CODEGEN_DIAGNOSTIC_REQUIRES_FIXED_S3_PROFILE"
    );
    let mode = if codegen_only {
        ImageBuildMode::CodegenDiagnostic
    } else {
        ImageBuildMode::Full
    };
    let args = initial_export_capture_args(if codegen_only {
        1200
    } else {
        self_host_s1b_task::volume_timeout(workload)
    });
    anyhow::ensure!(
        workload == GuestBuildWorkload::KernelImage
            || source == crate::storage::guest_boot_trial::SourceCase::Original,
        "BUILD_SOURCE_REQUIRES_OS"
    );
    let build = crate::storage::guest_boot_trial::ImageBuild {
        parent: None,
        probe_media_root: None,
        source,
        mode,
    };
    run_initial_export_capture_mode(
        ctx,
        args,
        artifact_dir,
        false,
        true,
        false,
        None,
        None,
        false,
        None,
        None,
        false,
        None,
        Some(build),
    )
    .await
    .map(drop)
}

/// A verified guest-produced kernel is the running compiler host for this build.
pub(crate) async fn build_next_guest_image(
    parent: &crate::storage::guest_boot_trial::GuestKernel,
    source: crate::storage::guest_boot_trial::SourceCase,
    probe_only: bool,
    artifact_dir: PathBuf,
    probe_media_root: Option<&std::path::Path>,
    arch: TargetArch,
    qemu_binary: Option<String>,
) -> Result<()> {
    anyhow::ensure!(
        probe_media_root.is_none() || probe_only,
        "SEPARATE_MEDIA_REQUIRES_GENERATION_PROBE"
    );
    let ctx = RunContext {
        arch,
        qemu_binary,
        qemu_gdb_capture: None,
    };
    use kagiroi_task_runtime::guest_build::GuestBuildWorkload;
    let workload = if probe_only {
        GuestBuildWorkload::GenerationProbe
    } else {
        GuestBuildWorkload::KernelImage
    };
    let args = initial_export_capture_args(self_host_s1b_task::volume_timeout(workload));
    let capture = run_initial_export_capture_mode(
        ctx,
        args,
        artifact_dir,
        false,
        true,
        false,
        None,
        None,
        false,
        None,
        None,
        false,
        None,
        Some(crate::storage::guest_boot_trial::ImageBuild {
            parent: Some(parent),
            probe_media_root,
            source,
            mode: if probe_only {
                crate::storage::guest_boot_trial::ImageBuildMode::GenerationProbe
            } else {
                crate::storage::guest_boot_trial::ImageBuildMode::Full
            },
        }),
    )
    .await?;
    anyhow::ensure!(
        capture.expected()["kernel_sha256"] == parent.artifacts.kernel_sha256()
            && capture.expected()["parent_guest_build"]["raw_sha256"] == parent.raw_sha256,
        "GUEST_REBUILD_PARENT_CHANGED"
    );
    Ok(())
}

/// The fixed presentable-surface operation of this process's initial-export
/// run: AF_UNIX unless the CLI asked for the experimental channel variant.
/// Every other entry keeps the AF_UNIX operation.
static INITIAL_EXPORT_PRESENTABLE_SURFACE_CHANNEL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn initial_export_presentable_surface_probe_kind()
-> kagiroi_artifact_stream_host::initial_export_stream::InitialExportPresentableSurfaceProbeV1 {
    use kagiroi_artifact_stream_host::initial_export_stream::InitialExportPresentableSurfaceProbeV1 as Probe;
    if INITIAL_EXPORT_PRESENTABLE_SURFACE_CHANNEL.load(std::sync::atomic::Ordering::Acquire) {
        Probe::SharedRingChannel
    } else {
        Probe::UnixSocket
    }
}

pub async fn run_initial_export_capture_command(
    ctx: RunContext,
    args: RunCommandArgs,
    artifact_dir: PathBuf,
    presentable_surface_probe: bool,
    presentable_surface_channel: bool,
    hello_probe: bool,
    mmio_probe: bool,
    gpu_probe: Option<abi::gpu_arm::Mode>,
    hello_hotload_capsule: Option<PathBuf>,
    keyboard_probe: bool,
    dawn_visual: bool,
    dawn_script: Option<PathBuf>,
) -> Result<()> {
    if presentable_surface_channel && !presentable_surface_probe {
        anyhow::bail!(
            "--initial-export-presentable-surface-channel requires --initial-export-presentable-surface-probe"
        );
    }
    INITIAL_EXPORT_PRESENTABLE_SURFACE_CHANNEL.store(
        presentable_surface_channel,
        std::sync::atomic::Ordering::Release,
    );
    run_initial_export_capture_mode(
        ctx,
        args,
        artifact_dir,
        presentable_surface_probe,
        hello_probe,
        mmio_probe,
        gpu_probe,
        hello_hotload_capsule,
        keyboard_probe,
        None,
        None,
        dawn_visual,
        dawn_script,
        None,
    )
    .await
    .map(drop)
}

pub(crate) async fn run_initial_export_storage_capture_owned(
    ctx: RunContext,
    timeout_secs: u64,
    artifact_dir: PathBuf,
    storage: &crate::storage::persist_reboot::StorageCapture<'_>,
) -> Result<FreshInitialExportCapture> {
    let args = initial_export_capture_args(timeout_secs);
    run_initial_export_capture_mode(
        ctx,
        args,
        artifact_dir,
        false,
        false,
        false,
        None,
        None,
        false,
        Some(storage),
        None,
        false,
        None,
        None,
    )
    .await
}

pub(crate) async fn run_initial_export_keyboard_capture_owned(
    ctx: RunContext,
    artifact_dir: PathBuf,
    image: &InitialExportTargetImage<'_>,
) -> Result<FreshInitialExportCapture> {
    run_initial_export_target_keyboard_capture(ctx, artifact_dir, image, false).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InitialExportTargetProbe {
    Keyboard,
    RootGraphics,
    ProcIpcOverlap,
}

pub(crate) async fn run_initial_export_proc_ipc_capture_owned(
    ctx: RunContext,
    artifact_dir: PathBuf,
    target_image: &InitialExportTargetImage<'_>,
) -> Result<FreshInitialExportCapture> {
    let args = initial_export_capture_args(120);
    run_initial_export_capture_mode(
        ctx,
        args,
        artifact_dir,
        false,
        true,
        false,
        None,
        None,
        false,
        None,
        Some((target_image, InitialExportTargetProbe::ProcIpcOverlap)),
        false,
        None,
        None,
    )
    .await
}

#[cfg(unix)]
fn select_initial_export_hello_mode(
    base: crate::cmd::initial_export::InitialExportHelloMode,
    workload: Option<&std::ffi::OsStr>,
    fixed_proc_ipc: bool,
) -> Result<crate::cmd::initial_export::InitialExportHelloMode> {
    use crate::cmd::initial_export::InitialExportHelloMode as Mode;
    if fixed_proc_ipc {
        anyhow::ensure!(
            base == Mode::Greeting && workload.is_none_or(|value| value == "proc-ipc-overlap"),
            "INITIAL_EXPORT_TARGET_PROC_IPC_WORKLOAD_CONFLICT"
        );
        return Ok(Mode::ProcIpcOverlap);
    }
    match workload.and_then(std::ffi::OsStr::to_str) {
        Some("proc-ipc") if base == Mode::Greeting => Ok(Mode::ProcIpc),
        Some("proc-ipc-repeated") if base == Mode::Greeting => Ok(Mode::ProcIpcRepeated),
        Some("proc-ipc-overlap") if base == Mode::Greeting => Ok(Mode::ProcIpcOverlap),
        Some(_) => bail!("INITIAL_EXPORT_HELLO_WORKLOAD_INVALID"),
        None => Ok(base),
    }
}

pub(crate) async fn run_initial_export_target_keyboard_capture(
    ctx: RunContext,
    artifact_dir: PathBuf,
    image: &InitialExportTargetImage<'_>,
    root_graphics: bool,
) -> Result<FreshInitialExportCapture> {
    #[cfg(unix)]
    {
        let args = initial_export_capture_args(
            crate::qemu::run::fixed_key_input::SHELL_KEYBOARD_INPUT_CAPTURE_SECS,
        );
        let probe = if root_graphics {
            InitialExportTargetProbe::RootGraphics
        } else {
            InitialExportTargetProbe::Keyboard
        };
        run_initial_export_capture_mode(
            ctx,
            args,
            artifact_dir,
            false,
            false,
            false,
            None,
            None,
            true,
            None,
            Some((image, probe)),
            false,
            None,
            None,
        )
        .await
    }
    #[cfg(not(unix))]
    {
        let _ = (ctx, artifact_dir, image, root_graphics);
        bail!("INITIAL_EXPORT_CAPTURE_NATIVE_AARCH64_HOST_REQUIRED");
    }
}

async fn run_initial_export_capture_mode(
    ctx: RunContext,
    args: RunCommandArgs,
    artifact_dir: PathBuf,
    presentable_surface_probe: bool,
    hello_probe: bool,
    mmio_probe: bool,
    gpu_probe: Option<abi::gpu_arm::Mode>,
    hello_hotload_capsule: Option<PathBuf>,
    keyboard_probe: bool,
    storage: Option<&crate::storage::persist_reboot::StorageCapture<'_>>,
    target_image: Option<(&InitialExportTargetImage<'_>, InitialExportTargetProbe)>,
    dawn_visual: bool,
    dawn_script: Option<PathBuf>,
    build: Option<crate::storage::guest_boot_trial::ImageBuild<'_>>,
) -> Result<FreshInitialExportCapture> {
    use crate::storage::guest_boot_trial::ImageBuildMode;
    let mode = build.as_ref().map(|b| b.mode);
    let probe_only = mode == Some(ImageBuildMode::GenerationProbe);
    let codegen_only = mode == Some(ImageBuildMode::CodegenDiagnostic);
    let parent_build = build.as_ref().and_then(|b| b.parent);
    let build_source = build.as_ref().map(|b| b.source).unwrap_or_default();
    if (presentable_surface_probe as u8
        + hello_probe as u8
        + mmio_probe as u8
        + gpu_probe.is_some() as u8
        + hello_hotload_capsule.is_some() as u8
        + keyboard_probe as u8
        + storage.is_some() as u8
        + dawn_visual as u8)
        > 1
    {
        bail!("INITIAL_EXPORT_CAPTURE_OPERATION_CONFLICT");
    }
    if gpu_probe.is_some_and(|m| m.has_arm()) && ctx.qemu_gdb_capture.is_some() {
        bail!("GPU_ARM_CLOSE_DEBUGGER_NOT_ADMITTED");
    }
    anyhow::ensure!(
        !dawn_visual || args.timeout == Some(180),
        "DAWN_VISUAL_FIXED_CAPTURE_BUDGET_REQUIRED"
    );
    #[cfg(not(unix))]
    {
        let _ = (
            ctx,
            args,
            artifact_dir,
            presentable_surface_probe,
            hello_probe,
            mmio_probe,
            gpu_probe,
            hello_hotload_capsule,
            keyboard_probe,
            storage,
            target_image,
            dawn_script,
            (probe_only, codegen_only, parent_build, build_source),
        );
        bail!("INITIAL_EXPORT_CAPTURE_NATIVE_AARCH64_HOST_REQUIRED");
    }
    // The capture itself is compiled on every Unix host, so that a change that
    // breaks it is found there too, but it runs on a Mac with Apple Silicon only.
    #[cfg(unix)]
    {
        use crate::cmd::initial_export::InitialExportHelloMode;
        use std::os::unix::fs::DirBuilderExt as _;
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            bail!("INITIAL_EXPORT_CAPTURE_NATIVE_AARCH64_HOST_REQUIRED");
        }
        let guest_image_trial = storage.is_some_and(|capture| capture.guest_image.is_some());
        let hello_mode = if codegen_only {
            InitialExportHelloMode::CodegenDiagnostic
        } else if parent_build.is_some() {
            InitialExportHelloMode::SelfHostS3
        } else if guest_image_trial {
            InitialExportHelloMode::Greeting
        } else {
            match std::env::var("HELLO_WORLD_FEATURES").as_deref() {
                Ok(SELF_HOST_S0_HELLO_FEATURE) => InitialExportHelloMode::SelfHostS0,
                Ok(ARCHIVE_EXEC_HELLO_FEATURE) => InitialExportHelloMode::ArchiveExec,
                Ok(SELF_HOST_M0B_HELLO_FEATURE) => InitialExportHelloMode::SelfHostM0b,
                Ok(HOME_PERSIST_HELLO_FEATURE) => InitialExportHelloMode::HomePersist {
                    interrupted: std::env::var_os(crate::storage::desktop_home::PROBE_STOP_ENV)
                        .is_some_and(|value| !value.is_empty()),
                },
                Ok(SELF_HOST_S1A_HELLO_FEATURE) => InitialExportHelloMode::SelfHostS1a,
                Ok(SELF_HOST_S2B_HELLO_FEATURE) => InitialExportHelloMode::SelfHostS2bBuild(false),
                Ok(SELF_HOST_S2B_CANDIDATE_FEATURE) => {
                    InitialExportHelloMode::SelfHostS2bBuild(true)
                }
                Ok(SELF_HOST_S3_HELLO_FEATURE) => InitialExportHelloMode::SelfHostS3,
                Ok(SELF_HOST_S2A_HELLO_FEATURE) => InitialExportHelloMode::SelfHostS2a,
                Ok(SELF_HOST_S1B_HELLO_FEATURE) => InitialExportHelloMode::SelfHostS1b,
                _ if std::env::var("DISPLAYOS_FEATURES").as_deref()
                    == Ok("self-host-service-trial") =>
                {
                    InitialExportHelloMode::ServiceTrial
                }
                _ => InitialExportHelloMode::Greeting,
            }
        };
        let hello_mode = select_initial_export_hello_mode(
            hello_mode,
            std::env::var_os(INITIAL_EXPORT_HELLO_WORKLOAD_ENV).as_deref(),
            matches!(
                target_image,
                Some((_, InitialExportTargetProbe::ProcIpcOverlap))
            ),
        )?;
        anyhow::ensure!(
            hello_mode == InitialExportHelloMode::Greeting || hello_probe,
            "INITIAL_EXPORT_SELF_HOST_HELLO_PROBE_REQUIRED"
        );
        let gdb_capture = if hello_hotload_capsule.is_some() {
            crate::qemu::gdb_capture::prepare_initial_export_hello_hotload(&ctx, &args)?
        } else if gpu_probe.is_some() {
            crate::qemu::gdb_capture::prepare_initial_export_gpu(&ctx, &args)?
        } else {
            None
        };
        let capture_window =
            if build.is_some() && !probe_only && hello_mode == InitialExportHelloMode::SelfHostS3 {
                InitialExportCaptureWindow::COLD_KERNEL_IMAGE
            } else {
                InitialExportCaptureWindow::STANDARD
            };
        // The Dawn scanout capture takes its display from `--res`; every
        // other capture keeps the default and refuses the option below.
        let (dawn_display, args) = initial_export_capture_display(&args, dawn_visual)?;
        validate_initial_export_capture_with_window(
            &ctx,
            &args,
            &artifact_dir,
            std::env::var_os("KAGIROI_CODEX_NATIVE_PACKAGE")
                .as_deref()
                .map(Path::new),
            std::env::var_os(crate::cmd::dev_hotload::DEV_SERVICE_HOTLOAD_ENV).is_some(),
            gdb_capture.as_ref(),
            capture_window,
        )?;
        // The same no-NIC, no-auth capture invocation has already been
        // checked. Profiles apply solely to their fixed input and workload.
        if hello_hotload_capsule.is_some() {
            crate::cmd::hello_hotload_workload::validate_environment()?;
            crate::cmd::hello_hotload_workload::validate_profile(ctx.arch, args.release)?;
            anyhow::ensure!(
                args.timeout == Some(300),
                "HELLO_HOTLOAD_FIXED_CAPTURE_BUDGET_REQUIRED"
            );
        } else {
            validate_capture_profile_environment(std::env::vars_os(), dawn_visual)?;
            require_capture_build_profile(ctx.arch, args.release)?;
        }
        let root_graphics = matches!(
            target_image,
            Some((_, InitialExportTargetProbe::RootGraphics))
        );
        if keyboard_probe {
            anyhow::ensure!(
                args.timeout
                    == Some(crate::qemu::run::fixed_key_input::SHELL_KEYBOARD_INPUT_CAPTURE_SECS),
                "SHELL_KEYBOARD_INPUT_FIXED_CAPTURE_BUDGET_REQUIRED"
            );
        }
        use kagiroi_task_runtime::guest_build::GuestBuildWorkload;
        let guest_build = match hello_mode {
            InitialExportHelloMode::SelfHostS1b => Some(GuestBuildWorkload::BuildHelpers),
            InitialExportHelloMode::SelfHostS2bBuild(_) => {
                Some(GuestBuildWorkload::DiagnosticsServiceBuild)
            }
            InitialExportHelloMode::SelfHostS2a => Some(GuestBuildWorkload::HelloApplication),
            InitialExportHelloMode::SelfHostS3 if probe_only => {
                Some(GuestBuildWorkload::GenerationProbe)
            }
            InitialExportHelloMode::SelfHostS3 => Some(GuestBuildWorkload::KernelImage),
            _ => None,
        };
        if let Some(workload) = guest_build {
            let expected_timeout = if capture_window.cold_image {
                self_host_s1b_task::volume_timeout(workload)
            } else {
                self_host_s1b_task::timeout(workload)
            };
            anyhow::ensure!(
                args.timeout == Some(expected_timeout),
                "GUEST_BUILD_TASK_FIXED_TIMEOUT_REQUIRED"
            );
        }
        let program = dawn_visual
            .then(|| crate::qemu::dawn_script::Program::load(dawn_script.as_deref(), dawn_display))
            .transpose()?;
        let head = crate::cmd::initial_export::workspace_head()?;
        let artifacts = if let Some(parent) = parent_build {
            anyhow::ensure!(
                hello_probe && storage.is_none() && !args.release,
                "GUEST_REBUILD_SCOPE"
            );
            parent.artifacts.clone()
        } else if let Some(image) = storage.and_then(|capture| capture.guest_image) {
            anyhow::ensure!(
                !hello_probe && !args.release,
                "GUEST_BOOT_TRIAL_OPERATION_INVALID"
            );
            image.clone()
        } else {
            let preflight = {
                // The build signature carries the framebuffer size. A capture
                // that names a display compares the image against that size,
                // so an image built for another one is stale here. The pair
                // is set for this comparison only: the ambient capture
                // environment must stay free of it.
                let _display = (dawn_display != libos_common::display_size::DisplaySize::DEFAULT)
                    .then(|| {
                        ImageBuildEnvRestore::apply(&[
                            ("KAGIROI_FB_MIN_W", dawn_display.width.to_string()),
                            ("KAGIROI_FB_MIN_H", dawn_display.height.to_string()),
                        ])
                    });
                no_build_preflight_report(ctx.arch, args.release)?
            };
            if preflight.needs_rebuild() {
                bail!(
                    "INITIAL_EXPORT_CAPTURE_ARTIFACTS_STALE: {:?} (capture display {dawn_display}; the image must be built with KAGIROI_FB_MIN_W/H of that size)",
                    preflight.reasons
                );
            }
            crate::qemu::run::capture_strict_no_build_aarch64_artifacts(ctx.arch, false)?
        };
        if crate::cmd::initial_export::workspace_head()? != head {
            bail!("INITIAL_EXPORT_CAPTURE_WORKSPACE_HEAD_CHANGED");
        }
        let broker_digest = |name: &str| -> Result<String> {
            let value = std::env::var(name)
                .with_context(|| format!("INITIAL_EXPORT_EXPECTED_MISSING: {name}"))?;
            if !is_sha256_uri(&value) {
                bail!("INITIAL_EXPORT_EXPECTED_INVALID: {name}");
            }
            Ok(value)
        };
        let action = broker_digest("KAGIROI_BUILD_BROKER_ACTION_ID")?;
        let owner = broker_digest("KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST")?;
        let source = broker_digest("KAGIROI_BUILD_BROKER_SOURCE_GENERATION")?;
        let hello_image = if let Some(parent) = parent_build {
            Some(parent.hello)
        } else if hello_probe {
            let path = crate::cmd::kex::kex_dir_for_build(ctx.arch, args.release)
                .join(hello_mode.image_name());
            let image = fs::read(path)?;
            if hello_mode.probe_elf().is_some() {
                use sha2::{Digest, Sha256};
                anyhow::ensure!(
                    image.starts_with(b"\x7fELF"),
                    "LINUX_HELLO_PROBE_INVALID_ELF"
                );
                Some(abi::proof::Digest256::from_bytes(
                    Sha256::digest(image).into(),
                ))
            } else {
                Some(crate::cmd::kex::verified_build_image_digest(
                    &image, ctx.arch,
                )?)
            }
        } else {
            None
        };
        let mmio_image = if mmio_probe {
            let path = crate::cmd::kex::kex_dir_for_build(ctx.arch, args.release)
                .join("endpoint_mmio_probe.kex");
            Some(crate::cmd::kex::verified_build_image_digest(
                &fs::read(path)?,
                ctx.arch,
            )?)
        } else {
            None
        };
        let gpu = if let Some(mode) = gpu_probe {
            let path = crate::cmd::kex::kex_dir_for_build(ctx.arch, args.release)
                .join("virtio_gpu_probe.kex");
            Some(
                crate::qemu::run::gpu_probe_dispatch::GpuProbeRun::from_build_image(
                    &path, ctx.arch, mode,
                )?,
            )
        } else {
            None
        };
        let hello_hotload_inputs = hello_hotload_capsule
            .as_ref()
            .map(|path| crate::cmd::hello_hotload_workload::native_inputs(path, &source, &owner))
            .transpose()?;
        let prefix = if let Some(storage) = storage {
            storage.label()
        } else if hello_hotload_inputs.is_some() {
            "hello_hotload"
        } else if root_graphics {
            "root-pci-graphics"
        } else if dawn_visual {
            "dawn-visual"
        } else if keyboard_probe {
            kagiroi_artifact_stream_host::shell_keyboard_input::RUN_PREFIX
        } else if hello_probe {
            "hello"
        } else if gpu_probe.is_some() {
            "gpu"
        } else if mmio_probe {
            "mmio"
        } else {
            "surface"
        };
        let mut expected = json!({
            "schema": "kagiroi.initial_export.expected_context.v1",
            "run_id": format!("{prefix}-{owner}"),
            "target_session_id": format!("{prefix}-guest-{owner}"),
            "operation_id": if let Some(storage) = storage { format!("storage-{}-{owner}", storage.label()) } else if hello_hotload_inputs.is_some() { format!("hello-hotload-apply-restore-{owner}") } else if root_graphics { format!("root-get-display-info-{owner}") } else if dawn_visual { format!("dawn-boot-scanout-{owner}") } else if keyboard_probe { format!("keyboard-input-program-{owner}") } else if hello_probe { format!("hello-process-{owner}") } else if gpu_probe.is_some() { format!("gpu-{}-{owner}", if gpu_probe==Some(abi::gpu_arm::Mode::FrameCycleClose){"frame-cycle-close"}else if gpu_probe==Some(abi::gpu_arm::Mode::NegativeFaultClose){"negative-fault-close"}else if gpu_probe==Some(abi::gpu_arm::Mode::ScanoutClose){"scanout-close"}else if gpu_probe==Some(abi::gpu_arm::Mode::MappedDmaClose){"mapped-dma-close"}else if gpu_probe == Some(abi::gpu_arm::Mode::ArmClose) { "arm-close" } else { "cpu-close" }) } else if mmio_probe { format!("mmio-cpu-read-{owner}") } else { format!("surface-capture-{owner}") },
            "action_id": action, "owner_episode_digest": owner,
            "source_generation": source, "git_commit": head,
            "kernel_sha256": artifacts.kernel_sha256(),
            "artifact_snapshot_digest": artifacts.binding_digest_v1(),
            "hello_hotload_request_wire_hex": hello_hotload_inputs.as_ref().map(|input| hex::encode(input.request.encode())),
            "hello_hotload_mailbox_expected_virtual_address": hello_hotload_inputs.as_ref().map(|input| input.mailbox_virtual_address),
            "diagnostic_debugger_attached": gdb_capture.is_some(),
            "operation": if let Some(storage) = storage { storage.expected() } else if let Some(input) = hello_hotload_inputs.as_ref() { json!({"kind":"fixed_hello_apply_restore", "request_digest":hex::encode(input.request.digest()), "following_window":"wayland probe xdg-toplevel"}) } else if root_graphics { kagiroi_artifact_stream_host::shell_keyboard_input::root_graphics_operation()? } else if keyboard_probe { kagiroi_artifact_stream_host::shell_keyboard_input::expected_operation()? } else if let Some(image) = hello_image { crate::cmd::initial_export::initial_export_hello_expected_operation(image, hello_mode) } else if let Some(image) = mmio_image { crate::cmd::initial_export::initial_export_mmio_expected_operation(image) } else if let Some(gpu) = gpu.as_ref() { crate::cmd::initial_export::initial_export_gpu_expected_operation(gpu.image_digest(), gpu.mode()) } else if presentable_surface_probe { crate::cmd::initial_export::initial_export_presentable_surface_expected_operation_for(initial_export_presentable_surface_probe_kind()) } else { Value::Null },
            "role": "diagnostic_fallback", "acceptance_eligible": false,
            "release_proof": false, "direct_merge": false,
        });
        if let Some(storage) = storage {
            storage.verify_prepared_image(&expected)?;
        }
        if let Some(program) = &program {
            expected["dawn_visual"] = json!({
                "trigger": "first_displayos_framebuffer_present_after_shell_ready_guest_consumed_ack",
                "device": "video0", "head": 0, "width": dawn_display.width, "height": dawn_display.height,
                "transport": "modern_virtio_pci_behind_virtio_iommu",
                "sample_count": program.frames, "script_sha256": program.digest,
                "displayos_features": std::env::var("DISPLAYOS_FEATURES").unwrap_or_default()
            });
        }
        // The evidence root owns the primary RAM backend; reject a tool-owned
        // `out/` subtree before creating it.
        crate::cmd::initial_export::admitted_ram_backend_path(&artifact_dir)?;
        let ram_profile = if capture_window.cold_image
            && matches!(guest_build, Some(GuestBuildWorkload::KernelImage))
        {
            crate::qemu::run::Aarch64VmRam::ColdOsBuild
        } else {
            crate::qemu::run::Aarch64VmRam::Standard
        };
        if guest_build.is_some() || codegen_only {
            expected["guest_ram_bytes"] = json!(ram_profile.bytes());
        }
        if probe_only {
            expected["generation_probe"] = json!(true);
        } else if matches!(hello_mode, InitialExportHelloMode::SelfHostS3) {
            expected["guest_build_source"] = json!(build_source);
        }
        if let Some(parent) = parent_build {
            expected["parent_guest_build"] = json!({"task":parent.producer_task,"capture_sha256":parent.capture_sha256,
                "raw_sha256":parent.raw_sha256,"kernel_elf_sha256":parent.artifacts.kernel_sha256(),
                "verified_parent_boot_snapshot":parent.artifacts.binding_digest_v1()});
        }
        if let Some((image, _)) = target_image {
            image.verify_prepared(&expected)?;
        }
        // Each invocation owns a fresh private evidence root; never replace a previous run.
        fs::DirBuilder::new().mode(0o700).create(&artifact_dir)?;
        let artifact_dir = fs::canonicalize(artifact_dir)?;
        let executable = crate::qemu::run::prepare_initial_export_qemu_snapshot(&artifact_dir)?;
        if guest_build.is_some() || codegen_only {
            expected["qemu_snapshot_sha256"] = json!(executable.executable.sha256);
        }
        let workspace_disk = if guest_image_trial {
            None
        } else if std::env::var("STORAGEOS_FEATURES").as_deref() == Ok("self-host-workspace-mount")
        {
            anyhow::ensure!(
                hello_probe
                    && hello_mode == InitialExportHelloMode::SelfHostM0b
                    && storage.is_none(),
                "WORKSPACE_DISK_REQUIRES_FIXED_M0B_PROBE"
            );
            expected["private_workspace_disk_bytes"] =
                json!(abi::storage::workspace_pages::DISK_BYTES);
            Some(crate::storage::persist_reboot::RunOwnedImage::new_workspace(&artifact_dir)?)
        } else if parent_build.is_some()
            || std::env::var("STORAGEOS_FEATURES").as_deref() == Ok("self-host-image-volume")
        {
            anyhow::ensure!(
                matches!(
                    hello_mode,
                    InitialExportHelloMode::SelfHostS2bBuild(_)
                        | InitialExportHelloMode::SelfHostS3
                        | InitialExportHelloMode::CodegenDiagnostic
                ) && hello_probe
                    && storage.is_none(),
                "IMAGE_BUILD_VOLUME_WORKLOAD_INVALID"
            );
            expected["private_workspace_disk_bytes"] =
                json!(abi::storage::workspace_image::DISK_BYTES);
            let media_root = build
                .as_ref()
                .and_then(|image| image.probe_media_root)
                .unwrap_or(&artifact_dir);
            Some(
                crate::storage::persist_reboot::RunOwnedImage::new_image_workspace(
                    media_root,
                    &owner,
                    &artifacts.kernel_sha256(),
                    if codegen_only {
                        abi::storage::workspace_image::BuildSource::CodegenDiagnostic
                    } else if probe_only {
                        abi::storage::workspace_image::BuildSource::CompileProbe
                    } else {
                        build_source.wire()
                    },
                    parent_build,
                )?,
            )
        } else {
            None
        };
        // The caller keeps this image between boots; nothing here creates or removes it.
        let home_disk = if matches!(hello_mode, InitialExportHelloMode::HomePersist { .. }) {
            anyhow::ensure!(
                hello_probe && storage.is_none() && workspace_disk.is_none(),
                "HOME_PERSIST_REQUIRES_FIXED_HELLO_PROBE"
            );
            let (path, stop) = crate::storage::desktop_home::probe_selection()?;
            expected["home_persist_image"] = json!({"path": path,
                "sha256_before_boot": crate::storage::desktop_home::image_sha256(&path)?,
                "vm_pause_at_write_sector": stop.map(|point| point.input()["sector"].clone())});
            Some((path, stop))
        } else {
            None
        };
        let mut expectation = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(artifact_dir.join("initial-export-expected-context.json"))?;
        expectation.write_all(&serde_json::to_vec_pretty(&expected)?)?;
        expectation.sync_all()?;
        File::open(&artifact_dir)?.sync_all()?;
        let virtio_blk = match (&workspace_disk, &home_disk) {
            (Some(disk), _) => Some(disk.workspace_config()?),
            (None, Some((path, stop))) => {
                let mut disk = crate::storage::virtio_blk::VirtioBlkConfig::with_image(path);
                disk.write_stop = *stop;
                Some(disk)
            }
            (None, None) => storage.map(|phase| phase.disk_config()).transpose()?,
        };
        let write_stop = storage
            .and_then(|phase| phase.write_stop())
            .or(home_disk.as_ref().and_then(|disk| disk.1));
        let write_stop_witness = Arc::new(std::sync::OnceLock::new());
        let (backend, mut extra_qemu_args, cleanup) =
            crate::cmd::initial_export::prepare_initial_export_capture(&artifact_dir, ram_profile)?;
        if mmio_probe {
            // The exact initial-export runner appends -nic none after rejecting
            // all caller network arguments. Do not duplicate that owned step.
            extra_qemu_args.extend(
                [
                    "-device",
                    "virtio-iommu-pci,addr=0x2,boot-bypass=off,granule=4k",
                    "-device",
                    "virtio-keyboard-pci,addr=0x3,iommu_platform=on",
                ]
                .into_iter()
                .map(str::to_owned),
            );
        }
        if let Some(gpu) = gpu.as_ref() {
            gpu.append_device_args(&mut extra_qemu_args);
        }
        if dawn_visual {
            // OrchestratorOS prepares the Display graphics binding after it
            // prepares the standard keyboard and mouse IOMMU bindings.
            crate::qemu::run::append_pci_iommu_input_workload(
                &mut extra_qemu_args,
                ctx.arch,
                true,
                false,
                false,
            )?;
            extra_qemu_args.extend([
                "-device".to_owned(),
                crate::cmd::desktop_run::display_device("virtio-gpu-pci", dawn_display),
            ]);
        }
        // The fixed program types on the standard PCI input set; the exact
        // runner adds no other input.
        if root_graphics {
            extra_qemu_args.extend([
                "-device".to_owned(),
                kagiroi_artifact_stream_host::shell_keyboard_input::root_graphics_device(
                    libos_common::display_size::DisplaySize::DEFAULT,
                ),
            ]);
        }
        let keyboard_port = if keyboard_probe {
            crate::qemu::run::fixed_key_input::append_device_args(&mut extra_qemu_args)?;
            Some(Arc::new(
                crate::qemu::run::fixed_key_input::FixedKeyInputPortV1::new(),
            ))
        } else {
            None
        };
        if storage.is_some() || workspace_disk.is_some() || home_disk.is_some() {
            crate::qemu::run::append_pci_iommu_input_workload(
                &mut extra_qemu_args,
                ctx.arch,
                true,
                false,
                false,
            )?;
        }
        let self_host_observer = (hello_mode == InitialExportHelloMode::SelfHostS1a
            || guest_build.is_some()
            || codegen_only)
            .then(|| cleanup.initial_export_reader_custody())
            .transpose()?
            .map(Arc::new);
        let early_kernel_stop = Arc::new(std::sync::OnceLock::new());
        let custody = cleanup.initial_export_reader_custody()?;
        let mut cleanup_guard = crate::cmd::initial_export::CaptureRamCustody::new(cleanup);
        let ram = crate::qemu::run::capture_aarch64_ram_backend_for_profile(&backend, ram_profile)?;
        let timeout = Duration::from_secs(
            args.timeout
                .context("INITIAL_EXPORT_CAPTURE_TIMEOUT_MISSING")?,
        );
        let capture_budget = timeout - Duration::from_secs(5);
        let runtime = crate::qemu::run::ExactPrimarySerialRuntimeV1::new();
        let dawn_scanout = Arc::new(std::sync::OnceLock::new());
        let workspace_io = (workspace_disk.is_some() && (guest_build.is_some() || codegen_only))
            .then(|| Arc::new(std::sync::OnceLock::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let lifecycle = Arc::new(crate::qemu::run::QemuChildLifecycleObservation::default());
        let build_task = guest_build
            .map(|workload| {
                self_host_s1b_task::begin(&expected, &artifact_dir, workload, timeout.as_secs())
                    .map(|task| (workload, task))
            })
            .transpose()?;
        let mut run_opts = RunOptions {
            arch: ctx.arch,
            qemu_binary: Some(executable.executable.path.to_string_lossy().into_owned()),
            headless: true,
            timeout: Some(timeout),
            initial_export_capture: true,
            initial_export_window: capture_window,
            initial_export_dawn_visual: dawn_visual,
            initial_export_hello_hotload: hello_hotload_inputs.is_some(),
            initial_export_storage: storage.is_some()
                || workspace_disk.is_some()
                || home_disk.is_some(),
            gpu_probe_run: gpu.clone(),
            gpu_visual_capture: if gpu_probe == Some(abi::gpu_arm::Mode::FrameCycleClose) {
                Some(Arc::new(std::sync::Mutex::new(
                    crate::qemu::run::gpu_scanout_visual::ScanoutVisuals::new(&artifact_dir)?,
                )))
            } else {
                None
            },
            gdb_capture,
            fixed_key_input: keyboard_port.clone(),
            pci_iommu_input: keyboard_probe
                || storage.is_some()
                || workspace_disk.is_some()
                || home_disk.is_some()
                || dawn_visual,
            strict_no_build_aarch64_artifacts: Some(artifacts),
            strict_no_build_qemu_executable_snapshot: Some(executable),
            strict_no_build_aarch64_ram_backend: Some(ram),
            prevalidated_workspace_head: Some(head),
            qemu_stderr_log: Some(artifact_dir.join("qemu.stderr.log")),
            ..RunOptions::default()
        };
        cleanup_guard.snapshot_held(true);
        let (qemu_result, capture_result) = std::thread::scope(|scope| {
            let mut check_kernel_stop = self_host_observer
                .as_ref()
                .filter(|_| guest_build == Some(GuestBuildWorkload::KernelImage))
                .map(|loan| {
                    let loan = Arc::clone(loan);
                    let runtime = runtime.clone();
                    let mut watch =
                        crate::qemu::run::gpu_failure_snapshot::SelfHostStopWatch::default();
                    move || watch.poll(&runtime, &loan)
                });
            let stop_reason = early_kernel_stop.clone();
            let worker_stop = stop.clone();
            let worker_runtime = runtime.clone();
            let worker_dir = artifact_dir.clone();
            let worker_finished = Arc::new(AtomicBool::new(false));
            let finished = worker_finished.clone();
            let worker_gpu = gpu.clone();
            let worker_keyboard = keyboard_port.clone();
            // Unknown/panic remains failure; readiness is published only after unwind.
            let capture_failed = Arc::new(AtomicBool::new(true));
            let worker_failed = capture_failed.clone();
            let snapshot_runtime = runtime.clone();
            let snapshot_dir = artifact_dir.clone();
            let visual_quiescence = run_opts.gpu_visual_capture.clone();
            let stop_witness = write_stop_witness.clone();
            let dawn_observation = dawn_scanout.clone();
            let measured_io = workspace_io.clone();
            let motion_ready = program
                .as_ref()
                .filter(|p| p.measure_motion)
                .map(|_| Arc::new(AtomicBool::new(false)));
            let reader_motion_ready = motion_ready.clone();
            let worker = scope.spawn(move || {
                run_initial_export_capture_worker(&finished, || {
                    let mut storage_event = None;
                    let result = if let Some(storage) = storage {
                        crate::cmd::initial_export::capture_initial_export_storage_file_once(
                            worker_dir,
                            worker_stop,
                            capture_budget,
                            worker_runtime,
                            custody,
                            &storage.probe,
                            write_stop.is_some(),
                        )
                        .map(|(report, event)| {
                            storage_event = event;
                            report
                        })
                    } else if let Some(inputs) = hello_hotload_inputs {
                        crate::cmd::initial_export::capture_initial_export_hello_hotload_once(
                            worker_dir,
                            worker_stop,
                            capture_budget,
                            worker_runtime,
                            custody,
                            inputs,
                        )
                    } else if let Some(port) = worker_keyboard {
                        crate::cmd::initial_export::capture_initial_export_keyboard_probe_once(
                            worker_dir,
                            worker_stop,
                            capture_budget,
                            worker_runtime,
                            custody,
                            port,
                            root_graphics,
                        )
                    } else if let Some(image) = hello_image {
                        crate::cmd::initial_export::capture_initial_export_hello_probe_once(
                            worker_dir,
                            worker_stop,
                            capture_budget,
                            worker_runtime,
                            custody,
                            image,
                            hello_mode,
                        )
                    } else if let Some(image) = mmio_image {
                        crate::cmd::initial_export::capture_initial_export_mmio_probe_once(
                            worker_dir,
                            worker_stop,
                            capture_budget,
                            worker_runtime,
                            custody,
                            image,
                        )
                    } else if let Some(gpu) = worker_gpu {
                        crate::cmd::initial_export::capture_initial_export_gpu_probe_once(
                            worker_dir,
                            worker_stop,
                            capture_budget,
                            worker_runtime,
                            custody,
                            gpu,
                        )
                    } else if presentable_surface_probe {
                        crate::cmd::initial_export::capture_initial_export_presentable_surface_probe_once(
                            worker_dir,
                            worker_stop,
                            capture_budget,
                            worker_runtime,
                            custody,
                            initial_export_presentable_surface_probe_kind(),
                        )
                    } else if dawn_visual {
                        crate::cmd::initial_export::capture_initial_export_dawn_ready_once(
                            worker_dir,
                            worker_stop,
                            capture_budget,
                            worker_runtime,
                            custody,
                            reader_motion_ready,
                            dawn_display,
                        )
                    } else {
                        crate::cmd::initial_export::capture_initial_export_once(
                            worker_dir,
                            worker_stop,
                            capture_budget,
                            worker_runtime,
                            custody,
                        )
                    };
                    worker_failed.store(result.is_err(), Ordering::Release);
                    result.map(|report| (report, storage_event))
                })
            });
            cleanup_guard.run_started();
            let mut task_stop = build_task.as_ref().map(|(_, task)| task.stop_check());
            let request_capture_stop = stop.clone();
            let qemu_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut actions = Vec::new();
                let mut program = program;
                if let Some(ready) = motion_ready {
                    let probe = program.take().expect("motion requires an explicit program");
                    let seen = dawn_observation.clone();
                    let runtime = snapshot_runtime.clone();
                    let snapshot_dir = snapshot_dir.clone();
                    let finished = worker_finished.clone();
                    let stop_probe = request_capture_stop.clone();
                    let wait_for_ready = ready.clone();
                    let mut measure = crate::qemu::qmp::TimedAction::new(
                        Duration::ZERO,
                        "Dawn motion measurement",
                        Box::new(move |qmp| {
                            if !ready.load(Ordering::Acquire) {
                                return Ok(());
                            }
                            let result =
                                crate::qemu::run::gpu_scanout_visual::capture_dawn_scanout(
                                    qmp,
                                    runtime.as_ref(),
                                    timeout,
                                    &snapshot_dir,
                                    &probe,
                                    crate::qemu::qmp::DawnInputDevices::Standard,
                                )
                                .map_err(|error| format!("{error:#}"));
                            if result.is_err() {
                                stop_probe.store(true, Ordering::Release);
                            }
                            let _ = seen.set(result);
                            Ok(())
                        }),
                    );
                    measure.require_readiness(Box::new(move || {
                        Ok(wait_for_ready.load(Ordering::Acquire)
                            || finished.load(Ordering::Acquire))
                    }));
                    actions.push(measure);
                }
                let mut quit = crate::qemu::qmp::TimedAction::new(
                    Duration::ZERO,
                    "initial-export capture worker terminal",
                    Box::new(move |qmp| {
                        let visual = visual_quiescence.as_ref().map_or(Ok(()), |observer| {
                            observer
                                .lock()
                                .map_err(|_| anyhow::anyhow!("GPU_VISUAL_OBSERVER_POISONED"))?
                                .quiesce_before_quit();
                            Ok(())
                        });
                        let snapshot =
                            if gpu_probe.is_some() && capture_failed.load(Ordering::Acquire) {
                                crate::qemu::run::gpu_failure_snapshot::capture_before_quit(
                                    qmp,
                                    snapshot_runtime.as_ref(),
                                    timeout,
                                    &snapshot_dir,
                                )
                            } else if let Some(observer) = self_host_observer.as_ref() {
                                crate::qemu::run::gpu_failure_snapshot::capture_self_host_terminal(
                                    qmp,
                                    snapshot_runtime.as_ref(),
                                    &snapshot_dir,
                                    observer,
                                    capture_failed.load(Ordering::Acquire),
                                )
                            } else {
                                Ok(())
                            };
                        let interruption = (|| {
                            if let Some(point) = write_stop
                                && !capture_failed.load(Ordering::Acquire)
                            {
                                let witness =
                                    crate::storage::persist_stop::observe_write_stop(qmp, point)?;
                                stop_witness.set(witness).map_err(|_| {
                                    anyhow::anyhow!("STORAGE_WRITE_STOP_WITNESS_ALREADY_PUBLISHED")
                                })?;
                            }
                            Ok(())
                        })();
                        if let Some(program) = program
                            .as_ref()
                            .filter(|_| !capture_failed.load(Ordering::Acquire))
                        {
                            let captured =
                                crate::qemu::run::gpu_scanout_visual::capture_dawn_scanout(
                                    qmp,
                                    snapshot_runtime.as_ref(),
                                    timeout,
                                    &snapshot_dir,
                                    program,
                                    crate::qemu::qmp::DawnInputDevices::Standard,
                                )
                                .map_err(|error| format!("{error:#}"));
                            // Keep the outcome even if the timed action caller drains
                            // the connection or QEMU cleanup fails subsequently.
                            let _ = dawn_observation.set(captured);
                        }
                        let quit = if let Some(slot) = &measured_io {
                            qmp.quit_with_block_stats().map(|reply| {
                                let counters = reply
                                    .as_ref()
                                    .and_then(crate::storage::virtio_blk::workspace_block_stats);
                                let _ = slot.set(counters);
                            })
                        } else {
                            qmp.send_quit()
                        };
                        visual.and(snapshot).and(interruption).and(quit)
                    }),
                );
                quit.require_readiness(Box::new(move || {
                    if worker_finished.load(Ordering::Acquire) {
                        return Ok(true);
                    }
                    if task_stop.as_mut().is_some_and(|check| check()) {
                        request_capture_stop.store(true, Ordering::SeqCst);
                    } else if !request_capture_stop.load(Ordering::Acquire)
                        && let Some(record) = check_kernel_stop.as_mut().and_then(|check| check())
                        && !worker_finished.load(Ordering::Acquire)
                    {
                        let _ = stop_reason.set(record);
                        request_capture_stop.store(true, Ordering::SeqCst);
                    }
                    Ok(worker_finished.load(Ordering::Acquire))
                }));
                actions.push(quit);
                crate::qemu::run::run_qemu_with_shared_lifecycle_observation(
                    RunQemuInput {
                        release: false,
                        serial_input: false,
                        smp: None,
                        qemu_debug: false,
                        virtio_blk,
                        run_opts: &run_opts,
                        extra_qemu_args: &extra_qemu_args,
                        // Fixed QMP quit; any guest input comes from the selected window.
                        timed_actions: actions,
                        exact_primary_serial_runtime: Some(runtime),
                    },
                    lifecycle.clone(),
                )
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("INITIAL_EXPORT_CAPTURE_QEMU_PANICKED")));
            stop.store(true, Ordering::SeqCst);
            let capture_result = worker
                .join()
                .map_err(|_| anyhow::anyhow!("INITIAL_EXPORT_CAPTURE_WORKER_PANICKED"))
                .and_then(|result| result);
            cleanup_guard.reader_joined();
            (qemu_result, capture_result)
        });
        let capture_result = match early_kernel_stop.get() {
            Some(reason) => Err(anyhow::anyhow!(
                "SELF_HOST_KERNEL_STOP_OBSERVED core={} sequence={} class={:?} domain={:?} reason={} capture={:?}",
                reason.core,
                reason.seq,
                reason.class,
                reason.domain,
                reason.reason,
                capture_result.err()
            )),
            None => capture_result,
        };
        let (_, spawned, child_terminal) = lifecycle.run_snapshot();
        cleanup_guard.child_state(spawned, child_terminal);
        drop(run_opts.strict_no_build_aarch64_ram_backend.take());
        cleanup_guard.snapshot_held(false);
        let cleanup_result = cleanup_guard.close("initial_export_capture_terminal");
        let visual_publication = run_opts
            .gpu_visual_capture
            .as_ref()
            .map_or(Ok(()), |visual| {
                visual
                    .lock()
                    .map_err(|_| anyhow::anyhow!("GPU_VISUAL_OBSERVER_POISONED"))?
                    .finish()
            });
        let qemu_result = qemu_result.and_then(|outcome| visual_publication.map(|_| outcome));
        let workspace_readback =
            if spawned && child_terminal && qemu_result.is_ok() && capture_result.is_ok() {
                workspace_disk
                    .as_ref()
                    .map(|disk| match &capture_result {
                        Ok((report, _)) if guest_build.is_some() || codegen_only => {
                            disk.captured_build_file(report, &artifact_dir)
                        }
                        Ok((report, _)) => disk
                            .verify_workspace_probe(&report["milestones"]["self_host_m0b_result"]),
                        Err(_) => unreachable!("capture was checked before disk readback"),
                    })
                    .transpose()
            } else {
                Ok(None)
            };
        // With the VMM gone, mount a copy: this replays whatever the guest left.
        let home_readback = if spawned && child_terminal {
            home_disk
                .as_ref()
                .map(|(path, _)| crate::storage::desktop_home::inspect(path))
                .transpose()
        } else {
            Ok(None)
        };
        let dawn_result = match (dawn_visual, capture_result.as_ref(), dawn_scanout.get()) {
            (true, Ok((ready, _)), Some(Ok(image)))
                if dawn_scanout_matches_ready_run(image, ready) =>
            {
                Ok(Some(image))
            }
            (true, Ok(_), Some(Ok(_))) => Err(anyhow::anyhow!("DAWN_VISUAL_RUN_BINDING_MISMATCH")),
            (true, Ok(_), Some(Err(reason))) => {
                Err(anyhow::anyhow!("DAWN_VISUAL_SCANOUT_FAILED: {reason}"))
            }
            (true, Ok(_), None) => Err(anyhow::anyhow!("DAWN_VISUAL_SCANOUT_MISSING")),
            _ => Ok(None),
        };
        let qemu_result = qemu_result.and_then(|outcome| {
            if outcome.timed_out
                || !outcome
                    .status
                    .as_ref()
                    .is_some_and(|status| status.success())
                || !outcome.mapped_executable_identity_verified
            {
                bail!("INITIAL_EXPORT_CAPTURE_QEMU_TERMINAL_INVALID");
            }
            Ok(outcome)
        });
        let storage_write_stop = write_stop_witness.get().cloned();
        let mut record = json!({
            "schema": "kagiroi.initial_export_capture.local_diagnostic.v1",
            "effect_class": "local_runtime_diagnostic", "authorization_mode": "explicit_local_selector",
            "execution_class": "authority-free-local-diagnostic", "role": "diagnostic_fallback",
            "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
            "expected_context": expected,
            "gpu_host_binding": gpu.as_ref().map(|run| run.diagnostic_binding()),
            "fixed_key_input": keyboard_port.as_ref().map(|port| port.receipt_json()),
            "storage_write_stop": storage_write_stop.as_ref().map(|witness| witness.report()),
            "capture_mode": if storage.is_some() { "fixed_storage_file" } else if hello_hotload_capsule.is_some() { "fixed_hello_hotload_apply_restore" } else if root_graphics { kagiroi_artifact_stream_host::shell_keyboard_input::ROOT_GRAPHICS_CAPTURE_MODE } else if dawn_visual { "fixed_dawn_boot_scanout" } else if keyboard_probe { kagiroi_artifact_stream_host::shell_keyboard_input::CAPTURE_MODE } else if hello_probe { "fixed_hello_probe" } else if gpu_probe==Some(abi::gpu_arm::Mode::FrameCycleClose){"fixed_gpu_frame_cycle_close"}else if gpu_probe==Some(abi::gpu_arm::Mode::NegativeFaultClose){"fixed_gpu_negative_fault_close"}else if gpu_probe==Some(abi::gpu_arm::Mode::ScanoutClose){"fixed_gpu_scanout_close"}else if gpu_probe==Some(abi::gpu_arm::Mode::MappedDmaClose){"fixed_gpu_mapped_dma_close"}else if gpu_probe == Some(abi::gpu_arm::Mode::ArmClose) { "fixed_gpu_arm_close" } else if gpu_probe.is_some() { "fixed_gpu_cpu_close" } else if mmio_probe { "fixed_endpoint_mmio_cpu_read" } else if presentable_surface_probe { "fixed_presentable_surface_probe" } else { "first_two_chunks_only" },
            "host_descendant_containment_claim": false,
            "capture": capture_result.as_ref().ok().map(|(report, _)| report),
            "capture_error": capture_result.as_ref().err().map(|error| format!("{error:#}")),
            "qemu_error": qemu_result.as_ref().err().map(|error| format!("{error:#}")),
            "cleanup_error": cleanup_result.as_ref().err().map(|error| format!("{error:#}")),
            "workspace_disk_readback": workspace_readback.as_ref().ok().and_then(|v|v.as_ref()),
            "workspace_disk_error": workspace_readback.as_ref().err().map(|e|format!("{e:#}")),
            "home_image_readback": home_readback.as_ref().ok().and_then(|v|v.as_ref()),
            "home_image_error": home_readback.as_ref().err().map(|e|format!("{e:#}")),
            "cleanup": cleanup_guard.receipt().map(|receipt| receipt.binding_json()),
        });
        if let Some(slot) = &workspace_io {
            let counters = slot.get().and_then(Option::as_ref);
            record["workspace_block_io"] = json!({
                "device": crate::storage::virtio_blk::DEFAULT_DRIVE_ID,
                "point": "before_quit",
                "observed": counters.is_some(),
                "counters": counters,
                "release_proof": false,
            });
        }
        if dawn_visual {
            record["dawn_scanout"] = json!(dawn_result.as_ref().ok().copied().flatten());
            record["dawn_scanout_error"] =
                json!(dawn_result.as_ref().err().map(|error| format!("{error:#}")));
        }
        let mut report = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(artifact_dir.join("initial-export-capture.json"))?;
        let report_bytes = serde_json::to_vec_pretty(&record)?;
        report.write_all(&report_bytes)?;
        report.sync_all()?;
        File::open(&artifact_dir)?.sync_all()?;
        let task_result = build_task.map_or(Ok(()), |(workload, task)| {
            self_host_s1b_task::finish(task, &record, &report_bytes, workload)
        });
        cleanup_result?;
        qemu_result?;
        let (_, storage_event) = capture_result?;
        dawn_result?;
        workspace_readback?;
        home_readback?;
        task_result?;
        if crate::cmd::initial_export::workspace_head()? != expected["git_commit"]
            || broker_digest("KAGIROI_BUILD_BROKER_SOURCE_GENERATION")?
                != expected["source_generation"]
            || broker_digest("KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST")?
                != expected["owner_episode_digest"]
        {
            bail!("INITIAL_EXPORT_EXPECTED_CONTEXT_CHANGED");
        }
        Ok(FreshInitialExportCapture {
            expected,
            record,
            storage_event,
            storage_write_stop,
        })
    }
}

fn prepare_run_screendump(
    run_opts: &mut RunOptions,
    prefix: Option<&Path>,
    count: Option<u32>,
) -> Result<Option<ScreendumpSequence>> {
    let sequence = prefix
        .map(|path| prepare_screendump_sequence_paths(path, count.unwrap_or(10).max(1) as usize))
        .transpose()?;
    // A capture needs a surface in the guest. It does not need a host window.
    run_opts.screendump_active = sequence.is_some();
    Ok(sequence)
}

pub async fn run_command(ctx: RunContext, args: RunCommandArgs) -> Result<()> {
    run_command_with_qemu_lifecycle_observation(ctx, args, None).await
}

pub(crate) async fn run_command_with_qemu_lifecycle_observation(
    ctx: RunContext,
    args: RunCommandArgs,
    qemu_child_lifecycle_observation: Option<Arc<crate::qemu::run::QemuChildLifecycleObservation>>,
) -> Result<()> {
    let began = SystemTime::now();
    let callback = crate::qemu::callback::selected(&args.qemu_extra)?;
    let callback_features = [
        "NETWORKOS_FEATURES",
        "ORCHESTRATOROS_FEATURES",
        "DISPLAYOS_FEATURES",
    ];
    if callback_features.iter().any(|key| {
        std::env::var(key).ok().is_some_and(|v| {
            v.split(',')
                .any(|s| s.trim() == crate::qemu::callback::FEATURE)
        })
    }) {
        bail!("start a private callback session using scripts/kagiroi_dawn_callback.py");
    }
    if callback.is_some()
        && (!args.with_net
            || !args.desktop
            || args.net_dump.is_some()
            || ctx.arch != TargetArch::Aarch64
            || args
                .qemu_extra
                .iter()
                .any(|a| a.contains("filter-dump") || a == "-netdev"))
    {
        bail!("callback requires the managed AArch64 desktop network without packet capture");
    }
    let gdb_capture = crate::qemu::gdb_capture::prepare(&ctx, &args)?;
    let codex_native_package = std::env::var_os("KAGIROI_CODEX_NATIVE_PACKAGE").map(PathBuf::from);
    crate::qemu::callback::validate_drawing(
        &ctx,
        &args,
        callback.is_some(),
        codex_native_package.is_some(),
    )?;

    let cli = ctx;
    let RunCommandArgs {
        release,
        serial_input,
        smp,
        no_build,
        qemu_debug,
        res,
        display_backend,
        virtio_blk,
        virtio_blk_extra,
        with_net,
        net_isolated,
        hostfwd_udp,
        net_dump,
        virtio_input,
        pci_iommu_input,
        iommu,
        qemu_extra,
        headless,
        timeout,
        summary,
        qmp_exec,
        screendump_seq,
        screendump_interval,
        screendump_count,
        autoscript,
        autoscript_delay,
        auto_unlock,
        qmp_cmd,
        desktop,
        host_view,
        // 常に既定値。値を持つ指定は無い（RunCommandArgs の説明を参照）。
        auto: _,
        storage_preset: _,
        verify_serial: _,
        verify_scenario: _,
    } = args;

    if host_view.is_some() {
        crate::cmd::desktop_host_view::validate(autoscript.as_deref(), serial_input)?;
        anyhow::ensure!(
            !std::env::var("KAGIROI_STDIN_BRIDGE")
                .ok()
                .is_some_and(|v| run_stdin_bridge_enabled(Some(&v))),
            "DESKTOP_WORKBENCH_OWNS_SERIAL_INPUT: disable the stdin bridge"
        );
        crate::env::mutation::set_var("KAGIROI_STDIN_BRIDGE", "0");
    }

    if pci_iommu_input {
        crate::qemu::run::validate_pci_iommu_input_selection(cli.arch, iommu, virtio_input, false)?;
        if virtio_blk.is_some() && virtio_blk_extra.is_some() {
            bail!("PCI_IOMMU_STORAGE_OVERRIDE_FORBIDDEN");
        }
    }

    let prev_autospawn_net = std::env::var("KAGIROI_AUTOSPAWN_NET").ok();
    if with_net && std::env::var_os("KAGIROI_AUTOSPAWN_NET").is_none() {
        crate::env::mutation::set_var("KAGIROI_AUTOSPAWN_NET", "1");
        println!("🧩 displayos autospawn net enabled (KAGIROI_AUTOSPAWN_NET=1)");
    }
    if matches!(cli.arch, TargetArch::Aarch64) {
        let host_os = std::env::consts::OS;
        if std::env::var_os("KAGIROI_QEMU_ACCEL").is_none() {
            let default_accel = if host_os == "macos" { "hvf" } else { "tcg" };
            crate::env::mutation::set_var("KAGIROI_QEMU_ACCEL", default_accel);
        }
        if std::env::var_os("KAGIROI_QEMU_EDID").is_none() {
            crate::env::mutation::set_var("KAGIROI_QEMU_EDID", "on");
        }
        if std::env::var_os("KAGIROI_QEMU_INPUT_DISPLAY").is_none() {
            crate::env::mutation::set_var("KAGIROI_QEMU_INPUT_DISPLAY", "video0");
        }
        if std::env::var_os("KAGIROI_VIRTIO_POINTER").is_none() {
            crate::env::mutation::set_var("KAGIROI_VIRTIO_POINTER", "mouse");
        }
        if std::env::var_os("KAGIROI_USB_INPUT").is_none() {
            crate::env::mutation::set_var("KAGIROI_USB_INPUT", "0");
        }
        if std::env::var_os("KAGIROI_QMP_INPUT_PROBE").is_none() {
            // aarch64 の input_display=none でも QMP 入力注入で更新検証できるよう既定で有効化。
            crate::env::mutation::set_var("KAGIROI_QMP_INPUT_PROBE", "1");
        }
        if std::env::var_os("KAGIROI_STDIN_BRIDGE").is_none() {
            crate::env::mutation::set_var(
                "KAGIROI_STDIN_BRIDGE",
                default_run_stdin_bridge_value(host_os),
            );
        }
        if std::env::var_os("KAGIROI_AUTO_VIRTIO_INPUT").is_none() {
            crate::env::mutation::set_var("KAGIROI_AUTO_VIRTIO_INPUT", "1");
        }
    }

    let release = &release;
    let serial_input = &serial_input;
    let smp = &smp;
    let no_build = &no_build;
    let qemu_debug = &qemu_debug;
    let res = &res;
    let display_backend = &display_backend;
    let virtio_blk = &virtio_blk;
    let virtio_blk_extra = &virtio_blk_extra;
    let with_net = &with_net;
    let hostfwd_udp = &hostfwd_udp;
    let net_dump = &net_dump;
    let virtio_input = &virtio_input;
    let iommu = &iommu;
    let qemu_extra = &qemu_extra;
    let headless = &headless;
    let timeout = &timeout;
    let summary = &summary;
    let qmp_exec = &qmp_exec;
    let screendump_seq = &screendump_seq;
    let screendump_interval = &screendump_interval;
    let screendump_count = &screendump_count;
    let autoscript = &autoscript;
    let autoscript_delay = &autoscript_delay;
    let auto_unlock = &auto_unlock;
    let qmp_cmd = &qmp_cmd;

    let requested_resolution = res.as_deref().and_then(parse_res_string);
    if let Some(res) = res.as_ref() {
        if requested_resolution.is_none() {
            println!("⚠️  --res expects WxH (e.g., 1024x768). Ignored: {}", res);
        }
    }
    let framebuffer_environment = ImageBuildEnvironment::capture();
    let framebuffer_profile = resolve_framebuffer_profile(
        framebuffer_environment.framebuffer_width.as_deref(),
        framebuffer_environment.framebuffer_height.as_deref(),
        requested_resolution,
    );
    let _restore_framebuffer_profile = ImageBuildEnvRestore::apply(&[
        ("KAGIROI_FB_MIN_W", framebuffer_profile.width.clone()),
        ("KAGIROI_FB_MIN_H", framebuffer_profile.height.clone()),
    ]);
    if requested_resolution.is_some() {
        println!(
            "🖥️  Minimum framebuffer resolution set: {}x{}",
            framebuffer_profile.width, framebuffer_profile.height
        );
    } else if framebuffer_environment.framebuffer_width.is_none()
        || framebuffer_environment.framebuffer_height.is_none()
    {
        println!(
            "🖥️  Minimum framebuffer resolution set to default: {}x{}",
            framebuffer_profile.width, framebuffer_profile.height
        );
    }

    let resolved_vga = if cfg!(target_os = "macos") && !*headless && cli.arch == TargetArch::Aarch64
    {
        // macOS の GUI は virtio-gpu を主表示にする（ramfb は表示が更新されない場合がある）。
        "none"
    } else {
        // macOS の headless は virtio-vga を優先し、過剰解像度の GOP 選択を抑える。
        "virtio"
    };
    crate::env::mutation::set_var("KAGIROI_QEMU_VGA", resolved_vga);
    println!("🖥️  VGA device set to: {}", resolved_vga);

    let mut autoscript_value = gdb_capture
        .as_ref()
        .and_then(|capture| capture.fixed_autoscript())
        .map(str::to_owned)
        .or_else(|| autoscript.clone());
    let user_autoscript_specified = autoscript.is_some();
    let mut autoscript_delay_value = *autoscript_delay;
    let mut summary_flag = *summary;
    let mut timeout_seconds = *timeout;
    let mut poweroff_planned_secs: Option<u64> = None;
    let mut storage_followups: Vec<String> = Vec::new();
    let mut autoscript_step_count: usize = 0;
    let mut autoscript_poweroff_flag = false;
    let mut qemu_extra_args: Vec<String> = qemu_extra.clone();
    let mut shell_autoscript_enabled = true;
    let mut serial_autoscript_enabled = false;
    let force_serial_autoscript = std::env::var("KAGIROI_AUTOSCRIPT_FORCE_SERIAL")
        .ok()
        .as_deref()
        .map(|v| matches!(v, "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    let prev_displayos_features = std::env::var("DISPLAYOS_FEATURES").ok();
    let prev_orchestratoros_features = std::env::var("ORCHESTRATOROS_FEATURES").ok();
    let prev_default_route_ring = std::env::var("KAGIROI_DEFAULT_ROUTE_RING").ok();
    let prev_auto_fence_route = std::env::var("KAGIROI_AUTO_FENCE_ROUTE").ok();
    let prev_networkos_features = std::env::var("NETWORKOS_FEATURES").ok();
    let prev_aarch64_run_orchestrator = std::env::var("KAGIROI_AARCH64_RUN_ORCHESTRATOR").ok();
    let prev_aarch64_run_displayos = std::env::var("KAGIROI_AARCH64_RUN_DISPLAYOS").ok();
    struct EnvRestore {
        key: &'static str,
        value: Option<String>,
    }
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match self.value.as_ref() {
                Some(v) => crate::env::mutation::set_var(self.key, v),
                None => crate::env::mutation::remove_var(self.key),
            }
        }
    }
    let _restore_displayos_features = EnvRestore {
        key: "DISPLAYOS_FEATURES",
        value: prev_displayos_features.clone(),
    };
    let _restore_orchestratoros_features = EnvRestore {
        key: "ORCHESTRATOROS_FEATURES",
        value: prev_orchestratoros_features.clone(),
    };
    let _restore_default_route_ring = EnvRestore {
        key: "KAGIROI_DEFAULT_ROUTE_RING",
        value: prev_default_route_ring.clone(),
    };
    let _restore_auto_fence_route = EnvRestore {
        key: "KAGIROI_AUTO_FENCE_ROUTE",
        value: prev_auto_fence_route.clone(),
    };
    let _restore_autospawn_net = EnvRestore {
        key: "KAGIROI_AUTOSPAWN_NET",
        value: prev_autospawn_net.clone(),
    };
    let _restore_networkos_features = EnvRestore {
        key: "NETWORKOS_FEATURES",
        value: prev_networkos_features.clone(),
    };
    let _restore_aarch64_run_orchestrator = EnvRestore {
        key: "KAGIROI_AARCH64_RUN_ORCHESTRATOR",
        value: prev_aarch64_run_orchestrator.clone(),
    };
    let _restore_aarch64_run_displayos = EnvRestore {
        key: "KAGIROI_AARCH64_RUN_DISPLAYOS",
        value: prev_aarch64_run_displayos.clone(),
    };
    let dev_hotload_service = crate::cmd::dev_hotload::selected_service_from_env(cli.arch)?;
    if let Some(service) = dev_hotload_service.as_ref() {
        match service {
            crate::cmd::dev_hotload::DevHotloadService::Displayos => {
                crate::env::mutation::set_var("KAGIROI_AARCH64_RUN_ORCHESTRATOR", "0");
                crate::env::mutation::set_var("KAGIROI_AARCH64_RUN_DISPLAYOS", "1");
                remove_kernel_feature_enabled("aarch64-run-orchestrator");
                ensure_kernel_feature_enabled("aarch64-run-displayos");
            }
            crate::cmd::dev_hotload::DevHotloadService::Orchestratoros => {
                crate::env::mutation::set_var("KAGIROI_AARCH64_RUN_ORCHESTRATOR", "1");
                remove_kernel_feature_enabled("aarch64-run-displayos");
                ensure_kernel_feature_enabled("aarch64-run-orchestrator");
            }
            crate::cmd::dev_hotload::DevHotloadService::HelloWorld => {
                crate::env::mutation::set_var("KAGIROI_AARCH64_RUN_ORCHESTRATOR", "0");
                crate::env::mutation::set_var("KAGIROI_AARCH64_RUN_DISPLAYOS", "0");
                remove_kernel_feature_enabled("aarch64-run-orchestrator");
                remove_kernel_feature_enabled("aarch64-run-displayos");
            }
        }
        println!(
            "🔥 dev-service-hotload: direct {} boot target enabled",
            service.as_str()
        );
    }
    let prev_kernel_features = std::env::var("KAGIROI_KERNEL_FEATURES")
        .ok()
        .or_else(|| std::env::var("KAGIROI_FEATURES").ok());
    let _restore_kernel_features = EnvRestore {
        key: "KAGIROI_KERNEL_FEATURES",
        value: prev_kernel_features.clone(),
    };
    let _restore_kernel_features_alias = EnvRestore {
        key: "KAGIROI_FEATURES",
        value: prev_kernel_features.clone(),
    };
    let hostfwd_udp = hostfwd_udp.clone();
    if !*with_net && (!hostfwd_udp.is_empty() || net_dump.is_some()) {
        anyhow::bail!(
            "NETWORK_OPTIONS_WITH_NET_REQUIRED: hostfwd and net_dump require with_net=true"
        );
    }
    if hostfwd_udp.contains(&0) {
        anyhow::bail!("HOSTFWD_PORT_ZERO_INVALID: hostfwd_udp must not contain port 0");
    }
    if callback.is_some() {
        for key in callback_features {
            let previous = std::env::var(key).unwrap_or_default();
            let desired = if previous.is_empty() {
                crate::qemu::callback::FEATURE.to_string()
            } else {
                format!("{previous},{}", crate::qemu::callback::FEATURE)
            };
            crate::env::mutation::set_var(key, &desired);
        }
    }
    // design/00: デフォルトで virtio-iommu を有効化（x86_64 のみ）。--no-iommu で無効化可
    if *iommu && cli.arch == TargetArch::X86_64 {
        qemu_extra_args.extend(vec![
            "-machine".to_string(),
            "q35,sata=off".to_string(),
            "-device".to_string(),
            "virtio-iommu-pci".to_string(),
            "-fw_cfg".to_string(),
            "name=opt/kagiroi/iommu_on,string=1".to_string(),
            "-fw_cfg".to_string(),
            "name=opt/kagiroi/iommu_backend_virtio,string=1".to_string(),
        ]);
    }

    let disable_autopoweroff = std::env::var("KAGIROI_NO_AUTOPOWEROFF")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let mut summary_poweroff_defaulted = false;

    // サマリーモードで autoscript を指定しない場合は、ウォッチドッグ前に自動 poweroff を送る（無効フラグでスキップ可）
    if summary_flag
        && autoscript_value.is_none()
        && !autoscript_poweroff_flag
        && !disable_autopoweroff
    {
        autoscript_poweroff_flag = true;
        if autoscript_delay_value.is_none() {
            let fallback = 50;
            let delay = timeout_seconds
                .map(|t| t.saturating_sub(15).max(15))
                .unwrap_or(fallback);
            autoscript_delay_value = Some(delay);
        }
        poweroff_planned_secs = autoscript_delay_value;
        summary_poweroff_defaulted = true;
        println!(
            "📝 autoscript: summary モードのため poweroff を自動送信します (delay={}s)",
            autoscript_delay_value.unwrap()
        );
    }

    if *auto_unlock && autoscript_value.is_none() {
        // オプトインで route/bootstrap を自動投入し、フェンスを解放する
        autoscript_value = Some("route 0".to_string());
        storage_followups.push("storage bootstrap".to_string());
        if apply_auto_unlock_delay_override(&mut autoscript_delay_value, summary_poweroff_defaulted)
        {
            poweroff_planned_secs = None;
            println!("📝 autoscript: auto-unlock を優先し route/storage delay を 5s に補正します");
        }
        if timeout_seconds.is_none() {
            timeout_seconds = Some(60);
        }
        summary_flag = true;
        println!("📝 autoscript: runtime unlock preset (route 0 + storage bootstrap) [opt-in]");
    }

    if autoscript_value.is_none() && !*serial_input && host_view.is_none() {
        if let Some(script) = implicit_autoscript_default(*serial_input, *headless) {
            autoscript_value = Some(script.to_string());
            if autoscript_delay_value.is_none() {
                autoscript_delay_value = Some(3);
            }
            println!(
                "📝 autoscript: default route 0 + storage bootstrap (delay={}s)",
                autoscript_delay_value.unwrap()
            );
        } else {
            println!("📝 autoscript: GUI manual input mode (default autoscript skipped)");
        }
    }
    if force_serial_autoscript {
        shell_autoscript_enabled = false;
        serial_autoscript_enabled = true;
        println!("📝 autoscript: force serial input enabled");
    }
    let mut run_opts = RunOptions {
        gdb_capture,
        arch: cli.arch,
        qemu_binary: cli.qemu_binary.clone(),
        headless: *headless,
        timeout: timeout_seconds.map(Duration::from_secs),
        display_backend: display_backend.clone(),
        pci_iommu_input,
        desktop,
        host_view,
        ..RunOptions::default()
    };
    if run_opts.host_view.is_some() {
        crate::cmd::desktop_host_view::validate(autoscript_value.as_deref(), *serial_input)?;
    }
    run_opts.with_net = *with_net;
    run_opts.net_isolated = net_isolated;
    run_opts.hostfwd_udp = hostfwd_udp.clone();
    run_opts.net_dump = net_dump.clone();
    let mut timed_actions: Vec<(Duration, TimedActionKind)> = Vec::new();
    let stdin_bridge_env = std::env::var("KAGIROI_STDIN_BRIDGE").ok();
    let stdin_bridge_enabled = run_stdin_bridge_enabled(stdin_bridge_env.as_deref());
    // headless ではローカル端末入力が無いため、デフォルトで FIFO を有効にする。
    let mut serial_pipe_required = run_opts.headless || stdin_bridge_enabled;
    // NOTE: `--serial-input` 指定時は ringbuf 運用を尊重し、FIFO を強制しない。
    let autoscript_active = autoscript_value
        .as_ref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
        || !storage_followups.is_empty();
    if autoscript_active && !*serial_input {
        serial_pipe_required = true;
    }
    let input_display_none = std::env::var("KAGIROI_QEMU_INPUT_DISPLAY")
        .ok()
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            v.is_empty() || v == "none" || v == "off"
        })
        .unwrap_or(false);
    if input_display_none {
        if shell_autoscript_enabled {
            println!("📝 autoscript: input display none -> serial inputへ切替");
        }
        if prev_default_route_ring.is_none() {
            crate::env::mutation::set_var("KAGIROI_DEFAULT_ROUTE_RING", "0");
            println!("📝 run: input display none -> default route を Serial(0) に設定");
        }
        if prev_auto_fence_route.is_none() {
            crate::env::mutation::set_var("KAGIROI_AUTO_FENCE_ROUTE", "1");
            println!("📝 run: input display none -> auto fence route を Serial(0) 優先に設定");
        }
        shell_autoscript_enabled = false;
        serial_autoscript_enabled = true;
        serial_pipe_required = true;
    }
    if serial_pipe_required && !shell_autoscript_enabled {
        serial_autoscript_enabled = true;
    }
    if serial_autoscript_enabled {
        serial_pipe_required = true;
    }

    let screendump_sequence =
        prepare_run_screendump(&mut run_opts, screendump_seq.as_deref(), *screendump_count)?;
    let mut screendump_seq_use_pmemsave = false;
    let mut screendump_seq_pmem_bytes: u64 = 16 * 1024 * 1024;
    let (screendump_device, screendump_head) = qmp_screendump_target();
    if let Some(seq) = screendump_sequence.as_ref() {
        let delay = DEFAULT_SCREENDUMP_DELAY_SECS;
        let interval = screendump_interval.unwrap_or(2).max(1);
        println!(
            "📸 screendump-seq: start={}s interval={}s count={} prefix={}",
            delay,
            interval,
            seq.frames.len(),
            seq.png_prefix.display()
        );
        let pmem_default = matches!(cli.arch, TargetArch::Aarch64) && cfg!(target_os = "macos");
        let pmem_enabled = std::env::var("KAGIROI_SCREENDUMP_SEQ_PMEMSAVE")
            .ok()
            .map(|v| {
                let v = v.trim().to_ascii_lowercase();
                !(v == "0" || v == "off" || v == "false" || v == "no")
            })
            .unwrap_or(pmem_default);
        if pmem_enabled {
            screendump_seq_use_pmemsave = true;
            screendump_seq_pmem_bytes = default_pmemsave_bytes();
            println!(
                "📸 screendump-seq: pmemsave capture enabled (bytes={})",
                screendump_seq_pmem_bytes
            );
        }
        let base = Duration::from_secs(delay);
        for (idx, (_png, raw)) in seq.frames.iter().enumerate() {
            let trigger = base + Duration::from_secs(interval * idx as u64);
            if screendump_seq_use_pmemsave {
                let hmp = format!(
                    "pmemsave-auto {} \"{}\"",
                    screendump_seq_pmem_bytes,
                    raw.display()
                );
                timed_actions.push((trigger, TimedActionKind::Hmp(hmp)));
            } else {
                timed_actions.push((
                    trigger,
                    TimedActionKind::QmpScreendump {
                        path: raw.clone(),
                        device: screendump_device.clone(),
                        head: screendump_head,
                        fallback_hmp: true,
                    },
                ));
            }
        }
    }

    for entry in qmp_cmd.iter() {
        let (delay_part, cmd_part) = entry.split_once(':').with_context(|| {
            format!("--qmp-cmd は \"秒:コマンド\" 形式で指定してください (例: --qmp-cmd 20:info virtqueue)。入力: {}", entry)
        })?;
        let delay_secs: u64 = delay_part
            .trim()
            .parse()
            .with_context(|| format!("--qmp-cmd の秒指定が数値ではありません: {}", delay_part))?;
        let command = cmd_part.trim().to_string();
        if command.is_empty() {
            bail!("--qmp-cmd のコマンド部分が空です ({})", entry);
        }
        let command_label = command.clone();
        timed_actions.push((
            Duration::from_secs(delay_secs),
            TimedActionKind::Hmp(command_label),
        ));
    }

    for entry in qmp_exec.iter() {
        let (delay_part, payload_part) = entry.split_once(':').with_context(|| {
            format!(
                "--qmp-exec は \"秒:JSON\" 形式で指定してください (例: --qmp-exec 3:{})。入力: {}",
                "{\"execute\":\"query-status\"}", entry
            )
        })?;
        let delay_secs: u64 = delay_part
            .trim()
            .parse()
            .with_context(|| format!("--qmp-exec の秒指定が数値ではありません: {}", delay_part))?;
        let payload_str = payload_part.trim();
        if payload_str.is_empty() {
            bail!("--qmp-exec の JSON 部分が空です ({})", entry);
        }
        let payload: serde_json::Value = serde_json::from_str(payload_str)
            .with_context(|| format!("--qmp-exec の JSON 解析に失敗しました: {}", payload_str))?;
        let label = payload
            .get("execute")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| payload_str.to_string());
        timed_actions.push((
            Duration::from_secs(delay_secs),
            TimedActionKind::QmpExec { label, payload },
        ));
    }

    let schedule_command = |actions: &mut Vec<(Duration, TimedActionKind)>,
                            count: &mut usize,
                            delay: Duration,
                            text: String| {
        let autoscript_gap_ms: u64 = std::env::var("KAGIROI_AUTOSCRIPT_GAP_MS")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .filter(|v| *v > 0)
            .unwrap_or(800);
        let mut entries: Vec<(Duration, String)> = Vec::new();
        for (line_index, line) in split_autoscript_commands(text.as_str())
            .into_iter()
            .enumerate()
        {
            let line_delay =
                delay + Duration::from_millis(autoscript_gap_ms.saturating_mul(line_index as u64));
            entries.push((line_delay, line));
        }
        if entries.is_empty() {
            println!("⚠️ autoscript が空文字のため送信をスキップします");
            return;
        }
        for (line_delay, command_for_log) in entries {
            println!(
                "📝 autoscript: 約{:.1}秒後に \"{}\" を送信予定です",
                line_delay.as_secs_f32(),
                command_for_log
            );
            if autoscript_command_ack_enabled() {
                let ack_patterns = autoscript_command_ack_patterns(&command_for_log);
                println!(
                    "📝 autoscript: shell ack gated command=\"{}\" patterns={}",
                    command_for_log,
                    if ack_patterns.is_empty() {
                        "(default)".to_string()
                    } else {
                        ack_patterns.join(" || ")
                    }
                );
                actions.push((
                    line_delay,
                    TimedActionKind::CommandWithAck {
                        command: command_for_log.clone(),
                        ack_patterns,
                        ack_timeout: autoscript_command_ack_timeout_for(&command_for_log),
                        max_attempts: autoscript_command_ack_attempts(),
                        continue_on_failure: false,
                    },
                ));
            } else {
                if serial_autoscript_enabled {
                    actions.push((line_delay, TimedActionKind::Serial(command_for_log.clone())));
                }
                if shell_autoscript_enabled {
                    let shell_delay = line_delay + Duration::from_millis(autoscript_gap_ms / 2);
                    actions.push((shell_delay, TimedActionKind::Shell(command_for_log.clone())));
                }
            }
            *count = count.saturating_add(1);
        }
    };

    if let Some(script) = autoscript_value.clone() {
        if script.trim().is_empty() {
            println!("⚠️ autoscript が空文字のため送信をスキップします");
        } else {
            let delay = Duration::from_secs(autoscript_delay_value.unwrap_or(5));
            schedule_command(
                &mut timed_actions,
                &mut autoscript_step_count,
                delay,
                script,
            );
        }
    }
    if !storage_followups.is_empty() {
        let base_delay = Duration::from_secs(autoscript_delay_value.unwrap_or(5));
        for (idx, follow) in storage_followups.iter().enumerate() {
            let follow_delay = base_delay + Duration::from_secs(5 * (idx as u64 + 1));
            schedule_command(
                &mut timed_actions,
                &mut autoscript_step_count,
                follow_delay,
                follow.clone(),
            );
        }
    }

    if autoscript_poweroff_flag {
        let base_delay_secs = autoscript_delay_value.unwrap_or(5);
        let delay_secs = base_delay_secs + 5 * (autoscript_step_count as u64 + 1);
        poweroff_planned_secs = Some(delay_secs);
        println!("📝 autoscript: 約{delay_secs}秒後に \"poweroff\" を送信予定です");
        let poweroff_delay = Duration::from_secs(delay_secs);
        serial_pipe_required = true;
        let poweroff_action = if shell_autoscript_enabled {
            TimedActionKind::Shell("poweroff".to_string())
        } else {
            TimedActionKind::Serial("poweroff".to_string())
        };
        timed_actions.push((poweroff_delay, poweroff_action));
        let system_powerdown_delay = poweroff_delay + Duration::from_secs(5);
        timed_actions.push((
            system_powerdown_delay,
            TimedActionKind::Hmp("system_powerdown".to_string()),
        ));
        let quit_delay = system_powerdown_delay + Duration::from_secs(2);
        timed_actions.push((quit_delay, TimedActionKind::Hmp("quit".to_string())));
    }

    // poweroff を送る場合は、watchdog より十分余裕を持つようタイムアウトを後ろ倒し
    if let Some(delay) = poweroff_planned_secs {
        let suggested = delay.saturating_add(15);
        if timeout_seconds.is_none_or(|t| t < suggested) {
            timeout_seconds = Some(suggested);
        }
    }

    run_opts.timeout = timeout_seconds.map(Duration::from_secs);
    let summarize_after = summary_flag || run_opts.timeout.is_some();

    let _restore_image_build_profile = if matches!(cli.arch, TargetArch::Aarch64) {
        let orchestrator = user_artifact_state("orchestratoros", cli.arch, *release);
        let displayos = user_artifact_state("displayos", cli.arch, *release);
        // Preserve run's existing interpretation here; preparation has no QEMU argv.
        let accel_hint = qemu_extra.join(" ").to_ascii_lowercase();
        let profile = resolve_image_build_profile(
            ImageBuildRequest {
                arch: cli.arch,
                host_is_macos: cfg!(target_os = "macos"),
                acceleration_hints: AccelerationHints {
                    explicit: accel_hint.contains("accel"),
                    hvf: accel_hint.contains("hvf"),
                },
                no_build: *no_build,
                orchestrator_embeddable: orchestrator.embeddable_present(),
                resolution: None,
            },
            &ImageBuildEnvironment::capture(),
        );
        let restore = ImageBuildEnvRestore::apply(&profile.overrides);
        for (key, value) in &profile.overrides {
            println!("🧩 image build profile: {key}={value}");
        }
        if profile.boot_service == Some(ImageBootService::Display)
            && !displayos.embeddable_present()
            && *no_build
        {
            if displayos.kex_path.exists() {
                println!(
                    "⚠️  displayos.kex はありますが埋め込み用 ELF が未生成です。no-build 自動補正で成果物を補完します"
                );
            } else {
                println!("⚠️  displayos 未検出です。no-build 自動補正で成果物を補完します");
            }
        }
        Some(restore)
    } else {
        None
    };

    let user_state_stamp_path = no_build_state_stamp_path("user", cli.arch, *release);
    let kernel_state_stamp_path = no_build_state_stamp_path("kernel", cli.arch, *release);

    if !no_build {
        println!("⚙️ ビルド: user → kernel → boot の順で実行します...");
        let start_time = std::time::Instant::now();
        build_user_programs_async(cli.arch, *release).await?;
        if let Some(service) = dev_hotload_service.clone() {
            let config = crate::cmd::dev_hotload::write_dev_hotload_capsule_from_current_artifact(
                cli.arch, *release, service,
            )?;
            println!(
                "🔥 dev-service-hotload capsule refreshed: {}",
                config.capsule_path.display()
            );
        }
        build_kernel_async(cli.arch, *release).await?;
        build_boot_image_async(cli.arch, *release).await?;
        let user_state = user_build_state_signature(cli.arch, *release);
        let kernel_state = kernel_build_state_signature(cli.arch, *release);
        write_no_build_state_stamp(&user_state_stamp_path, &user_state)?;
        write_no_build_state_stamp(&kernel_state_stamp_path, &kernel_state)?;
        let build_time = start_time.elapsed();
        println!("✅ ビルド完了: {:.2}秒", build_time.as_secs_f32());
    } else {
        println!("🚀 no-build: 既存成果物でQEMUを起動します");
        let preflight = no_build_preflight_report(cli.arch, *release)?;
        let need_user_build = preflight.need_user_build;
        let need_dev_hotload_build = preflight.need_dev_hotload_build;
        let need_kernel_build = preflight.need_kernel_build;
        let need_boot_build = preflight.need_boot_build;
        if need_dev_hotload_build {
            bail!(
                "--no-build dev-service-hotload freshness check failed: {}",
                preflight.reasons.join(" / ")
            );
        }
        if need_user_build || need_kernel_build || need_boot_build {
            println!(
                "🔧 no-build 自動補正を実施: {}",
                preflight.reasons.join(" / ")
            );
            let start_time = std::time::Instant::now();
            let rebuilt_user = need_user_build;
            let rebuilt_kernel = need_kernel_build;
            if need_user_build {
                build_user_programs_async(cli.arch, *release).await?;
                if let Some(service) = dev_hotload_service.clone() {
                    let config =
                        crate::cmd::dev_hotload::write_dev_hotload_capsule_from_current_artifact(
                            cli.arch, *release, service,
                        )?;
                    println!(
                        "🔥 dev-service-hotload capsule refreshed after no-build auto-correction: {}",
                        config.capsule_path.display()
                    );
                }
            }
            if need_kernel_build {
                build_kernel_async(cli.arch, *release).await?;
            }
            if need_boot_build {
                build_boot_image_async(cli.arch, *release).await?;
            }
            let user_state = user_build_state_signature(cli.arch, *release);
            let kernel_state = kernel_build_state_signature(cli.arch, *release);
            write_no_build_state_stamps_after_auto_correction(
                &user_state_stamp_path,
                &kernel_state_stamp_path,
                &user_state,
                &kernel_state,
                rebuilt_user,
                rebuilt_kernel,
            )?;
            let build_time = start_time.elapsed();
            println!(
                "✅ no-build 自動補正完了: {:.2}秒",
                build_time.as_secs_f32()
            );
        } else {
            println!("✅ no-build: 成果物整合を確認しました");
        }
    }

    if let Some(service) = dev_hotload_service.clone() {
        run_opts.dev_hotload = Some(crate::cmd::dev_hotload::load_run_config(
            cli.arch, *release, service,
        )?);
    }

    const DEFAULT_VIRTIO_IMAGE: &str = "virtio_test.img";
    let mut virtio_cfg: Option<VirtioBlkConfig> = None;
    let apply_extra = |mut cfg: VirtioBlkConfig| {
        if let Some(extra) = virtio_blk_extra.as_deref() {
            let trimmed = extra.trim();
            if !trimmed.is_empty() {
                cfg = cfg.with_extra(trimmed.to_string());
            }
        }
        cfg
    };

    if let Some(path) = virtio_blk.as_ref() {
        virtio_cfg = Some(apply_extra(VirtioBlkConfig::with_image(path)));
    } else if autoscript_value
        .as_deref()
        .is_some_and(|script| script.contains("import oci"))
    {
        let default_path = PathBuf::from(DEFAULT_VIRTIO_IMAGE);
        if default_path.exists() {
            virtio_cfg = Some(apply_extra(VirtioBlkConfig::with_image(&default_path)));
            println!(
                "✨ autoscript(import oci) 検出: virtio-blk {} を自動付与しました",
                default_path.display()
            );
        } else {
            println!(
                "⚠️ autoscript に import oci が含まれますが virtio-blk がありません。{} が無いため strict OCI bundle を guest namespace へ同期できず、import は fail-closed する可能性があります",
                default_path.display()
            );
        }
    }

    // 明示フラグで virtio-input を有効化（PS/2 と併用）
    if pci_iommu_input {
        crate::qemu::run::append_pci_iommu_input_workload(
            &mut qemu_extra_args,
            cli.arch,
            *iommu,
            *virtio_input,
            run_opts.initial_export_capture,
        )?;
    } else if *virtio_input {
        if matches!(run_opts.arch, TargetArch::Aarch64) {
            println!("🧪 aarch64: virtio-input flag -> virtio-*-device (mmio) を使用します");
            crate::env::mutation::set_var("KAGIROI_AUTO_VIRTIO_INPUT", "1");
        } else {
            ensure_virtio_keyboard_arg(&mut qemu_extra_args, "virtio-input flag");
            ensure_virtio_mouse_arg(&mut qemu_extra_args, "virtio-input flag");
        }
    }
    // KAGIROI_VIRTIO_POINTER は run.rs 側の既定（auto: mouse）に委ねる。

    if run_opts.host_view.is_some() {
        // The serial console is a file whose input side is the lane's pipe:
        // nothing else writes to the guest's UART.
        serial_pipe_required = false;
        serial_autoscript_enabled = false;
        run_opts.serial_pipe_path = None;
    }
    if serial_pipe_required && run_opts.serial_pipe_path.is_none() {
        let micros = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_else(|_| Duration::from_secs(0))
            .as_micros();
        let pipe_rel = out_paths::resolve_run_dir().join(format!(
            "serial-run-{}-{}",
            std::process::id(),
            micros
        ));
        let pipe_abs = if pipe_rel.is_absolute() {
            pipe_rel
        } else {
            std::env::current_dir()?.join(pipe_rel)
        };
        println!("🧮 serial pipe path: {}{{.in,.out}}", pipe_abs.display());
        run_opts.serial_pipe_path = Some(pipe_abs);
    }
    if let Some(pipe_path) = run_opts.serial_pipe_path.as_ref() {
        crate::env::mutation::set_var("KAGIROI_SERIAL_PIPE_PATH", pipe_path);
    } else {
        crate::env::mutation::remove_var("KAGIROI_SERIAL_PIPE_PATH");
    }

    // On the desktop a person uses the shell: a `route 0` typed for them
    // was the first line of their terminal, and the guest already starts
    // with the route it sets.
    if desktop && serial_pipe_required && !user_autoscript_specified {
        println!("ℹ️ desktop: 人が使う端末なので route 0 を打ち込みません");
    }

    if serial_pipe_required
        && !timed_actions.iter().any(|(_, action)| match action {
            TimedActionKind::Serial(cmd) | TimedActionKind::Shell(cmd) => {
                cmd.trim_start().starts_with("route 0")
            }
            _ => false,
        })
        && !desktop
        && !user_autoscript_specified
    {
        // shell ready 前の入力はカーネル側で drop されやすく、起動ログ/検証を不安定にする。
        // autoscript の delay を基準に「十分遅らせて」 route 0 を投入する（最低5秒）。
        let base_secs = autoscript_delay_value.unwrap_or(5).max(5);
        let base = Duration::from_secs(base_secs);
        if serial_autoscript_enabled {
            timed_actions.push((base, TimedActionKind::Serial("route 0".to_string())));
        }
        if shell_autoscript_enabled {
            timed_actions.push((
                base + Duration::from_millis(250),
                TimedActionKind::Shell("route 0".to_string()),
            ));
        }
    }

    let qmp_input_probe_enabled = std::env::var("KAGIROI_QMP_INPUT_PROBE")
        .ok()
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            !(v == "0" || v == "off" || v == "false" || v == "no")
        })
        .unwrap_or(true);
    let mut qmp_risky_probe = std::env::var("KAGIROI_QMP_INPUT_PROBE_RISKY")
        .ok()
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            v == "1" || v == "on" || v == "true" || v == "yes"
        })
        .unwrap_or(false);
    if let Ok(raw) = std::env::var("KAGIROI_QEMU_INPUT_DISPLAY") {
        let v = raw.trim().to_ascii_lowercase();
        if v.is_empty() || v == "none" || v == "off" {
            qmp_risky_probe = false;
        }
    }
    // virtio-input 有効時は、QMP 経由で入力デバイスの情報を取得する。
    if *virtio_input && !run_opts.headless && qmp_input_probe_enabled {
        if input_display_none {
            println!("🧪 QMP input probe enabled under input_display=none");
        }
        // 入力デバイス/コンソールの対応関係を確認するため、HMP info input を出す。
        timed_actions.push((
            Duration::from_secs(3),
            TimedActionKind::Hmp("info input".to_string()),
        ));
        if qmp_risky_probe && std::env::var("KAGIROI_QMP_LOG_BACKENDS").is_err() {
            crate::env::mutation::set_var("KAGIROI_QMP_LOG_BACKENDS", "1");
        }
        timed_actions.push((
            Duration::from_millis(2600),
            TimedActionKind::QmpExec {
                label: "qmp-query-mice".to_string(),
                payload: serde_json::json!({ "execute": "query-mice" }),
            },
        ));
        timed_actions.push((
            Duration::from_millis(2700),
            TimedActionKind::QmpExec {
                label: "qmp-query-kbd".to_string(),
                payload: serde_json::json!({ "execute": "query-kbd" }),
            },
        ));
        timed_actions.push((
            Duration::from_millis(2800),
            TimedActionKind::QmpExec {
                label: "qmp-query-input-devices".to_string(),
                payload: serde_json::json!({ "execute": "query-input-devices" }),
            },
        ));
        if qmp_risky_probe {
            timed_actions.push((
                Duration::from_millis(2900),
                TimedActionKind::QmpExec {
                    label: "qmp-qom-list-backend".to_string(),
                    payload: serde_json::json!({
                        "execute": "qom-list",
                        "arguments": { "path": "/backend" }
                    }),
                },
            ));
            timed_actions.push((
                Duration::from_millis(2950),
                TimedActionKind::QmpExec {
                    label: "qmp-qom-get-console0-device".to_string(),
                    payload: serde_json::json!({
                        "execute": "qom-get",
                        "arguments": { "path": "/backend/console[0]", "property": "device" }
                    }),
                },
            ));
            timed_actions.push((
                Duration::from_millis(2975),
                TimedActionKind::QmpExec {
                    label: "qmp-qom-get-console0-head".to_string(),
                    payload: serde_json::json!({
                        "execute": "qom-get",
                        "arguments": { "path": "/backend/console[0]", "property": "head" }
                    }),
                },
            ));
        }
    }

    // virtio-input は xtask 側で自動付与されるため、ここでは明示フラグのみ追加。

    // NOTE: headless では serial pipe を確保しておき、
    // shell autoscript を抑制した場合のフォールバック/ログ観測に使う。
    let serial_pipe_for_actions = run_opts.serial_pipe_path.clone();

    let final_timed_actions = build_qmp_timed_actions(
        timed_actions,
        serial_pipe_for_actions,
        run_opts.serial_fifo_log.clone(),
    );
    println!(
        "📝 autoscript: prepared timed actions = {}",
        final_timed_actions.len()
    );

    let mut serial_input_effective = *serial_input || serial_pipe_required;
    if serial_autoscript_enabled {
        serial_input_effective = true;
    }

    let _active_run_lease =
        write_active_run_lease(cli.arch, *release, &run_opts, virtio_cfg.as_ref())?;

    // Until the machine ends: newer code for the desktop that runs in it. It
    // starts after the build: the ELF it copies must be the one in this image, not
    // what an earlier desktop's request left at the same path.
    let _live_core =
        (run_opts.desktop && matches!(run_opts.arch, TargetArch::Aarch64) && !no_build)
            .then(|| crate::cmd::live_core::Builder::start(run_opts.arch, *release, began));
    let qemu_input = RunQemuInput {
        release: *release,
        serial_input: serial_input_effective,
        smp: *smp,
        qemu_debug: *qemu_debug,
        virtio_blk: virtio_cfg.clone(),
        run_opts: &run_opts,
        extra_qemu_args: qemu_extra_args.as_slice(),
        timed_actions: final_timed_actions,
        exact_primary_serial_runtime: None,
    };
    let outcome_res = match qemu_child_lifecycle_observation.as_ref() {
        Some(observation) => crate::qemu::run::run_qemu_with_shared_lifecycle_observation(
            qemu_input,
            Arc::clone(observation),
        ),
        None => run_qemu(qemu_input),
    };
    let logs_dir = out_paths::resolve_logs_dir();
    let _ = fs::remove_file(logs_dir.join("qemu-run-outcome.json"));
    let outcome = match outcome_res {
        Ok(outcome) => outcome,
        Err(err) => {
            write_qemu_run_outcome(
                &logs_dir,
                false,
                Duration::ZERO,
                None,
                Some(format!("run_qemu_failed: {err}")),
            );
            return Err(err);
        }
    };
    let QemuRunOutcome {
        status: exit_status,
        timed_out,
        duration,
        ..
    } = outcome;
    let exit_code = exit_status
        .as_ref()
        .and_then(std::process::ExitStatus::code);
    write_qemu_run_outcome(&logs_dir, timed_out, duration, exit_code, None);
    let mut screendump_seq_pngs: Vec<PathBuf> = Vec::new();
    if let Some(seq) = screendump_sequence.as_ref() {
        let seq_fb_info = if screendump_seq_use_pmemsave {
            parse_fb_info_from_serial(Path::new("serial.log"))
        } else {
            None
        };
        if screendump_seq_use_pmemsave && seq_fb_info.is_none() {
            println!(
                "⚠️ screendump-seq: serial.log から framebuffer 情報を取得できず、pmemsave→PNG 変換に失敗する可能性があります"
            );
        }
        for (png_path, raw_path) in seq.frames.iter() {
            if raw_path.exists() {
                let converted = if screendump_seq_use_pmemsave {
                    if let Some(fb) = seq_fb_info {
                        convert_fb_raw_to_png(raw_path, png_path, fb)
                    } else {
                        Err(anyhow::anyhow!(
                            "serial.log から framebuffer 情報を取得できませんでした"
                        ))
                    }
                } else {
                    convert_screendump_to_png(raw_path, png_path)
                };
                match converted {
                    Ok(()) => {
                        println!(
                            "📸 screendump-seq: PNG を保存しました -> {}",
                            png_path.display()
                        );
                        if let Err(err) = fs::remove_file(raw_path) {
                            println!(
                                "⚠️ screendump-seq: 一時ファイルの削除に失敗しました: {}",
                                err
                            );
                        }
                        screendump_seq_pngs.push(png_path.clone());
                    }
                    Err(err) => {
                        println!("⚠️ screendump-seq: PNG 変換に失敗しました ({})", err);
                    }
                }
            } else {
                println!(
                    "⚠️ screendump-seq: 一時出力が見つかりませんでした: {}",
                    raw_path.display()
                );
            }
        }
        if !screendump_seq_pngs.is_empty() {
            let unique = count_unique_files(&screendump_seq_pngs);
            println!(
                "📸 screendump-seq: frames={} unique_hashes={}",
                screendump_seq_pngs.len(),
                unique
            );
        }
    }

    if timed_out {
        println!(
            "🕒 QEMU 実行時間: {:.2}秒 (timeout)",
            duration.as_secs_f32()
        );
    } else if summarize_after {
        let exit_code = exit_status
            .and_then(|s| s.code())
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string());
        println!(
            "🕒 QEMU 実行時間: {:.2}秒 (exit code {})",
            duration.as_secs_f32(),
            exit_code
        );
    }

    if summarize_after {
        summarize_serial_log(Path::new("serial.log"), timed_out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        AUTOSCRIPT_ACK_TIMEOUT_MAX_SECS, AUTOSCRIPT_ACK_TIMEOUT_MIN_SECS,
        GENERIC_HEADLESS_AUTOSCRIPT_DEFAULT, NO_BUILD_USER_STAMP_MISMATCH_REASON,
        aarch64_kernel_timer_source_signature, apply_auto_unlock_delay_override,
        autoscript_command_ack_patterns, autoscript_command_ack_timeout_for,
        autoscript_command_first_token, cleanup_stale_active_run_leases,
        default_run_stdin_bridge_value, implicit_autoscript_default, kernel_build_state_signature,
        no_build_preflight_report, no_build_state_stamp_path, run_stdin_bridge_enabled,
        scan_aarch64_timer_source_bytes, split_autoscript_commands, user_build_state_signature,
        write_no_build_state_stamp, write_no_build_state_stamps_after_auto_correction,
    };
    use crate::env::arch::TargetArch;
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    static ENV_TEST_GUARD: crate::env::mutation::TestEnvLock =
        crate::env::mutation::TestEnvLock::new();

    #[test]
    fn screendump_keeps_the_requested_display_mode_for_run_and_soak() {
        let temp = tempfile::tempdir().unwrap();
        let prefix = temp.path().join("scanout.png");
        for headless in [true, false] {
            let mut options = super::RunOptions {
                headless,
                ..Default::default()
            };
            let sequence = super::prepare_run_screendump(&mut options, Some(&prefix), Some(2))
                .unwrap()
                .unwrap();
            assert_eq!(sequence.frames[1].0, temp.path().join("scanout-001.png"));
            assert!(options.screendump_active);
            assert_eq!(
                options.headless, headless,
                "capture changed the display mode"
            );

            let absent = super::prepare_run_screendump(&mut options, None, None).unwrap();
            assert!(absent.is_none());
            assert!(!options.screendump_active);
            assert_eq!(options.headless, headless);
        }
    }

    #[test]
    fn held_proc_ipc_capture_rejects_an_incompatible_target_before_creating_evidence() {
        let sandbox = tempfile::tempdir().unwrap();
        let dir = sandbox.path().join("capture");
        let context = super::RunContext {
            arch: crate::env::arch::TargetArch::X86_64,
            qemu_binary: None,
            qemu_gdb_capture: None,
        };
        let source = format!("sha256:{}", "a".repeat(64));
        let kernel = "b".repeat(64);
        let snapshot = format!("sha256:{}", "c".repeat(64));
        let image = super::InitialExportTargetImage {
            source_generation: &source,
            kernel_sha256: &kernel,
            artifact_snapshot_digest: &snapshot,
        };
        let result = futures::executor::block_on(super::run_initial_export_proc_ipc_capture_owned(
            context,
            dir.clone(),
            &image,
        ));
        assert!(result.is_err());
        assert!(!dir.exists());
    }

    #[cfg(unix)]
    #[test]
    fn held_proc_ipc_capture_runs_only_the_fixed_overlap_window() {
        use crate::cmd::initial_export::InitialExportHelloMode as Mode;
        use std::ffi::OsStr;
        let select = |base, name: Option<&str>, fixed| {
            super::select_initial_export_hello_mode(base, name.map(OsStr::new), fixed)
        };
        assert_eq!(
            select(Mode::Greeting, None, true).unwrap(),
            Mode::ProcIpcOverlap
        );
        assert_eq!(
            select(Mode::Greeting, Some("proc-ipc-overlap"), true).unwrap(),
            Mode::ProcIpcOverlap
        );
        for other in ["proc-ipc", "proc-ipc-repeated", "unsupported"] {
            assert!(select(Mode::Greeting, Some(other), true).is_err());
        }
        assert!(select(Mode::SelfHostS3, None, true).is_err());
        assert_eq!(select(Mode::Greeting, None, false).unwrap(), Mode::Greeting);
        assert_eq!(
            select(Mode::Greeting, Some("proc-ipc-repeated"), false).unwrap(),
            Mode::ProcIpcRepeated
        );
    }

    #[test]
    fn initial_export_target_image_requires_exact_source_kernel_and_snapshot() {
        use super::InitialExportTargetImage;
        use serde_json::json;

        let source = format!("sha256:{}", "a".repeat(64));
        let kernel = "b".repeat(64);
        let snapshot = format!("sha256:{}", "c".repeat(64));
        let image = InitialExportTargetImage {
            source_generation: &source,
            kernel_sha256: &kernel,
            artifact_snapshot_digest: &snapshot,
        };
        let expected = json!({
            "source_generation": source, "kernel_sha256": kernel, "artifact_snapshot_digest": snapshot,
        });
        image.verify_prepared(&expected).unwrap();
        for key in [
            "source_generation",
            "kernel_sha256",
            "artifact_snapshot_digest",
        ] {
            let mut foreign = expected.clone();
            foreign[key] = json!(if key == "kernel_sha256" {
                "d".repeat(64)
            } else {
                format!("sha256:{}", "d".repeat(64))
            });
            assert!(image.verify_prepared(&foreign).is_err(), "{key}");
        }
        let invalid = InitialExportTargetImage {
            kernel_sha256: "short",
            ..image
        };
        let mut malformed = expected;
        malformed["kernel_sha256"] = json!("short");
        assert!(invalid.verify_prepared(&malformed).is_err());
    }

    #[test]
    fn initial_export_worker_terminal_waits_for_capture_and_preserves_failures() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc::sync_channel;

        struct Reader<'a>(&'a AtomicBool, &'a AtomicBool);
        impl Drop for Reader<'_> {
            fn drop(&mut self) {
                assert!(!self.0.load(Ordering::Acquire));
                self.1.store(true, Ordering::Release);
            }
        }

        for outcome in 0..3 {
            let finished = AtomicBool::new(false);
            let reader_dropped = AtomicBool::new(false);
            let (entered_tx, entered_rx) = sync_channel(0);
            let (release_tx, release_rx) = sync_channel(0);
            std::thread::scope(|scope| {
                let finished = &finished;
                let reader_dropped = &reader_dropped;
                let worker = scope.spawn(move || {
                    super::run_initial_export_capture_worker(finished, || {
                        let _reader = Reader(finished, reader_dropped);
                        entered_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        match outcome {
                            0 => Ok(7),
                            1 => Err(anyhow::anyhow!("capture failed")),
                            _ => panic!("capture panicked"),
                        }
                    })
                });
                entered_rx.recv().unwrap();
                let premature = finished.load(Ordering::Acquire);
                // Release before asserting so a regression cannot strand the
                // scoped worker and hang the test runner.
                release_tx.send(()).unwrap();
                let result = worker
                    .join()
                    .expect("capture panic must be returned as an error");
                assert!(!premature);
                assert!(finished.load(Ordering::Acquire));
                assert!(reader_dropped.load(Ordering::Acquire));
                match outcome {
                    0 => assert_eq!(result.unwrap(), 7),
                    1 => assert_eq!(result.unwrap_err().to_string(), "capture failed"),
                    _ => assert_eq!(
                        result.unwrap_err().to_string(),
                        "INITIAL_EXPORT_CAPTURE_WORKER_PANICKED"
                    ),
                }
            });
        }
    }

    struct EnvGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvGuard {
        fn new(key: &'static str) -> Self {
            Self {
                key,
                prev: env::var(key).ok(),
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            if let Some(value) = &self.prev {
                crate::env::mutation::set_var(self.key, value);
            } else {
                crate::env::mutation::remove_var(self.key);
            }
        }
    }

    struct GlobalTestLock {
        path: PathBuf,
    }

    impl GlobalTestLock {
        fn acquire() -> Self {
            let path = env::temp_dir().join("kagiroi-xtask-test-global.lock");
            for _ in 0..200 {
                match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                {
                    Ok(_) => return Self { path },
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(err) => panic!("global lock acquire failed: {err}"),
                }
            }
            panic!("global lock acquire timeout: {}", path.display());
        }
    }

    impl Drop for GlobalTestLock {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let mut dir = env::temp_dir();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_nanos())
            .unwrap_or(0);
        dir.push(format!(
            "kagiroi-run-command-{}-{}-{}",
            label,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).expect("temp dir create");
        dir
    }

    fn write_tiny_aarch64_kernel_signature_artifacts(cargo_target_dir: &Path) {
        let profile = crate::env::build_env::cargo_profile_dir(false);
        let kernel_dir = cargo_target_dir
            .join(TargetArch::Aarch64.kernel_target())
            .join(profile);
        let user_dir = cargo_target_dir
            .join(TargetArch::Aarch64.user_target())
            .join(profile);
        fs::create_dir_all(&kernel_dir).expect("tiny kernel signature target dir");
        fs::create_dir_all(&user_dir).expect("tiny user signature target dir");
        fs::write(kernel_dir.join("kagiroi_kernel"), b"\x7fELF-tiny-kernel")
            .expect("tiny kernel signature artifact");
        for program in [
            "hello_world",
            "codex_app_server",
            "displayos",
            "orchestratoros",
        ] {
            fs::write(user_dir.join(program), b"\x7fELF-tiny-user")
                .expect("tiny user signature artifact");
        }
    }

    #[test]
    fn split_autoscript_commands_splits_semicolon_and_newline() {
        let commands = split_autoscript_commands("route 0; import oci foo\npoweroff");
        assert_eq!(
            commands,
            vec![
                "route 0".to_string(),
                "import oci foo".to_string(),
                "poweroff".to_string()
            ]
        );
    }

    #[test]
    fn split_autoscript_commands_keeps_semicolon_inside_quotes() {
        let commands =
            split_autoscript_commands("echo \"a;b\"; echo 'c;d'; import oci apps/bundle");
        assert_eq!(
            commands,
            vec![
                "echo \"a;b\"".to_string(),
                "echo 'c;d'".to_string(),
                "import oci apps/bundle".to_string()
            ]
        );
    }

    #[test]
    fn cleanup_stale_active_run_leases_removes_dead_pid() {
        let _guard = ENV_TEST_GUARD.lock().expect("guard");
        let active_dir = unique_temp_dir("active-lease-cleanup");
        let stale = active_dir.join("run-stale.json");
        let live = active_dir.join("run-live.json");
        fs::write(
            &stale,
            serde_json::json!({
                "schema": "kagiroi.active-run-lease.v1",
                "pid": u32::MAX,
                "created_unix_ms": 1u64
            })
            .to_string(),
        )
        .expect("write stale");
        fs::write(
            &live,
            serde_json::json!({
                "schema": "kagiroi.active-run-lease.v1",
                "pid": std::process::id(),
                "created_unix_ms": 2u64
            })
            .to_string(),
        )
        .expect("write live");

        let removed = cleanup_stale_active_run_leases(&active_dir).expect("cleanup");

        assert_eq!(removed, 1);
        assert!(!stale.exists());
        assert!(live.exists());

        fs::remove_dir_all(active_dir).expect("remove temp dir");
    }

    #[test]
    fn autoscript_command_ack_patterns_cover_route_and_import() {
        assert_eq!(
            autoscript_command_first_token(" route 0 "),
            Some("route".to_string())
        );
        let route_patterns = autoscript_command_ack_patterns("route 0");
        assert!(route_patterns.contains(&"[SHELL] cmd tok0=route".to_string()));
        assert!(route_patterns.contains(&"[SHELL] exec route args=".to_string()));

        let import_patterns =
            autoscript_command_ack_patterns("import oci /bundle profile=gtk4-strict");
        assert!(import_patterns.contains(&"[SHELL] cmd tok0=import".to_string()));
        assert!(import_patterns.contains(&"[SHELL] exec import args=".to_string()));
        assert!(import_patterns.contains(&"[SHELL] import ".to_string()));

        let wayland_patterns = autoscript_command_ack_patterns("wayland probe xdg-toplevel");
        assert!(wayland_patterns.contains(&"[SHELL] cmd tok0=wayland".to_string()));
        assert!(wayland_patterns.contains(&"[SHELL] exec wayland args=".to_string()));

        let scene3d_patterns = autoscript_command_ack_patterns("scene3d cyberspace");
        assert!(scene3d_patterns.contains(&"[SHELL] cmd tok0=scene3d".to_string()));
        assert!(scene3d_patterns.contains(&"[SHELL] exec scene3d args=".to_string()));

        let codex_patterns = autoscript_command_ack_patterns("spawn codex_app_server");
        assert!(codex_patterns.contains(&"[CODEX_APP_SERVER] health endpoint armed".to_string()));
        assert!(!codex_patterns.contains(&"[SHELL] cmd tok0=spawn".to_string()));
        assert!(!codex_patterns.contains(&"[SHELL] exec spawn args=".to_string()));
        assert!(!codex_patterns.contains(&"[ORCH][SPAWN]".to_string()));
    }

    #[test]
    fn codex_app_server_spawn_ack_patterns_cover_guest_app() {
        let patterns = autoscript_command_ack_patterns("spawn codex-app-server");

        assert!(patterns.contains(&"[CODEX_APP_SERVER] health endpoint armed".to_string()));
        assert!(!patterns.contains(&"[SHELL] cmd tok0=spawn".to_string()));
        assert!(!patterns.contains(&"[SHELL] exec spawn args=".to_string()));
        assert!(!patterns.contains(&"[ORCH][SPAWN]".to_string()));
        assert!(!patterns.contains(&"[CODEX_APP_SERVER] scheduled pid=".to_string()));
    }

    #[test]
    fn host_stdin_bridge_follows_the_host_default_and_the_environment() {
        assert_eq!(default_run_stdin_bridge_value("macos"), "1");
        assert_eq!(default_run_stdin_bridge_value("linux"), "0");
        assert!(!run_stdin_bridge_enabled(None));
        for (value, enabled) in [("1", true), ("true", true), ("0", false), ("off", false)] {
            assert_eq!(run_stdin_bridge_enabled(Some(value)), enabled, "{value}");
        }
    }

    #[test]
    fn only_an_unattended_start_types_the_default_commands() {
        for (serial_input, headless, typed) in [
            (false, true, true),
            (false, false, false),
            (true, true, false),
        ] {
            assert_eq!(
                implicit_autoscript_default(serial_input, headless).is_some(),
                typed
            );
        }
        assert_eq!(
            GENERIC_HEADLESS_AUTOSCRIPT_DEFAULT,
            "route 0\nstorage bootstrap\n"
        );
    }

    #[test]
    fn image_build_profile_kernel_state_detects_framebuffer_change_and_default_equivalence() {
        let _lock = ENV_TEST_GUARD.lock().expect("env lock");
        let _width = EnvGuard::new("KAGIROI_FB_MIN_W");
        let _height = EnvGuard::new("KAGIROI_FB_MIN_H");
        let _target = EnvGuard::new("CARGO_TARGET_DIR");
        let temp = unique_temp_dir("kernel-signature-image-profile");
        let cargo_target_dir = temp.join("cargo");
        write_tiny_aarch64_kernel_signature_artifacts(&cargo_target_dir);
        crate::env::mutation::set_var("CARGO_TARGET_DIR", &cargo_target_dir);
        crate::env::mutation::remove_var("KAGIROI_FB_MIN_W");
        crate::env::mutation::remove_var("KAGIROI_FB_MIN_H");
        let defaults = kernel_build_state_signature(TargetArch::Aarch64, false);
        let x86 = kernel_build_state_signature(TargetArch::X86_64, false);
        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1280");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_H", "720");
        assert_eq!(
            defaults,
            kernel_build_state_signature(TargetArch::Aarch64, false)
        );
        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1600");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_H", "900");
        let changed = kernel_build_state_signature(TargetArch::Aarch64, false);
        assert_ne!(defaults, changed);
        assert!(
            changed.contains("framebuffer_min_width=\"1600\"\nframebuffer_min_height=\"900\"\n")
        );
        assert_eq!(x86, kernel_build_state_signature(TargetArch::X86_64, false));
        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1600\nframebuffer_min_height=720");
        let width_delimiter = kernel_build_state_signature(TargetArch::Aarch64, false);
        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1600");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_H", "720\nframebuffer_min_height=900");
        assert_ne!(
            width_delimiter,
            kernel_build_state_signature(TargetArch::Aarch64, false)
        );
        fs::remove_dir_all(temp).expect("remove fixture");
    }

    #[test]
    fn kernel_signature_excludes_only_selected_dev_hotload_artifact() {
        let _lock = ENV_TEST_GUARD.lock().expect("env lock");
        let _hotload_guard = EnvGuard::new("KAGIROI_DEV_SERVICE_HOTLOAD");
        let _target_guard = EnvGuard::new("CARGO_TARGET_DIR");
        let temp = unique_temp_dir("kernel-signature-selected-hotload");
        let cargo_target_dir = temp.join("cargo");
        write_tiny_aarch64_kernel_signature_artifacts(&cargo_target_dir);
        crate::env::mutation::set_var("CARGO_TARGET_DIR", &cargo_target_dir);

        crate::env::mutation::set_var("KAGIROI_DEV_SERVICE_HOTLOAD", "orchestratoros");
        let signature = kernel_build_state_signature(TargetArch::Aarch64, false);
        assert!(signature.contains("dev_service_hotload=orchestratoros\n"));
        assert!(signature.contains("kernel_artifact=present:"));
        assert!(signature.contains("hello_world_artifact=cargo=present:"));
        assert!(signature.contains("displayos_artifact=cargo=present:"));
        assert!(signature.contains("orchestrator_artifact=external-dev-hotload\n"));

        crate::env::mutation::set_var("KAGIROI_DEV_SERVICE_HOTLOAD", "hello_world");
        let signature = kernel_build_state_signature(TargetArch::Aarch64, false);
        assert!(signature.contains("dev_service_hotload=hello_world\n"));
        assert!(signature.contains("hello_world_artifact=external-dev-hotload\n"));
        assert!(signature.contains("displayos_artifact=cargo=present:"));
        assert!(signature.contains("orchestrator_artifact=cargo=present:"));

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn no_build_auto_correction_only_advances_rebuilt_stamps() {
        let temp = unique_temp_dir("no-build-stamp-selective");
        let user_stamp = temp.join("user.stamp");
        let kernel_stamp = temp.join("kernel.stamp");
        fs::write(&user_stamp, "old-user").expect("old user stamp");
        fs::write(&kernel_stamp, "old-kernel").expect("old kernel stamp");

        write_no_build_state_stamps_after_auto_correction(
            &user_stamp,
            &kernel_stamp,
            "new-user",
            "new-kernel",
            false,
            true,
        )
        .expect("selective stamps");

        assert_eq!(
            fs::read_to_string(&user_stamp).expect("user stamp"),
            "old-user"
        );
        assert_eq!(
            fs::read_to_string(&kernel_stamp).expect("kernel stamp"),
            "new-kernel"
        );

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn no_build_preflight_requires_fresh_service_capsule() {
        let _lock = ENV_TEST_GUARD.lock().expect("env lock");
        let _global_lock = GlobalTestLock::acquire();
        let _out_guard = EnvGuard::new("KAGIROI_OUT_DIR");
        let _target_guard = EnvGuard::new("CARGO_TARGET_DIR");
        let _hotload_guard = EnvGuard::new("KAGIROI_DEV_SERVICE_HOTLOAD");
        let temp = unique_temp_dir("dev-hotload-no-build-preflight");
        crate::env::mutation::set_var("KAGIROI_OUT_DIR", temp.join("out"));
        crate::env::mutation::set_var("CARGO_TARGET_DIR", temp.join("cargo"));
        crate::env::mutation::set_var("KAGIROI_DEV_SERVICE_HOTLOAD", "displayos");
        let elf_dir = no_build_test_target_dir(&temp);
        fs::create_dir_all(&elf_dir).expect("elf dir");
        fs::write(elf_dir.join("displayos"), b"\x7fELFfresh").expect("displayos elf");

        let report =
            no_build_preflight_report(TargetArch::Aarch64, false).expect("preflight report");

        assert!(report.need_dev_hotload_build);
        assert!(
            report
                .reasons
                .iter()
                .any(|reason| reason.contains("hotload capsule"))
        );

        let _ = fs::remove_dir_all(temp);
    }

    /// Where this host's development build puts the aarch64 programs.
    fn no_build_test_target_dir(temp: &std::path::Path) -> std::path::PathBuf {
        temp.join("cargo/aarch64-unknown-none")
            .join(crate::env::build_env::cargo_profile_dir(false))
    }

    fn write_minimal_no_build_aarch64_artifacts(temp: &std::path::Path) {
        let target_dir = no_build_test_target_dir(temp);
        fs::create_dir_all(&target_dir).expect("target dir");
        fs::write(target_dir.join("orchestratoros"), b"\x7fELF-orchestrator")
            .expect("orchestrator elf");
        fs::write(target_dir.join("kagiroi_kernel"), b"\x7fELF-kernel").expect("kernel elf");
        let image_dir = temp.join("out/images");
        fs::create_dir_all(&image_dir).expect("image dir");
        fs::write(image_dir.join("uefi-aarch64.img"), b"uefi").expect("uefi image");
    }

    #[test]
    fn image_build_profile_framebuffer_only_change_invalidates_user_no_build_state() {
        let _lock = ENV_TEST_GUARD.lock().expect("env lock");
        let _global_lock = GlobalTestLock::acquire();
        let _out = EnvGuard::new("KAGIROI_OUT_DIR");
        let _target = EnvGuard::new("CARGO_TARGET_DIR");
        let _hotload = EnvGuard::new("KAGIROI_DEV_SERVICE_HOTLOAD");
        let _orch = EnvGuard::new("KAGIROI_AARCH64_RUN_ORCHESTRATOR");
        let _display = EnvGuard::new("KAGIROI_AARCH64_RUN_DISPLAYOS");
        let _kernel = EnvGuard::new("KAGIROI_KERNEL_FEATURES");
        let _alias = EnvGuard::new("KAGIROI_FEATURES");
        let _orch_features = EnvGuard::new("ORCHESTRATOROS_FEATURES");
        let _width = EnvGuard::new("KAGIROI_FB_MIN_W");
        let _height = EnvGuard::new("KAGIROI_FB_MIN_H");
        let _fast = EnvGuard::new("KAGIROI_FAST_BUILD");
        let _scale = EnvGuard::new(libos_common::display_scale::BUILD_ENV);
        crate::env::mutation::remove_var(libos_common::display_scale::BUILD_ENV);
        let temp = unique_temp_dir("no-build-user-framebuffer-profile");
        crate::env::mutation::set_var("KAGIROI_OUT_DIR", temp.join("out"));
        crate::env::mutation::set_var("CARGO_TARGET_DIR", temp.join("cargo"));
        crate::env::mutation::remove_var("KAGIROI_DEV_SERVICE_HOTLOAD");
        crate::env::mutation::set_var("KAGIROI_AARCH64_RUN_ORCHESTRATOR", "1");
        crate::env::mutation::set_var("KAGIROI_AARCH64_RUN_DISPLAYOS", "1");
        crate::env::mutation::set_var("KAGIROI_KERNEL_FEATURES", "aarch64-run-orchestrator");
        crate::env::mutation::set_var("KAGIROI_FEATURES", "aarch64-run-orchestrator");
        crate::env::mutation::set_var("ORCHESTRATOROS_FEATURES", "embed-display-kex");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1280");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_H", "720");
        crate::env::mutation::set_var("KAGIROI_FAST_BUILD", "1");
        write_minimal_no_build_aarch64_artifacts(&temp);
        let user = user_build_state_signature(TargetArch::Aarch64, false);
        let x86_user = user_build_state_signature(TargetArch::X86_64, false);
        write_no_build_state_stamp(
            &no_build_state_stamp_path("user", TargetArch::Aarch64, false),
            &user,
        )
        .expect("user stamp");
        write_no_build_state_stamp(
            &no_build_state_stamp_path("kernel", TargetArch::Aarch64, false),
            &kernel_build_state_signature(TargetArch::Aarch64, false),
        )
        .expect("kernel stamp");
        let baseline =
            no_build_preflight_report(TargetArch::Aarch64, false).expect("baseline preflight");
        assert!(
            !baseline.user_state_changed
                && !baseline.need_user_build
                && !baseline.need_kernel_build
        );
        let scale_key = libos_common::display_scale::BUILD_ENV;
        crate::env::mutation::set_var(scale_key, "4");
        assert_eq!(user, user_build_state_signature(TargetArch::Aarch64, false));
        crate::env::mutation::set_var(scale_key, "8");
        let dense = user_build_state_signature(TargetArch::Aarch64, false);
        assert_ne!(dense, user);
        assert_eq!(
            x86_user,
            user_build_state_signature(TargetArch::X86_64, false)
        );
        let assert_scale_miss = || {
            let report = no_build_preflight_report(TargetArch::Aarch64, false).expect("scale only");
            assert!(report.user_state_changed && report.need_user_build);
            assert!(report.need_kernel_build && report.need_boot_build);
        };
        assert_scale_miss();
        let stamp = no_build_state_stamp_path("user", TargetArch::Aarch64, false);
        write_no_build_state_stamp(&stamp, &dense).expect("2x stamp");
        crate::env::mutation::remove_var(scale_key);
        assert_scale_miss();
        write_no_build_state_stamp(&stamp, &user).expect("1x stamp");

        crate::env::mutation::remove_var("KAGIROI_FB_MIN_W");
        crate::env::mutation::remove_var("KAGIROI_FB_MIN_H");
        assert_eq!(user, user_build_state_signature(TargetArch::Aarch64, false));
        assert!(
            !no_build_preflight_report(TargetArch::Aarch64, false)
                .expect("effective defaults")
                .need_user_build
        );

        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1600");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_H", "900");
        let changed =
            no_build_preflight_report(TargetArch::Aarch64, false).expect("changed preflight");
        assert!(changed.user_state_changed && changed.need_user_build);
        assert!(changed.need_kernel_build && changed.need_boot_build);
        assert!(
            changed
                .reasons
                .iter()
                .any(|reason| reason.as_str() == NO_BUILD_USER_STAMP_MISMATCH_REASON)
        );
        assert_eq!(
            x86_user,
            user_build_state_signature(TargetArch::X86_64, false)
        );

        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1600\nframebuffer_min_height=720");
        let width_delimiter = user_build_state_signature(TargetArch::Aarch64, false);
        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1600");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_H", "720\nframebuffer_min_height=900");
        assert_ne!(
            width_delimiter,
            user_build_state_signature(TargetArch::Aarch64, false)
        );
        crate::env::mutation::set_var("KAGIROI_DEV_SERVICE_HOTLOAD", "orchestratoros");
        let external_orch = user_build_state_signature(TargetArch::Aarch64, false);
        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1920");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_H", "1080");
        assert_eq!(
            external_orch,
            user_build_state_signature(TargetArch::Aarch64, false)
        );
        fs::remove_dir_all(temp).expect("remove fixture");
    }

    fn scalar_timer_source_flags(bytes: &[u8]) -> (bool, bool) {
        let mut has_physical_tval = false;
        let mut has_virtual_tval = false;
        for window in bytes.windows(4) {
            has_physical_tval |= matches!(window, [rt, 0xe2, 0x1b, 0xd5] if *rt < 32);
            has_virtual_tval |= matches!(window, [rt, 0xe3, 0x1b, 0xd5] if *rt < 32);
        }
        (has_physical_tval, has_virtual_tval)
    }

    #[test]
    fn publisher_cycle_p0_timer_scan_matches_scalar_reference() {
        let mut d5_heavy_mixed = vec![0xd5; 257];
        d5_heavy_mixed.extend_from_slice(&[0x1f, 0xe2, 0x1b, 0xd5]);
        d5_heavy_mixed.extend_from_slice(&[0x00, 0xe3, 0x1b, 0xd5]);
        let cases = [
            Vec::new(),
            vec![0xd5],
            vec![0xe2, 0x1b, 0xd5],
            vec![0x20, 0xe2, 0x1b, 0xd5],
            vec![0xaa, 0x08, 0xe2, 0x1b, 0xd5, 0xbb],
            vec![0x08, 0xe2, 0x1b, 0xd5, 0x08, 0xe3, 0x1b, 0xd5],
            d5_heavy_mixed,
        ];

        for (index, bytes) in cases.iter().enumerate() {
            let expected = scalar_timer_source_flags(bytes);
            let mut has_physical_tval = false;
            let mut has_virtual_tval = false;
            let stopped_at_mixed = scan_aarch64_timer_source_bytes(
                bytes,
                &mut has_physical_tval,
                &mut has_virtual_tval,
            );
            assert_eq!(
                (has_physical_tval, has_virtual_tval),
                expected,
                "case {index}"
            );
            assert_eq!(stopped_at_mixed, expected.0 && expected.1, "case {index}");
        }
    }

    #[test]
    fn publisher_cycle_p0_timer_source_boundary_unaligned_mixed_and_negatives() {
        let temp = unique_temp_dir("aarch64-timer-source-scan");
        fs::create_dir_all(&temp).expect("temp dir");
        let physical = temp.join("physical.elf");
        let virtual_timer = temp.join("virtual.elf");
        let mixed = temp.join("mixed.elf");
        let negatives = temp.join("negatives.elf");
        fs::write(
            &physical,
            [b"\x7fELF".as_slice(), &[0x08, 0xe2, 0x1b, 0xd5]].concat(),
        )
        .expect("physical timer elf");
        fs::write(
            &virtual_timer,
            [b"\x7fELF\xaa".as_slice(), &[0x08, 0xe3, 0x1b, 0xd5]].concat(),
        )
        .expect("virtual timer elf");
        fs::write(
            &mixed,
            [
                &[0x08, 0xe2, 0x1b, 0xd5][..],
                b"between".as_slice(),
                &[0x08, 0xe3, 0x1b, 0xd5],
            ]
            .concat(),
        )
        .expect("mixed timer elf");
        fs::write(
            &negatives,
            [
                &[0x20, 0xe2, 0x1b, 0xd5][..],
                &[0x08, 0xe2, 0x1a, 0xd5],
                &[0x08, 0xe3, 0x1b, 0xd4],
                &[0xd5, 0xd5, 0xd5, 0xd5],
            ]
            .concat(),
        )
        .expect("negative timer elf");

        assert_eq!(aarch64_kernel_timer_source_signature(&physical), "physical");
        assert_eq!(
            aarch64_kernel_timer_source_signature(&virtual_timer),
            "virtual"
        );
        assert_eq!(aarch64_kernel_timer_source_signature(&mixed), "mixed");
        assert_eq!(aarch64_kernel_timer_source_signature(&negatives), "unknown");

        for split in [1usize, 2, 3] {
            let boundary = temp.join(format!("boundary-split-{split}.elf"));
            let mut bytes = vec![0x55; 8192 - split];
            bytes.extend_from_slice(&[0x08, 0xe2, 0x1b, 0xd5]);
            fs::write(&boundary, bytes).expect("boundary timer elf");
            assert_eq!(
                aarch64_kernel_timer_source_signature(&boundary),
                "physical",
                "instruction split after {split} byte(s)"
            );
        }

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn no_build_preflight_rebuilds_when_virtual_timer_stamp_matches_physical_kernel() {
        let _lock = ENV_TEST_GUARD.lock().expect("env lock");
        let _global_lock = GlobalTestLock::acquire();
        let _out_guard = EnvGuard::new("KAGIROI_OUT_DIR");
        let _target_guard = EnvGuard::new("CARGO_TARGET_DIR");
        let _kernel_features_guard = EnvGuard::new("KAGIROI_KERNEL_FEATURES");
        let _features_guard = EnvGuard::new("KAGIROI_FEATURES");
        let _hotload_guard = EnvGuard::new("KAGIROI_DEV_SERVICE_HOTLOAD");
        let _orchestrator_guard = EnvGuard::new("KAGIROI_AARCH64_RUN_ORCHESTRATOR");
        let _displayos_guard = EnvGuard::new("KAGIROI_AARCH64_RUN_DISPLAYOS");
        let temp = unique_temp_dir("no-build-virtual-timer-physical-kernel");
        crate::env::mutation::set_var("KAGIROI_OUT_DIR", temp.join("out"));
        crate::env::mutation::set_var("CARGO_TARGET_DIR", temp.join("cargo"));
        crate::env::mutation::set_var("KAGIROI_KERNEL_FEATURES", "aarch64-use-virtual-timer");
        crate::env::mutation::set_var("KAGIROI_FEATURES", "aarch64-use-virtual-timer");
        crate::env::mutation::remove_var("KAGIROI_DEV_SERVICE_HOTLOAD");
        crate::env::mutation::set_var("KAGIROI_AARCH64_RUN_ORCHESTRATOR", "1");
        crate::env::mutation::set_var("KAGIROI_AARCH64_RUN_DISPLAYOS", "0");
        write_minimal_no_build_aarch64_artifacts(&temp);
        fs::write(
            no_build_test_target_dir(&temp).join("kagiroi_kernel"),
            [b"\x7fELF-kernel".as_slice(), &[0x08, 0xe2, 0x1b, 0xd5]].concat(),
        )
        .expect("physical timer kernel");
        write_no_build_state_stamp(
            &no_build_state_stamp_path("user", TargetArch::Aarch64, false),
            &user_build_state_signature(TargetArch::Aarch64, false),
        )
        .expect("user stamp");
        write_no_build_state_stamp(
            &no_build_state_stamp_path("kernel", TargetArch::Aarch64, false),
            &kernel_build_state_signature(TargetArch::Aarch64, false),
        )
        .expect("kernel stamp");

        let report =
            no_build_preflight_report(TargetArch::Aarch64, false).expect("preflight report");

        assert!(report.need_kernel_build);
        assert!(report.reasons.iter().any(|reason| {
            reason.contains("kernel ELF timer source incompatible with aarch64-use-virtual-timer")
        }));

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn auto_unlock_overrides_summary_default_delay() {
        let mut autoscript_delay_value = Some(405_u64);
        let adjusted = apply_auto_unlock_delay_override(&mut autoscript_delay_value, true);

        assert!(adjusted);
        assert_eq!(autoscript_delay_value, Some(5));
    }

    #[test]
    fn auto_unlock_keeps_existing_explicit_delay_without_summary_default() {
        let mut autoscript_delay_value = Some(12_u64);
        let adjusted = apply_auto_unlock_delay_override(&mut autoscript_delay_value, false);

        assert!(!adjusted);
        assert_eq!(autoscript_delay_value, Some(12));
    }

    #[test]
    fn autoscript_ack_timeout_scales_for_long_spawn_elf_path_commands() {
        let _lock = ENV_TEST_GUARD.lock().expect("env lock");
        let _timeout_guard = EnvGuard::new("KAGIROI_AUTOSCRIPT_ACK_TIMEOUT_SECS");
        crate::env::mutation::remove_var("KAGIROI_AUTOSCRIPT_ACK_TIMEOUT_SECS");

        let short_timeout = autoscript_command_ack_timeout_for("spawn agentworkspaceos_broker");
        assert_eq!(
            short_timeout,
            Duration::from_secs(AUTOSCRIPT_ACK_TIMEOUT_MIN_SECS)
        );

        let long_command = "spawn-elf-path /opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex app_id=tech.kagiroi.codex codex_net=on exec --skip-git-repo-check --ignore-user-config --json ping";
        let long_timeout = autoscript_command_ack_timeout_for(long_command);
        assert!(
            long_timeout > short_timeout,
            "long spawn-elf-path commands need enough bounded time for shell input digestion"
        );
        assert!(
            long_timeout <= Duration::from_secs(AUTOSCRIPT_ACK_TIMEOUT_MAX_SECS),
            "dynamic timeout must remain bounded"
        );
    }

    #[test]
    fn autoscript_ack_timeout_env_override_still_wins() {
        let _lock = ENV_TEST_GUARD.lock().expect("env lock");
        let _timeout_guard = EnvGuard::new("KAGIROI_AUTOSCRIPT_ACK_TIMEOUT_SECS");
        crate::env::mutation::set_var("KAGIROI_AUTOSCRIPT_ACK_TIMEOUT_SECS", "7");

        let long_command = "spawn-elf-path /opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex app_id=tech.kagiroi.codex codex_net=on exec --skip-git-repo-check --ignore-user-config --json ping";
        assert_eq!(
            autoscript_command_ack_timeout_for(long_command),
            Duration::from_secs(7)
        );
    }
}
