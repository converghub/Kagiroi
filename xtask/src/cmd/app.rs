use crate::cmd::remote_ops::block_remoteops_security_floor;
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Subcommand, Debug, Clone)]
pub enum AppCommand {
    /// Flatpak bundle をローカル registry へ登録する。
    ImportFlatpak {
        #[arg(long, value_name = "PATH")]
        bundle: PathBuf,
        #[arg(long, value_name = "APP_ID")]
        app_id: String,
        #[arg(long, value_name = "DIR", default_value = "out/apps")]
        out_dir: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Guest app launch remains disabled until the authenticated transport is active.
    Run {
        #[arg(long, value_name = "APP_ID")]
        app_id: String,
        #[arg(long, value_name = "NS")]
        namespace: Option<String>,
        #[arg(long, default_value = "gtk4-strict")]
        profile: String,
        #[arg(long, default_value_t = 15000)]
        wait_ms: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RuntimeRegistry {
    version: u32,
    updated_at_ms: u64,
    apps: Vec<AppEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AppEntry {
    app_id: String,
    bundle_path: String,
    #[serde(default)]
    guest_bundle_path: Option<String>,
    bundle_sha256: String,
    bundle_size: u64,
    imported_at_ms: u64,
    runtime_base: String,
    package_format: String,
    profile_default: String,
}

pub fn run(command: AppCommand) -> Result<()> {
    match command {
        AppCommand::ImportFlatpak {
            bundle,
            app_id,
            out_dir,
            force,
        } => run_import_flatpak(bundle, app_id, out_dir, force),
        AppCommand::Run { .. } => block_remoteops_security_floor(),
    }
}

fn run_import_flatpak(
    bundle: PathBuf,
    app_id: String,
    out_dir: PathBuf,
    force: bool,
) -> Result<()> {
    if app_id.trim().is_empty() {
        bail!("--app-id は空にできません");
    }
    if !bundle.is_file() {
        bail!("bundle が見つかりません: {}", bundle.display());
    }

    let bundle_dir = out_dir.join("bundles");
    fs::create_dir_all(&bundle_dir)
        .with_context(|| format!("ディレクトリ作成に失敗: {}", bundle_dir.display()))?;

    let sanitized = sanitize_app_id(&app_id);
    let dest = bundle_dir.join(format!("{sanitized}.flatpak"));
    if dest.exists() && !force {
        bail!(
            "既存 bundle があります: {} (上書きする場合は --force)",
            dest.display()
        );
    }
    fs::copy(&bundle, &dest).with_context(|| {
        format!(
            "bundle のコピーに失敗: {} -> {}",
            bundle.display(),
            dest.display()
        )
    })?;

    let (sha256, size) = sha256_file(&dest)?;
    let mut registry = load_registry(&out_dir)?;
    let now = now_ms();
    let guest_bundle_path = default_guest_bundle_path(&app_id);
    let entry = AppEntry {
        app_id: app_id.clone(),
        bundle_path: dest.to_string_lossy().to_string(),
        guest_bundle_path: Some(guest_bundle_path.clone()),
        bundle_sha256: sha256,
        bundle_size: size,
        imported_at_ms: now,
        runtime_base: "nix-store".to_string(),
        package_format: "flatpak".to_string(),
        profile_default: "gtk4-strict".to_string(),
    };
    upsert_entry(&mut registry.apps, entry);
    registry.version = 1;
    registry.updated_at_ms = now;
    save_registry(&out_dir, &registry)?;

    println!(
        "app import 完了: app_id={} bundle={} guest_bundle={} registry={}",
        app_id,
        dest.display(),
        guest_bundle_path,
        registry_path(&out_dir).display()
    );
    Ok(())
}

fn default_guest_bundle_path(app_id: &str) -> String {
    format!("/apps/bundles/{}.flatpak", sanitize_app_id(app_id))
}

fn sanitize_app_id(app_id: &str) -> String {
    app_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn registry_path(out_dir: &Path) -> PathBuf {
    out_dir.join("registry.json")
}

fn load_registry(out_dir: &Path) -> Result<RuntimeRegistry> {
    let path = registry_path(out_dir);
    if !path.exists() {
        return Ok(RuntimeRegistry::default());
    }
    let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))
}

fn save_registry(out_dir: &Path, registry: &RuntimeRegistry) -> Result<()> {
    fs::create_dir_all(out_dir).with_context(|| format!("create {}", out_dir.display()))?;
    let path = registry_path(out_dir);
    let bytes = serde_json::to_vec_pretty(registry)?;
    fs::write(&path, bytes).with_context(|| format!("write {}", path.display()))
}

fn upsert_entry(entries: &mut Vec<AppEntry>, next: AppEntry) {
    if let Some(existing) = entries.iter_mut().find(|entry| entry.app_id == next.app_id) {
        *existing = next;
    } else {
        entries.push(next);
    }
}

fn sha256_file(path: &Path) -> Result<(String, u64)> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok((format!("{:x}", hasher.finalize()), size))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_run_is_a_typed_zero_effect_blocker() {
        let error = run(AppCommand::Run {
            app_id: "ignored".to_string(),
            namespace: None,
            profile: "ignored".to_string(),
            wait_ms: 1,
        })
        .expect_err("disabled app launch must block");
        assert!(crate::cmd::remote_ops::is_remoteops_security_floor_error(
            &error
        ));
    }

    #[test]
    fn local_flatpak_import_keeps_registry_functionality() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bundle = dir.path().join("app.flatpak");
        fs::write(&bundle, b"flatpak-test").expect("bundle");
        let out_dir = dir.path().join("registry");

        run(AppCommand::ImportFlatpak {
            bundle,
            app_id: "org.example.App".to_string(),
            out_dir: out_dir.clone(),
            force: false,
        })
        .expect("local import");

        let registry = load_registry(&out_dir).expect("registry");
        assert_eq!(registry.apps.len(), 1);
        assert_eq!(registry.apps[0].app_id, "org.example.App");
        assert_eq!(registry.apps[0].bundle_size, 12);
    }
}
