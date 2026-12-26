fn parse_import_runtime_profile(value: &str) -> Option<AppRuntimeProfile> {
    let normalized = value.trim().replace('-', "_").to_ascii_lowercase();
    match normalized.as_str() {
        "gtk4_strict" | "graphics" | "gui" | "gtk4" => Some(AppRuntimeProfile::GTK4_STRICT),
        "gtk4_relaxed" | "graphics_relaxed" => Some(AppRuntimeProfile::GTK4_RELAXED),
        "none" => Some(AppRuntimeProfile::NONE),
        _ => None,
    }
}

fn require_explicit_oci_import_profile(profile_explicit: bool) -> Result<(), &'static str> {
    if profile_explicit {
        Ok(())
    } else {
        Err("profile")
    }
}

fn parse_import_wayland_debug(value: &str) -> Option<&'static str> {
    match value.trim() {
        "client" => Some("client"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportGskRenderer {
    Inject(&'static str),
    Omit,
}

fn parse_import_gsk_renderer(value: &str) -> Option<ImportGskRenderer> {
    match value.trim().to_ascii_lowercase().as_str() {
        "auto" | "default" | "none" => Some(ImportGskRenderer::Omit),
        "cairo" => Some(ImportGskRenderer::Inject("cairo")),
        "ngl" => Some(ImportGskRenderer::Inject("ngl")),
        "gl" => Some(ImportGskRenderer::Inject("gl")),
        "opengl" => Some(ImportGskRenderer::Inject("opengl")),
        "vulkan" => Some(ImportGskRenderer::Inject("vulkan")),
        _ => None,
    }
}

fn import_gsk_renderer_env_json_fragment(renderer: ImportGskRenderer) -> alloc::string::String {
    match renderer {
        ImportGskRenderer::Inject(value) => alloc::format!(",\"GSK_RENDERER={}\"", value),
        ImportGskRenderer::Omit => alloc::string::String::new(),
    }
}

fn import_gsk_renderer_request_env(renderer: ImportGskRenderer) -> alloc::string::String {
    match renderer {
        ImportGskRenderer::Inject(value) => alloc::format!("GSK_RENDERER={}", value),
        ImportGskRenderer::Omit => alloc::string::String::from("GSK_RENDERER="),
    }
}

fn spawn_image_path_ref_allowed(path: &str) -> bool {
    let clean = path.trim();
    if clean.is_empty() || !clean.starts_with('/') || clean.as_bytes().contains(&0) {
        return false;
    }
    clean.split('/').all(|component| component != "..")
}

const OFFICIAL_CODEX_BACKEND_EXEC_ARGV: [&str; 6] = [
    "codex",
    "exec",
    "--skip-git-repo-check",
    "--ignore-user-config",
    "--json",
    "ping",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportNamespaceError {
    Missing,
    Invalid,
    Denied(&'static str),
}

fn parse_import_namespace_number(raw: &str) -> Option<u32> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        if hex.is_empty() {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()
    } else {
        value.parse::<u32>().ok()
    }
}

fn validate_import_namespace_default(
    current: abi::namespace::NamespaceId,
) -> Result<abi::namespace::NamespaceId, ImportNamespaceError> {
    if current.raw() == abi::namespace::NAMESPACE_ROOT {
        return Err(ImportNamespaceError::Denied("current_root"));
    }
    if current.is_unbound() {
        return Err(ImportNamespaceError::Denied("current_unbound"));
    }
    Ok(current)
}

fn seeded_import_namespace_default() -> Option<abi::namespace::NamespaceId> {
    validate_import_namespace_default(abi::namespace::NamespaceId::new(
        libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID,
    ))
    .ok()
}

fn import_namespace_default_from_current(
    current: Option<abi::namespace::NamespaceId>,
) -> Option<abi::namespace::NamespaceId> {
    current
        .and_then(|ns| validate_import_namespace_default(ns).ok())
        .or_else(seeded_import_namespace_default)
}

fn current_import_source_namespace() -> abi::namespace::NamespaceId {
    use kagiroi_compat_rt as lc;

    lc::exo_namespace_query(0)
        .ok()
        .map(|cfg| {
            if cfg.fs.is_unbound() {
                abi::namespace::NamespaceId::root()
            } else {
                cfg.fs
            }
        })
        .unwrap_or_else(abi::namespace::NamespaceId::root)
}

fn current_import_namespace_default() -> Option<abi::namespace::NamespaceId> {
    let current = Some(current_import_source_namespace());
    import_namespace_default_from_current(current)
}

fn default_shell_guest_bundle_path(
    app_id: Option<&str>,
    source_bundle_path: &str,
) -> alloc::string::String {
    crate::orchestrator::oci_user_launch::user_bundle_ref(app_id, source_bundle_path)
}

fn import_bundle_relative_path<'a>(bundle_path: &str, entry_path: &'a str) -> Option<&'a str> {
    let bundle = bundle_path.trim().trim_matches('/');
    let entry = entry_path.trim().trim_matches('/');
    if bundle.is_empty() || entry.is_empty() {
        return None;
    }
    if entry == bundle {
        return Some("");
    }
    let suffix = entry.strip_prefix(bundle)?;
    suffix.strip_prefix('/')
}

fn build_shell_oci_config(
    profile: AppRuntimeProfile,
    wayland_debug: Option<&str>,
) -> alloc::string::String {
    crate::orchestrator::oci_user_launch::build_oci_user_config(profile, wayland_debug)
}

fn build_shell_oci_config_with_gsk_renderer(
    profile: AppRuntimeProfile,
    wayland_debug: Option<&str>,
    gsk_renderer: ImportGskRenderer,
) -> alloc::string::String {
    if profile != AppRuntimeProfile::GTK4_STRICT && profile != AppRuntimeProfile::GTK4_RELAXED {
        return build_shell_oci_config(profile, wayland_debug);
    }
    let renderer_env = import_gsk_renderer_env_json_fragment(gsk_renderer);
    let env_json = match wayland_debug {
        Some("client") => alloc::format!(
            "[\"GDK_BACKEND=wayland\",\"GSETTINGS_BACKEND=memory\",\"GIO_USE_VFS=local\",\"GTK_USE_PORTAL=0\",\"GTK_A11Y=none\"{},\"NO_AT_BRIDGE=1\",\"WAYLAND_DEBUG=client\"]",
            renderer_env.as_str()
        ),
        _ => alloc::format!(
            "[\"GDK_BACKEND=wayland\",\"GSETTINGS_BACKEND=memory\",\"GIO_USE_VFS=local\",\"GTK_USE_PORTAL=0\",\"GTK_A11Y=none\"{},\"NO_AT_BRIDGE=1\"]",
            renderer_env.as_str()
        ),
    };
    alloc::format!(
        "{{\"root\":{{\"path\":\"rootfs\",\"readonly\":false}},\"process\":{{\"args\":[\"/usr/bin/gtk4-demo\"],\"env\":{},\"cwd\":\"/\"}},\"mounts\":[{{\"destination\":\"/proc\",\"type\":\"proc\"}},{{\"destination\":\"/tmp\",\"type\":\"tmpfs\",\"options\":[\"size=16m\"]}}]}}",
        env_json.as_str()
    )
}

fn shell_stage_oci_bundle_into_namespace(
    target_namespace: abi::namespace::NamespaceId,
    staged_bundle_path: &str,
    profile: AppRuntimeProfile,
    wayland_debug: Option<&str>,
    gsk_renderer: Option<ImportGskRenderer>,
) -> Result<usize, libos_common::Error> {
    let config = match gsk_renderer {
        Some(renderer) => {
            build_shell_oci_config_with_gsk_renderer(profile, wayland_debug, renderer)
        }
        None => build_shell_oci_config(profile, wayland_debug),
    };
    crate::orchestrator::oci_user_launch::stage_oci_user_config(
        target_namespace,
        staged_bundle_path,
        config.as_str(),
    )
}

fn parse_import_namespace_hint(
    raw: Option<&str>,
) -> Result<abi::namespace::NamespaceId, ImportNamespaceError> {
    let value = raw
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or(ImportNamespaceError::Missing)?;
    let normalized = value.to_ascii_lowercase();
    let ns = match normalized.as_str() {
        "root" => return Err(ImportNamespaceError::Denied("root")),
        "unbound" => return Err(ImportNamespaceError::Denied("unbound")),
        "current" | "self" => {
            use kagiroi_compat_rt as lc;

            let cfg = lc::exo_namespace_query(0).map_err(|_| ImportNamespaceError::Invalid)?;
            validate_import_namespace_default(cfg.fs)?
        }
        _ => abi::namespace::NamespaceId::new(
            parse_import_namespace_number(value).ok_or(ImportNamespaceError::Invalid)?,
        ),
    };
    if ns.raw() == abi::namespace::NAMESPACE_ROOT {
        return Err(ImportNamespaceError::Denied("root"));
    }
    if ns.is_unbound() {
        return Err(ImportNamespaceError::Denied("unbound"));
    }
    if ns.raw() > 0x7FFF {
        return Err(ImportNamespaceError::Denied("range"));
    }
    Ok(ns)
}

fn parse_namespace_option_value(raw: &str) -> Option<&str> {
    let (key, value) = raw.split_once('=')?;
    let normalized = key.trim().to_ascii_lowercase();
    if normalized == "ns" || normalized == "namespace" {
        Some(value)
    } else {
        None
    }
}

fn extract_namespace_arg<'a>(
    args: &[&'a str],
) -> Result<(abi::namespace::NamespaceId, alloc::vec::Vec<&'a str>), ImportNamespaceError> {
    extract_namespace_arg_with_default(args, None)
}

fn extract_namespace_arg_with_default<'a>(
    args: &[&'a str],
    default_namespace: Option<abi::namespace::NamespaceId>,
) -> Result<(abi::namespace::NamespaceId, alloc::vec::Vec<&'a str>), ImportNamespaceError> {
    let mut namespace_hint = None;
    let mut rest: alloc::vec::Vec<&'a str> = alloc::vec::Vec::new();
    for arg in args {
        if let Some(value) = parse_namespace_option_value(arg) {
            if namespace_hint.is_some() {
                return Err(ImportNamespaceError::Invalid);
            }
            namespace_hint = Some(parse_import_namespace_hint(Some(value))?);
            continue;
        }
        rest.push(*arg);
    }
    Ok((
        namespace_hint
            .or(default_namespace)
            .ok_or(ImportNamespaceError::Missing)?,
        rest,
    ))
}

fn parse_spawn_profile_option_value(raw: &str) -> Option<&str> {
    let (key, value) = raw.split_once('=')?;
    let normalized = key.trim().replace('-', "_").to_ascii_lowercase();
    if normalized == "profile" {
        Some(value)
    } else {
        None
    }
}

fn parse_spawn_app_id_option_value(raw: &str) -> Option<&str> {
    let (key, value) = raw.split_once('=')?;
    let normalized = key.trim().replace('-', "_").to_ascii_lowercase();
    if normalized == "app_id" || normalized == "appid" {
        Some(value)
    } else {
        None
    }
}

fn default_spawn_runtime_profile(
    _path: &str,
    _is_pe: bool,
) -> (AppRuntimeProfile, Option<&'static str>) {
    (AppRuntimeProfile::NONE, None)
}

fn extract_spawn_runtime_args<'a>(
    path: &str,
    is_pe: bool,
    args: &[&'a str],
) -> Result<
    (
        AppRuntimeProfile,
        Option<alloc::string::String>,
        alloc::vec::Vec<&'a str>,
    ),
    &'static str,
> {
    let (default_profile, default_app_id) = default_spawn_runtime_profile(path, is_pe);
    let mut profile = default_profile;
    let mut app_id = default_app_id.map(alloc::string::String::from);
    let mut saw_profile = false;
    let mut saw_app_id = false;
    let mut rest: alloc::vec::Vec<&'a str> = alloc::vec::Vec::new();
    for arg in args {
        if let Some(value) = parse_spawn_profile_option_value(arg) {
            if saw_profile {
                return Err("duplicate_profile");
            }
            profile = parse_import_runtime_profile(value).ok_or("invalid_profile")?;
            saw_profile = true;
            continue;
        }
        if let Some(value) = parse_spawn_app_id_option_value(arg) {
            if saw_app_id {
                return Err("duplicate_app_id");
            }
            let trimmed = value.trim();
            if trimmed.is_empty() || !trimmed.is_ascii() || trimmed.contains(char::is_whitespace) {
                return Err("invalid_app_id");
            }
            app_id = Some(trimmed.to_string());
            saw_app_id = true;
            continue;
        }
        rest.push(*arg);
    }
    if profile == AppRuntimeProfile::NONE && !saw_app_id {
        app_id = None;
    }
    Ok((profile, app_id, rest))
}

fn build_spawn_runtime_env(
    profile: AppRuntimeProfile,
    app_id: Option<&str>,
) -> alloc::vec::Vec<alloc::string::String> {
    if profile == AppRuntimeProfile::NONE && app_id.is_none() {
        return alloc::vec::Vec::new();
    }
    let hints = spawn_runtime_env_hints(
        profile,
        app_id,
        if profile != AppRuntimeProfile::NONE {
            WAYLAND_SESSION_FLAG_REQUIRED
        } else {
            0
        },
        0,
        None,
        0,
    );
    ioos::oci::finalize_launch_env(&[], &[], Some(&hints))
}

fn spawn_runtime_env_hints<'a>(
    profile: AppRuntimeProfile,
    app_id: Option<&'a str>,
    wayland_flags: u32,
    dbus_flags: u32,
    ime_method: Option<&'a str>,
    ime_flags: u32,
) -> ioos::oci::OciRuntimeEnvHints<'a> {
    ioos::oci::OciRuntimeEnvHints {
        profile,
        wayland_required: (wayland_flags & WAYLAND_SESSION_FLAG_REQUIRED) != 0,
        wayland_socket_name: None,
        wayland_app_id: app_id,
        package_app_id: app_id,
        dbus_internal_bus: (dbus_flags & DBUS_POLICY_FLAG_INTERNAL_BUS) != 0,
        ime_enabled: (ime_flags & IME_POLICY_FLAG_ENABLED) != 0,
        ime_method,
    }
}

fn read_u16_le_bytes(bytes: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let raw = bytes.get(off..end)?;
    Some(u16::from_le_bytes([raw[0], raw[1]]))
}

fn read_u32_le_bytes(bytes: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let raw = bytes.get(off..end)?;
    Some(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn read_u64_le_bytes(bytes: &[u8], off: usize) -> Option<u64> {
    let end = off.checked_add(8)?;
    let raw = bytes.get(off..end)?;
    Some(u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]))
}

fn codex_cli_preflight(path: &str) {
    const EI_CLASS: usize = 4;
    const EI_DATA: usize = 5;
    const ELFCLASS64: u8 = 2;
    const ELFDATA2LSB: u8 = 1;
    const EM_AARCH64: u16 = 183;
    const PT_LOAD: u32 = 1;
    const PF_X: u32 = 1;
    const PHDR_MIN_SIZE: usize = 56;
    const PHDR_READ_SIZE: usize = 64;
    const PHDR_MAX: usize = 128;

    crate::serial_println!("[SHELL][CODEX_CLI_PREFLIGHT] begin path={}", path);
    let file = match kagiroi_compat_rt::linux_fs::KernelRootfsFile::open(path) {
        Ok(file) => file,
        Err(err) => {
            crate::serial_println!(
                "[SHELL][CODEX_CLI_PREFLIGHT] fail path={} reason=metadata err={:?}",
                path,
                err
            );
            fail("codex-cli-preflight", "読めませんでした");
            return;
        }
    };
    let mut ehdr = [0u8; 64];
    let read = match file.read_at(0, &mut ehdr) {
        Ok(n) => n,
        Err(err) => {
            crate::serial_println!(
                "[SHELL][CODEX_CLI_PREFLIGHT] fail path={} reason=read_header err={:?}",
                path,
                err
            );
            fail("codex-cli-preflight", "読めませんでした");
            return;
        }
    };
    if read < ehdr.len()
        || ehdr.get(0..4) != Some(&[0x7f, b'E', b'L', b'F'][..])
        || ehdr[EI_CLASS] != ELFCLASS64
        || ehdr[EI_DATA] != ELFDATA2LSB
    {
        crate::serial_println!(
            "[SHELL][CODEX_CLI_PREFLIGHT] fail path={} reason=bad_elf_header read={}",
            path,
            read
        );
        fail("codex-cli-preflight", "ELF ではありません");
        return;
    }
    let Some(e_type) = read_u16_le_bytes(&ehdr, 16) else {
        fail("codex-cli-preflight", "ELF の種類が違います");
        return;
    };
    let Some(e_machine) = read_u16_le_bytes(&ehdr, 18) else {
        fail("codex-cli-preflight", "ELF の機械が違います");
        return;
    };
    let Some(e_entry) = read_u64_le_bytes(&ehdr, 24) else {
        fail("codex-cli-preflight", "ELF の入口が違います");
        return;
    };
    let Some(e_phoff) = read_u64_le_bytes(&ehdr, 32).map(|v| v as usize) else {
        fail("codex-cli-preflight", "ELF のプログラムヘッダの位置が違います");
        return;
    };
    let Some(e_phentsize) = read_u16_le_bytes(&ehdr, 54).map(|v| v as usize) else {
        fail("codex-cli-preflight", "ELF のプログラムヘッダの大きさが違います");
        return;
    };
    let Some(e_phnum) = read_u16_le_bytes(&ehdr, 56).map(|v| v as usize) else {
        fail("codex-cli-preflight", "ELF のプログラムヘッダの数が違います");
        return;
    };
    if e_machine != EM_AARCH64 || e_phentsize < PHDR_MIN_SIZE || e_phnum == 0 || e_phnum > PHDR_MAX
    {
        crate::serial_println!(
            "[SHELL][CODEX_CLI_PREFLIGHT] fail path={} reason=unsupported_elf machine={} phentsize={} phnum={}",
            path,
            e_machine,
            e_phentsize,
            e_phnum
        );
        fail("codex-cli-preflight", "扱えない ELF です");
        return;
    }
    crate::serial_println!(
        "[SHELL][CODEX_CLI_PREFLIGHT] elf_header ok path={} type={} machine={} entry=0x{:x} phoff={} phentsize={} phnum={}",
        path,
        e_type,
        e_machine,
        e_entry,
        e_phoff,
        e_phentsize,
        e_phnum
    );

    let mut bytes_read = ehdr.len();
    let mut load_segments = 0usize;
    let mut executable_segments = 0usize;
    let mut file_bytes = 0u64;
    let mut mem_bytes = 0u64;
    let mut max_align = 0u64;
    for idx in 0..e_phnum {
        let Some(phoff) = e_phoff.checked_add(idx.saturating_mul(e_phentsize)) else {
            crate::serial_println!(
                "[SHELL][CODEX_CLI_PREFLIGHT] fail path={} reason=phdr_offset_overflow idx={}",
                path,
                idx
            );
            fail("codex-cli-preflight", "プログラムヘッダがはみ出しています");
            return;
        };
        let mut phdr = [0u8; PHDR_READ_SIZE];
        let read_len = core::cmp::min(e_phentsize, phdr.len());
        let n = match file.read_at(phoff, &mut phdr[..read_len]) {
            Ok(n) => n,
            Err(err) => {
                crate::serial_println!(
                    "[SHELL][CODEX_CLI_PREFLIGHT] fail path={} reason=read_phdr idx={} err={:?}",
                    path,
                    idx,
                    err
                );
                fail("codex-cli-preflight", "プログラムヘッダを読めませんでした");
                return;
            }
        };
        if n < PHDR_MIN_SIZE {
            crate::serial_println!(
                "[SHELL][CODEX_CLI_PREFLIGHT] fail path={} reason=short_phdr idx={} read={}",
                path,
                idx,
                n
            );
            fail("codex-cli-preflight", "プログラムヘッダが短すぎます");
            return;
        }
        bytes_read = bytes_read.saturating_add(n);
        let Some(p_type) = read_u32_le_bytes(&phdr, 0) else {
            continue;
        };
        if p_type != PT_LOAD {
            continue;
        }
        let p_flags = read_u32_le_bytes(&phdr, 4).unwrap_or(0);
        let p_offset = read_u64_le_bytes(&phdr, 8).unwrap_or(0);
        let p_vaddr = read_u64_le_bytes(&phdr, 16).unwrap_or(0);
        let p_filesz = read_u64_le_bytes(&phdr, 32).unwrap_or(0);
        let p_memsz = read_u64_le_bytes(&phdr, 40).unwrap_or(0);
        let p_align = read_u64_le_bytes(&phdr, 48).unwrap_or(0);
        load_segments = load_segments.saturating_add(1);
        file_bytes = file_bytes.saturating_add(p_filesz);
        mem_bytes = mem_bytes.saturating_add(p_memsz);
        if p_align > max_align {
            max_align = p_align;
        }
        if (p_flags & PF_X) != 0 {
            executable_segments = executable_segments.saturating_add(1);
        }
        crate::serial_println!(
            "[SHELL][CODEX_CLI_PREFLIGHT] phdr_load idx={} flags=0x{:x} off=0x{:x} vaddr=0x{:x} filesz={} memsz={} align=0x{:x}",
            idx,
            p_flags,
            p_offset,
            p_vaddr,
            p_filesz,
            p_memsz,
            p_align
        );
    }
    let ok = load_segments > 0 && executable_segments > 0;
    crate::serial_println!(
        "[SHELL][CODEX_CLI_PREFLIGHT] phdr ok path={} load_segments={} executable_segments={} file_bytes={} mem_bytes={} max_align=0x{:x} bytes_read={}",
        path,
        load_segments,
        executable_segments,
        file_bytes,
        mem_bytes,
        max_align,
        bytes_read
    );
    crate::serial_println!(
        "[SHELL][CODEX_CLI_PREFLIGHT] bounded_probe_complete path={} ok={} actual_exec=false full_read_required=false release_proof=false direct_merge=false",
        path,
        ok
    );
    if ok {
        framebuffer::write_str("Codex のプログラムは起動できる形です。\n");
    } else {
        fail("codex-cli-preflight", "起動を止めました");
    }
}

fn notify_spawn_expected_app_id(runtime: RuntimeId, app_id: Option<&str>) {
    if runtime != RuntimeId::LINUX {
        return;
    }
    let Some(app_id) = app_id.filter(|app_id| !app_id.is_empty()) else {
        return;
    };
    crate::runtime::tasks::wayland_runtime_notify_expected_app_id(app_id);
}

/// How `import` is used.
const IMPORT_FORMS: &str = "oci <bundle_path> profile=<none|gtk4_strict|gtk4_relaxed> [ns=<id>|ns=current] [wayland_debug=client] [options...]
import elf <path> ns=<id>|ns=current [args...]
import pe <path> ns=<id>|ns=current [args...]";

fn dispatch_spawn_import_commands(
    cmd: &[char],
    c0: &[char],
    token_buf: &[&[char]],
    token_count: usize,
    dispatch_seq: u64,
    dispatch_source: u8,
) -> bool {
    if token_eq(c0, "hello_world") {
        if token_count > 2 {
            misused("hello_world", "[名前]");
            return true;
        }
        let name: String = token_buf
            .get(1)
            .copied()
            .unwrap_or_default()
            .iter()
            .collect();
        let args = ["hello_world", name.as_str()];
        if !crate::runtime::tasks::hello_world_process::start_terminal(&args[..token_count]) {
            fail("hello_world", "起動要求を受け付けられませんでした");
        }
        return true;
    }
    if token_eq(c0, "codex-cli-preflight") {
        if token_count < 2 {
            misused("codex-cli-preflight", "<path>");
            return true;
        }
        let Some(path) = token_to_string::<256>(token_buf[1]) else {
            fail("codex-cli-preflight", "パスが長すぎます");
            return true;
        };
        codex_cli_preflight(path.as_str());
        return true;
    }

    if token_eq(c0, "spawn") || token_eq(c0, "s") {
        #[cfg(all(target_arch = "aarch64", target_os = "none", feature = "hello-hotload"))]
        if token_count == 3 && token_eq(token_buf[1], "hotload-hello") {
            let queued = token_to_string::<64>(token_buf[2])
                .is_some_and(|digest| crate::runtime::tasks::hello_hotload::start(digest.as_str()));
            if queued {
                framebuffer::write_str("[hello hotload] input requested\n");
            } else {
                fail_said("[hello hotload] unavailable\n");
            }
            return true;
        }
        if token_count == 2
            && (token_eq(token_buf[1], "gpu-probe")
                || token_eq(token_buf[1], "gpu-arm-close")
                || token_eq(token_buf[1], "gpu-mapped-dma")
                || token_eq(token_buf[1], "gpu-scanout")
                || token_eq(token_buf[1], "gpu-negative-fault")
                || token_eq(token_buf[1], "gpu-frame-cycle"))
        {
            let mode = if token_eq(token_buf[1], "gpu-negative-fault") {
                abi::gpu_arm::Mode::NegativeFaultClose
            } else if token_eq(token_buf[1], "gpu-frame-cycle") {
                abi::gpu_arm::Mode::FrameCycleClose
            } else if token_eq(token_buf[1], "gpu-scanout") {
                abi::gpu_arm::Mode::ScanoutClose
            } else if token_eq(token_buf[1], "gpu-mapped-dma") {
                abi::gpu_arm::Mode::MappedDmaClose
            } else if token_eq(token_buf[1], "gpu-arm-close") {
                abi::gpu_arm::Mode::ArmClose
            } else {
                abi::gpu_arm::Mode::CpuClose
            };
            let queued = crate::runtime::tasks::gpu_probe::start(mode);
            if queued {
                framebuffer::write_str("[GPU probe] queued\n");
            } else {
                fail_said("[GPU probe] unavailable\n");
            }
            return true;
        }
        let mut flavor = LibOsFlavor::Posix;
        if token_count == 2 && token_eq(token_buf[1], "mmio-probe") {
            let queued = crate::runtime::tasks::endpoint_mmio_probe::start();
            if queued {
                framebuffer::write_str("[MMIO probe] queued\n");
            } else {
                fail_said("[MMIO probe] unavailable\n");
            }
            return true;
        }
        #[cfg(all(target_os="none",feature="bignum-probe-capture"))]
        if token_count==3 && (token_eq(token_buf[1],"addtest") || token_eq(token_buf[1],"add-save")){
            let ok=token_to_string::<12>(token_buf[2]).is_some_and(|n|
                crate::runtime::tasks::hello_world_process::add_probe(n.as_str(),token_eq(token_buf[1],"add-save")));
            if ok {framebuffer::write_str("[bignum] accepted\n");} else {fail_said("[bignum] unavailable\n");}
            return true;
        }
        if token_count == 2 && token_eq(token_buf[1], "ipc") {
            // The process IPC app, observed like `spawn observe`.
            let queued = crate::runtime::tasks::hello_world_process::start_proc_ipc();
            if queued {
                framebuffer::write_str("[spawn ipc] queued\n");
            } else {
                fail_said("[spawn ipc] unavailable\n");
            }
            return true;
        }
        if token_count >= 2 {
            let arg = token_buf[1];
            if token_eq(arg, "observe") {
                // Explicit diagnostic only. Ordinary spawn must not inherit
                // the separately governed strict output-sink admission.
                let queued = crate::runtime::tasks::hello_world_process::start();
                if queued {
                framebuffer::write_str("[spawn observe] queued\n");
            } else {
                fail_said("[spawn observe] unavailable\n");
            }
                return true;
            }
            if token_eq(arg, "win") || token_eq(arg, "windows") {
                flavor = LibOsFlavor::Windows;
            } else if token_eq(arg, "storage") {
                flavor = LibOsFlavor::Storage;
            } else if token_eq(arg, "net") || token_eq(arg, "network") {
                flavor = LibOsFlavor::Network;
            } else if token_eq(arg, "diag") || token_eq(arg, "diagnostics") {
                flavor = LibOsFlavor::Diagnostics;
            } else if token_eq(arg, "codex_app_server")
                || token_eq(arg, "codex-app-server")
                || token_eq(arg, "codex")
            {
                codex_linux_compat_prepare();
                return true;
            } else if token_eq(arg, "both") {
                let queued_posix = crate::runtime::launch_report::enqueue_flavor(
                    LibOsFlavor::Posix,
                    "shell_spawn_both",
                    "the Linux sample",
                );
                let queued_win = crate::runtime::launch_report::enqueue_flavor(
                    LibOsFlavor::Windows,
                    "shell_spawn_both",
                    "the Windows sample",
                );
                if queued_posix || queued_win {
                    framebuffer::write_str("[spawn] queued\n");
                } else {
                    fail("spawn", "要求を出せませんでした");
                }
                return true;
            } else if token_eq(arg, "posix") || token_eq(arg, "linux") {
                flavor = LibOsFlavor::Posix;
            }
        }
        let label = match flavor {
            LibOsFlavor::Posix => "the Linux sample",
            LibOsFlavor::Windows => "the Windows sample",
            LibOsFlavor::Storage => "StorageOS",
            LibOsFlavor::Network => "NetworkOS",
            LibOsFlavor::Diagnostics => "DiagnosticsOS",
            LibOsFlavor::Orchestrator => "OrchestratorOS",
        };
        let queued = crate::runtime::launch_report::enqueue_flavor(flavor, "shell_spawn", label);
        if queued {
            framebuffer::write_str("[spawn] queued\n");
        } else {
            fail("spawn", "要求を出せませんでした");
        }
        return true;
    }

    if token_eq(c0, "import") {
        if token_count < 3 {
            misused("import", IMPORT_FORMS);
            return true;
        }
        let kind_tok = token_buf[1];
        if token_eq(kind_tok, "oci") {
            let path = match token_to_string::<256>(token_buf[2]) {
                Some(s) => s,
                None => {
                    fail("import", "パスが長すぎます");
                    return true;
                }
            };

            let mut profile = AppRuntimeProfile::NONE;
            let mut wayland_flags = 0u32;
            let mut dbus_flags = 0u32;
            let mut portal_flags = 0u32;
            let mut ime_flags = 0u32;
            let mut app_id: Option<alloc::string::String> = None;
            let mut ime_method: Option<alloc::string::String> = None;
            let mut package_ref: Option<alloc::string::String> = None;
            let mut package_store = 0u32;
            let mut dbus_allow: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
            let mut dbus_deny: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
            let mut portal_ifaces: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
            let mut namespace_hint = current_import_namespace_default();
            let mut profile_explicit = false;
            let mut wayland_debug: Option<&'static str> = None;
            let mut gsk_renderer: Option<ImportGskRenderer> = None;
            let mut use_v3 = false;
            let mut option_idx = 3usize;
            while option_idx < token_count {
                let raw = match token_to_string::<256>(token_buf[option_idx]) {
                    Some(s) => s,
                    None => {
                        fail("import", "指定が長すぎます");
                        return true;
                    }
                };
                let raw_str = raw.as_str().trim();
                let mut key_storage = alloc::string::String::new();
                let mut value_storage = alloc::string::String::new();
                if let Some((key_raw, value_raw)) = raw_str.split_once('=') {
                    key_storage.push_str(key_raw.trim());
                    value_storage.push_str(value_raw.trim());
                } else if let Some(long_key_raw) = raw_str.strip_prefix("--") {
                    if let Some((key_raw, value_raw)) = long_key_raw.split_once('=') {
                        key_storage.push_str(key_raw.trim());
                        value_storage.push_str(value_raw.trim());
                    } else {
                        if option_idx + 1 >= token_count {
                            fail("import", "指定の値がありません");
                            return true;
                        }
                        let next = match token_to_string::<256>(token_buf[option_idx + 1]) {
                            Some(s) => s,
                            None => {
                                fail("import", "指定の値が長すぎます");
                                return true;
                            }
                        };
                        let next_value = next.as_str().trim();
                        if next_value.is_empty() || next_value.starts_with("--") {
                            fail("import", "指定の値がありません");
                            return true;
                        }
                        key_storage.push_str(long_key_raw.trim());
                        value_storage.push_str(next_value);
                        option_idx = option_idx.saturating_add(1);
                    }
                } else {
                    fail("import", "指定が違います（key=value か --key value）");
                    return true;
                }
                if value_storage.is_empty() {
                    fail("import", "指定の値が空です");
                    return true;
                }
                let key = key_storage.replace('-', "_").to_ascii_lowercase();
                let value = value_storage.as_str();
                use_v3 = true;
                match key.as_str() {
                    "profile" => {
                        profile_explicit = true;
                        profile = match parse_import_runtime_profile(value) {
                            Some(profile) => profile,
                            _ => {
                                fail("import", "profile が違います");
                                return true;
                            }
                        };
                    }
                    "app_id" => {
                        app_id = Some(value.to_string());
                    }
                    "wayland" => {
                        wayland_flags = match value {
                            "required" | "on" | "true" | "1" => WAYLAND_SESSION_FLAG_REQUIRED,
                            "off" | "false" | "0" | "none" => 0,
                            _ => {
                                fail("import", "wayland の指定が違います");
                                return true;
                            }
                        };
                    }
                    "dbus" => {
                        dbus_flags = match value {
                            "internal" | "on" | "true" | "1" => DBUS_POLICY_FLAG_INTERNAL_BUS,
                            "off" | "false" | "0" | "none" => 0,
                            _ => {
                                fail("import", "dbus の指定が違います");
                                return true;
                            }
                        };
                    }
                    "dbus_allow" => {
                        dbus_allow.clear();
                        for item in value.split(',') {
                            let item = item.trim();
                            if item.is_empty() {
                                continue;
                            }
                            dbus_allow.push(item.to_string());
                        }
                    }
                    "dbus_deny" => {
                        dbus_deny.clear();
                        for item in value.split(',') {
                            let item = item.trim();
                            if item.is_empty() {
                                continue;
                            }
                            dbus_deny.push(item.to_string());
                        }
                    }
                    "portal" => {
                        portal_flags = match value {
                            "bridge" | "on" | "true" | "1" => PORTAL_POLICY_FLAG_BRIDGE,
                            "off" | "false" | "0" | "none" => 0,
                            _ => {
                                fail("import", "portal の指定が違います");
                                return true;
                            }
                        };
                    }
                    "portal_ifaces" => {
                        portal_ifaces.clear();
                        for item in value.split(',') {
                            let item = item.trim();
                            if item.is_empty() {
                                continue;
                            }
                            portal_ifaces.push(item.to_string());
                        }
                    }
                    "ime" => {
                        ime_flags = match value {
                            "enabled" | "on" | "true" | "1" => IME_POLICY_FLAG_ENABLED,
                            "off" | "false" | "0" | "none" => 0,
                            _ => {
                                fail("import", "ime の指定が違います");
                                return true;
                            }
                        };
                    }
                    "ime_method" => {
                        ime_method = Some(value.to_string());
                    }
                    "pkg_store" => {
                        package_store = match value {
                            "none" => 0,
                            "nix" => APP_PACKAGE_STORE_NIX,
                            _ => {
                                fail("import", "pkg_store が違います");
                                return true;
                            }
                        };
                    }
                    "pkg_ref" => {
                        package_ref = Some(value.to_string());
                    }
                    "wayland_debug" => {
                        wayland_debug = match parse_import_wayland_debug(value) {
                            Some(mode) => Some(mode),
                            None => {
                                fail("import", "wayland_debug が違います");
                                return true;
                            }
                        };
                    }
                    "gsk_renderer" | "renderer" => {
                        gsk_renderer = match parse_import_gsk_renderer(value) {
                            Some(renderer) => Some(renderer),
                            None => {
                                fail("import", "gsk_renderer が違います（cairo、ngl、gl、opengl、vulkan、auto、default、none）");
                                return true;
                            }
                        };
                    }
                    "ns" | "namespace" => match parse_import_namespace_hint(Some(value)) {
                        Ok(ns) => namespace_hint = Some(ns),
                        Err(ImportNamespaceError::Missing) => {
                            crate::serial_println!(
                                "[SHELL] import oci(v3) namespace reject reason=missing"
                            );
                            fail("import", "oci v3 には namespace が要ります");
                            return true;
                        }
                        Err(ImportNamespaceError::Invalid) => {
                            crate::serial_println!(
                                "[SHELL] import oci(v3) namespace reject reason=invalid"
                            );
                            fail("import", "namespace が違います");
                            return true;
                        }
                        Err(ImportNamespaceError::Denied(reason)) => {
                            crate::serial_println!(
                                "[SHELL] import oci(v3) namespace reject reason={}",
                                reason
                            );
                            fail("import", "その namespace は使えません");
                            return true;
                        }
                    },
                    _ => {
                        fail("import", "知らない指定です");
                        return true;
                    }
                }
                option_idx = option_idx.saturating_add(1);
            }

            if let Err(reason) = require_explicit_oci_import_profile(profile_explicit) {
                crate::serial_println!("[SHELL] import oci(v3) profile reject reason={}", reason);
                fail("import", "oci には profile が要ります");
                return true;
            }

            let payload = if use_v3 {
                if profile != AppRuntimeProfile::NONE && app_id.is_none() {
                    fail("import", "gtk4 の profile には app_id が要ります");
                    return true;
                }
                if gsk_renderer.is_some()
                    && profile != AppRuntimeProfile::GTK4_STRICT
                    && profile != AppRuntimeProfile::GTK4_RELAXED
                {
                    fail("import", "gsk_renderer には gtk4 の profile が要ります");
                    return true;
                }
                let Some(namespace_hint) = namespace_hint else {
                    crate::serial_println!(
                        "[SHELL] import oci(v3) namespace reject reason=missing"
                    );
                    fail("import", "今の namespace が使えないので、oci v3 には namespace が要ります");
                    return true;
                };
                match profile {
                    AppRuntimeProfile::GTK4_STRICT => {
                        wayland_flags |= WAYLAND_SESSION_FLAG_REQUIRED;
                        dbus_flags |= DBUS_POLICY_FLAG_INTERNAL_BUS;
                        portal_flags |= PORTAL_POLICY_FLAG_BRIDGE;
                        ime_flags |= IME_POLICY_FLAG_ENABLED;
                        if dbus_allow.is_empty() {
                            dbus_allow.push("portal".to_string());
                        }
                        if portal_ifaces.is_empty() {
                            portal_ifaces.push("file".to_string());
                        }
                        if ime_method.is_none() {
                            ime_method = Some("ime".to_string());
                        }
                        if package_store == 0 {
                            package_store = APP_PACKAGE_STORE_NIX;
                        }
                    }
                    AppRuntimeProfile::GTK4_RELAXED => {
                        wayland_flags |= WAYLAND_SESSION_FLAG_REQUIRED;
                        if package_store == 0 {
                            package_store = APP_PACKAGE_STORE_NIX;
                        }
                    }
                    _ => {}
                }
                let image_ref = if package_store == APP_PACKAGE_STORE_NIX {
                    let Some(_pkg_app_id) = app_id.as_deref() else {
                        fail("import", "pkg_store=nix には app_id が要ります");
                        return true;
                    };
                    package_ref.clone().unwrap_or_else(|| {
                        default_shell_guest_bundle_path(app_id.as_deref(), path.as_str())
                    })
                } else {
                    package_ref.clone().unwrap_or_else(|| {
                        default_shell_guest_bundle_path(app_id.as_deref(), path.as_str())
                    })
                };
                match shell_stage_oci_bundle_into_namespace(
                    namespace_hint,
                    image_ref.as_str(),
                    profile,
                    wayland_debug,
                    gsk_renderer,
                ) {
                    Ok(staged_files) => {
                        crate::serial_println!(
                            "[SHELL] import oci(v3) staged source={} dst_ns={} dst={} files={}",
                            path.as_str(),
                            namespace_hint.raw(),
                            image_ref.as_str(),
                            staged_files
                        );
                    }
                    Err(err) => {
                        crate::serial_println!(
                            "[SHELL] import oci(v3) stage failed source={} dst_ns={} dst={} err={:?}",
                            path.as_str(),
                            namespace_hint.raw(),
                            image_ref.as_str(),
                            err
                        );
                        fail("import", "oci を置けませんでした");
                        return true;
                    }
                };
                let resolved =
                    match ioos::oci::resolve_oci_bundle(namespace_hint, image_ref.as_str()) {
                        Ok(resolved) => resolved,
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] import oci(v3) resolve failed path={} ns={} err={:?}",
                                image_ref.as_str(),
                                namespace_hint.raw(),
                                err
                            );
                            fail("import", "oci を解決できませんでした");
                            return true;
                        }
                    };
                let runtime_hints = spawn_runtime_env_hints(
                    profile,
                    app_id.as_deref(),
                    wayland_flags,
                    dbus_flags,
                    ime_method.as_deref(),
                    ime_flags,
                );
                let request_env = ioos::oci::digest_safe_wayland_debug_request_env(
                    resolved.env.as_slice(),
                    &runtime_hints,
                    wayland_debug == Some("client"),
                );
                let mut request_env = request_env;
                if let Some(renderer) = gsk_renderer {
                    request_env.push(import_gsk_renderer_request_env(renderer));
                }
                let package_app_id = if package_store == APP_PACKAGE_STORE_NIX {
                    let Some(pkg_app_id) = app_id.as_deref() else {
                        fail("import", "pkg_store=nix には app_id が要ります");
                        return true;
                    };
                    Some(pkg_app_id)
                } else {
                    None
                };
                use crate::orchestrator::oci_user_launch::{
                    OciUserLaunchOptions, OciUserSource, build_oci_user_spawn_v3,
                };
                match build_oci_user_spawn_v3(
                    &resolved,
                    request_env.as_slice(),
                    &runtime_hints,
                    OciUserLaunchOptions {
                        source: OciUserSource::SharedPath(image_ref.as_str()),
                        namespace: namespace_hint,
                        image_ref: image_ref.as_str(),
                        profile,
                        app_id: app_id.as_deref(),
                        wayland_flags,
                        dbus_flags,
                        portal_flags,
                        ime_method: ime_method.as_deref(),
                        ime_flags,
                        dbus_allow: dbus_allow.as_slice(),
                        dbus_deny: dbus_deny.as_slice(),
                        portal_ifaces: portal_ifaces.as_slice(),
                        package_app_id,
                    },
                ) {
                    Ok(buf) => buf,
                    Err(err) => {
                        crate::serial_println!("[SHELL] import oci(v3) build failed err={:?}", err);
                        fail("import", "要求を組み立てられませんでした");
                        return true;
                    }
                }
            } else {
                unreachable!("explicit profile requirement keeps oci import on v3 mainline");
            };
            let queued = crate::runtime::launch_report::enqueue(
                payload,
                if use_v3 {
                    "shell_import_oci_v3"
                } else {
                    "shell_import_oci"
                },
                launch_label(path.as_str()),
                crate::runtime::launch_report::Voice::Lines,
            )
            .is_some();
            if queued {
                framebuffer::write_str("[import] queued\n");
                // Hint Wayland/DBus runtime about the expected app_id (used for best-effort Activate).
                crate::runtime::tasks::wayland_runtime_notify_expected_app_id(
                    app_id.as_deref().unwrap_or(""),
                );
                crate::serial_println!(
                    "[SHELL] import queued kind=oci path={} v3={} profile=0x{:x} app_id={} pkg_store={} ns={}",
                    path.as_str(),
                    if use_v3 { 1 } else { 0 },
                    profile.0,
                    app_id.as_deref().unwrap_or(""),
                    package_store,
                    namespace_hint.map(|ns| ns.raw()).unwrap_or(0)
                );
            } else {
                fail("import", "要求を出せませんでした");
                crate::serial_println!(
                    "[SHELL] import enqueue failed kind=oci path={} v3={}",
                    path.as_str(),
                    if use_v3 { 1 } else { 0 }
                );
            }
            return true;
        }
        if token_eq(kind_tok, "elf") || token_eq(kind_tok, "pe") {
            let is_pe = token_eq(kind_tok, "pe");
            let path = match token_to_string::<256>(token_buf[2]) {
                Some(s) => s,
                None => {
                    fail("import", "パスが長すぎます");
                    return true;
                }
            };
            let bytes = match fs_shell::ramfs().read_all(path.as_str()) {
                Ok(data) => data,
                Err(err) => {
                    crate::serial_println!(
                        "[SHELL] import {} read failed path={} err={:?}",
                        if is_pe { "pe" } else { "elf" },
                        path.as_str(),
                        err
                    );
                    fail("import", "読めませんでした");
                    return true;
                }
            };
            let mut raw_args_owned: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
            for tok in token_buf.iter().take(token_count).skip(3) {
                let arg = match token_to_string::<256>(tok) {
                    Some(s) => s,
                    None => {
                        fail("import", "引数が長すぎます");
                        return true;
                    }
                };
                raw_args_owned.push(alloc::string::String::from(arg.as_str()));
            }
            let raw_args: alloc::vec::Vec<&str> =
                raw_args_owned.iter().map(|s| s.as_str()).collect();
            let (namespace_hint, filtered_args) = match extract_namespace_arg(raw_args.as_slice()) {
                Ok(value) => value,
                Err(ImportNamespaceError::Missing) => {
                    fail("import", "namespace が要ります");
                    return true;
                }
                Err(ImportNamespaceError::Invalid) => {
                    fail("import", "namespace が違います");
                    return true;
                }
                Err(ImportNamespaceError::Denied(reason)) => {
                    crate::serial_println!(
                        "[SHELL] import {} namespace reject reason={}",
                        if is_pe { "pe" } else { "elf" },
                        reason
                    );
                    fail("import", "その namespace は使えません");
                    return true;
                }
            };
            let mut argv_owned: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
            let path_str = path.as_str();
            let argv0 = match path_str.rfind('/') {
                Some(idx) if idx + 1 < path_str.len() => &path_str[idx + 1..],
                _ => path_str,
            };
            argv_owned.push(alloc::string::String::from(argv0));
            for arg in &filtered_args {
                argv_owned.push(alloc::string::String::from(*arg));
            }
            let argv: alloc::vec::Vec<&str> = argv_owned.iter().map(|s| s.as_str()).collect();
            let image_kind = if is_pe { ImageKind::PE } else { ImageKind::ELF };
            let runtime = if is_pe {
                RuntimeId::WINDOWS
            } else {
                RuntimeId::LINUX
            };
            use sha2::Digest;

            let hash = sha2::Sha256::digest(bytes.as_slice());
            let mut builder = libos_common::spawn_request::SpawnRequestBuilderV2::new();
            builder
                .set_runtime(runtime)
                .set_entry_kind(EntryKind::NATIVE)
                .set_sandbox_service(SandboxServiceKind::USER)
                .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
                .set_integrity_hash(hash.as_slice())
                .set_namespace_hint(namespace_hint)
                .set_image(image_kind, &bytes);
            for arg in &argv {
                builder.add_arg(arg);
            }
            let source = if is_pe {
                "shell_import_pe"
            } else {
                "shell_import_elf"
            };
            let payload = match builder.build() {
                Ok(buf) => buf,
                Err(err) => {
                    crate::serial_println!(
                        "[SHELL] import {} build failed err={:?}",
                        if is_pe { "pe" } else { "elf" },
                        err
                    );
                    fail("import", "要求を組み立てられませんでした");
                    return true;
                }
            };
            let queued = crate::runtime::launch_report::enqueue(
                payload,
                source,
                launch_label(path.as_str()),
                crate::runtime::launch_report::Voice::Lines,
            )
            .is_some();
            if queued {
                framebuffer::write_str("[import] queued\n");
                crate::serial_println!(
                    "[SHELL] import queued kind={} path={} bytes={} argv={} ns={}",
                    if is_pe { "pe" } else { "elf" },
                    path.as_str(),
                    bytes.len(),
                    argv.len(),
                    namespace_hint.raw()
                );
                return true;
            }
            fail("import", "要求を出せませんでした");
            crate::serial_println!(
                "[SHELL] import enqueue failed kind={} path={} bytes={}",
                if is_pe { "pe" } else { "elf" },
                path.as_str(),
                bytes.len()
            );
            return true;
        }
        misused("import", IMPORT_FORMS);
        return true;
    }

    if token_eq(c0, "spawn-elf-path") {
        // Capture the one-shot auth projection before the first fallible parse.
        // The custody probes the projection at Drop, so the legacy/unarmed lane
        // remains a no-op while every armed pre-active return fails closed.
        let mut codex_auth_admission_custody = Some(
            crate::runtime::tasks::GuestCodexAuthCommandAdmissionCustodyV1::arm_for_proof_bearing_collaboration_v1(),
        );
        if token_count < 2 {
            misused("spawn-elf-path", "<path> [ns=<id>|ns=current] [args...]");
            return true;
        }
        let path = match token_to_string::<256>(token_buf[1]) {
            Some(s) => s,
            None => {
                fail("spawn-elf-path", "パスが長すぎます");
                return true;
            }
        };
        if !spawn_image_path_ref_allowed(path.as_str()) {
            crate::serial_println!(
                "[SHELL] spawn-elf-path reject unsafe path={}",
                path.as_str()
            );
            fail("spawn-elf-path", "使えないパスです");
            return true;
        }

        let mut raw_args_owned: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
        for tok in token_buf.iter().take(token_count).skip(2) {
            let arg = match token_to_string::<256>(tok) {
                Some(s) => s,
                None => {
                    fail("spawn-elf-path", "引数が長すぎます");
                    return true;
                }
            };
            raw_args_owned.push(alloc::string::String::from(arg.as_str()));
        }
        let raw_args: alloc::vec::Vec<&str> = raw_args_owned.iter().map(|s| s.as_str()).collect();
        let (namespace_hint, filtered_args) = match extract_namespace_arg_with_default(
            raw_args.as_slice(),
            Some(abi::namespace::NamespaceId::unbound()),
        ) {
            Ok(value) => value,
            Err(ImportNamespaceError::Missing) => {
                fail("spawn-elf-path", "namespace を読めません");
                return true;
            }
            Err(ImportNamespaceError::Invalid) => {
                fail("spawn-elf-path", "namespace が違います");
                return true;
            }
            Err(ImportNamespaceError::Denied(reason)) => {
                crate::serial_println!("[SHELL] spawn-elf-path namespace reject reason={}", reason);
                fail("spawn-elf-path", "その namespace は使えません");
                return true;
            }
        };
        let (profile, app_id, filtered_args) =
            match extract_spawn_runtime_args(path.as_str(), false, filtered_args.as_slice()) {
                Ok(value) => value,
                Err("invalid_profile") | Err("duplicate_profile") => {
                    fail("spawn-elf-path", "profile が違います");
                    return true;
                }
                Err("invalid_app_id") | Err("duplicate_app_id") => {
                    fail("spawn-elf-path", "app_id が違います");
                    return true;
                }
                Err(_) => {
                    fail("spawn-elf-path", "実行の指定が違います");
                    return true;
                }
            };
        let (codex_net_enabled, filtered_args) =
            match libos_common::spawn_policy::extract_official_codex_cli_net_args(
                path.as_str(),
                app_id.as_deref(),
                filtered_args.as_slice(),
            ) {
                Ok(value) => value,
                Err(
                    libos_common::spawn_policy::OfficialCodexCliNetArgError::InvalidOption
                    | libos_common::spawn_policy::OfficialCodexCliNetArgError::DuplicateOption,
                ) => {
                    fail("spawn-elf-path", "codex_net が違います");
                    return true;
                }
                Err(libos_common::spawn_policy::OfficialCodexCliNetArgError::MissingAppId) => {
                    fail("spawn-elf-path", "codex_net はこの app_id に許されていません");
                    return true;
                }
                Err(libos_common::spawn_policy::OfficialCodexCliNetArgError::PathDenied) => {
                    fail("spawn-elf-path", "codex_net はこのパスに許されていません");
                    return true;
                }
            };
        // `app_net=<id>`: a row of the network grant table for this path
        // (libos_common::app_net_grant). OrchestratorOS decides again at spawn.
        let (app_net, filtered_args) =
            match libos_common::app_net_grant::extract_app_net_args(
                path.as_str(),
                filtered_args.as_slice(),
            ) {
                Ok(value) => value,
                Err(libos_common::app_net_grant::AppNetArgError::Duplicate) => {
                    fail("spawn-elf-path", "app_net が二つあります");
                    return true;
                }
                Err(libos_common::app_net_grant::AppNetArgError::UnknownId) => {
                    fail("spawn-elf-path", "その app_net はありません");
                    return true;
                }
                Err(libos_common::app_net_grant::AppNetArgError::PathDenied) => {
                    fail("spawn-elf-path", "app_net はこのパスに許されていません");
                    return true;
                }
            };
        if app_net.is_some() && codex_net_enabled {
            fail("spawn-elf-path", "codex_net と app_net は一緒に使えません");
            return true;
        }
        let (spawn_cwd_override, filtered_args) =
            match libos_common::spawn_policy::extract_agent_workspace_cwd_args(
                filtered_args.as_slice(),
            ) {
                Ok((cwd, rest)) => (cwd.map(alloc::string::String::from), rest),
                Err(_) => {
                    fail("spawn-elf-path", "cwd が違います");
                    return true;
                }
            };
        let (codex_actual_proof, filtered_args) =
            match libos_common::spawn_policy::extract_official_codex_actual_proof_args(
                path.as_str(),
                app_id.as_deref(),
                filtered_args.as_slice(),
            ) {
                Ok(value) => value,
                Err(_) => {
                    if let Some(custody) = codex_auth_admission_custody.as_mut() {
                        custody.set_invalidation_reason_v1(
                            crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Mismatch,
                        );
                    }
                    fail("spawn-elf-path", "codex の本番の証明の文脈が違います");
                    return true;
                }
            };
        let (codex_collaboration, filtered_args) =
            match libos_common::spawn_policy::extract_official_codex_collaboration_args(
                filtered_args.as_slice(),
            ) {
                Ok(value) => value,
                Err(_) => {
                    if let Some(custody) = codex_auth_admission_custody.as_mut() {
                        custody.set_invalidation_reason_v1(
                            crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Mismatch,
                        );
                    }
                    fail("spawn-elf-path", "codex の協業の封筒が違います");
                    return true;
                }
            };
        if codex_actual_proof.is_some() && !codex_net_enabled {
            fail("spawn-elf-path", "codex の本番には codex_net が要ります");
            return true;
        }
        match (codex_actual_proof, codex_collaboration.as_ref()) {
            (Some(proof), Some(collaboration))
                if libos_common::spawn_policy::official_codex_collaboration_proof_allowed(
                    proof,
                    collaboration,
                ) => {}
            (Some(proof), None)
                if proof.command_kind == abi::klog2::GUEST_COMMAND_KIND_VERSION
                    && proof.followup_kind.is_none() => {}
            (None, None) => {}
            _ => {
                if let Some(custody) = codex_auth_admission_custody.as_mut() {
                    custody.set_invalidation_reason_v1(
                        crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Mismatch,
                    );
                }
                fail("spawn-elf-path", "codex の協業と証明が合いません");
                return true;
            }
        }
        let late_turn_two_replay = codex_collaboration
            .as_ref()
            .is_some_and(|collaboration| collaboration.turn() == 2)
            && crate::runtime::tasks::guest_command_turn_two_admission_is_replay_v1();
        if late_turn_two_replay {
            if let Some(custody) = codex_auth_admission_custody.as_mut() {
                custody.set_invalidation_reason_v1(
                    crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Replay,
                );
            }
        }
        if codex_net_enabled {
            match codex_linux_compat_product_gate() {
                CodexLinuxCompatGate::Ready { pid, req_seq } => {
                    crate::serial_println!(
                        "[CODEX][LINUX_COMPAT_GATE] verdict=ready pid={} req_seq={} line_seq={} source={} role=codex_product_lane acceptance_eligible=0 direct_merge=0 release_proof=0",
                        pid,
                        req_seq,
                        dispatch_seq,
                        dispatch_source
                    );
                }
                CodexLinuxCompatGate::Defer { phase } => {
                    if codex_auth_admission_custody
                        .as_ref()
                        .is_some_and(|custody| custody.projection_requires_immediate_transfer_v1())
                    {
                        crate::serial_println!(
                            "[CODEX][LINUX_COMPAT_GATE] verdict=blocked reason=codex_auth_admission_cannot_defer phase={} line_seq={} source={} role=codex_product_lane acceptance_eligible=0 direct_merge=0 release_proof=0",
                            phase,
                            dispatch_seq,
                            dispatch_source
                        );
                        fail("spawn-elf-path", "LinuxCompat の準備を確認できないため、codex の認証の受け入れを止めました");
                        return true;
                    }
                    if codex_defer_product_command(
                        cmd,
                        dispatch_seq,
                        dispatch_source,
                    ) {
                        crate::serial_println!(
                            "[CODEX][LINUX_COMPAT_GATE] verdict=deferred phase={} line_seq={} source={} role=codex_product_lane acceptance_eligible=0 direct_merge=0 release_proof=0",
                            phase,
                            dispatch_seq,
                            dispatch_source
                        );
                        framebuffer::write_str("LinuxCompat の準備を待つため、コマンドを後に回しました。\n");
                        goes_on();
                    } else {
                        crate::serial_println!(
                            "[CODEX][LINUX_COMPAT_GATE] verdict=blocked reason=deferred_queue_full line_seq={} source={} role=codex_product_lane acceptance_eligible=0 direct_merge=0 release_proof=0",
                            dispatch_seq,
                            dispatch_source
                        );
                        fail("spawn-elf-path", "Codex の待ち行列がいっぱいです");
                    }
                    return true;
                }
                CodexLinuxCompatGate::Blocked { reason } => {
                    crate::serial_println!(
                        "[CODEX][LINUX_COMPAT_GATE] verdict=blocked reason={} line_seq={} source={} role=codex_product_lane acceptance_eligible=0 direct_merge=0 release_proof=0",
                        reason,
                        dispatch_seq,
                        dispatch_source
                    );
                    fail("spawn-elf-path", "LinuxCompat の準備を確認できませんでした");
                    return true;
                }
            }
        }
        let default_spawn_cwd = if codex_net_enabled {
            libos_common::spawn_policy::OFFICIAL_CODEX_CLI_WORKSPACE_CWD
        } else {
            "/"
        };
        let spawn_cwd = spawn_cwd_override.as_deref().unwrap_or(default_spawn_cwd);
        let collaboration_argv_owned = codex_collaboration
            .as_ref()
            .map(libos_common::spawn_policy::official_codex_collaboration_argv);
        let mut argv_owned: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
        let path_str = path.as_str();
        let argv0 = match path_str.rfind('/') {
            Some(idx) if idx + 1 < path_str.len() => &path_str[idx + 1..],
            _ => path_str,
        };
        if codex_collaboration
            .as_ref()
            .is_some_and(|collaboration| collaboration.turn() == 2)
        {
            if !filtered_args.is_empty() {
                if let Some(custody) = codex_auth_admission_custody.as_mut() {
                    custody.set_invalidation_reason_v1(
                        crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Mismatch,
                    );
                }
                fail("spawn-elf-path", "codex の再開の引数は要りません");
                return true;
            }
            let Some(collaboration_argv) = collaboration_argv_owned.as_ref() else {
                if let Some(custody) = codex_auth_admission_custody.as_mut() {
                    custody.set_invalidation_reason_v1(
                        crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Mismatch,
                    );
                }
                fail("spawn-elf-path", "codex の再開の引数がありません");
                return true;
            };
            argv_owned.extend(collaboration_argv.iter().cloned());
        } else {
            argv_owned.push(alloc::string::String::from(argv0));
            for arg in &filtered_args {
                argv_owned.push(alloc::string::String::from(*arg));
            }
        }
        let argv: alloc::vec::Vec<&str> = argv_owned.iter().map(|s| s.as_str()).collect();
        let mut env = build_spawn_runtime_env(profile, app_id.as_deref());
        if codex_net_enabled {
            for entry in libos_common::spawn_policy::OFFICIAL_CODEX_CLI_TRUST_ENV {
                env.push(alloc::string::String::from(entry));
            }
        }
        if let Some(row) = app_net {
            env.extend(libos_common::app_net_grant::launch_env(row));
        }
        crate::serial_println!(
            "[SHELL] spawn-elf-path hash begin path={} argv={} env={} ns={} codex_net={} app_net={} cwd={}",
            path.as_str(),
            argv.len(),
            env.len(),
            namespace_hint.raw(),
            codex_net_enabled as u8,
            app_net.map_or("-", |row| row.id),
            spawn_cwd
        );
        let (hash, byte_len) = match ioos::elf::sha256_rootfs_file_kernel_first(path.as_str()) {
            Ok(value) => value,
            Err(err) => {
                crate::serial_println!(
                    "[SHELL] spawn-elf-path hash failed path={} err={:?}",
                    path.as_str(),
                    err
                );
                framebuffer::write_str(&format!(
                    "spawn-elf-path: {} is not in the system image\n",
                    path.as_str()
                ));
                return true;
            }
        };
        let mut exact_auth_permit = if let (Some(proof), Some(collaboration)) =
            (codex_actual_proof, codex_collaboration.as_ref())
            && !late_turn_two_replay
        {
            let context = crate::runtime::tasks::GuestCodexAuthConsumerPermitContextV1 {
                run_id: proof.run_id.0,
                task_id: collaboration.task_id(),
                request_nonce: collaboration.request_nonce(),
                turn: collaboration.turn(),
            };
            match crate::runtime::tasks::guest_codex_auth_projection_spawn_permit_v1(context) {
                Some(permit) => Some(permit),
                None => {
                    fail("spawn-elf-path", "codex の認証の許可（その受け手だけのもの）が使えません");
                    return true;
                }
            }
        } else {
            None
        };
        let mut builder = libos_common::spawn_request::SpawnRequestBuilderV2::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
            .set_integrity_hash(hash.as_slice())
            .set_namespace_hint(namespace_hint)
            .set_cwd(spawn_cwd)
            .set_image_with_flags(
                ImageKind::ELF,
                path.as_str().as_bytes(),
                IMAGE_REF_FLAG_PATH_REF,
            );
        for arg in &argv {
            builder.add_arg(arg);
        }
        for entry in env.iter() {
            builder.add_env(entry.as_str());
        }
        if codex_collaboration
            .as_ref()
            .is_some_and(|collaboration| collaboration.turn() == 2)
            && !late_turn_two_replay
        {
            let Some(permit) = exact_auth_permit.take() else {
                fail("spawn-elf-path", "2 回目の認証の許可が使えません");
                return true;
            };
            builder.set_owned_ephemeral_private_file_consumer(permit);
        }
        crate::serial_println!(
            "[SHELL] spawn-elf-path build begin path={} bytes={} argv={} env={} ns={} profile=0x{:x} app_id={} codex_net={} cwd={}",
            path.as_str(),
            byte_len,
            argv.len(),
            env.len(),
            namespace_hint.raw(),
            profile.0,
            app_id.as_deref().unwrap_or(""),
            codex_net_enabled as u8,
            spawn_cwd
        );
        let payload = match builder.build() {
            Ok(buf) => buf,
            Err(err) => {
                if let Some(permit) = exact_auth_permit.as_mut() {
                    permit.volatile_zeroize();
                }
                crate::serial_println!(
                    "[SHELL] spawn-elf-path build failed path={} err={:?}",
                    path.as_str(),
                    err
                );
                fail("spawn-elf-path", "要求を組み立てられませんでした");
                return true;
            }
        };
        let legacy_backend_followup = codex_actual_proof.is_some_and(|proof| {
            proof.followup_kind == Some(abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC)
                && codex_collaboration.is_none()
        });
        let backend_payload = if codex_collaboration
            .as_ref()
            .is_some_and(|collaboration| collaboration.turn() == 1)
            || legacy_backend_followup
        {
            let mut backend_builder = libos_common::spawn_request::SpawnRequestBuilderV2::new();
            backend_builder
                .set_runtime(RuntimeId::LINUX)
                .set_entry_kind(EntryKind::NATIVE)
                .set_sandbox_service(SandboxServiceKind::USER)
                .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
                .set_integrity_hash(hash.as_slice())
                .set_namespace_hint(namespace_hint)
                .set_cwd(spawn_cwd)
                .set_image_with_flags(
                    ImageKind::ELF,
                    path.as_str().as_bytes(),
                    IMAGE_REF_FLAG_PATH_REF,
                );
            if let Some(collaboration_argv) = collaboration_argv_owned.as_ref() {
                for arg in collaboration_argv {
                    backend_builder.add_arg(arg.as_str());
                }
            } else {
                for arg in OFFICIAL_CODEX_BACKEND_EXEC_ARGV {
                    backend_builder.add_arg(arg);
                }
            }
            for entry in env.iter() {
                backend_builder.add_env(entry.as_str());
            }
            if codex_collaboration
                .as_ref()
                .is_some_and(|collaboration| collaboration.turn() == 1)
            {
                let Some(permit) = exact_auth_permit.take() else {
                    fail("spawn-elf-path", "1 回目の認証の許可が使えません");
                    return true;
                };
                backend_builder.set_owned_ephemeral_private_file_consumer(permit);
            }
            match backend_builder.build() {
                Ok(buf) => Some(buf),
                Err(err) => {
                    if let Some(permit) = exact_auth_permit.as_mut() {
                        permit.volatile_zeroize();
                    }
                    crate::serial_println!(
                        "[SHELL] spawn-elf-path sequence build failed path={} err={:?}",
                        path.as_str(),
                        err
                    );
                    fail("spawn-elf-path", "続きの要求を組み立てられませんでした");
                    return true;
                }
            }
        } else {
            None
        };
        if let Some(permit) = exact_auth_permit.as_mut() {
            permit.volatile_zeroize();
        }
        let mut image_digest = [0u8; 32];
        if hash.len() == image_digest.len() {
            image_digest.copy_from_slice(hash.as_slice());
        } else if codex_actual_proof.is_some() {
            fail("spawn-elf-path", "codex の像の digest が違います");
            return true;
        }
        let queued = match (codex_actual_proof, codex_collaboration) {
            (Some(proof), Some(collaboration)) if collaboration.turn() == 1 => {
                let Some(collaboration_argv) = collaboration_argv_owned.as_ref() else {
                    if let Some(custody) = codex_auth_admission_custody.as_mut() {
                        custody.set_invalidation_reason_v1(
                            crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Mismatch,
                        );
                    }
                    fail("spawn-elf-path", "codex の 1 回目の引数がありません");
                    return true;
                };
                let backend_argv: alloc::vec::Vec<&str> =
                    collaboration_argv.iter().map(|arg| arg.as_str()).collect();
                let Some(mut admission_custody) = codex_auth_admission_custody.take() else {
                    let _ = crate::runtime::tasks::guest_codex_auth_projection_invalidate_command_gate_v1(
                        crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Unavailable,
                    );
                    fail("spawn-elf-path", "codex の受け入れの保管が使えません");
                    return true;
                };
                let Some(backend_payload) = backend_payload else {
                    admission_custody.set_invalidation_reason_v1(
                        crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Unavailable,
                    );
                    fail("spawn-elf-path", "1 回目の中身が使えません");
                    return true;
                };
                crate::runtime::tasks::guest_command_enqueue_sequence(
                    admission_custody,
                    proof,
                    collaboration,
                    path.as_str(),
                    spawn_cwd,
                    argv.as_slice(),
                    backend_argv.as_slice(),
                    image_digest,
                    payload,
                    backend_payload,
                )
            }
            (Some(proof), Some(collaboration)) if collaboration.turn() == 2 => {
                let Some(admission_custody) = codex_auth_admission_custody.take() else {
                    let _ = crate::runtime::tasks::guest_codex_auth_projection_invalidate_command_gate_v1(
                        crate::runtime::tasks::GuestCodexAuthCommandGateInvalidationV1::Unavailable,
                    );
                    fail("spawn-elf-path", "codex の受け入れの保管が使えません");
                    return true;
                };
                crate::runtime::tasks::guest_command_enqueue_collaboration_turn(
                    admission_custody,
                    proof,
                    collaboration,
                    path.as_str(),
                    spawn_cwd,
                    argv.as_slice(),
                    image_digest,
                    payload,
                )
            }
            (Some(proof), None) => {
                if proof.followup_kind == Some(abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC) {
                    let Some(backend_payload) = backend_payload else {
                        fail("spawn-elf-path", "古い経路の中身が使えません");
                        return true;
                    };
                    crate::runtime::tasks::guest_command_enqueue_legacy_sequence(
                        proof,
                        path.as_str(),
                        spawn_cwd,
                        argv.as_slice(),
                        &OFFICIAL_CODEX_BACKEND_EXEC_ARGV,
                        image_digest,
                        payload,
                        backend_payload,
                    )
                } else {
                    crate::runtime::tasks::guest_command_enqueue(
                        proof,
                        path.as_str(),
                        spawn_cwd,
                        argv.as_slice(),
                        image_digest,
                        payload,
                    )
                }
            }
            (None, None) => crate::runtime::launch_report::enqueue(
                payload,
                "shell_spawn_elf_path",
                launch_label(path.as_str()),
                crate::runtime::launch_report::Voice::Lines,
            )
            .is_some(),
            _ => false,
        };
        if queued {
            framebuffer::write_str("[spawn-elf-path] queued\n");
            notify_spawn_expected_app_id(RuntimeId::LINUX, app_id.as_deref());
            if codex_net_enabled && codex_actual_proof.is_none() {
                let drained = crate::orchestrator::spawn::spawn_drain_source_response(
                    "shell_spawn_elf_path",
                    20_000,
                );
                crate::serial_println!(
                    "[SHELL] spawn-elf-path response drain path={} codex_net=1 drained={} role=shell_spawn_response_drain acceptance_eligible=0 direct_merge=0 release_proof=0",
                    path.as_str(),
                    drained as u8
                );
            }
            crate::serial_println!(
                "[SHELL] spawn-elf-path queued path={} bytes={} argv={} env={} ns={} profile=0x{:x} app_id={} codex_net={} cwd={}",
                path.as_str(),
                byte_len,
                argv.len(),
                env.len(),
                namespace_hint.raw(),
                profile.0,
                app_id.as_deref().unwrap_or(""),
                codex_net_enabled as u8,
                spawn_cwd
            );
            return true;
        }
        fail("spawn-elf-path", "要求を出せませんでした");
        crate::serial_println!(
            "[SHELL] spawn-elf-path enqueue failed path={} bytes={}",
            path.as_str(),
            byte_len
        );
        return true;
    }

    if token_eq(c0, "spawn-elf") || token_eq(c0, "spawn-pe") {
        let is_pe = token_eq(c0, "spawn-pe");
        if token_count < 2 {
            let name = if token_eq(c0, "spawn-pe") { "spawn-pe" } else { "spawn-elf" };
            misused(name, "<path> [ns=<id>|ns=current] [args...]");
            return true;
        }
        let path = match token_to_string::<256>(token_buf[1]) {
            Some(s) => s,
            None => {
                fail("spawn", "パスが長すぎます");
                return true;
            }
        };
        let bytes = match fs_shell::ramfs().read_all(path.as_str()) {
            Ok(data) => data,
            Err(err) => {
                let codex_native_payload_path = !is_pe
                    && path.as_str().contains("/opt/kagiroi/codex/")
                    && path.as_str().ends_with("/bin/codex");
                crate::serial_println!(
                    "[SHELL] spawn {} read fallback=rootfs begin path={} codex_native_payload={}",
                    if is_pe { "pe" } else { "elf" },
                    path.as_str(),
                    codex_native_payload_path
                );
                let mut rootfs_bytes = if codex_native_payload_path {
                    ioos::elf::read_rootfs_file_kernel_first(path.as_str())
                } else {
                    ioos::elf::read_rootfs_file(path.as_str())
                };
                if rootfs_bytes.is_none() && !path.as_str().starts_with('/') {
                    let alt = alloc::format!("/{}", path.as_str());
                    rootfs_bytes = if codex_native_payload_path {
                        ioos::elf::read_rootfs_file_kernel_first(alt.as_str())
                    } else {
                        ioos::elf::read_rootfs_file(alt.as_str())
                    };
                }
                match rootfs_bytes {
                    Some(data) => {
                        crate::serial_println!(
                            "[SHELL] spawn {} read fallback=rootfs path={} bytes={}",
                            if is_pe { "pe" } else { "elf" },
                            path.as_str(),
                            data.len()
                        );
                        data
                    }
                    None => {
                        crate::serial_println!(
                            "[SHELL] spawn {} read failed path={} err={:?}",
                            if is_pe { "pe" } else { "elf" },
                            path.as_str(),
                            err
                        );
                        fail("spawn", "読めませんでした");
                        return true;
                    }
                }
            }
        };
        let mut raw_args_owned: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
        for tok in token_buf.iter().take(token_count).skip(2) {
            let arg = match token_to_string::<256>(tok) {
                Some(s) => s,
                None => {
                    fail("spawn", "引数が長すぎます");
                    return true;
                }
            };
            raw_args_owned.push(alloc::string::String::from(arg.as_str()));
        }
        let raw_args: alloc::vec::Vec<&str> = raw_args_owned.iter().map(|s| s.as_str()).collect();
        let (namespace_hint, filtered_args) = match extract_namespace_arg_with_default(
            raw_args.as_slice(),
            Some(abi::namespace::NamespaceId::unbound()),
        ) {
            Ok(value) => value,
            Err(ImportNamespaceError::Missing) => {
                fail("spawn", "namespace を読めません");
                return true;
            }
            Err(ImportNamespaceError::Invalid) => {
                fail("spawn", "namespace が違います");
                return true;
            }
            Err(ImportNamespaceError::Denied(reason)) => {
                crate::serial_println!(
                    "[SHELL] spawn {} namespace reject reason={}",
                    if is_pe { "pe" } else { "elf" },
                    reason
                );
                fail("spawn", "その namespace は使えません");
                return true;
            }
        };
        let (profile, app_id, filtered_args) =
            match extract_spawn_runtime_args(path.as_str(), is_pe, filtered_args.as_slice()) {
                Ok(value) => value,
                Err("invalid_profile") | Err("duplicate_profile") => {
                    fail("spawn", "profile が違います");
                    return true;
                }
                Err("invalid_app_id") | Err("duplicate_app_id") => {
                    fail("spawn", "app_id が違います");
                    return true;
                }
                Err(_) => {
                    fail("spawn", "実行の指定が違います");
                    return true;
                }
            };
        let mut argv_owned: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
        let path_str = path.as_str();
        let argv0 = match path_str.rfind('/') {
            Some(idx) if idx + 1 < path_str.len() => &path_str[idx + 1..],
            _ => path_str,
        };
        argv_owned.push(alloc::string::String::from(argv0));
        for arg in &filtered_args {
            argv_owned.push(alloc::string::String::from(*arg));
        }
        let argv: alloc::vec::Vec<&str> = argv_owned.iter().map(|s| s.as_str()).collect();
        let image_kind = if is_pe { ImageKind::PE } else { ImageKind::ELF };
        let runtime = if is_pe {
            RuntimeId::WINDOWS
        } else {
            RuntimeId::LINUX
        };
        use sha2::Digest;

        let hash = sha2::Sha256::digest(bytes.as_slice());
        let env = if runtime == RuntimeId::LINUX {
            build_spawn_runtime_env(profile, app_id.as_deref())
        } else {
            alloc::vec::Vec::new()
        };
        let mut builder = libos_common::spawn_request::SpawnRequestBuilderV2::new();
        builder
            .set_runtime(runtime)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
            .set_integrity_hash(hash.as_slice())
            .set_namespace_hint(namespace_hint)
            .set_cwd("/")
            .set_image(image_kind, &bytes);
        for arg in &argv {
            builder.add_arg(arg);
        }
        for entry in env.iter() {
            builder.add_env(entry.as_str());
        }
        crate::serial_println!(
            "[SHELL] spawn {} build begin path={} bytes={} argv={} env={} ns={} profile=0x{:x} app_id={}",
            if is_pe { "pe" } else { "elf" },
            path.as_str(),
            bytes.len(),
            argv.len(),
            env.len(),
            namespace_hint.raw(),
            profile.0,
            app_id.as_deref().unwrap_or("")
        );
        let source = if is_pe {
            "shell_spawn_pe"
        } else {
            "shell_spawn_elf"
        };
        let payload = match builder.build() {
            Ok(buf) => buf,
            Err(err) => {
                crate::serial_println!(
                    "[SHELL] spawn {} build failed err={:?}",
                    if is_pe { "pe" } else { "elf" },
                    err
                );
                fail("spawn", "要求を組み立てられませんでした");
                let msg = alloc::format!(
                    "[SHELL] spawn {} build failed path={} err={:?}\n",
                    if is_pe { "pe" } else { "elf" },
                    path.as_str(),
                    err
                );
                crate::log_mesh::push_record(msg.as_bytes());
                return true;
            }
        };
        let queued = crate::runtime::launch_report::enqueue(
            payload,
            source,
            launch_label(path.as_str()),
            crate::runtime::launch_report::Voice::Lines,
        )
        .is_some();
        if queued {
            framebuffer::write_str("[spawn] queued\n");
            notify_spawn_expected_app_id(runtime, app_id.as_deref());
            crate::serial_println!(
                "[SHELL] spawn queued kind={} path={} bytes={} argv={} env={} ns={} profile=0x{:x} app_id={}",
                if is_pe { "pe" } else { "elf" },
                path.as_str(),
                bytes.len(),
                argv.len(),
                env.len(),
                namespace_hint.raw(),
                profile.0,
                app_id.as_deref().unwrap_or("")
            );
            let msg = alloc::format!(
                "[SHELL] spawn queued kind={} path={} bytes={} argv={} env={} ns={} profile=0x{:x} app_id={}\n",
                if is_pe { "pe" } else { "elf" },
                path.as_str(),
                bytes.len(),
                argv.len(),
                env.len(),
                namespace_hint.raw(),
                profile.0,
                app_id.as_deref().unwrap_or("")
            );
            crate::log_mesh::push_record(msg.as_bytes());
            return true;
        }
        fail("spawn", "要求を出せませんでした");
        crate::serial_println!(
            "[SHELL] spawn enqueue failed kind={} path={} bytes={}",
            if is_pe { "pe" } else { "elf" },
            path.as_str(),
            bytes.len()
        );
        let msg = alloc::format!(
            "[SHELL] spawn enqueue failed kind={} path={} bytes={}\n",
            if is_pe { "pe" } else { "elf" },
            path.as_str(),
            bytes.len()
        );
        crate::log_mesh::push_record(msg.as_bytes());
        return true;
    }

    false
}
