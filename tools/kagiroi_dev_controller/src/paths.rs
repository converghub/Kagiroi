#[path = "../../../xtask/src/paths/target_resource_paths.rs"]
pub(crate) mod target_resource_paths;
pub(crate) mod out_paths {
    pub fn resolve_cargo_target_dir() -> std::path::PathBuf {
        let path = std::env::var_os("CARGO_TARGET_DIR")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("out/cargo"));
        if path.is_absolute() {
            path
        } else {
            crate::env::env_utils::workspace_root().join(path)
        }
    }
    pub fn apply_cargo_target_dir(command: &mut std::process::Command) {
        if std::env::var_os("CARGO_TARGET_DIR").is_none() {
            command.env("CARGO_TARGET_DIR", resolve_cargo_target_dir());
        }
    }
}
