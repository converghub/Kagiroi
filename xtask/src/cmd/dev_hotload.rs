use crate::env::arch::TargetArch;
use crate::env::build_env::cargo_profile_dir;
use crate::paths::out_paths;
use abi::dev_hotload::{
    DEV_HOTLOAD_AARCH64_PHYS_BASE, DEV_HOTLOAD_ARCH_AARCH64, DEV_HOTLOAD_ENTRY_LEN,
    DEV_HOTLOAD_ENTRY_V2_LEN, DEV_HOTLOAD_FLAG_STRICT, DEV_HOTLOAD_HEADER_LEN,
    DEV_HOTLOAD_HEADER_V2_LEN, DEV_HOTLOAD_IMAGE_KIND_ELF, DEV_HOTLOAD_MAGIC,
    DEV_HOTLOAD_SERVICE_DISPLAYOS, DEV_HOTLOAD_SERVICE_HELLO_WORLD,
    DEV_HOTLOAD_SERVICE_ORCHESTRATOROS, DEV_HOTLOAD_VERSION_V1, DEV_HOTLOAD_VERSION_V2,
    DevHotloadEntryV1, DevHotloadEntryV2, DevHotloadHeaderV1, DevHotloadHeaderV2,
    parse_dev_hotload_capsule, parse_dev_hotload_capsule_v2, write_dev_hotload_entry,
    write_dev_hotload_entry_v2, write_dev_hotload_header, write_dev_hotload_header_v2,
};
use anyhow::{Context, Result, bail};
use clap::{ArgAction, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

pub const DEV_SERVICE_HOTLOAD_ENV: &str = "KAGIROI_DEV_SERVICE_HOTLOAD";

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, ValueEnum)]
pub enum DevHotloadService {
    #[value(name = "displayos")]
    Displayos,
    #[value(name = "orchestratoros")]
    Orchestratoros,
    #[value(name = "hello_world", alias = "hello-world")]
    HelloWorld,
}

impl DevHotloadService {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Displayos => "displayos",
            Self::Orchestratoros => "orchestratoros",
            Self::HelloWorld => "hello_world",
        }
    }

    const fn abi_service(&self) -> u16 {
        match self {
            Self::Displayos => DEV_HOTLOAD_SERVICE_DISPLAYOS,
            Self::Orchestratoros => DEV_HOTLOAD_SERVICE_ORCHESTRATOROS,
            Self::HelloWorld => DEV_HOTLOAD_SERVICE_HELLO_WORLD,
        }
    }

    const fn program(&self) -> &'static str {
        match self {
            Self::Displayos => "displayos",
            Self::Orchestratoros => "orchestratoros",
            Self::HelloWorld => "hello_world",
        }
    }

    fn from_name(raw: &str) -> Option<Self> {
        match raw {
            "displayos" => Some(Self::Displayos),
            "orchestratoros" => Some(Self::Orchestratoros),
            "hello_world" | "hello-world" | "helloworld" => Some(Self::HelloWorld),
            _ => None,
        }
    }

    fn service_id(&self) -> [u8; 32] {
        service_id_array_for_service_name(self.as_str())
    }
}

#[derive(Clone, Debug, Subcommand)]
pub enum DevHotloadCommand {
    /// Cargo metadata から hotload service registry を出力します
    Discover {
        /// JSON 出力を明示します。discover は常に JSON を stdout へ出します。
        #[arg(long)]
        json: bool,
        /// registry JSON の保存先
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
    },
    /// dev-only service hotload capsule を生成します
    Build {
        #[arg(long, value_enum, action = ArgAction::Append)]
        service: Vec<DevHotloadService>,
        #[arg(long)]
        changed: bool,
        #[arg(short, long)]
        release: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevHotloadRunConfig {
    pub service: String,
    pub arch: String,
    pub physical_address: u64,
    pub capsule_path: PathBuf,
    pub manifest_path: PathBuf,
    pub capsule_sha256: String,
    pub elf_sha256: String,
    pub elf_offset: u64,
    pub elf_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DevHotloadFreshness {
    pub fresh: bool,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevHotloadServiceRegistry {
    pub schema: String,
    pub version: u32,
    pub identity_version: u32,
    pub discovery_source: String,
    pub workspace_root: String,
    pub registry_digest: String,
    pub service_ids: Vec<String>,
    pub release_proof: bool,
    pub services: Vec<DevHotloadServiceRegistryEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevHotloadServiceRegistryEntry {
    pub package_name: String,
    pub service_name: Option<String>,
    pub service_id: Option<String>,
    pub service_id_source: String,
    pub status: String,
    pub hotloadable: bool,
    pub blocking_reason: String,
    pub manifest_path: String,
    pub manifest_digest: String,
    pub package_root: String,
    pub source_roots: Vec<String>,
    pub dependency_roots: Vec<String>,
    pub metadata_digest: String,
    pub apply_mode: String,
    pub health_contract: String,
    pub guest_receipt_kind: String,
    pub rollback_anchor: String,
    pub rollback_posture: String,
    pub hotload_safety_class: String,
    pub release_proof: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DevHotloadChangedSelection {
    pub services: Vec<DevHotloadService>,
    pub blocked: Vec<DevHotloadChangedBlockedEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DevHotloadChangedBlockedEntry {
    pub path: String,
    pub package_name: String,
    pub service_name: Option<String>,
    pub package_root: String,
    pub manifest_path: String,
    pub blocking_reason: String,
}

fn new_changed_blocked_entry(
    path: &str,
    package_name: &str,
    package_root: &str,
    manifest_path: &str,
    blocking_reason: &str,
) -> DevHotloadChangedBlockedEntry {
    DevHotloadChangedBlockedEntry {
        path: path.to_string(),
        package_name: package_name.to_string(),
        service_name: None,
        package_root: package_root.to_string(),
        manifest_path: manifest_path.to_string(),
        blocking_reason: blocking_reason.to_string(),
    }
}

#[derive(Clone, Debug, Deserialize)]
struct CargoMetadata {
    packages: Vec<CargoMetadataPackage>,
    workspace_root: PathBuf,
}

#[derive(Clone, Debug, Deserialize)]
struct CargoMetadataPackage {
    name: String,
    manifest_path: PathBuf,
    #[serde(default)]
    dependencies: Vec<CargoMetadataDependency>,
    #[serde(default)]
    metadata: serde_json::Value,
}

#[derive(Clone, Debug, Deserialize)]
struct CargoMetadataDependency {
    #[serde(default)]
    path: Option<PathBuf>,
}

pub async fn run(command: DevHotloadCommand, arch: TargetArch) -> Result<()> {
    match command {
        DevHotloadCommand::Discover { json: _, out } => {
            let registry = discover_dev_hotload_registry()?;
            let text = serde_json::to_string_pretty(&registry)?;
            if let Some(out) = out {
                if let Some(parent) = out.parent() {
                    fs::create_dir_all(parent).with_context(|| {
                        format!(
                            "hotload registry 出力ディレクトリ作成に失敗: {}",
                            parent.display()
                        )
                    })?;
                }
                fs::write(&out, &text).with_context(|| {
                    format!("hotload registry 書き込みに失敗: {}", out.display())
                })?;
            }
            println!("{text}");
            Ok(())
        }
        DevHotloadCommand::Build {
            service,
            changed,
            release,
        } => {
            let services = resolve_build_services(service, changed)?;
            let config = build_dev_hotload_capsules_async(arch, release, services).await?;
            println!(
                "✅ dev-hotload capsule built: service={} arch={} capsule_sha256={} path={} manifest={}",
                config.service,
                config.arch,
                config.capsule_sha256,
                config.capsule_path.display(),
                config.manifest_path.display()
            );
            Ok(())
        }
    }
}

pub fn selected_service_from_env(arch: TargetArch) -> Result<Option<DevHotloadService>> {
    let Some(raw) = std::env::var(DEV_SERVICE_HOTLOAD_ENV)
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    if matches!(raw.as_str(), "0" | "false" | "off" | "no") {
        return Ok(None);
    }
    if !matches!(arch, TargetArch::Aarch64) {
        bail!("dev-service-hotload は aarch64 のみ対応です (arch={arch:?})");
    }
    parse_selected_service_name(&raw)
}

fn parse_selected_service_name(raw: &str) -> Result<Option<DevHotloadService>> {
    match raw {
        "1" | "true" | "on" | "yes" => Ok(Some(DevHotloadService::Displayos)),
        other => DevHotloadService::from_name(other).map(Some).ok_or_else(|| {
            anyhow::anyhow!(
                "unsupported dev-service-hotload service: {} (supported: displayos, orchestratoros, hello_world)",
                other
            )
        }),
    }
}

pub fn discover_dev_hotload_registry() -> Result<DevHotloadServiceRegistry> {
    let output = Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()
        .context("cargo metadata for dev-hotload service registry failed")?;
    if !output.status.success() {
        bail!(
            "cargo metadata failed for dev-hotload service registry: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let metadata: CargoMetadata =
        serde_json::from_slice(&output.stdout).context("cargo metadata JSON parse failed")?;
    dev_hotload_registry_from_metadata(metadata)
}

fn dev_hotload_registry_from_metadata(
    metadata: CargoMetadata,
) -> Result<DevHotloadServiceRegistry> {
    let workspace_root = metadata.workspace_root;
    let mut services = Vec::new();
    for package in metadata.packages {
        let manifest_path = relative_path_string(&workspace_root, &package.manifest_path);
        let package_root = package
            .manifest_path
            .parent()
            .map(|path| relative_path_string(&workspace_root, path))
            .unwrap_or_else(|| ".".to_string());
        let hotload_metadata = package.metadata.get("kagiroi").and_then(|value| {
            value
                .get("hotload")
                .filter(|hotload| !hotload.is_null() && hotload.is_object())
        });
        let is_hotload_candidate_package =
            package_root.starts_with("libraryOS/") || package_root.starts_with("apps/");
        if hotload_metadata.is_none() && !is_hotload_candidate_package {
            continue;
        }
        services.push(registry_entry_from_package(
            &workspace_root,
            &package,
            &manifest_path,
            &package_root,
            hotload_metadata,
        ));
    }
    services.sort_by(|lhs, rhs| {
        lhs.package_root
            .cmp(&rhs.package_root)
            .then(lhs.package_name.cmp(&rhs.package_name))
    });
    let service_ids = service_ids_from_registry_entries(&services);
    let digest_input = serde_json::json!({
        "schema": "kagiroi.dev-hotload.service_registry.v1",
        "version": 1,
        "identity_version": 2,
        "workspace_root": workspace_root.display().to_string(),
        "service_ids": service_ids,
        "services": services,
    });
    let registry_digest = format!("sha256:{}", sha256_hex(&serde_json::to_vec(&digest_input)?));
    Ok(DevHotloadServiceRegistry {
        schema: "kagiroi.dev-hotload.service_registry.v1".to_string(),
        version: 1,
        identity_version: 2,
        discovery_source: "cargo metadata --format-version 1 --no-deps".to_string(),
        workspace_root: workspace_root.display().to_string(),
        registry_digest,
        service_ids,
        release_proof: false,
        services,
    })
}

fn registry_entry_from_package(
    workspace_root: &Path,
    package: &CargoMetadataPackage,
    manifest_path: &str,
    package_root: &str,
    hotload_metadata: Option<&serde_json::Value>,
) -> DevHotloadServiceRegistryEntry {
    let service_name = hotload_metadata
        .and_then(|metadata| metadata.get("service"))
        .and_then(|value| value.as_str())
        .map(ToOwned::to_owned);
    let normalized_service_name = service_name.as_deref().map(normalized_hotload_service_name);
    let service_id = normalized_service_name
        .as_deref()
        .map(|name| format!("sha256:{}", service_id_hex_for_service_name(name)));
    let service_id_source = normalized_service_name
        .as_deref()
        .map(|name| format!("sha256(\"kagiroi.hotload.service:{name}\")"))
        .unwrap_or_else(|| "missing_service_name".to_string());
    let metadata_supports_hotload = hotload_metadata
        .and_then(|metadata| {
            metadata
                .get("hotloadable")
                .or_else(|| metadata.get("supported"))
        })
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let supported_service = service_name
        .as_deref()
        .and_then(DevHotloadService::from_name)
        .is_some();
    let hotloadable = metadata_supports_hotload && supported_service;
    let blocking_reason = if hotloadable {
        "not_applicable"
    } else if hotload_metadata.is_none() {
        inferred_missing_metadata_blocking_reason(package_root)
    } else if service_name.is_none() {
        "missing_hotload_service_name"
    } else if !supported_service {
        "unsupported_hotload_service"
    } else {
        "not_hotloadable"
    };
    let mut source_roots = metadata_string_array(hotload_metadata, "source_roots");
    if source_roots.is_empty() {
        source_roots.push(package_root.to_string());
    }
    let mut dependency_roots = metadata_string_array(hotload_metadata, "dependency_roots");
    dependency_roots.extend(
        package
            .dependencies
            .iter()
            .filter_map(|dependency| dependency.path.as_ref())
            .map(|path| relative_path_string(workspace_root, path)),
    );
    dependency_roots.sort();
    dependency_roots.dedup();
    DevHotloadServiceRegistryEntry {
        package_name: package.name.clone(),
        service_name,
        service_id,
        service_id_source,
        status: if hotloadable {
            "hotloadable".to_string()
        } else {
            "blocked".to_string()
        },
        hotloadable,
        blocking_reason: blocking_reason.to_string(),
        manifest_path: manifest_path.to_string(),
        manifest_digest: file_digest(&package.manifest_path),
        package_root: package_root.to_string(),
        source_roots,
        dependency_roots,
        metadata_digest: metadata_digest(hotload_metadata),
        apply_mode: metadata_string_field(
            hotload_metadata,
            "apply_mode",
            "guest_receipt_bound_speed_path",
        ),
        health_contract: metadata_string_field(
            hotload_metadata,
            "health_contract",
            "guest_owned_apply_receipt_v1",
        ),
        guest_receipt_kind: metadata_string_field(
            hotload_metadata,
            "guest_receipt_kind",
            "guest_owned_apply_receipt_v1",
        ),
        rollback_anchor: metadata_string_field(
            hotload_metadata,
            "rollback_anchor",
            "baseline_or_service_pre_state_digest",
        ),
        rollback_posture: metadata_string_field(
            hotload_metadata,
            "rollback_posture",
            "service_local_restore_or_baseline_revert",
        ),
        hotload_safety_class: metadata_string_field(
            hotload_metadata,
            "hotload_safety_class",
            if hotloadable {
                "guest_receipt_bound_dev_speed_path"
            } else {
                "not_hotloadable"
            },
        ),
        release_proof: false,
    }
}

fn inferred_missing_metadata_blocking_reason(package_root: &str) -> &'static str {
    match package_root {
        "libraryOS/kagiroi_rt" | "libraryOS/kagiroi_compat_rt" | "libraryOS/common" => {
            "shared_runtime_not_hotloadable"
        }
        _ => "missing_kagiroi_hotload_metadata",
    }
}

fn metadata_string_field(
    metadata: Option<&serde_json::Value>,
    key: &str,
    fallback: &str,
) -> String {
    metadata
        .and_then(|metadata| metadata.get(key))
        .and_then(|value| value.as_str())
        .unwrap_or(fallback)
        .to_string()
}

fn metadata_string_array(metadata: Option<&serde_json::Value>, key: &str) -> Vec<String> {
    metadata
        .and_then(|metadata| metadata.get(key))
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str())
        .map(ToOwned::to_owned)
        .collect()
}

fn metadata_digest(metadata: Option<&serde_json::Value>) -> String {
    let value = metadata.cloned().unwrap_or(serde_json::Value::Null);
    let bytes = serde_json::to_vec(&value).unwrap_or_else(|_| b"null".to_vec());
    format!("sha256:{}", sha256_hex(&bytes))
}

fn file_digest(path: &Path) -> String {
    match fs::read(path) {
        Ok(bytes) => format!("sha256:{}", sha256_hex(&bytes)),
        Err(_) => "sha256:missing".to_string(),
    }
}

fn normalized_hotload_service_name(raw: &str) -> String {
    DevHotloadService::from_name(raw)
        .map(|service| service.as_str().to_string())
        .unwrap_or_else(|| raw.trim().to_ascii_lowercase().replace('-', "_"))
}

fn service_id_hex_for_service_name(service_name: &str) -> String {
    let normalized = normalized_hotload_service_name(service_name);
    sha256_hex(format!("kagiroi.hotload.service:{normalized}").as_bytes())
}

fn service_id_array_for_service_name(service_name: &str) -> [u8; 32] {
    let normalized = normalized_hotload_service_name(service_name);
    sha256_array(format!("kagiroi.hotload.service:{normalized}").as_bytes())
}

fn service_ids_from_registry_entries(entries: &[DevHotloadServiceRegistryEntry]) -> Vec<String> {
    let mut ids = entries
        .iter()
        .filter_map(|entry| entry.service_id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    ids
}

fn relative_path_string(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let text = relative.display().to_string().replace('\\', "/");
    if text.is_empty() {
        ".".to_string()
    } else {
        text
    }
}

fn registry_entry_for_service<'a>(
    registry: &'a DevHotloadServiceRegistry,
    service: &DevHotloadService,
) -> Option<&'a DevHotloadServiceRegistryEntry> {
    registry.services.iter().find(|entry| {
        entry.hotloadable
            && entry
                .service_name
                .as_deref()
                .is_some_and(|name| DevHotloadService::from_name(name).as_ref() == Some(service))
    })
}

fn path_matches_registry_root(path: &str, root: &str) -> bool {
    let root = root.trim().trim_end_matches('/');
    !root.is_empty() && (path == root || path.starts_with(&format!("{root}/")))
}

fn not_hotloadable_workspace_boundary(path: &str) -> Option<DevHotloadChangedBlockedEntry> {
    if path == "Cargo.toml" || path == "Cargo.lock" {
        return Some(new_changed_blocked_entry(
            path,
            "workspace",
            ".",
            "Cargo.toml",
            "workspace_manifest_change_not_hotloadable",
        ));
    }
    if path.starts_with("abi/") {
        return Some(new_changed_blocked_entry(
            path,
            "abi",
            "abi",
            "abi/Cargo.toml",
            "abi_change_not_hotloadable",
        ));
    }
    if path.starts_with("kernel/") {
        return Some(new_changed_blocked_entry(
            path,
            "kagiroi_kernel",
            "kernel",
            "kernel/Cargo.toml",
            "kernel_change_not_hotloadable",
        ));
    }
    if path.starts_with("boot/") {
        return Some(new_changed_blocked_entry(
            path,
            "boot",
            "boot",
            "boot/Cargo.toml",
            "boot_image_change_not_hotloadable",
        ));
    }
    if path.starts_with("xtask/") {
        return Some(new_changed_blocked_entry(
            path,
            "xtask",
            "xtask",
            "xtask/Cargo.toml",
            "host_tool_change_not_hotloadable",
        ));
    }
    None
}

fn detect_changed_selection_from_paths_with_registry<I, S>(
    paths: I,
    registry: &DevHotloadServiceRegistry,
) -> DevHotloadChangedSelection
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut services = BTreeSet::new();
    let mut blocked = Vec::new();
    for path in paths {
        let path = path.as_ref();
        if let Some(entry) = not_hotloadable_workspace_boundary(path) {
            blocked.push(entry);
            continue;
        }
        for entry in &registry.services {
            let matches_source = entry
                .source_roots
                .iter()
                .any(|root| path_matches_registry_root(path, root));
            let matches_dependency = entry
                .dependency_roots
                .iter()
                .any(|root| path_matches_registry_root(path, root));
            if !matches_source && !matches_dependency {
                continue;
            }
            if entry.hotloadable {
                if let Some(service) = entry
                    .service_name
                    .as_deref()
                    .and_then(DevHotloadService::from_name)
                {
                    services.insert(service);
                }
            } else {
                blocked.push(DevHotloadChangedBlockedEntry {
                    path: path.to_string(),
                    package_name: entry.package_name.clone(),
                    service_name: entry.service_name.clone(),
                    package_root: entry.package_root.clone(),
                    manifest_path: entry.manifest_path.clone(),
                    blocking_reason: entry.blocking_reason.clone(),
                });
            }
        }
    }
    blocked.sort_by(|lhs, rhs| {
        lhs.path
            .cmp(&rhs.path)
            .then(lhs.package_name.cmp(&rhs.package_name))
            .then(lhs.package_root.cmp(&rhs.package_root))
    });
    blocked.dedup();
    DevHotloadChangedSelection {
        services: services.into_iter().collect(),
        blocked,
    }
}

fn static_fallback_registry() -> DevHotloadServiceRegistry {
    let services = [
        (
            "displayos",
            "displayos",
            "libraryOS/displayos",
            vec![
                "abi",
                "libraryOS/common",
                "libraryOS/displayos",
                "libraryOS/ioos",
                "libraryOS/kagiroi_compat_rt",
                "libraryOS/kagiroi_rt",
                "libraryOS/linux_compat",
                "libraryOS/memoryos",
                "libraryOS/orchestratoros",
            ],
        ),
        (
            "orchestratoros",
            "orchestratoros",
            "libraryOS/orchestratoros",
            vec![
                "abi",
                "libraryOS/common",
                "libraryOS/ioos",
                "libraryOS/kagiroi_compat_rt",
                "libraryOS/kagiroi_rt",
                "libraryOS/linux_compat",
                "libraryOS/memoryos",
                "libraryOS/orchestratoros",
            ],
        ),
        (
            "hello_world",
            "hello_world",
            "apps/hello_world",
            vec![
                "abi",
                "apps/hello_world",
                "libraryOS/common",
                "libraryOS/ioos",
                "libraryOS/kagiroi_rt",
                "libraryOS/linux_compat",
            ],
        ),
    ]
    .into_iter()
    .map(
        |(package_name, service_name, package_root, dependency_roots)| {
            DevHotloadServiceRegistryEntry {
                package_name: package_name.to_string(),
                service_name: Some(service_name.to_string()),
                service_id: Some(format!(
                    "sha256:{}",
                    service_id_hex_for_service_name(service_name)
                )),
                service_id_source: format!("sha256(\"kagiroi.hotload.service:{service_name}\")"),
                status: "hotloadable".to_string(),
                hotloadable: true,
                blocking_reason: "not_applicable".to_string(),
                manifest_path: format!("{package_root}/Cargo.toml"),
                manifest_digest: "sha256:static-fallback".to_string(),
                package_root: package_root.to_string(),
                source_roots: vec![package_root.to_string()],
                dependency_roots: dependency_roots
                    .into_iter()
                    .map(ToOwned::to_owned)
                    .collect(),
                metadata_digest: "sha256:static-fallback".to_string(),
                apply_mode: "guest_receipt_bound_speed_path".to_string(),
                health_contract: "guest_owned_apply_receipt_v1".to_string(),
                guest_receipt_kind: "guest_owned_apply_receipt_v1".to_string(),
                rollback_anchor: "baseline_or_service_pre_state_digest".to_string(),
                rollback_posture: "service_local_restore_or_baseline_revert".to_string(),
                hotload_safety_class: "guest_receipt_bound_dev_speed_path".to_string(),
                release_proof: false,
            }
        },
    )
    .collect::<Vec<_>>();
    let service_ids = service_ids_from_registry_entries(&services);
    DevHotloadServiceRegistry {
        schema: "kagiroi.dev-hotload.service_registry.v1".to_string(),
        version: 1,
        identity_version: 2,
        discovery_source: "static compatibility fallback".to_string(),
        workspace_root: ".".to_string(),
        registry_digest: "sha256:static-fallback".to_string(),
        service_ids,
        release_proof: false,
        services,
    }
}

fn manifest_registry_summary(
    registry: &DevHotloadServiceRegistry,
    artifacts: &[DevHotloadServiceArtifact],
) -> serde_json::Value {
    let services = artifacts
        .iter()
        .map(|artifact| {
            if let Some(entry) = registry_entry_for_service(registry, &artifact.service) {
                serde_json::json!({
                    "service": artifact.service.as_str(),
                    "service_id": entry.service_id,
                    "service_id_source": entry.service_id_source,
                    "package_name": entry.package_name,
                    "manifest_path": entry.manifest_path,
                    "manifest_digest": entry.manifest_digest,
                    "package_root": entry.package_root,
                    "metadata_digest": entry.metadata_digest,
                    "apply_mode": entry.apply_mode,
                    "health_contract": entry.health_contract,
                    "guest_receipt_kind": entry.guest_receipt_kind,
                    "rollback_anchor": entry.rollback_anchor,
                    "rollback_posture": entry.rollback_posture,
                    "hotload_safety_class": entry.hotload_safety_class,
                    "release_proof": false,
                })
            } else {
                serde_json::json!({
                    "service": artifact.service.as_str(),
                    "blocking_reason": "registry_entry_missing",
                    "release_proof": false,
                })
            }
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "schema": registry.schema,
        "identity_version": registry.identity_version,
        "digest": registry.registry_digest,
        "discovery_source": registry.discovery_source,
        "workspace_root": registry.workspace_root,
        "service_ids": registry.service_ids,
        "release_proof": false,
        "services": services,
    })
}

fn service_registry_manifest_entry(
    registry: &DevHotloadServiceRegistry,
    service: &DevHotloadService,
) -> serde_json::Value {
    registry_entry_for_service(registry, service)
        .map(|entry| {
            serde_json::json!({
                "package_name": entry.package_name,
                "service_id": entry.service_id,
                "service_id_source": entry.service_id_source,
                "manifest_path": entry.manifest_path,
                "manifest_digest": entry.manifest_digest,
                "package_root": entry.package_root,
                "metadata_digest": entry.metadata_digest,
                "apply_mode": entry.apply_mode,
                "health_contract": entry.health_contract,
                "guest_receipt_kind": entry.guest_receipt_kind,
                "rollback_anchor": entry.rollback_anchor,
                "rollback_posture": entry.rollback_posture,
                "hotload_safety_class": entry.hotload_safety_class,
                "release_proof": false,
            })
        })
        .unwrap_or_else(|| {
            serde_json::json!({
                "blocking_reason": "registry_entry_missing",
                "release_proof": false,
            })
        })
}

fn service_sort_key(service: &DevHotloadService) -> u8 {
    match service {
        DevHotloadService::Displayos => 0,
        DevHotloadService::Orchestratoros => 1,
        DevHotloadService::HelloWorld => 2,
    }
}

fn dedupe_services(mut services: Vec<DevHotloadService>) -> Vec<DevHotloadService> {
    services.sort_by_key(service_sort_key);
    services.dedup();
    services
}

fn resolve_build_services(
    explicit: Vec<DevHotloadService>,
    changed: bool,
) -> Result<Vec<DevHotloadService>> {
    let mut services = explicit;
    if changed {
        services.extend(detect_changed_services()?);
    }
    let services = dedupe_services(services);
    if services.is_empty() {
        bail!(
            "dev-hotload build requires --service <svc> or --changed with service-affecting changes"
        );
    }
    Ok(services)
}

fn detect_changed_services() -> Result<Vec<DevHotloadService>> {
    let registry = discover_dev_hotload_registry()?;
    let output = Command::new("git")
        .args(["status", "--short", "--untracked-files=all"])
        .output()
        .context("git status for dev-hotload changed-service detector failed")?;
    if !output.status.success() {
        bail!("git status failed for dev-hotload changed-service detector");
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let selection = detect_changed_selection_from_paths_with_registry(
        text.lines().filter_map(status_path),
        &registry,
    );
    if !selection.blocked.is_empty() {
        let blocked = serde_json::json!({
            "schema": "kagiroi.dev-hotload.changed_selection_blocked.v1",
            "status": "blocked",
            "blocked": true,
            "blocking_reason": "changed_path_matches_not_hotloadable_registry_entry",
            "release_proof": false,
            "matches": selection.blocked,
        });
        bail!(
            "dev-hotload changed selection blocked: {}",
            serde_json::to_string(&blocked)?
        );
    }
    Ok(selection.services)
}

fn status_path(line: &str) -> Option<String> {
    let path = line.get(3..)?.trim();
    if let Some((_, rhs)) = path.split_once(" -> ") {
        Some(rhs.trim().to_string())
    } else if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

#[cfg(test)]
pub fn detect_changed_selection_from_paths<I, S>(paths: I) -> DevHotloadChangedSelection
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let paths = paths
        .into_iter()
        .map(|path| path.as_ref().to_string())
        .collect::<Vec<_>>();
    let registry = discover_dev_hotload_registry().unwrap_or_else(|_| static_fallback_registry());
    detect_changed_selection_from_paths_with_registry(paths, &registry)
}

pub fn hotload_dir(arch: TargetArch, release: bool) -> PathBuf {
    let profile = cargo_profile_dir(release);
    out_paths::resolve_out_dir()
        .join("hotload")
        .join(arch.user_target())
        .join(profile)
}

pub fn capsule_path(arch: TargetArch, release: bool) -> PathBuf {
    hotload_dir(arch, release).join("services.capsule")
}

pub fn manifest_path(arch: TargetArch, release: bool) -> PathBuf {
    hotload_dir(arch, release).join("services.manifest.json")
}

fn service_elf_path(arch: TargetArch, release: bool, service: &DevHotloadService) -> PathBuf {
    out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join(cargo_profile_dir(release))
        .join(service.program())
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn sha256_array(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn file_state(path: &Path) -> serde_json::Value {
    match fs::metadata(path) {
        Ok(meta) => {
            let modified_unix_nanos = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|dur| dur.as_nanos().to_string());
            serde_json::json!({
                "path": path.display().to_string(),
                "bytes": meta.len(),
                "modified_unix_nanos": modified_unix_nanos,
            })
        }
        Err(_) => serde_json::json!({
            "path": path.display().to_string(),
            "missing": true,
        }),
    }
}

fn ensure_supported(arch: TargetArch, _service: &DevHotloadService) -> Result<()> {
    if !matches!(arch, TargetArch::Aarch64) {
        bail!("dev hotload V1 は aarch64 のみ対応です (arch={arch:?})");
    }
    Ok(())
}

pub async fn build_dev_hotload_capsule_async(
    arch: TargetArch,
    release: bool,
    service: DevHotloadService,
) -> Result<DevHotloadRunConfig> {
    build_dev_hotload_capsule_with_service_builder_async(
        arch,
        release,
        service,
        |program, arch, release| {
            Box::pin(crate::cmd::build::build_user_program_async(
                program, arch, release,
            ))
        },
    )
    .await
}

pub async fn build_dev_hotload_capsules_async(
    arch: TargetArch,
    release: bool,
    services: Vec<DevHotloadService>,
) -> Result<DevHotloadRunConfig> {
    let services = dedupe_services(services);
    if services.len() == 1 {
        return build_dev_hotload_capsule_async(arch, release, services[0].clone()).await;
    }
    ensure_supported(arch, &services[0])?;
    let mut artifacts = Vec::with_capacity(services.len());
    for service in services {
        crate::cmd::build::build_user_program_async(service.program(), arch, release).await?;
        let elf_path = service_elf_path(arch, release, &service);
        let (elf, elf_path) =
            read_multi_service_hotload_payload(arch, release, &service, &elf_path)?;
        artifacts.push(DevHotloadServiceArtifact {
            service,
            elf,
            elf_path,
        });
    }
    write_capsule_from_service_artifacts_to_dir(arch, artifacts, &hotload_dir(arch, release))
}

fn read_multi_service_hotload_payload(
    arch: TargetArch,
    release: bool,
    service: &DevHotloadService,
    elf_path: &Path,
) -> Result<(Vec<u8>, PathBuf)> {
    prepare_inline_elf_payload(arch, release, service.program(), elf_path)
}

pub(super) fn prepare_inline_elf_payload(
    arch: TargetArch,
    release: bool,
    program: &str,
    elf_path: &Path,
) -> Result<(Vec<u8>, PathBuf)> {
    let original = fs::read(elf_path)
        .with_context(|| format!("hotload ELF 読み込みに失敗: {}", elf_path.display()))?;
    if !hotload_elf_strip_candidate(&original) {
        return Ok((original, elf_path.to_path_buf()));
    }
    let Some(strip) = find_llvm_strip() else {
        return Ok((original, elf_path.to_path_buf()));
    };
    let stripped_dir = hotload_dir(arch, release).join("stripped");
    fs::create_dir_all(&stripped_dir).with_context(|| {
        format!(
            "hotload stripped ELF directory 作成に失敗: {}",
            stripped_dir.display()
        )
    })?;
    let stripped_path = stripped_dir.join(program);
    for strip_flag in ["--strip-all", "--strip-debug"] {
        let status = Command::new(strip.as_os_str())
            .arg(strip_flag)
            .arg("-o")
            .arg(&stripped_path)
            .arg(elf_path)
            .status();
        if !matches!(status, Ok(status) if status.success()) {
            continue;
        }
        let stripped = fs::read(&stripped_path).with_context(|| {
            format!(
                "stripped hotload ELF 読み込みに失敗: {}",
                stripped_path.display()
            )
        })?;
        if stripped.get(0..4) == Some(b"\x7fELF") && stripped.len() < original.len() {
            return Ok((stripped, stripped_path));
        }
    }
    Ok((original, elf_path.to_path_buf()))
}

fn hotload_elf_strip_candidate(bytes: &[u8]) -> bool {
    bytes.get(0..4) == Some(b"\x7fELF") && matches!(bytes.get(4).copied(), Some(1 | 2))
}

fn find_llvm_strip() -> Option<PathBuf> {
    let candidates = [
        "llvm-strip",
        "/opt/homebrew/opt/llvm/bin/llvm-strip",
        "/usr/local/opt/llvm/bin/llvm-strip",
    ];
    for candidate in candidates {
        let status = Command::new(candidate).arg("--version").output();
        if status.ok().is_some_and(|output| output.status.success()) {
            return Some(PathBuf::from(candidate));
        }
    }
    None
}

struct DevHotloadServiceArtifact {
    service: DevHotloadService,
    elf: Vec<u8>,
    elf_path: PathBuf,
}

pub(crate) async fn build_dev_hotload_capsule_with_service_builder_async<F, Fut>(
    arch: TargetArch,
    release: bool,
    service: DevHotloadService,
    build_service_elf: F,
) -> Result<DevHotloadRunConfig>
where
    F: FnOnce(&'static str, TargetArch, bool) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    ensure_supported(arch, &service)?;
    let elf_path = service_elf_path(arch, release, &service);
    let out_dir = hotload_dir(arch, release);
    build_dev_hotload_capsule_with_paths_and_service_builder_async(
        arch,
        release,
        service,
        elf_path,
        out_dir,
        build_service_elf,
    )
    .await
}

async fn build_dev_hotload_capsule_with_paths_and_service_builder_async<F, Fut>(
    arch: TargetArch,
    release: bool,
    service: DevHotloadService,
    elf_path: PathBuf,
    hotload_out_dir: PathBuf,
    build_service_elf: F,
) -> Result<DevHotloadRunConfig>
where
    F: FnOnce(&'static str, TargetArch, bool) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    ensure_supported(arch, &service)?;
    build_service_elf(service.program(), arch, release).await?;
    let (elf, elf_path) =
        prepare_inline_elf_payload(arch, release, service.program(), elf_path.as_path())?;
    write_capsule_from_elf_bytes_to_dir(arch, service, &elf, &elf_path, &hotload_out_dir)
}

pub fn write_dev_hotload_capsule_from_current_artifact(
    arch: TargetArch,
    release: bool,
    service: DevHotloadService,
) -> Result<DevHotloadRunConfig> {
    ensure_supported(arch, &service)?;
    let elf_path = service_elf_path(arch, release, &service);
    let elf = fs::read(&elf_path)
        .with_context(|| format!("hotload ELF 読み込みに失敗: {}", elf_path.display()))?;
    write_capsule_from_elf_bytes(arch, release, service, &elf, &elf_path)
}

fn write_capsule_from_elf_bytes(
    arch: TargetArch,
    release: bool,
    service: DevHotloadService,
    elf: &[u8],
    elf_path: &Path,
) -> Result<DevHotloadRunConfig> {
    let out_dir = hotload_dir(arch, release);
    write_capsule_from_elf_bytes_to_dir(arch, service, elf, elf_path, &out_dir)
}

fn write_capsule_from_elf_bytes_to_dir(
    arch: TargetArch,
    service: DevHotloadService,
    elf: &[u8],
    elf_path: &Path,
    out_dir: &Path,
) -> Result<DevHotloadRunConfig> {
    if elf.get(0..4) != Some(b"\x7fELF") {
        bail!("hotload source is not ELF: {}", elf_path.display());
    }
    let elf_sha = sha256_array(elf);
    let elf_offset = DEV_HOTLOAD_HEADER_LEN as u64 + DEV_HOTLOAD_ENTRY_LEN as u64;
    let capsule_len = elf_offset
        .checked_add(elf.len() as u64)
        .context("hotload capsule length overflow")?;
    let header = DevHotloadHeaderV1 {
        magic: DEV_HOTLOAD_MAGIC,
        version: DEV_HOTLOAD_VERSION_V1,
        header_len: DEV_HOTLOAD_HEADER_LEN,
        flags: DEV_HOTLOAD_FLAG_STRICT,
        arch: DEV_HOTLOAD_ARCH_AARCH64,
        entry_count: 1,
        capsule_len,
        entries_offset: DEV_HOTLOAD_HEADER_LEN as u64,
        entries_len: DEV_HOTLOAD_ENTRY_LEN as u64,
        ..DevHotloadHeaderV1::default()
    };
    let entry = DevHotloadEntryV1 {
        service: service.abi_service(),
        image_kind: DEV_HOTLOAD_IMAGE_KIND_ELF,
        offset: elf_offset,
        bytes: elf.len() as u64,
        sha256: elf_sha,
        ..DevHotloadEntryV1::default()
    };
    let mut capsule = vec![0u8; elf_offset as usize];
    write_dev_hotload_header(&header, &mut capsule[..DEV_HOTLOAD_HEADER_LEN as usize])
        .map_err(|err| anyhow::anyhow!("hotload header write failed: {}", err.as_str()))?;
    write_dev_hotload_entry(
        &entry,
        &mut capsule[DEV_HOTLOAD_HEADER_LEN as usize..elf_offset as usize],
    )
    .map_err(|err| anyhow::anyhow!("hotload entry write failed: {}", err.as_str()))?;
    capsule.extend_from_slice(elf);
    parse_dev_hotload_capsule(
        &capsule,
        DEV_HOTLOAD_ARCH_AARCH64,
        service.abi_service(),
        Some(&elf_sha),
    )
    .map_err(|err| anyhow::anyhow!("hotload capsule self-parse failed: {}", err.as_str()))?;

    fs::create_dir_all(out_dir)
        .with_context(|| format!("hotload 出力ディレクトリ作成に失敗: {}", out_dir.display()))?;
    let capsule_path = out_dir.join("services.capsule");
    let manifest_path = out_dir.join("services.manifest.json");
    fs::write(&capsule_path, &capsule)
        .with_context(|| format!("hotload capsule 書き込みに失敗: {}", capsule_path.display()))?;

    let capsule_sha = sha256_hex(&capsule);
    let elf_sha_hex = hex::encode(elf_sha);
    let manifest = serde_json::json!({
        "schema": "kagiroi.dev-hotload.manifest.v1",
        "version": 1,
        "dev_only": true,
        "release_proof": false,
        "acceptance_caveat": "dev hotload evidence is not B7 or release acceptance proof",
        "arch": arch.user_target(),
        "service": service.as_str(),
        "physical_address": format!("0x{:08x}", DEV_HOTLOAD_AARCH64_PHYS_BASE),
        "framebuffer": build_framebuffer(),
        "capsule": {
            "path": capsule_path.display().to_string(),
            "bytes": capsule.len() as u64,
            "sha256": capsule_sha,
        },
        "entries": [
            {
                "service": service.as_str(),
                "format": "elf",
                "offset": elf_offset,
                "bytes": elf.len() as u64,
                "sha256": elf_sha_hex,
                "source": file_state(elf_path),
            }
        ],
    });
    fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?).with_context(|| {
        format!(
            "hotload manifest 書き込みに失敗: {}",
            manifest_path.display()
        )
    })?;

    Ok(DevHotloadRunConfig {
        service: service.as_str().to_string(),
        arch: arch.user_target().to_string(),
        physical_address: DEV_HOTLOAD_AARCH64_PHYS_BASE,
        capsule_path,
        manifest_path,
        capsule_sha256: manifest["capsule"]["sha256"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        elf_sha256: manifest["entries"][0]["sha256"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        elf_offset,
        elf_bytes: elf.len() as u64,
    })
}

fn write_capsule_from_service_artifacts_to_dir(
    arch: TargetArch,
    artifacts: Vec<DevHotloadServiceArtifact>,
    out_dir: &Path,
) -> Result<DevHotloadRunConfig> {
    if artifacts.is_empty() {
        bail!("hotload V2 requires at least one service artifact");
    }
    for artifact in &artifacts {
        if artifact.elf.get(0..4) != Some(b"\x7fELF") {
            bail!("hotload source is not ELF: {}", artifact.elf_path.display());
        }
    }
    let entries_len = DEV_HOTLOAD_ENTRY_V2_LEN as u64 * artifacts.len() as u64;
    let registry = discover_dev_hotload_registry().unwrap_or_else(|_| static_fallback_registry());
    let build_profile = out_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("unknown");
    let mut manifest_len = 0u64;
    let (entries, manifest, manifest_bytes, capsule_len) = loop {
        let mut next_offset = DEV_HOTLOAD_HEADER_V2_LEN as u64 + entries_len + manifest_len;
        let mut entries = Vec::with_capacity(artifacts.len());
        for artifact in &artifacts {
            let entry = DevHotloadEntryV2 {
                service_id: artifact.service.service_id(),
                image_kind: DEV_HOTLOAD_IMAGE_KIND_ELF,
                offset: next_offset,
                bytes: artifact.elf.len() as u64,
                elf_sha256: sha256_array(&artifact.elf),
                ..DevHotloadEntryV2::default()
            };
            next_offset = next_offset
                .checked_add(artifact.elf.len() as u64)
                .context("hotload capsule length overflow")?;
            entries.push(entry);
        }
        let capsule_len = next_offset;
        let dependency_hash =
            dependency_hash_for_service_artifacts_v2(arch, build_profile, &artifacts, &entries);
        let manifest = build_v2_embedded_manifest(
            arch,
            build_profile,
            &registry,
            &artifacts,
            &entries,
            &dependency_hash,
            capsule_len,
        );
        let manifest_bytes = serde_json::to_vec(&manifest)?;
        let next_manifest_len = manifest_bytes.len() as u64;
        if next_manifest_len == manifest_len {
            break (entries, manifest, manifest_bytes, capsule_len);
        }
        manifest_len = next_manifest_len;
    };
    let manifest_sha = sha256_array(&manifest_bytes);
    let header = DevHotloadHeaderV2 {
        magic: DEV_HOTLOAD_MAGIC,
        version: DEV_HOTLOAD_VERSION_V2,
        header_len: DEV_HOTLOAD_HEADER_V2_LEN,
        flags: DEV_HOTLOAD_FLAG_STRICT,
        arch: DEV_HOTLOAD_ARCH_AARCH64,
        entry_count: entries.len() as u16,
        capsule_len,
        entries_offset: DEV_HOTLOAD_HEADER_V2_LEN as u64,
        entries_len,
        manifest_offset: DEV_HOTLOAD_HEADER_V2_LEN as u64 + entries_len,
        manifest_len: manifest_bytes.len() as u64,
        manifest_sha256: manifest_sha,
        ..DevHotloadHeaderV2::default()
    };
    let mut capsule = vec![0u8; (DEV_HOTLOAD_HEADER_V2_LEN as u64 + entries_len) as usize];
    write_dev_hotload_header_v2(&header, &mut capsule[..DEV_HOTLOAD_HEADER_V2_LEN as usize])
        .map_err(|err| anyhow::anyhow!("hotload header write failed: {}", err.as_str()))?;
    for (idx, entry) in entries.iter().enumerate() {
        let start = DEV_HOTLOAD_HEADER_V2_LEN as usize + idx * DEV_HOTLOAD_ENTRY_V2_LEN as usize;
        let end = start + DEV_HOTLOAD_ENTRY_V2_LEN as usize;
        write_dev_hotload_entry_v2(entry, &mut capsule[start..end])
            .map_err(|err| anyhow::anyhow!("hotload entry write failed: {}", err.as_str()))?;
    }
    capsule.extend_from_slice(&manifest_bytes);
    for artifact in &artifacts {
        capsule.extend_from_slice(&artifact.elf);
    }
    let expected_service_ids = artifacts
        .iter()
        .map(|artifact| artifact.service.service_id())
        .collect::<Vec<_>>();
    parse_dev_hotload_capsule_v2(
        &capsule,
        DEV_HOTLOAD_ARCH_AARCH64,
        &expected_service_ids,
        Some(&manifest_sha),
    )
    .map_err(|err| anyhow::anyhow!("hotload V2 capsule self-parse failed: {}", err.as_str()))?;

    fs::create_dir_all(out_dir)
        .with_context(|| format!("hotload 出力ディレクトリ作成に失敗: {}", out_dir.display()))?;
    let capsule_path = out_dir.join("services.capsule");
    let manifest_path = out_dir.join("services.manifest.json");
    fs::write(&capsule_path, &capsule)
        .with_context(|| format!("hotload capsule 書き込みに失敗: {}", capsule_path.display()))?;

    let capsule_sha = sha256_hex(&capsule);
    let mut sidecar_manifest = manifest;
    sidecar_manifest["capsule"]["path"] =
        serde_json::Value::String(capsule_path.display().to_string());
    sidecar_manifest["capsule"]["sha256"] = serde_json::Value::String(capsule_sha.clone());
    sidecar_manifest["embedded_manifest_sha256"] =
        serde_json::Value::String(format!("sha256:{}", hex::encode(manifest_sha)));
    sidecar_manifest["framebuffer"] = build_framebuffer();
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&sidecar_manifest)?,
    )
    .with_context(|| {
        format!(
            "hotload manifest 書き込みに失敗: {}",
            manifest_path.display()
        )
    })?;

    Ok(DevHotloadRunConfig {
        service: sidecar_manifest["service_name"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        arch: arch.user_target().to_string(),
        physical_address: DEV_HOTLOAD_AARCH64_PHYS_BASE,
        capsule_path,
        manifest_path,
        capsule_sha256: capsule_sha,
        elf_sha256: sidecar_manifest["dependency_hash"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        elf_offset: entries
            .first()
            .map(|entry| entry.offset)
            .unwrap_or_default(),
        elf_bytes: artifacts
            .iter()
            .map(|artifact| artifact.elf.len() as u64)
            .sum(),
    })
}

fn current_git_sha() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn current_git_dirty_state() -> Option<String> {
    let output = Command::new("git")
        .args(["status", "--short"])
        .output()
        .ok()?;
    output.status.success().then(|| {
        if output.stdout.is_empty() {
            "clean".to_string()
        } else {
            "dirty".to_string()
        }
    })
}

/// The framebuffer size this process builds services for. OrchestratorOS
/// takes it at compile time, and a hotloaded service is left out of the
/// image's build signature, so the capsule's manifest records the size and
/// `capsule_freshness_report` compares it with the size of the run.
fn build_framebuffer() -> serde_json::Value {
    let environment = crate::env::image_build_profile::ImageBuildEnvironment::capture();
    let profile = crate::env::image_build_profile::resolve_framebuffer_profile(
        environment.framebuffer_width.as_deref(),
        environment.framebuffer_height.as_deref(),
        None,
    );
    serde_json::json!({"width": profile.width, "height": profile.height})
}

/// `None` when the capsule was built for the framebuffer of this run.
fn framebuffer_mismatch(
    manifest: &serde_json::Value,
    current: &serde_json::Value,
) -> Option<String> {
    let recorded = manifest.get("framebuffer");
    let text = |value: Option<&serde_json::Value>| {
        value
            .and_then(|v| v["width"].as_str().zip(v["height"].as_str()))
            .map_or_else(|| "unrecorded".to_string(), |(w, h)| format!("{w}x{h}"))
    };
    (recorded != Some(current)).then(|| {
        format!(
            "hotload capsule framebuffer size mismatch: capsule={} run={}",
            text(recorded),
            text(Some(current))
        )
    })
}

pub fn capsule_freshness_report(
    arch: TargetArch,
    release: bool,
    service: DevHotloadService,
) -> Result<DevHotloadFreshness> {
    ensure_supported(arch, &service)?;
    let elf_path = service_elf_path(arch, release, &service);
    let capsule_path = capsule_path(arch, release);
    let manifest_path = manifest_path(arch, release);
    capsule_freshness_report_for_paths(arch, service, &elf_path, &capsule_path, &manifest_path)
}

fn capsule_freshness_report_for_paths(
    arch: TargetArch,
    service: DevHotloadService,
    elf_path: &Path,
    capsule_path: &Path,
    manifest_path: &Path,
) -> Result<DevHotloadFreshness> {
    ensure_supported(arch, &service)?;
    let mut reasons = Vec::new();
    let elf = match fs::read(elf_path) {
        Ok(bytes) => Some(bytes),
        Err(_) => {
            reasons.push(format!(
                "{} ELF 不足: {}",
                service.as_str(),
                elf_path.display()
            ));
            None
        }
    };
    let capsule = match fs::read(capsule_path) {
        Ok(bytes) => Some(bytes),
        Err(_) => {
            reasons.push(format!("hotload capsule 不足: {}", capsule_path.display()));
            None
        }
    };
    let manifest = match fs::read_to_string(manifest_path) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(manifest) => Some(manifest),
            Err(_) => {
                reasons.push(format!(
                    "hotload manifest invalid: {}",
                    manifest_path.display()
                ));
                None
            }
        },
        Err(_) => {
            reasons.push(format!(
                "hotload manifest 不足: {}",
                manifest_path.display()
            ));
            None
        }
    };
    if let (Some(elf), Some(capsule)) = (elf.as_ref(), capsule.as_ref()) {
        let elf_sha = sha256_array(elf);
        match parse_dev_hotload_capsule(
            capsule,
            DEV_HOTLOAD_ARCH_AARCH64,
            service.abi_service(),
            Some(&elf_sha),
        ) {
            Ok(parsed) => {
                if parsed.entry.bytes != elf.len() as u64 {
                    reasons.push(format!(
                        "hotload capsule ELF size stale: capsule={} current={}",
                        parsed.entry.bytes,
                        elf.len()
                    ));
                }
            }
            Err(err) => reasons.push(format!("hotload capsule invalid: {}", err.as_str())),
        }
        if let Some(manifest) = manifest.as_ref() {
            let expected_capsule_sha = sha256_hex(capsule);
            let expected_elf_sha = hex::encode(elf_sha);
            let expected_physical_address = format!("0x{:08x}", DEV_HOTLOAD_AARCH64_PHYS_BASE);
            let manifest_physical_address = manifest
                .get("physical_address")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let capsule_sha = manifest
                .pointer("/capsule/sha256")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let entry = manifest_entry_for_service(manifest, &service);
            let entry_sha = entry
                .and_then(|entry| entry.get("sha256"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let entry_offset = entry
                .and_then(|entry| entry.get("offset"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let entry_bytes = entry
                .and_then(|entry| entry.get("bytes"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            if capsule_sha != expected_capsule_sha {
                reasons.push("hotload manifest capsule sha256 stale".to_string());
            }
            if let Some(reason) = framebuffer_mismatch(manifest, &build_framebuffer()) {
                reasons.push(reason);
            }
            if manifest_physical_address != expected_physical_address {
                reasons.push(format!(
                    "hotload manifest physical address stale: manifest={} expected={}",
                    manifest_physical_address, expected_physical_address
                ));
            }
            if entry.is_none() {
                reasons.push(format!(
                    "hotload manifest service missing: {}",
                    service.as_str()
                ));
            }
            if entry_sha != expected_elf_sha {
                reasons.push(format!(
                    "hotload manifest {} sha256 stale",
                    service.as_str()
                ));
            }
            if entry_offset != DEV_HOTLOAD_HEADER_LEN as u64 + DEV_HOTLOAD_ENTRY_LEN as u64 {
                reasons.push(format!(
                    "hotload manifest {} offset mismatch",
                    service.as_str()
                ));
            }
            if entry_bytes != elf.len() as u64 {
                reasons.push(format!("hotload manifest {} bytes stale", service.as_str()));
            }
            let manifest_service = entry
                .and_then(|entry| entry.get("service"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if manifest_service != service.as_str() {
                reasons.push(format!(
                    "hotload manifest service mismatch: manifest={} expected={}",
                    manifest_service,
                    service.as_str()
                ));
            }
        }
    }
    Ok(DevHotloadFreshness {
        fresh: reasons.is_empty(),
        reasons,
    })
}

fn dependency_hash_for_service_artifacts_v2(
    arch: TargetArch,
    build_profile: &str,
    artifacts: &[DevHotloadServiceArtifact],
    entries: &[DevHotloadEntryV2],
) -> String {
    let mut stamp = String::from("kagiroi.dev-hotload.dependency.v2\n");
    stamp.push_str(&format!("arch={}\n", arch.user_target()));
    stamp.push_str(&format!("build_profile={build_profile}\n"));
    for (artifact, entry) in artifacts.iter().zip(entries.iter()) {
        stamp.push_str(&format!("service={}\n", artifact.service.as_str()));
        stamp.push_str(&format!("service_id={}\n", hex::encode(entry.service_id)));
        stamp.push_str(&format!("elf_path={}\n", artifact.elf_path.display()));
        stamp.push_str(&format!("elf_bytes={}\n", entry.bytes));
        stamp.push_str(&format!("elf_sha256={}\n", hex::encode(entry.elf_sha256)));
    }

    let mut manifests = BTreeSet::new();
    manifests.insert("Cargo.toml");
    manifests.insert("Cargo.lock");
    for artifact in artifacts {
        for path in dependency_manifest_paths_for_service(&artifact.service) {
            manifests.insert(*path);
        }
    }
    for path in manifests {
        stamp.push_str(&format!("dep_manifest={path}\n"));
        match fs::read(path) {
            Ok(bytes) => stamp.push_str(&format!("dep_sha256={}\n", sha256_hex(&bytes))),
            Err(_) => stamp.push_str("dep_sha256=missing\n"),
        }
    }

    sha256_hex(stamp.as_bytes())
}

fn dependency_manifest_paths_for_service(service: &DevHotloadService) -> &'static [&'static str] {
    match service {
        DevHotloadService::Displayos => &[
            "abi/Cargo.toml",
            "libraryOS/common/Cargo.toml",
            "libraryOS/displayos/Cargo.toml",
            "libraryOS/ioos/Cargo.toml",
            "libraryOS/kagiroi_compat_rt/Cargo.toml",
            "libraryOS/kagiroi_rt/Cargo.toml",
            "libraryOS/linux_compat/Cargo.toml",
            "libraryOS/memoryos/Cargo.toml",
            "libraryOS/orchestratoros/Cargo.toml",
        ],
        DevHotloadService::Orchestratoros => &[
            "abi/Cargo.toml",
            "libraryOS/common/Cargo.toml",
            "libraryOS/ioos/Cargo.toml",
            "libraryOS/kagiroi_compat_rt/Cargo.toml",
            "libraryOS/kagiroi_rt/Cargo.toml",
            "libraryOS/linux_compat/Cargo.toml",
            "libraryOS/memoryos/Cargo.toml",
            "libraryOS/orchestratoros/Cargo.toml",
        ],
        DevHotloadService::HelloWorld => &[
            "abi/Cargo.toml",
            "apps/hello_world/Cargo.toml",
            "libraryOS/common/Cargo.toml",
            "libraryOS/kagiroi_rt/Cargo.toml",
            "libraryOS/linux_compat/Cargo.toml",
        ],
    }
}

fn manifest_entry_for_service<'a>(
    manifest: &'a serde_json::Value,
    service: &DevHotloadService,
) -> Option<&'a serde_json::Value> {
    manifest
        .get("entries")
        .and_then(|entries| entries.as_array())
        .and_then(|entries| {
            entries.iter().find(|entry| {
                entry
                    .get("service")
                    .and_then(|value| value.as_str())
                    .is_some_and(|value| value == service.as_str())
            })
        })
}

fn build_v2_embedded_manifest(
    arch: TargetArch,
    build_profile: &str,
    registry: &DevHotloadServiceRegistry,
    artifacts: &[DevHotloadServiceArtifact],
    entries: &[DevHotloadEntryV2],
    dependency_hash: &str,
    capsule_len: u64,
) -> serde_json::Value {
    let services = artifacts
        .iter()
        .map(|artifact| artifact.service.as_str().to_string())
        .collect::<Vec<_>>();
    let service_name = services.join(",");
    let service_ids = artifacts
        .iter()
        .map(|artifact| {
            format!(
                "sha256:{}",
                service_id_hex_for_service_name(artifact.service.as_str())
            )
        })
        .collect::<Vec<_>>();
    let manifest_entries = artifacts
        .iter()
        .zip(entries.iter())
        .map(|(artifact, entry)| {
            serde_json::json!({
                "service": artifact.service.as_str(),
                "service_id": format!("sha256:{}", hex::encode(entry.service_id)),
                "format": "elf",
                "image_kind": "elf",
                "offset": entry.offset,
                "bytes": entry.bytes,
                "sha256": hex::encode(entry.elf_sha256),
                "source": file_state(&artifact.elf_path),
                "dependency_hash": dependency_hash,
                "service_registry": service_registry_manifest_entry(registry, &artifact.service),
                "release_proof": false,
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "schema": "kagiroi.dev-hotload.manifest.v2",
        "version": 2,
        "dev_only": true,
        "host_support_only": true,
        "guest_apply_implemented": false,
        "guest_receipt_required": true,
        "release_proof": false,
        "non_acceptance_marker": "dev-hotload-v2 evidence is quarantined from release/B7 acceptance",
        "acceptance_caveat": "dev hotload evidence is not B7 or release acceptance proof",
        "blocking_posture": {
            "status": "host_support_only",
            "blocked": true,
            "blocking_reason": "guest_v2_apply_receipt_not_implemented",
        },
        "arch": arch.user_target(),
        "services": services,
        "service_ids": service_ids,
        "service_name": service_name,
        "service_registry": manifest_registry_summary(registry, artifacts),
        "build_profile": build_profile,
        "source_git_sha": current_git_sha().unwrap_or_else(|| "unknown".to_string()),
        "dirty_state": current_git_dirty_state().unwrap_or_else(|| "unknown".to_string()),
        "abi_version": DEV_HOTLOAD_VERSION_V2,
        "kernel_abi_version": DEV_HOTLOAD_VERSION_V1,
        "dependency_hash": dependency_hash,
        "physical_address": format!("0x{:08x}", DEV_HOTLOAD_AARCH64_PHYS_BASE),
        "capsule": {
            "path": "embedded-host-support-only",
            "bytes": capsule_len,
            "sha256": "sha256:available-in-sidecar-after-capsule-write",
        },
        "entries": manifest_entries,
    })
}

pub fn load_run_config(
    arch: TargetArch,
    release: bool,
    service: DevHotloadService,
) -> Result<DevHotloadRunConfig> {
    ensure_supported(arch, &service)?;
    let report = capsule_freshness_report(arch, release, service.clone())?;
    if !report.fresh {
        bail!(
            "hotload capsule freshness check failed: {}",
            report.reasons.join(" / ")
        );
    }
    let capsule_path = capsule_path(arch, release);
    let manifest_path = manifest_path(arch, release);
    let capsule = fs::read(&capsule_path)
        .with_context(|| format!("hotload capsule 読み込みに失敗: {}", capsule_path.display()))?;
    let parsed = parse_dev_hotload_capsule(
        &capsule,
        DEV_HOTLOAD_ARCH_AARCH64,
        service.abi_service(),
        None,
    )
    .map_err(|err| anyhow::anyhow!("hotload capsule parse failed: {}", err.as_str()))?;
    Ok(DevHotloadRunConfig {
        service: service.as_str().to_string(),
        arch: arch.user_target().to_string(),
        physical_address: DEV_HOTLOAD_AARCH64_PHYS_BASE,
        capsule_path,
        manifest_path,
        capsule_sha256: sha256_hex(&capsule),
        elf_sha256: hex::encode(parsed.entry.sha256),
        elf_offset: parsed.entry.offset,
        elf_bytes: parsed.entry.bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "kagiroi-dev-hotload-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn hotload_strip_candidate_requires_valid_elf_class() {
        let mut elf32 = b"\x7fELF".to_vec();
        elf32.push(1);
        let mut elf64 = b"\x7fELF".to_vec();
        elf64.push(2);
        let mut invalid_class = b"\x7fELF".to_vec();
        invalid_class.push(3);

        assert!(hotload_elf_strip_candidate(&elf32));
        assert!(hotload_elf_strip_candidate(&elf64));
        assert!(!hotload_elf_strip_candidate(&invalid_class));
        assert!(!hotload_elf_strip_candidate(b"\x7fEL"));
        assert!(!hotload_elf_strip_candidate(b"not-elf"));
    }

    #[test]
    fn writes_capsule_and_manifest_for_displayos_elf() {
        let temp = unique_temp_dir("capsule");
        let elf_path = temp.join("displayos");
        let hotload_out_dir = temp.join("out/hotload/aarch64-unknown-none/dev-fast");
        let mut elf = b"\x7fELF".to_vec();
        elf.extend_from_slice(&[1u8; 64]);
        fs::write(&elf_path, &elf).expect("write elf");

        let config = write_capsule_from_elf_bytes_to_dir(
            TargetArch::Aarch64,
            DevHotloadService::Displayos,
            &elf,
            &elf_path,
            &hotload_out_dir,
        )
        .expect("write capsule");

        assert!(config.capsule_path.exists());
        assert!(config.manifest_path.exists());
        assert_eq!(
            config.elf_offset,
            DEV_HOTLOAD_HEADER_LEN as u64 + DEV_HOTLOAD_ENTRY_LEN as u64
        );
        assert_eq!(config.elf_bytes, elf.len() as u64);

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn freshness_rejects_corrupt_capsule() {
        let temp = unique_temp_dir("corrupt");
        let elf_path = temp.join("displayos");
        let hotload_out_dir = temp.join("out/hotload/aarch64-unknown-none/dev-fast");
        let mut elf = b"\x7fELF".to_vec();
        elf.extend_from_slice(&[2u8; 64]);
        fs::write(&elf_path, &elf).expect("write elf");
        let config = write_capsule_from_elf_bytes_to_dir(
            TargetArch::Aarch64,
            DevHotloadService::Displayos,
            &elf,
            &elf_path,
            &hotload_out_dir,
        )
        .expect("write capsule");
        let cap = config.capsule_path.clone();
        let mut bytes = fs::read(&cap).expect("read capsule");
        bytes[0] = 0;
        fs::write(&cap, bytes).expect("corrupt capsule");

        let report = capsule_freshness_report_for_paths(
            TargetArch::Aarch64,
            DevHotloadService::Displayos,
            &elf_path,
            &config.capsule_path,
            &config.manifest_path,
        )
        .expect("freshness");

        assert!(!report.fresh);
        assert!(
            report
                .reasons
                .iter()
                .any(|reason| reason.contains("hotload capsule invalid"))
        );

        let _ = fs::remove_dir_all(temp);
    }

    /// OrchestratorOS compiles the framebuffer size in. A capsule built for
    /// another size than the image of the run must not be taken as fresh.
    #[test]
    fn freshness_names_a_capsule_built_for_another_framebuffer_size() {
        let size = |w: &str, h: &str| serde_json::json!({"width": w, "height": h});
        let manifest = serde_json::json!({"framebuffer": size("1280", "720")});
        assert_eq!(framebuffer_mismatch(&manifest, &size("1280", "720")), None);
        assert_eq!(
            framebuffer_mismatch(&manifest, &size("1920", "1080")).as_deref(),
            Some("hotload capsule framebuffer size mismatch: capsule=1280x720 run=1920x1080")
        );
        assert_eq!(
            framebuffer_mismatch(&serde_json::json!({}), &size("1280", "720")).as_deref(),
            Some("hotload capsule framebuffer size mismatch: capsule=unrecorded run=1280x720")
        );
        // Both writers record the size the services were compiled for.
        let temp = unique_temp_dir("framebuffer-size");
        let elf_path = temp.join("orchestratoros");
        let mut elf = b"\x7fELF".to_vec();
        elf.extend_from_slice(&[3u8; 64]);
        fs::create_dir_all(&temp).expect("temp");
        fs::write(&elf_path, &elf).expect("write elf");
        let config = write_capsule_from_elf_bytes_to_dir(
            TargetArch::Aarch64,
            DevHotloadService::Orchestratoros,
            &elf,
            &elf_path,
            &temp.join("hotload"),
        )
        .expect("write capsule");
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(&config.manifest_path).expect("manifest"))
                .expect("json");
        assert!(written["framebuffer"]["width"].is_string());
        assert!(written["framebuffer"]["height"].is_string());
        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn freshness_rejects_manifest_from_previous_physical_address() {
        let temp = unique_temp_dir("stale-physical-address");
        let elf_path = temp.join("displayos");
        let hotload_out_dir = temp.join("out/hotload/aarch64-unknown-none/dev-fast");
        let mut elf = b"\x7fELF".to_vec();
        elf.extend_from_slice(&[4u8; 64]);
        fs::write(&elf_path, &elf).expect("write elf");
        let config = write_capsule_from_elf_bytes_to_dir(
            TargetArch::Aarch64,
            DevHotloadService::Displayos,
            &elf,
            &elf_path,
            &hotload_out_dir,
        )
        .expect("write capsule");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&config.manifest_path).expect("read manifest"))
                .expect("parse manifest");
        manifest["physical_address"] = serde_json::Value::String("0x7c000000".to_string());
        fs::write(
            &config.manifest_path,
            serde_json::to_vec_pretty(&manifest).expect("serialize manifest"),
        )
        .expect("write stale manifest");

        let report = capsule_freshness_report_for_paths(
            TargetArch::Aarch64,
            DevHotloadService::Displayos,
            &elf_path,
            &config.capsule_path,
            &config.manifest_path,
        )
        .expect("freshness");

        assert!(!report.fresh);
        assert!(
            report
                .reasons
                .iter()
                .any(|reason| { reason.contains("hotload manifest physical address stale") })
        );

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn freshness_rejects_malformed_manifest() {
        let temp = unique_temp_dir("malformed-manifest");
        let elf_path = temp.join("displayos");
        let hotload_out_dir = temp.join("out/hotload/aarch64-unknown-none/dev-fast");
        let mut elf = b"\x7fELF".to_vec();
        elf.extend_from_slice(&[5u8; 64]);
        fs::write(&elf_path, &elf).expect("write elf");
        let config = write_capsule_from_elf_bytes_to_dir(
            TargetArch::Aarch64,
            DevHotloadService::Displayos,
            &elf,
            &elf_path,
            &hotload_out_dir,
        )
        .expect("write capsule");
        fs::write(&config.manifest_path, b"{not-json").expect("write malformed manifest");

        let report = capsule_freshness_report_for_paths(
            TargetArch::Aarch64,
            DevHotloadService::Displayos,
            &elf_path,
            &config.capsule_path,
            &config.manifest_path,
        )
        .expect("freshness");

        assert!(!report.fresh);
        assert!(
            report
                .reasons
                .iter()
                .any(|reason| reason.contains("hotload manifest invalid"))
        );

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn build_capsule_builds_only_selected_service_elf() {
        let temp = unique_temp_dir("single-service-build");
        let elf_path = temp.join("cargo/aarch64-unknown-none/dev-fast/displayos");
        let hotload_out_dir = temp.join("out/hotload/aarch64-unknown-none/dev-fast");

        let calls = std::sync::Arc::new(Mutex::new(Vec::new()));
        let calls_for_builder = std::sync::Arc::clone(&calls);
        let elf_path_for_builder = elf_path.clone();
        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        let config = runtime
            .block_on(
                build_dev_hotload_capsule_with_paths_and_service_builder_async(
                    TargetArch::Aarch64,
                    false,
                    DevHotloadService::Displayos,
                    elf_path,
                    hotload_out_dir,
                    move |program, arch, release| {
                        let calls = std::sync::Arc::clone(&calls_for_builder);
                        let elf_path = elf_path_for_builder.clone();
                        async move {
                            calls.lock().expect("calls lock").push(program.to_string());
                            assert_eq!(arch, TargetArch::Aarch64);
                            assert!(!release);
                            fs::create_dir_all(elf_path.parent().expect("elf parent"))
                                .expect("elf dir");
                            let mut elf = b"\x7fELF".to_vec();
                            elf.extend_from_slice(&[3u8; 64]);
                            fs::write(&elf_path, elf).expect("write elf");
                            Ok(())
                        }
                    },
                ),
            )
            .expect("build capsule");

        assert_eq!(
            *calls.lock().expect("calls lock"),
            vec!["displayos".to_string()]
        );
        assert_eq!(config.service, "displayos");
        assert!(config.capsule_path.exists());
        assert!(config.manifest_path.exists());
        assert!(
            !temp
                .join("cargo/aarch64-unknown-none/dev-fast/orchestratoros")
                .exists()
        );

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn supports_orchestratoros_and_hello_world_service_names() {
        assert_eq!(
            parse_selected_service_name("orchestratoros").expect("orchestratoros"),
            Some(DevHotloadService::Orchestratoros)
        );

        assert_eq!(
            parse_selected_service_name("hello_world").expect("hello_world"),
            Some(DevHotloadService::HelloWorld)
        );
    }

    #[test]
    fn build_capsule_builds_only_selected_non_display_dev_hotload_service() {
        for (service, expected_program) in [
            (DevHotloadService::Orchestratoros, "orchestratoros"),
            (DevHotloadService::HelloWorld, "hello_world"),
        ] {
            let temp = unique_temp_dir(expected_program);
            let elf_path = temp
                .join("cargo/aarch64-unknown-none/dev-fast")
                .join(expected_program);
            let hotload_out_dir = temp.join("out/hotload/aarch64-unknown-none/dev-fast");

            let calls = std::sync::Arc::new(Mutex::new(Vec::new()));
            let calls_for_builder = std::sync::Arc::clone(&calls);
            let elf_path_for_builder = elf_path.clone();
            let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
            let config = runtime
                .block_on(
                    build_dev_hotload_capsule_with_paths_and_service_builder_async(
                        TargetArch::Aarch64,
                        false,
                        service,
                        elf_path,
                        hotload_out_dir,
                        move |program, arch, release| {
                            let calls = std::sync::Arc::clone(&calls_for_builder);
                            let elf_path = elf_path_for_builder.clone();
                            async move {
                                calls.lock().expect("calls lock").push(program.to_string());
                                assert_eq!(arch, TargetArch::Aarch64);
                                assert!(!release);
                                fs::create_dir_all(elf_path.parent().expect("elf parent"))
                                    .expect("elf dir");
                                let mut elf = b"\x7fELF".to_vec();
                                elf.extend_from_slice(&[4u8; 64]);
                                fs::write(&elf_path, elf).expect("write elf");
                                Ok(())
                            }
                        },
                    ),
                )
                .expect("build capsule");

            assert_eq!(
                *calls.lock().expect("calls lock"),
                vec![expected_program.to_string()]
            );
            assert_eq!(config.service, expected_program);
            assert!(config.capsule_path.exists());
            assert!(config.manifest_path.exists());
            assert!(
                !temp
                    .join("cargo/aarch64-unknown-none/dev-fast/displayos")
                    .exists()
            );
            for unselected in ["orchestratoros", "hello_world"] {
                if unselected != expected_program {
                    assert!(
                        !temp
                            .join("cargo/aarch64-unknown-none/dev-fast")
                            .join(unselected)
                            .exists()
                    );
                }
            }

            let _ = fs::remove_dir_all(temp);
        }
    }

    #[test]
    fn writes_multi_service_capsule_and_v2_manifest() {
        let temp = unique_temp_dir("multi-service");
        let display_path = temp.join("displayos");
        let orchestrator_path = temp.join("orchestratoros");
        let out_dir = temp.join("out/hotload/aarch64-unknown-none/dev-fast");
        let mut display_elf = b"\x7fELF".to_vec();
        display_elf.extend_from_slice(&[5u8; 32]);
        let mut orchestrator_elf = b"\x7fELF".to_vec();
        orchestrator_elf.extend_from_slice(&[6u8; 48]);
        fs::write(&display_path, &display_elf).expect("display elf");
        fs::write(&orchestrator_path, &orchestrator_elf).expect("orchestrator elf");

        let config = write_capsule_from_service_artifacts_to_dir(
            TargetArch::Aarch64,
            vec![
                DevHotloadServiceArtifact {
                    service: DevHotloadService::Displayos,
                    elf: display_elf,
                    elf_path: display_path.clone(),
                },
                DevHotloadServiceArtifact {
                    service: DevHotloadService::Orchestratoros,
                    elf: orchestrator_elf,
                    elf_path: orchestrator_path.clone(),
                },
            ],
            &out_dir,
        )
        .expect("multi capsule");

        let capsule = fs::read(&config.capsule_path).expect("capsule");
        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config.manifest_path).expect("manifest"))
                .expect("manifest json");
        assert_eq!(
            manifest.get("schema").and_then(|value| value.as_str()),
            Some("kagiroi.dev-hotload.manifest.v2")
        );
        assert_eq!(
            manifest
                .get("non_acceptance_marker")
                .and_then(|value| value.as_str()),
            Some("dev-hotload-v2 evidence is quarantined from release/B7 acceptance")
        );
        assert_eq!(
            manifest
                .get("release_proof")
                .and_then(|value| value.as_bool()),
            Some(false)
        );
        assert_eq!(
            manifest
                .pointer("/service_registry/schema")
                .and_then(|value| value.as_str()),
            Some("kagiroi.dev-hotload.service_registry.v1")
        );
        assert_eq!(
            manifest
                .pointer("/service_registry/release_proof")
                .and_then(|value| value.as_bool()),
            Some(false)
        );
        assert_eq!(
            manifest
                .get("host_support_only")
                .and_then(|value| value.as_bool()),
            Some(true)
        );
        assert_eq!(
            manifest
                .pointer("/blocking_posture/blocking_reason")
                .and_then(|value| value.as_str()),
            Some("guest_v2_apply_receipt_not_implemented")
        );
        assert!(
            manifest
                .get("embedded_manifest_sha256")
                .and_then(|value| value.as_str())
                .is_some_and(|value| value.starts_with("sha256:"))
        );
        assert_eq!(
            manifest
                .get("entries")
                .and_then(|value| value.as_array())
                .map(Vec::len),
            Some(2)
        );
        let dependency_hash = manifest
            .get("dependency_hash")
            .and_then(|value| value.as_str())
            .expect("dependency hash");
        assert_ne!(dependency_hash, sha256_hex(b"displayos,orchestratoros"));
        for entry in manifest["entries"].as_array().expect("entries") {
            assert_eq!(
                entry
                    .get("dependency_hash")
                    .and_then(|value| value.as_str()),
                Some(dependency_hash)
            );
            assert_eq!(
                entry.get("release_proof").and_then(|value| value.as_bool()),
                Some(false)
            );
            assert!(
                entry
                    .pointer("/service_registry/metadata_digest")
                    .and_then(|value| value.as_str())
                    .is_some_and(|value| value.starts_with("sha256:"))
            );
            assert!(
                entry
                    .pointer("/service_registry/manifest_digest")
                    .and_then(|value| value.as_str())
                    .is_some_and(|value| value.starts_with("sha256:"))
            );
            assert!(
                entry
                    .pointer("/service_registry/service_id")
                    .and_then(|value| value.as_str())
                    .is_some_and(|value| value.starts_with("sha256:"))
            );
            assert!(
                entry
                    .pointer("/service_registry/health_contract")
                    .and_then(|value| value.as_str())
                    .is_some()
            );
        }
        let manifest_sha = manifest["embedded_manifest_sha256"]
            .as_str()
            .and_then(|value| value.strip_prefix("sha256:"))
            .and_then(|value| hex::decode(value).ok())
            .and_then(|bytes| bytes.try_into().ok())
            .expect("embedded manifest sha");
        parse_dev_hotload_capsule_v2(
            &capsule,
            DEV_HOTLOAD_ARCH_AARCH64,
            &[
                DevHotloadService::Displayos.service_id(),
                DevHotloadService::Orchestratoros.service_id(),
            ],
            Some(&manifest_sha),
        )
        .expect("parse v2 multi-service");

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn changed_service_detector_maps_paths_to_hotload_services() {
        let selection = detect_changed_selection_from_paths([
            "libraryOS/displayos/src/main.rs",
            "libraryOS/orchestratoros/src/main.rs",
            "apps/hello_world/src/main.rs",
        ]);

        assert_eq!(
            selection.services,
            vec![
                DevHotloadService::Displayos,
                DevHotloadService::Orchestratoros,
                DevHotloadService::HelloWorld,
            ]
        );
    }

    #[test]
    fn service_registry_includes_supported_hotload_services() {
        let registry = discover_dev_hotload_registry().expect("discover registry");

        assert_eq!(registry.schema, "kagiroi.dev-hotload.service_registry.v1");
        assert_eq!(registry.identity_version, 2);
        assert!(registry.service_ids.len() >= 3);
        assert!(!registry.release_proof);
        for service in [
            DevHotloadService::Displayos,
            DevHotloadService::Orchestratoros,
            DevHotloadService::HelloWorld,
        ] {
            let entry = registry_entry_for_service(&registry, &service).expect("service entry");
            assert!(entry.hotloadable);
            assert_eq!(entry.status, "hotloadable");
            assert_eq!(entry.blocking_reason, "not_applicable");
            assert_eq!(entry.release_proof, false);
            assert!(
                entry
                    .metadata_digest
                    .strip_prefix("sha256:")
                    .is_some_and(|digest| digest.len() == 64)
            );
            assert!(
                entry
                    .manifest_digest
                    .strip_prefix("sha256:")
                    .is_some_and(|digest| digest.len() == 64)
            );
            let expected_service_id = format!(
                "sha256:{}",
                service_id_hex_for_service_name(service.as_str())
            );
            assert_eq!(
                entry.service_id.as_deref(),
                Some(expected_service_id.as_str())
            );
        }
    }

    #[test]
    fn service_registry_exposes_unmetadata_library_os_as_blocked() {
        let registry = discover_dev_hotload_registry().expect("discover registry");

        let entry = registry
            .services
            .iter()
            .find(|entry| entry.package_root == "libraryOS/common")
            .expect("common LibOS registry entry");
        assert!(!entry.hotloadable);
        assert_eq!(entry.status, "blocked");
        assert_eq!(entry.blocking_reason, "shared_runtime_not_hotloadable");
        assert_eq!(entry.service_name, None);
        assert_eq!(entry.release_proof, false);
    }

    #[test]
    fn synthetic_later_libos_and_app_crates_are_auto_visible_without_allowlist_edits() {
        let workspace_root = PathBuf::from("/tmp/kagiroi-hotload-fixture");
        let metadata = CargoMetadata {
            workspace_root: workspace_root.clone(),
            packages: vec![
                CargoMetadataPackage {
                    name: "futurelibos".to_string(),
                    manifest_path: workspace_root.join("libraryOS/futurelibos/Cargo.toml"),
                    dependencies: Vec::new(),
                    metadata: serde_json::Value::Null,
                },
                CargoMetadataPackage {
                    name: "future_app".to_string(),
                    manifest_path: workspace_root.join("apps/future_app/Cargo.toml"),
                    dependencies: vec![CargoMetadataDependency {
                        path: Some(workspace_root.join("libraryOS/common")),
                    }],
                    metadata: serde_json::json!({
                        "kagiroi": {
                            "hotload": {
                                "service": "future_app",
                                "hotloadable": true,
                                "source_roots": ["apps/future_app"],
                                "dependency_roots": ["libraryOS/common"],
                                "apply_mode": "guest_receipt_bound_speed_path",
                                "health_contract": "future_app_apply_receipt_v1",
                                "guest_receipt_kind": "future_app_apply_receipt_v1",
                                "rollback_anchor": "future_app_pre_state_digest",
                                "rollback_posture": "service_local_restore_or_baseline_revert",
                                "hotload_safety_class": "fixture_dev_speed_path"
                            }
                        }
                    }),
                },
            ],
        };

        let registry = dev_hotload_registry_from_metadata(metadata).expect("fixture registry");
        assert_eq!(registry.services.len(), 2);
        assert!(!registry.release_proof);

        let libos = registry
            .services
            .iter()
            .find(|entry| entry.package_root == "libraryOS/futurelibos")
            .expect("future LibOS entry");
        assert!(!libos.hotloadable);
        assert_eq!(libos.status, "blocked");
        assert_eq!(libos.blocking_reason, "missing_kagiroi_hotload_metadata");
        assert_eq!(libos.release_proof, false);

        let app = registry
            .services
            .iter()
            .find(|entry| entry.package_root == "apps/future_app")
            .expect("future app entry");
        assert!(!app.hotloadable);
        assert_eq!(app.status, "blocked");
        assert_eq!(app.blocking_reason, "unsupported_hotload_service");
        assert_eq!(app.service_name.as_deref(), Some("future_app"));
        assert_eq!(app.health_contract, "future_app_apply_receipt_v1");
        assert_eq!(app.guest_receipt_kind, "future_app_apply_receipt_v1");
        assert_eq!(
            app.rollback_posture,
            "service_local_restore_or_baseline_revert"
        );
        assert_eq!(app.hotload_safety_class, "fixture_dev_speed_path");
        assert_eq!(app.release_proof, false);

        let selection = detect_changed_selection_from_paths_with_registry(
            [
                "libraryOS/futurelibos/src/lib.rs",
                "apps/future_app/src/main.rs",
            ],
            &registry,
        );
        assert!(selection.services.is_empty());
        assert_eq!(selection.blocked.len(), 2);
        assert!(selection.blocked.iter().any(|entry| {
            entry.package_root == "libraryOS/futurelibos"
                && entry.blocking_reason == "missing_kagiroi_hotload_metadata"
        }));
        assert!(selection.blocked.iter().any(|entry| {
            entry.package_root == "apps/future_app"
                && entry.blocking_reason == "unsupported_hotload_service"
        }));
    }

    #[test]
    fn changed_selection_blocks_kernel_abi_and_boot_boundaries_without_service_expansion() {
        let registry = static_fallback_registry();

        let selection = detect_changed_selection_from_paths_with_registry(
            [
                "abi/src/dev_hotload.rs",
                "kernel/src/dev_hotload.rs",
                "boot/src/main.rs",
            ],
            &registry,
        );

        assert!(selection.services.is_empty());
        let reasons = selection
            .blocked
            .iter()
            .map(|entry| entry.blocking_reason.as_str())
            .collect::<BTreeSet<_>>();
        assert!(reasons.contains("abi_change_not_hotloadable"));
        assert!(reasons.contains("kernel_change_not_hotloadable"));
        assert!(reasons.contains("boot_image_change_not_hotloadable"));
    }

    #[test]
    fn changed_service_detector_uses_registry_dependency_roots() {
        let mut registry = static_fallback_registry();
        registry.services = vec![
            DevHotloadServiceRegistryEntry {
                package_name: "displayos".to_string(),
                service_name: Some("displayos".to_string()),
                service_id: Some(format!(
                    "sha256:{}",
                    service_id_hex_for_service_name("displayos")
                )),
                service_id_source: "sha256(\"kagiroi.hotload.service:displayos\")".to_string(),
                status: "hotloadable".to_string(),
                hotloadable: true,
                blocking_reason: "not_applicable".to_string(),
                manifest_path: "libraryOS/displayos/Cargo.toml".to_string(),
                manifest_digest: "sha256:test-displayos-manifest".to_string(),
                package_root: "libraryOS/displayos".to_string(),
                source_roots: vec!["libraryOS/displayos".to_string()],
                dependency_roots: vec!["libraryOS/common".to_string()],
                metadata_digest: "sha256:test-displayos".to_string(),
                apply_mode: "guest_receipt_bound_speed_path".to_string(),
                health_contract: "displayos_dawn_hotload_apply_receipt_v1".to_string(),
                guest_receipt_kind: "displayos_dawn_hotload_apply_receipt_v1".to_string(),
                rollback_anchor: "displayos_pre_state_digest".to_string(),
                rollback_posture: "service_local_restore_or_baseline_revert".to_string(),
                hotload_safety_class: "guest_receipt_bound_dev_speed_path".to_string(),
                release_proof: false,
            },
            DevHotloadServiceRegistryEntry {
                package_name: "orchestratoros".to_string(),
                service_name: Some("orchestratoros".to_string()),
                service_id: Some(format!(
                    "sha256:{}",
                    service_id_hex_for_service_name("orchestratoros")
                )),
                service_id_source: "sha256(\"kagiroi.hotload.service:orchestratoros\")".to_string(),
                status: "hotloadable".to_string(),
                hotloadable: true,
                blocking_reason: "not_applicable".to_string(),
                manifest_path: "libraryOS/orchestratoros/Cargo.toml".to_string(),
                manifest_digest: "sha256:test-orchestratoros-manifest".to_string(),
                package_root: "libraryOS/orchestratoros".to_string(),
                source_roots: vec!["libraryOS/orchestratoros".to_string()],
                dependency_roots: vec!["libraryOS/orchestratoros".to_string()],
                metadata_digest: "sha256:test-orchestratoros".to_string(),
                apply_mode: "guest_receipt_bound_speed_path".to_string(),
                health_contract: "orchestratoros_action_frontier_hotload_receipt_v1".to_string(),
                guest_receipt_kind: "orchestratoros_action_frontier_hotload_receipt_v1".to_string(),
                rollback_anchor: "orchestratoros_pre_state_digest".to_string(),
                rollback_posture: "service_local_restore_or_baseline_revert".to_string(),
                hotload_safety_class: "guest_receipt_bound_dev_speed_path".to_string(),
                release_proof: false,
            },
        ];

        let selection = detect_changed_selection_from_paths_with_registry(
            ["libraryOS/common/src/event.rs"],
            &registry,
        );

        assert_eq!(selection.services, vec![DevHotloadService::Displayos]);
        assert!(selection.blocked.is_empty());
    }

    #[test]
    fn changed_selection_reports_blocked_registry_entry_instead_of_empty_generic_selection() {
        let registry = DevHotloadServiceRegistry {
            schema: "kagiroi.dev-hotload.service_registry.v1".to_string(),
            version: 1,
            identity_version: 2,
            discovery_source: "synthetic-test".to_string(),
            workspace_root: ".".to_string(),
            registry_digest: "sha256:synthetic-test".to_string(),
            service_ids: vec![format!(
                "sha256:{}",
                service_id_hex_for_service_name("storageos")
            )],
            release_proof: false,
            services: vec![DevHotloadServiceRegistryEntry {
                package_name: "storageos".to_string(),
                service_name: Some("storageos".to_string()),
                service_id: Some(format!(
                    "sha256:{}",
                    service_id_hex_for_service_name("storageos")
                )),
                service_id_source: "sha256(\"kagiroi.hotload.service:storageos\")".to_string(),
                status: "blocked".to_string(),
                hotloadable: false,
                blocking_reason: "missing_kagiroi_hotload_metadata".to_string(),
                manifest_path: "libraryOS/storageos/Cargo.toml".to_string(),
                manifest_digest: "sha256:synthetic-storageos-manifest".to_string(),
                package_root: "libraryOS/storageos".to_string(),
                source_roots: vec!["libraryOS/storageos".to_string()],
                dependency_roots: Vec::new(),
                metadata_digest: "sha256:synthetic-storageos".to_string(),
                apply_mode: "guest_receipt_bound_speed_path".to_string(),
                health_contract: "guest_owned_apply_receipt_v1".to_string(),
                guest_receipt_kind: "guest_owned_apply_receipt_v1".to_string(),
                rollback_anchor: "baseline_or_service_pre_state_digest".to_string(),
                rollback_posture: "service_local_restore_or_baseline_revert".to_string(),
                hotload_safety_class: "not_hotloadable".to_string(),
                release_proof: false,
            }],
        };

        let selection = detect_changed_selection_from_paths_with_registry(
            ["libraryOS/storageos/src/lib.rs"],
            &registry,
        );

        assert!(selection.services.is_empty());
        assert_eq!(selection.blocked.len(), 1);
        let blocked = &selection.blocked[0];
        assert_eq!(blocked.path, "libraryOS/storageos/src/lib.rs");
        assert_eq!(blocked.package_name, "storageos");
        assert_eq!(blocked.service_name.as_deref(), Some("storageos"));
        assert_eq!(blocked.package_root, "libraryOS/storageos");
        assert_eq!(blocked.manifest_path, "libraryOS/storageos/Cargo.toml");
        assert_eq!(blocked.blocking_reason, "missing_kagiroi_hotload_metadata");
    }
}
