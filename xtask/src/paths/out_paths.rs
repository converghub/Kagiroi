use crate::env::arch::TargetArch;
use crate::env::env_utils::workspace_root;
use std::env;
use std::path::PathBuf;
use std::process::Command;
use tokio::process::Command as AsyncCommand;

const DEFAULT_OUT_DIR: &str = "out";

fn resolve_env_path(key: &str) -> Option<PathBuf> {
    if let Ok(raw) = env::var(key) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    None
}

pub fn resolve_out_dir() -> PathBuf {
    resolve_env_path("KAGIROI_OUT_DIR").unwrap_or_else(|| PathBuf::from(DEFAULT_OUT_DIR))
}

pub fn resolve_logs_dir() -> PathBuf {
    resolve_env_path("KAGIROI_LOG_DIR").unwrap_or_else(|| resolve_out_dir().join("logs"))
}

pub fn resolve_run_dir() -> PathBuf {
    resolve_out_dir().join("run")
}

pub fn resolve_images_dir() -> PathBuf {
    resolve_out_dir().join("images")
}

pub fn resolve_wasm_dir() -> PathBuf {
    resolve_out_dir().join("wasm")
}

pub fn resolve_cache_dir() -> PathBuf {
    resolve_out_dir().join("cache")
}

pub fn resolve_build_cache_path() -> PathBuf {
    resolve_cache_dir().join("build-cache.json")
}

pub fn resolve_wasm_policy_dir() -> PathBuf {
    resolve_wasm_dir().join("policy")
}

pub fn out_uefi_path(arch: TargetArch) -> PathBuf {
    resolve_images_dir().join(arch.uefi_filename())
}

pub fn resolve_cargo_target_dir() -> PathBuf {
    let path =
        resolve_env_path("CARGO_TARGET_DIR").unwrap_or_else(|| resolve_out_dir().join("cargo"));
    if path.is_absolute() {
        path
    } else {
        workspace_root().join(path)
    }
}

pub fn apply_cargo_target_dir(cmd: &mut Command) {
    if resolve_env_path("CARGO_TARGET_DIR").is_none() {
        cmd.env("CARGO_TARGET_DIR", resolve_cargo_target_dir());
    }
}

pub fn apply_cargo_target_dir_async(cmd: &mut AsyncCommand) {
    if resolve_env_path("CARGO_TARGET_DIR").is_none() {
        cmd.env("CARGO_TARGET_DIR", resolve_cargo_target_dir());
    }
}
