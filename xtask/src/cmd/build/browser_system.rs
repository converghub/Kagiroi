//! Cross-build the actual guest targets. A host main() or an adapter alone
//! cannot stand in for a freestanding process entry in the full image.
use super::{
    GUEST_BASE_PROGRAMS, GUEST_DISPLAYOS_PACKAGE, GUEST_KERNEL_PACKAGE, GUEST_LINUX_COMPAT_PACKAGE,
    GUEST_ORCHESTRATOROS_PACKAGE, ORCH_RECOVERY_KEX_NAME,
};
use crate::{env::arch::TargetArch, paths::out_paths};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::{env, fs, path::PathBuf, process::Command};

const TARGET: &str = "wasm32-unknown-unknown";
// The Linux terminal runs the same static program as the native desktop's.
const COMMANDS_TARGET: &str = "aarch64-unknown-linux-musl";

#[derive(clap::Args, Debug, Default)]
pub(crate) struct BrowserInputs {
    /// Native image whose embedded Linux filesystem is to be shipped.
    #[arg(long, requires = "browser")]
    browser_image: Option<PathBuf>,
    #[arg(long, requires = "browser")]
    browser_rootfs: Option<PathBuf>,
    /// Exact HTTPS or secure WebSocket origin permitted to Linux programs.
    #[arg(long, requires = "browser")]
    browser_network_origin: Vec<String>,
    /// Directory containing the pinned EL0 translator and its build record.
    #[arg(long, requires = "browser")]
    browser_cpu_dir: Option<PathBuf>,
    /// Binaryen 132 wasm-opt for resumable apps and release delivery.
    #[arg(long, requires = "browser")]
    browser_wasm_opt: Option<PathBuf>,
    /// Package without the Linux userland and its translator into
    /// out/wasm/dawn-lite. This needs no Zig; the Linux terminal is off.
    #[arg(long, requires = "browser", conflicts_with = "browser_cpu_dir")]
    browser_without_linux: bool,
}

// Packaging reads these last. Ask for them before the guests are compiled.
fn check_tools(inputs: &BrowserInputs) -> Result<()> {
    let optimizer = inputs.optimizer();
    let version = Command::new(optimizer)
        .arg("--version")
        .output()
        .context("Binaryen 132 wasm-opt is required (or pass --browser-wasm-opt)")?;
    ensure!(
        version.status.success()
            && String::from_utf8_lossy(&version.stdout)
                .split_whitespace()
                .take(3)
                .eq(["wasm-opt", "version", "132"]),
        "expected Binaryen 132"
    );
    if !inputs.browser_without_linux {
        let record = inputs
            .browser_cpu_dir
            .clone()
            .unwrap_or_else(|| crate::env::env_utils::workspace_root().join("out/wasm/dawn-cpu"))
            .join("cpu.json");
        ensure!(
            record.is_file(),
            "{} is missing; run web/dawn-wasm/linux/build_cpu.py first, \
             or pass --browser-without-linux",
            record.display()
        );
    }
    Ok(())
}

impl BrowserInputs {
    fn optimizer(&self) -> &std::path::Path {
        self.browser_wasm_opt
            .as_deref()
            .unwrap_or(std::path::Path::new("wasm-opt"))
    }
}

fn keep_module(bytes: &[u8]) -> Result<PathBuf> {
    let objects = out_paths::resolve_wasm_dir().join("browser-system/objects");
    fs::create_dir_all(&objects)?;
    let path = objects.join(format!("{:x}.wasm", Sha256::digest(bytes)));
    let mut tmp = tempfile::NamedTempFile::new_in(&objects)?;
    tmp.write_all(bytes)?;
    if let Err(e) = tmp.persist_noclobber(&path) {
        if e.error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(e.into());
        }
        ensure!(
            fs::read(&path)? == bytes,
            "cached browser object has changed"
        );
    }
    Ok(path.canonicalize()?)
}

// File names used by panic sites live in the Wasm data segments and survive
// stripping. Remap them at compile time, before hashing or optimizing anything.
// A target-specific config leaves the native host and its build scripts alone.
fn remap_browser_sources(cargo: &mut Command, target: &str) -> Result<()> {
    let mut flags = Vec::new();
    for (path, label) in [
        (env::var_os("HOME").map(PathBuf::from), "home"),
        (env::var_os("CARGO_HOME").map(PathBuf::from), "cargo"),
        (env::var_os("RUSTUP_HOME").map(PathBuf::from), "rustup"),
        (Some(crate::env::env_utils::workspace_root()), "kagiroi"),
    ] {
        if let Some(root) = path.filter(|p| p.is_absolute() && p.parent().is_some()) {
            flags.push(format!(
                "--remap-path-prefix={}=/build/{label}",
                root.display()
            ));
        }
    }
    cargo.arg("--config").arg(format!(
        "target.{target}.rustflags={}",
        serde_json::to_string(&flags)?
    ));
    Ok(())
}

fn compile(
    package: &str,
    binary: &str,
    identity: &str,
    features: Option<&str>,
    entry: &str,
    release: bool,
) -> Result<Value> {
    let mut cargo = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cargo);
    remap_browser_sources(&mut cargo, TARGET)?;
    // In particular, a restored checkout can have older mtimes than the
    // cached Wasm. Compare Rust inputs by content on the pinned nightly.
    cargo.args([
        "build",
        "-Zchecksum-freshness",
        "--locked",
        "--target",
        TARGET,
        "--package",
        package,
        "--message-format=json",
    ]);
    if binary.is_empty() {
        cargo.arg("--lib");
    } else {
        cargo.args(["--bin", binary]);
    }
    let enabled = |key| env::var(key).as_deref() == Ok("1");
    if identity == ORCH_RECOVERY_KEX_NAME
        || (package == GUEST_DISPLAYOS_PACKAGE
            && (enabled("DISPLAYOS_NO_DEFAULT_FEATURES") || enabled("KAGIROI_FAST_BOOT")))
    {
        cargo.arg("--no-default-features");
    }
    if let Some(flags) = features {
        cargo.args(["--features", flags]);
    }
    if release {
        cargo.arg("--release");
    }
    // Use the same non-root loopback policy as native NetworkOS. A guest
    // cannot select the root namespace by supplying a different ring header.
    let namespace = abi::net::WASM_USER_SOCKET_NAMESPACE_V1.to_string();
    match package {
        "net_socket_v1_demo" => {
            cargo.env("NET_SOCKET_V1_DEMO_NET_NS", &namespace);
        }
        "codex_app_server" => {
            cargo.env("CODEX_APP_SERVER_NET_NS", &namespace);
        }
        _ => {}
    }
    let output = cargo.output().context("start browser target compiler")?;
    let mut artifact = None;
    let mut errors = Vec::new();
    for line in String::from_utf8(output.stdout)?.lines() {
        let message: Value = serde_json::from_str(line)?;
        if message["reason"] == "compiler-message" && message["message"]["level"] == "error" {
            errors.push(json!({"message":message["message"]["message"],"location":message["message"]["spans"].as_array().and_then(|s| s.iter().find(|x| x["is_primary"]==true)).map(|span|json!([span["file_name"],span["line_start"]]))}));
        }
        if message["reason"] == "compiler-artifact"
            && message["target"]["name"] == if binary.is_empty() { package } else { binary }
            && let Some(files) = message["filenames"].as_array()
        {
            artifact = files
                .iter()
                .filter_map(Value::as_str)
                .find(|p| p.ends_with(".wasm"))
                .map(str::to_owned);
        }
    }
    let mut state = "compile_failed";
    if output.status.success() {
        state = "guest_entry_missing";
        if let Some(path) = artifact.take() {
            let bytes = fs::read(&path)?;
            let module = wasmi::Module::new(&wasmi::Engine::default(), &bytes[..])?;
            if matches!(module.get_export(entry), Some(wasmi::ExternType::Func(_))) {
                state = "compiled_with_entry";
                artifact = Some(keep_module(&bytes)?.to_string_lossy().into_owned());
            }
        }
    } else if errors.is_empty() {
        errors.push(json!({"message":String::from_utf8_lossy(&output.stderr).trim()}));
    }
    Ok(
        json!({"package":package,"image":identity,"features":features,"entry":entry,"state":state,"artifact":artifact,"diagnostics":errors}),
    )
}

/// `ls`, `cat` and the other basic commands, for the Linux userland.
fn compile_commands(dir: &std::path::Path) -> Result<Value> {
    let mut cargo = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cargo);
    remap_browser_sources(&mut cargo, COMMANDS_TARGET)?;
    // Cargo drops the options above if another --config follows the subcommand.
    cargo.args(["--config", "profile.release.strip=\"symbols\""]);
    cargo.args(["build", "-Zchecksum-freshness", "--locked", "--release"]);
    cargo.args(["--target", COMMANDS_TARGET, "--package", "kagiroi_commands"]);
    cargo.args(["--features", "browser"]);
    ensure!(
        cargo.status()?.success(),
        "building the basic commands; they need `rustup target add {COMMANDS_TARGET}`"
    );
    let artifact = dir.join("commands");
    fs::copy(
        out_paths::resolve_cargo_target_dir().join(format!("{COMMANDS_TARGET}/release/commands")),
        &artifact,
    )?;
    Ok(json!({"artifact": artifact, "sha256": super::sha256_file_hex(&artifact)?}))
}

/// The import at which a browser app's Wasm stack is saved and resumed.
/// Network clients stop at their platform wait while the peer runs. An app
/// that notifies its parent stops at the kernel call, so that the call
/// returns the kernel's own verdict, which the supervisor's thread decides.
fn suspend_import(image: &str) -> Option<&'static str> {
    match image {
        "net_socket_v1_demo" | "codex_app_server" => Some("kagiroi.wait"),
        "proc_ipc_demo" => Some("kagiroi.kernel_syscall"),
        _ => None,
    }
}

fn prepare_browser_modules(
    records: &mut [Value],
    inputs: &BrowserInputs,
    dir: &std::path::Path,
    release: bool,
) -> Result<()> {
    let optimizer = inputs.optimizer();
    for record in records {
        let import = record["image"].as_str().and_then(suspend_import);
        if import.is_none() && !release {
            continue;
        }
        let Some(input) = record["artifact"].as_str() else {
            continue;
        };
        let temp = tempfile::NamedTempFile::new_in(dir)?;
        let mut command = Command::new(optimizer);
        command.arg(input);
        if let Some(import) = import {
            command
                .arg("--asyncify")
                .arg(format!("--pass-arg=asyncify-imports@{import}"));
        }
        if release {
            // Run after linking so Binaryen still sees the target_features
            // section when transforming apps that need resumable stacks.
            command.arg("--strip-debug");
        }
        let output = command.arg("-o").arg(temp.path()).output()?;
        ensure!(
            output.status.success(),
            "preparing browser module {}: {}",
            record["image"],
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = fs::read(temp.path())?;
        let module = wasmi::Module::new(&wasmi::Engine::default(), &bytes[..])
            .context("validating the packaged Wasm module")?;
        let entry = record["entry"].as_str().context("missing browser entry")?;
        ensure!(
            matches!(module.get_export(entry), Some(wasmi::ExternType::Func(_))),
            "missing browser module entry {entry}"
        );
        let artifact = keep_module(&bytes)?;
        let Some(import) = import else {
            record["artifact"] = json!(artifact);
            continue;
        };
        for entry in [
            "asyncify_get_state",
            "asyncify_start_unwind",
            "asyncify_stop_unwind",
            "asyncify_start_rewind",
            "asyncify_stop_rewind",
        ] {
            ensure!(
                matches!(module.get_export(entry), Some(wasmi::ExternType::Func(_))),
                "missing resumable Wasm entry {entry}"
            );
        }
        let compiler_output_sha256 = super::sha256_file_hex(std::path::Path::new(input))?;
        if import == "kagiroi.wait" {
            record["socket_slot"] = json!({
                "namespace": abi::net::WASM_USER_SOCKET_NAMESPACE_V1,
                "pages": abi::net::NET_XCHAN_V1_PAGES_PER_SLOT,
                "binaryen_version": 132,
                "suspend_import": import,
                "compiler_output_sha256": compiler_output_sha256
            });
        } else {
            record["kernel_verdict_wait"] = json!({
                "binaryen_version": 132,
                "suspend_import": import,
                "compiler_output_sha256": compiler_output_sha256
            });
        }
        record["artifact"] = json!(artifact);
    }
    Ok(())
}

/// A canonical live cycle has already produced its native image before browser verification.
pub(crate) fn prepare_live_package() -> Result<()> {
    let image = out_paths::resolve_images_dir().join("uefi-aarch64.bin");
    let inputs = BrowserInputs {
        browser_image: Some(image),
        ..Default::default()
    };
    build(TargetArch::Aarch64, true, &inputs)
}

pub(crate) fn build(arch: TargetArch, release: bool, inputs: &BrowserInputs) -> Result<()> {
    let source_generation = env::var(super::BROKER_SOURCE_GENERATION)?;
    super::validate_prefixed_sha256(super::BROKER_SOURCE_GENERATION, &source_generation)?;
    check_tools(inputs)?;
    let dir = out_paths::resolve_wasm_dir().join("browser-system");
    fs::create_dir_all(&dir)?;
    let commands = if inputs.browser_without_linux {
        Value::Null
    } else {
        compile_commands(&dir)?
    };
    let (image, source) = if let Some(path) = &inputs.browser_image {
        (path.clone(), "provided_image")
    } else {
        super::build_all_for_run(arch, release)?;
        let image = match arch {
            TargetArch::Aarch64 => out_paths::resolve_images_dir().join("uefi-aarch64.bin"),
            TargetArch::X86_64 => out_paths::out_uefi_path(arch),
        };
        (image, "paired_build")
    };
    let image_digest = super::sha256_file_hex(&image)?;
    let features = |key: &str| env::var(key).ok().filter(|f| !f.trim().is_empty());
    let mut kernel_features = String::from("kernel-build");
    if let Some(extra) = super::kernel_features_from_env() {
        kernel_features.push(',');
        kernel_features.push_str(&extra);
    }
    let mut records = Vec::new();
    records.push(compile(
        GUEST_KERNEL_PACKAGE,
        GUEST_KERNEL_PACKAGE,
        GUEST_KERNEL_PACKAGE,
        Some(&kernel_features),
        "kernel_entry",
        release,
    )?);
    for name in GUEST_BASE_PROGRAMS {
        let selected = match name {
            "hello_world" => features("HELLO_WORLD_FEATURES"),
            "storageos" => features("STORAGEOS_FEATURES"),
            "networkos" => features("NETWORKOS_FEATURES"),
            "diagnosticsos" => features("DIAGNOSTICSOS_FEATURES"),
            "net_socket_v1_demo" | "codex_app_server" => {
                Some("linux_compat/browser-network-slot".to_owned())
            }
            _ => None,
        };
        records.push(compile(
            name,
            name,
            name,
            selected.as_deref(),
            match name {
                "storageos" => "open_session",
                "networkos" => "udp_bind",
                "diagnosticsos" => "app_transition",
                _ => "_start",
            },
            release,
        )?);
    }
    records.push(compile(
        GUEST_LINUX_COMPAT_PACKAGE,
        "linux_compat_guest",
        "linux_compat_guest",
        Some("linux-compat-guest"),
        "mount_archive",
        release,
    )?);
    let mut display = features("DISPLAYOS_FEATURES").unwrap_or_default();
    if !display.is_empty() {
        display.push(',');
    }
    display.push_str("shell-wasm-panels");
    records.push(compile(
        GUEST_DISPLAYOS_PACKAGE,
        GUEST_DISPLAYOS_PACKAGE,
        GUEST_DISPLAYOS_PACKAGE,
        Some(&display),
        "render",
        release,
    )?);
    records.push(compile(
        GUEST_ORCHESTRATOROS_PACKAGE,
        GUEST_ORCHESTRATOROS_PACKAGE,
        GUEST_ORCHESTRATOROS_PACKAGE,
        features("ORCHESTRATOROS_FEATURES").as_deref(),
        "boot",
        release,
    )?);
    records.push(compile(
        GUEST_ORCHESTRATOROS_PACKAGE,
        GUEST_ORCHESTRATOROS_PACKAGE,
        ORCH_RECOVERY_KEX_NAME,
        Some("standalone"),
        "boot",
        release,
    )?);
    let policy = crate::cmd::wasm::WASM_POLICY_PACKAGE;
    records.push(compile(
        policy,
        "",
        policy,
        None,
        "wasm_policy_version",
        release,
    )?);
    prepare_browser_modules(&mut records, inputs, &dir, release)?;
    let missing = records
        .iter()
        .filter(|r| r["state"] != "compiled_with_entry")
        .count();
    let report = json!({"version":3,"source_generation":source_generation,"native_image":{"source":source,"sha256":image_digest},"target":TARGET,"native_profile":format!("{arch:?}"),"boot_substrate":"browser","release_build":release,"acceptance_eligible":false,"release_proof":false,"compiled_all":missing==0,"full_boot_verified":false,"linux_commands":commands,"targets":records});
    let path = dir.join("build-report.json");
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), &report)?;
    tmp.persist(&path)?;
    println!("Browser system target report: {}", path.display());
    ensure!(
        missing == 0,
        "{missing} guest targets still require a browser port"
    );
    let mut pack = Command::new("python3");
    pack.args(["scripts/package_dawn_web.py", "--system-report"])
        .arg(&path);
    pack.arg("--native-image").arg(&image);
    for origin in &inputs.browser_network_origin {
        pack.arg("--network-origin").arg(origin);
    }
    if let Some(fs) = &inputs.browser_rootfs {
        pack.arg("--rootfs").arg(fs);
    }
    if let Some(cpu) = &inputs.browser_cpu_dir {
        pack.arg("--cpu-dir").arg(cpu);
    }
    if inputs.browser_without_linux {
        pack.args(["--without-linux-archive", "--out", "out/wasm/dawn-lite"]);
    }
    ensure!(
        pack.status()?.success(),
        "browser image packaging failed; see {}",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    #[test]
    fn only_apps_that_must_wait_on_the_page_get_a_resumable_stack() {
        // Network clients wait while their peer runs.
        assert_eq!(
            super::suspend_import("net_socket_v1_demo"),
            Some("kagiroi.wait")
        );
        assert_eq!(
            super::suspend_import("codex_app_server"),
            Some("kagiroi.wait")
        );
        // The app that notifies its parent waits for the kernel's verdict.
        assert_eq!(
            super::suspend_import("proc_ipc_demo"),
            Some("kagiroi.kernel_syscall")
        );
        for plain in [
            "hello_world",
            "busy_loop",
            "displayos",
            "kagiroi_kernel",
            "",
        ] {
            assert_eq!(super::suspend_import(plain), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn missing_packaging_inputs_stop_the_build_before_it_starts() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("wasm-opt");
        let install = |version: u32| {
            let script = format!("#!/bin/sh\necho 'wasm-opt version {version} (test)'\n");
            std::fs::write(&tool, script).unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let mut inputs = super::BrowserInputs {
            browser_wasm_opt: Some(tool.clone()),
            browser_cpu_dir: Some(dir.path().join("dawn-cpu")),
            ..Default::default()
        };
        let refusal =
            |inputs: &super::BrowserInputs| super::check_tools(inputs).unwrap_err().to_string();
        assert!(refusal(&inputs).contains("--browser-wasm-opt"));
        install(131);
        assert!(refusal(&inputs).contains("Binaryen 132"));
        install(132);
        assert!(refusal(&inputs).contains("--browser-without-linux"));
        inputs.browser_without_linux = true;
        super::check_tools(&inputs).unwrap();
    }

    // Exercise the actual fixture and its negative cases. The isolated lane
    // has the Apple Python interpreter, but cannot start the host's Node.
    fn run_fixture(entry: &str) {
        let status = Command::new("python3")
            .current_dir(crate::env::env_utils::workspace_root())
            .args(["-I", "-S", "-B", "-c"])
            .arg("import runpy,sys; runpy.run_path(sys.argv[1])[sys.argv[2]]()")
            .args(["web/dawn-wasm/tests/full-boot-fixture.py", entry])
            .status()
            .expect("launch browser verification fixture");
        assert!(status.success(), "{entry} failed: {status}");
    }

    #[test]
    fn browser_full_boot_verifies_bound_observations_and_rejects_mismatches() {
        run_fixture("check_verifier");
    }

    mod outside_isolation {
        #[test]
        fn browser_full_boot_checks_candidate_scripts() {
            super::run_fixture("check_scripts");
        }
    }

    #[test]
    fn browser_preview_serves_concurrent_wasm_requests() {
        let status = Command::new("python3")
            .current_dir(crate::env::env_utils::workspace_root())
            .args(["-I", "-S", "web/dawn-wasm/tests/preview.py"])
            .status()
            .expect("launch local preview regression");
        assert!(status.success());
    }
}
