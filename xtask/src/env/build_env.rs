use std::env;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use tokio::process::Command as AsyncCommand;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LinkerChoice {
    Default,
    Lld,
    Mold,
}

pub enum LinkerTarget<'a> {
    Host,
    Target(&'a str),
}

fn parse_flag(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn env_flag(key: &str) -> Option<bool> {
    env::var(key).ok().as_deref().and_then(parse_flag)
}

fn find_exe(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        if cfg!(windows) && candidate.extension().is_none() {
            let exe = candidate.with_extension("exe");
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

#[path = "compile_inputs.rs"]
mod compile_inputs;
pub(crate) use compile_inputs::is_runtime_or_secret_build_env;
#[cfg(test)]
use compile_inputs::{compute_build_env_fingerprint, execution_input_contract};
use compile_inputs::{compute_compile_env_fingerprint, compute_global_compile_env_fingerprint};

fn build_env_fingerprint() -> String {
    // Values can change during an xtask request (e.g. explicit scoped build
    // options). Do not freeze the first invocation's environment forever.
    compute_global_compile_env_fingerprint(env::vars())
}

/// All public compile inputs still invalidate higher-level no-build stamps.
/// Localizing Cargo flags must never authorize skipping the consumer build.
pub(crate) fn full_compile_env_fingerprint() -> String {
    compute_compile_env_fingerprint(env::vars())
}

pub(crate) fn fingerprint_cfg_flag() -> String {
    format!("--cfg kagiroi_build_env_fp=\"{}\"", build_env_fingerprint())
}

fn append_rustflags_segment(merged: &mut String, segment: &str) {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return;
    }
    if !merged.is_empty() {
        merged.push(' ');
    }
    merged.push_str(trimmed);
}

pub fn merge_rustflags_with_build_env_fingerprint(extra: Option<&str>) -> String {
    let rustflags = env::var("RUSTFLAGS").ok();
    merge_rustflags_with_build_env_fingerprint_from(rustflags.as_deref(), extra)
}

fn merge_rustflags_with_build_env_fingerprint_from(
    rustflags: Option<&str>,
    extra: Option<&str>,
) -> String {
    let mut merged = String::new();
    if let Some(raw) = rustflags {
        append_rustflags_segment(&mut merged, raw);
    }
    if let Some(extra_flag) = extra {
        append_rustflags_segment(&mut merged, extra_flag);
    }
    append_rustflags_segment(&mut merged, &fingerprint_cfg_flag());
    merged
}

/// Adds the compile-environment fingerprint to a Cargo child's `RUSTFLAGS`.
/// Compiler wrapper selection is owned by the broker.
pub fn apply_compile_rustflags(cmd: &mut Command) {
    if let Some(rustflags) = compile_rustflags() {
        cmd.env("RUSTFLAGS", rustflags);
    }
}

pub fn apply_compile_rustflags_async(cmd: &mut AsyncCommand) {
    if let Some(rustflags) = compile_rustflags() {
        cmd.env("RUSTFLAGS", rustflags);
    }
}

fn compile_rustflags() -> Option<String> {
    let merged = merge_rustflags_with_build_env_fingerprint(None);
    (!merged.is_empty()).then_some(merged)
}

fn fast_build_enabled() -> bool {
    static FAST_BUILD: OnceLock<bool> = OnceLock::new();
    *FAST_BUILD.get_or_init(|| match env_flag("KAGIROI_FAST_BUILD") {
        Some(v) => v,
        None => env::var("CI").is_err() && cfg!(target_os = "macos"),
    })
}

pub fn apply_fast_build_profile(cmd: &mut Command, release: bool) {
    if !release && fast_build_enabled() {
        cmd.args(["--profile", "dev-fast"]);
    }
}

pub fn apply_fast_build_profile_async(cmd: &mut AsyncCommand, release: bool) {
    if !release && fast_build_enabled() {
        cmd.args(["--profile", "dev-fast"]);
    }
}

pub fn cargo_profile_dir(release: bool) -> &'static str {
    if release {
        "release"
    } else if fast_build_enabled() {
        "dev-fast"
    } else {
        "debug"
    }
}

fn linker_choice() -> Option<LinkerChoice> {
    static LINKER_CHOICE: OnceLock<Option<LinkerChoice>> = OnceLock::new();
    let choice = LINKER_CHOICE.get_or_init(|| {
        let raw = env::var("KAGIROI_LINKER").ok()?;
        let raw = raw.trim().to_ascii_lowercase();
        if raw.is_empty() {
            return None;
        }
        match raw.as_str() {
            "default" => Some(LinkerChoice::Default),
            "lld" => Some(LinkerChoice::Lld),
            "mold" => Some(LinkerChoice::Mold),
            other => {
                eprintln!("WARN: unsupported KAGIROI_LINKER value: {other} (default)");
                Some(LinkerChoice::Default)
            }
        }
    });
    *choice
}

fn append_rustflags(cmd: &mut Command, extra: &str) {
    let merged = merge_rustflags_with_build_env_fingerprint(Some(extra));
    cmd.env("RUSTFLAGS", merged);
}

fn append_rustflags_async(cmd: &mut AsyncCommand, extra: &str) {
    let merged = merge_rustflags_with_build_env_fingerprint(Some(extra));
    cmd.env("RUSTFLAGS", merged);
}

fn cargo_target_env_key(triple: &str, suffix: &str) -> String {
    format!(
        "CARGO_TARGET_{}_{}",
        triple.replace('-', "_").to_ascii_uppercase(),
        suffix
    )
}

fn host_windows_target() -> String {
    match env::consts::ARCH {
        "aarch64" => "aarch64-pc-windows-msvc".to_string(),
        _ => "x86_64-pc-windows-msvc".to_string(),
    }
}

fn resolve_windows_target(target: LinkerTarget<'_>) -> Option<String> {
    match target {
        LinkerTarget::Target(t) if t.contains("windows-msvc") => Some(t.to_string()),
        LinkerTarget::Host => Some(host_windows_target()),
        _ => None,
    }
}

fn resolve_linux_target(target: LinkerTarget<'_>) -> bool {
    matches!(target, LinkerTarget::Host)
        || matches!(target, LinkerTarget::Target(t) if t.contains("linux-gnu"))
}

enum LinkerAction {
    Rustflags(String),
    TargetLinker { key: String, value: String },
}

fn fast_linker_action(target: LinkerTarget<'_>, choice: LinkerChoice) -> Option<LinkerAction> {
    if choice == LinkerChoice::Default {
        return None;
    }
    match env::consts::OS {
        "linux" => {
            if !resolve_linux_target(target) {
                return None;
            }
            let (flag, ok) = match choice {
                LinkerChoice::Mold => ("mold", find_exe("mold").is_some()),
                LinkerChoice::Lld => {
                    let ok = find_exe("ld.lld").is_some() || find_exe("lld").is_some();
                    ("lld", ok)
                }
                LinkerChoice::Default => unreachable!(),
            };
            if !ok {
                eprintln!("WARN: KAGIROI_LINKER={flag} but linker not found; defaulting");
                return None;
            }
            Some(LinkerAction::Rustflags(format!(
                "-C link-arg=-fuse-ld={flag}"
            )))
        }
        "windows" => {
            if choice != LinkerChoice::Lld {
                eprintln!("WARN: KAGIROI_LINKER=mold is unsupported on Windows");
                return None;
            }
            let target_triple = resolve_windows_target(target)?;
            if find_exe("lld-link").is_none() {
                eprintln!("WARN: KAGIROI_LINKER=lld but lld-link not found; defaulting");
                return None;
            }
            let key = cargo_target_env_key(&target_triple, "LINKER");
            Some(LinkerAction::TargetLinker {
                key,
                value: "lld-link".to_string(),
            })
        }
        "macos" => {
            if !matches!(target, LinkerTarget::Host) {
                return None;
            }
            if choice != LinkerChoice::Lld {
                eprintln!("WARN: KAGIROI_LINKER=mold is unsupported on macOS");
                return None;
            }
            let Some(path) = find_exe("ld64.lld") else {
                eprintln!("WARN: KAGIROI_LINKER=lld but ld64.lld not found; defaulting");
                return None;
            };
            Some(LinkerAction::Rustflags(format!(
                "-C link-arg=-fuse-ld={}",
                path.display()
            )))
        }
        _ => {
            eprintln!("WARN: KAGIROI_LINKER is unsupported on this OS");
            None
        }
    }
}

pub fn apply_fast_linker_env(cmd: &mut Command, target: LinkerTarget<'_>) {
    let Some(choice) = linker_choice() else {
        return;
    };
    match fast_linker_action(target, choice) {
        Some(LinkerAction::Rustflags(flags)) => append_rustflags(cmd, &flags),
        Some(LinkerAction::TargetLinker { key, value }) => {
            cmd.env(key, value);
        }
        None => {}
    }
}

pub fn apply_fast_linker_env_async(cmd: &mut AsyncCommand, target: LinkerTarget<'_>) {
    let Some(choice) = linker_choice() else {
        return;
    };
    match fast_linker_action(target, choice) {
        Some(LinkerAction::Rustflags(flags)) => append_rustflags_async(cmd, &flags),
        Some(LinkerAction::TargetLinker { key, value }) => {
            cmd.env(key, value);
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{
        compute_build_env_fingerprint, compute_compile_env_fingerprint, execution_input_contract,
        is_runtime_or_secret_build_env, merge_rustflags_with_build_env_fingerprint,
        merge_rustflags_with_build_env_fingerprint_from,
    };

    #[test]
    fn compute_build_env_fingerprint_changes_when_value_changes() {
        let fp1 = compute_build_env_fingerprint(vec![
            ("KAGIROI_A".to_string(), "1".to_string()),
            ("DISPLAYOS_B".to_string(), "x".to_string()),
        ]);
        let fp2 = compute_build_env_fingerprint(vec![
            ("KAGIROI_A".to_string(), "2".to_string()),
            ("DISPLAYOS_B".to_string(), "x".to_string()),
        ]);
        assert_ne!(fp1, fp2);
    }

    #[test]
    fn compile_env_fingerprint_changes_for_allowlisted_compile_input() {
        let fp1 = compute_compile_env_fingerprint(vec![(
            "KAGIROI_GPU_PERF_MODE".to_string(),
            "0".to_string(),
        )]);
        let fp2 = compute_compile_env_fingerprint(vec![(
            "KAGIROI_GPU_PERF_MODE".to_string(),
            "1".to_string(),
        )]);
        assert_ne!(fp1, fp2);
    }

    #[test]
    fn compile_env_fingerprint_ignores_runtime_secret_and_unknown_inputs() {
        let compile_input = ("KAGIROI_GPU_PERF_MODE".to_string(), "1".to_string());
        let expected = compute_compile_env_fingerprint(vec![compile_input.clone()]);
        let actual = compute_compile_env_fingerprint(vec![
            compile_input,
            ("KAGIROI_REMOTE_OPS_PORT".to_string(), "12001".to_string()),
            (
                "KAGIROI_REMOTE_OPS_FIXED_TOKEN".to_string(),
                "do-not-fingerprint".to_string(),
            ),
            (
                "KAGIROI_API_CREDENTIAL".to_string(),
                "credential".to_string(),
            ),
            ("KAGIROI_UNKNOWN_FLAG".to_string(), "1".to_string()),
        ]);
        assert_eq!(expected, actual);
    }

    #[test]
    fn runtime_and_secret_classification_is_fail_closed_and_migration_scoped() {
        for key in [
            "KAGIROI_REMOTE_OPS_PORT",
            "KAGIROI_REMOTE_OPS_PROBE_PORT",
            "KAGIROI_REMOTE_OPS_PROBE_IP",
            "KAGIROI_REMOTE_OPS_RANDOM_TOKEN",
            "KAGIROI_REMOTE_OPS_TOKEN_FILE",
            "KAGIROI_REMOTE_OPS_FIXED_TOKEN",
            "KAGIROI_API_CREDENTIALS",
            "KAGIROI_CLIENT_SECRET",
            "KAGIROI_USER_PASSWORD",
        ] {
            assert!(is_runtime_or_secret_build_env(key), "{key}");
        }
        for key in [
            "DISPLAYOS_NET_TCP_PORT",
            "NET_SOCKET_V1_DEMO_PORT",
            "KAGIROI_SESSION_SERVICES_MODE",
            "KAGIROI_RUN_NONCE",
            "KAGIROI_REMOTE_OPS_TRANSPORT_MODE",
            "ORCHESTRATOROS_FEATURES",
        ] {
            assert!(!is_runtime_or_secret_build_env(key), "{key}");
        }
    }

    #[test]
    fn global_compile_allowlist_rejects_runtime_and_secret_keys() {
        for key in execution_input_contract()["compile_public"]
            .as_array()
            .expect("compile_public array")
            .iter()
            .filter_map(serde_json::Value::as_str)
        {
            assert!(!is_runtime_or_secret_build_env(key), "{key}");
        }
    }

    #[test]
    fn execution_input_contract_covers_profile_runtime_and_secret_posture() {
        let contract = execution_input_contract();
        assert_eq!(contract["schema"], "kagiroi.execution_input_contract.v1");
        for key in [
            "CI",
            "KAGIROI_FAST_BUILD",
            "RUSTC",
            "RUSTC_WORKSPACE_WRAPPER",
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
            "CARGO_TARGET_DIR",
        ] {
            assert!(
                contract["profile_and_toolchain"]
                    .as_array()
                    .is_some_and(|keys| keys.iter().any(|value| value.as_str() == Some(key))),
                "{key}"
            );
        }
        assert!(contract["runtime_resource"].as_array().is_some_and(|keys| {
            keys.iter()
                .any(|value| value.as_str() == Some("KAGIROI_REMOTE_OPS_PORT"))
        }));
        assert_eq!(
            contract["identity_policy"],
            "digest_all_selected_values_reject_raw_ambient_secrets"
        );
        let external_inputs = contract["external_compile_inputs"]
            .as_array()
            .expect("external_compile_inputs array");
        assert_eq!(external_inputs.len(), 1);
        assert_eq!(external_inputs[0]["id"], "compat_rootfs_cpio");
        assert_eq!(external_inputs[0]["classification"], "compile_public");
        assert_eq!(external_inputs[0]["path"], "dist/compat/rootfs.cpio");
        assert_eq!(external_inputs[0]["consumer"], "kernel_compile");
        assert_eq!(external_inputs[0]["content_identity"], "sha256");
        assert_eq!(
            external_inputs[0]["target_scope"],
            "all_kagiroi_kernel_compile_targets"
        );
        assert_eq!(external_inputs[0]["required"], true);
        assert_eq!(external_inputs[0]["raw_bytes_persisted"], false);
        let broker_internal = contract["broker_internal_ignored"]
            .as_array()
            .expect("broker_internal_ignored array");
        for key in [
            "KAGIROI_BUILD_BROKER_ACTION_ID",
            "KAGIROI_BUILD_BROKER_EXECUTION_CLASS",
            "KAGIROI_BUILD_BROKER_EXECUTION_INPUT_CONTRACT",
            "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256",
            "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS",
            "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
            "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
            "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH",
            "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256",
        ] {
            assert!(
                broker_internal
                    .iter()
                    .any(|value| value.as_str() == Some(key)),
                "{key}"
            );
        }
        assert!(
            contract["secret_file_mappings"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "raw secret-file to environment projection must stay retired"
        );
        let authorities = contract["secret_fd_authorities"]
            .as_array()
            .expect("secret_fd_authorities array");
        assert_eq!(authorities.len(), 1);
        assert_eq!(
            authorities[0]["reference_key"],
            "KAGIROI_REMOTE_OPS_TOKEN_FILE"
        );
        assert_eq!(
            authorities[0]["projection_contract"],
            "remoteops.secret_fd_projection.v1"
        );
        assert_eq!(authorities[0]["owner_projection"], "unlinked_read_only_fd");
        assert_eq!(authorities[0]["delegation_scope"], "exact_runtime_consumer");
        assert!(authorities[0].get("target_key").is_none());
    }

    /// #239 K2-1: xtask selects no compiler wrapper. Whatever `PATH` or
    /// `KAGIROI_SCCACHE` holds, a Cargo child gets only `RUSTFLAGS` (the
    /// fingerprint) from this helper, never `RUSTC_WRAPPER` or `SCCACHE_*`.
    #[test]
    fn compile_env_sets_only_rustflags_and_never_a_compiler_wrapper() {
        let mut cmd = std::process::Command::new("cargo");
        super::apply_compile_rustflags(&mut cmd);
        let set: Vec<String> = cmd
            .get_envs()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        assert_eq!(set, vec!["RUSTFLAGS".to_string()]);
        let rustflags = cmd
            .get_envs()
            .find_map(|(_, value)| value)
            .and_then(|value| value.to_str())
            .unwrap()
            .to_string();
        assert!(rustflags.contains("kagiroi_build_env_fp"), "{rustflags}");
        let mut async_cmd = tokio::process::Command::new("cargo");
        super::apply_compile_rustflags_async(&mut async_cmd);
        let async_set: Vec<String> = async_cmd
            .as_std()
            .get_envs()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        assert_eq!(async_set, vec!["RUSTFLAGS".to_string()]);
    }

    #[test]
    fn merge_rustflags_always_contains_build_env_cfg() {
        let merged = merge_rustflags_with_build_env_fingerprint(Some("-C opt-level=2"));
        assert!(merged.contains("-C opt-level=2"));
        assert!(merged.contains("kagiroi_build_env_fp"));
    }

    #[test]
    fn merge_rustflags_preserves_quoted_args() {
        let merged = merge_rustflags_with_build_env_fingerprint_from(
            Some("--cfg feature=\"value with spaces\""),
            None,
        );
        assert!(merged.contains("--cfg feature=\"value with spaces\""));
        assert!(merged.contains("kagiroi_build_env_fp"));
    }

    #[test]
    fn merge_rustflags_preserves_quoted_extra_args() {
        let quoted = "--cfg feature=\"extra value with spaces\"";
        let merged = merge_rustflags_with_build_env_fingerprint_from(None, Some(quoted));
        assert!(merged.starts_with(quoted));
        assert!(merged.contains("kagiroi_build_env_fp"));
    }
}
