extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;

use abi::namespace::NamespaceId;
use abi::spawn::{
    AppRuntimeProfile, ImageKind, MOUNT_FLAG_NODEV, MOUNT_FLAG_NOEXEC, MOUNT_FLAG_NOSUID,
    MOUNT_FLAG_RELATIME, MOUNT_FLAG_RO, MountKind,
};
use heapless::Vec as HVec;
use libos_common::Error;
use libos_common::fs;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use spin::Mutex;

#[cfg(any(feature = "gtk-cold-search119", test))]
#[path = "oci/gtk_cold_search119.rs"]
pub mod gtk_cold_search119;
#[path = "oci/sealed_kernel_config.rs"]
pub mod sealed_kernel_config;

/// Canonical user bundle reference shared by the shell producer and explicit
/// source consumer. A reference identifies data; it grants no namespace rights.
pub fn user_bundle_ref(app_id: Option<&str>, source_bundle_path: &str) -> String {
    let seed = app_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(source_bundle_path.trim());
    let digest = Sha256::digest(seed.as_bytes());
    let mut out = String::from("/user/");
    for &byte in &digest[..8] {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out.push_str(".bundle");
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OciResolveError {
    InvalidPath,
    MissingConfig,
    InvalidConfig,
    MissingRoot,
    AbsoluteRootPath,
    MissingProcess,
    MissingEntry,
    UnsupportedImage,
    AbsoluteMountSource,
    Io(Error),
}

#[derive(Clone)]
struct OciIoContext {
    step: &'static str,
    path: String,
}

static OCI_LAST_IO_CONTEXT: Mutex<Option<OciIoContext>> = Mutex::new(None);

fn record_oci_io_context(step: &'static str, path: &str) {
    *OCI_LAST_IO_CONTEXT.lock() = Some(OciIoContext {
        step,
        path: path.to_string(),
    });
}

fn emit_oci_io_diag(step: &'static str, path: &str, err: Error) {
    let line = format!(
        "[IOOS][OCI][ERR] step={} path={} err={:?}\n",
        step, path, err
    );
    let _ = kagiroi_rt::io::write(1, line.as_bytes());
}

fn clear_oci_io_context() {
    *OCI_LAST_IO_CONTEXT.lock() = None;
}

impl fmt::Debug for OciResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath => f.write_str("InvalidPath"),
            Self::MissingConfig => f.write_str("MissingConfig"),
            Self::InvalidConfig => f.write_str("InvalidConfig"),
            Self::MissingRoot => f.write_str("MissingRoot"),
            Self::AbsoluteRootPath => f.write_str("AbsoluteRootPath"),
            Self::MissingProcess => f.write_str("MissingProcess"),
            Self::MissingEntry => f.write_str("MissingEntry"),
            Self::UnsupportedImage => f.write_str("UnsupportedImage"),
            Self::AbsoluteMountSource => f.write_str("AbsoluteMountSource"),
            Self::Io(err) => {
                if let Some(ctx) = OCI_LAST_IO_CONTEXT.lock().as_ref() {
                    write!(
                        f,
                        "IoAt {{ step: {:?}, path: {:?}, err: {:?} }}",
                        ctx.step, ctx.path, err
                    )
                } else {
                    write!(f, "Io({:?})", err)
                }
            }
        }
    }
}

impl From<Error> for OciResolveError {
    fn from(err: Error) -> Self {
        Self::Io(err)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OciImportMount {
    pub kind: MountKind,
    pub flags: u32,
    pub source: String,
    pub source_tree_digest: [u8; 32],
    pub target: String,
    pub fstype: String,
    pub options: String,
}

#[derive(Clone, Debug)]
pub struct OciResolvedBundle {
    pub bundle_ref: String,
    pub image_kind: ImageKind,
    pub image_bytes: Vec<u8>,
    pub argv: Vec<String>,
    pub env: Vec<String>,
    pub cwd: String,
    pub rootfs_path: String,
    pub rootfs_tree_digest: [u8; 32],
    pub rootfs_uses_kernel_fallback: bool,
    pub rootfs_flags: u32,
    pub rootfs_options: String,
    pub mounts: Vec<OciImportMount>,
    pub import_digest: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OciRuntimeEnvHints<'a> {
    pub profile: AppRuntimeProfile,
    pub wayland_required: bool,
    pub wayland_socket_name: Option<&'a str>,
    pub wayland_app_id: Option<&'a str>,
    pub package_app_id: Option<&'a str>,
    pub dbus_internal_bus: bool,
    pub ime_enabled: bool,
    pub ime_method: Option<&'a str>,
}

#[derive(Deserialize)]
struct OciConfig {
    process: Option<OciProcess>,
    root: Option<OciRoot>,
    mounts: Option<Vec<OciMount>>,
}

const OCI_MAX_ARGS: usize = 16;
const OCI_MAX_ENV: usize = 64;
const OCI_MAX_MOUNTS: usize = 16;
const OCI_MAX_MOUNT_OPTIONS: usize = 16;

#[derive(Deserialize)]
struct OciConfigBorrowed<'a> {
    #[serde(borrow)]
    process: Option<OciProcessBorrowed<'a>>,
    #[serde(borrow)]
    root: Option<OciRootBorrowed<'a>>,
    #[serde(borrow)]
    mounts: Option<HVec<OciMountBorrowed<'a>, OCI_MAX_MOUNTS>>,
}

#[derive(Deserialize)]
struct OciProcess {
    args: Option<Vec<String>>,
    env: Option<Vec<String>>,
    cwd: Option<String>,
}

#[derive(Deserialize)]
struct OciProcessBorrowed<'a> {
    #[serde(borrow)]
    args: Option<HVec<&'a str, OCI_MAX_ARGS>>,
    #[serde(borrow)]
    env: Option<HVec<&'a str, OCI_MAX_ENV>>,
    #[serde(borrow)]
    cwd: Option<&'a str>,
}

#[derive(Deserialize)]
struct OciRoot {
    path: String,
    readonly: Option<bool>,
}

#[derive(Deserialize)]
struct OciRootBorrowed<'a> {
    path: &'a str,
    readonly: Option<bool>,
}

#[derive(Deserialize)]
struct OciMount {
    destination: String,
    #[serde(rename = "type")]
    ty: Option<String>,
    source: Option<String>,
    options: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct OciMountBorrowed<'a> {
    #[serde(borrow)]
    destination: &'a str,
    #[serde(rename = "type")]
    #[serde(borrow)]
    ty: Option<&'a str>,
    #[serde(borrow)]
    source: Option<&'a str>,
    #[serde(borrow)]
    options: Option<HVec<&'a str, OCI_MAX_MOUNT_OPTIONS>>,
}

impl<'a> From<OciConfigBorrowed<'a>> for OciConfig {
    fn from(value: OciConfigBorrowed<'a>) -> Self {
        Self {
            process: value.process.map(Into::into),
            root: value.root.map(Into::into),
            mounts: value
                .mounts
                .map(|mounts| mounts.into_iter().map(Into::into).collect()),
        }
    }
}

impl<'a> From<OciProcessBorrowed<'a>> for OciProcess {
    fn from(value: OciProcessBorrowed<'a>) -> Self {
        Self {
            args: value
                .args
                .map(|args| args.into_iter().map(String::from).collect()),
            env: value
                .env
                .map(|env| env.into_iter().map(String::from).collect()),
            cwd: value.cwd.map(String::from),
        }
    }
}

impl<'a> From<OciRootBorrowed<'a>> for OciRoot {
    fn from(value: OciRootBorrowed<'a>) -> Self {
        Self {
            path: String::from(value.path),
            readonly: value.readonly,
        }
    }
}

impl<'a> From<OciMountBorrowed<'a>> for OciMount {
    fn from(value: OciMountBorrowed<'a>) -> Self {
        Self {
            destination: String::from(value.destination),
            ty: value.ty.map(String::from),
            source: value.source.map(String::from),
            options: value
                .options
                .map(|options| options.into_iter().map(String::from).collect()),
        }
    }
}

pub fn resolve_oci_bundle(
    namespace: NamespaceId,
    bundle_path: &str,
) -> Result<OciResolvedBundle, OciResolveError> {
    clear_oci_io_context();
    let bundle = bundle_path.trim();
    if bundle.is_empty() {
        return Err(OciResolveError::InvalidPath);
    }
    let config_path = join_path(bundle, "config.json");
    let config_bytes = fs::global_fs()
        .read_all_for_namespace(namespace, config_path.as_str())
        .map_err(|err| match err {
            Error::NotFound => OciResolveError::MissingConfig,
            other => {
                record_oci_io_context("config_read", config_path.as_str());
                emit_oci_io_diag("config_read", config_path.as_str(), other);
                OciResolveError::Io(other)
            }
        })?;
    let config = parse_oci_config(config_bytes.as_slice())?;
    resolve_oci_config(namespace, bundle, config)
}

fn resolve_oci_config(
    namespace: NamespaceId,
    bundle: &str,
    config: OciConfig,
) -> Result<OciResolvedBundle, OciResolveError> {
    let root = config.root.ok_or(OciResolveError::MissingRoot)?;
    if is_abs(root.path.as_str()) {
        return Err(OciResolveError::AbsoluteRootPath);
    }
    let rootfs_path = join_path(bundle, root.path.as_str());
    let rootfs_flags = if root.readonly.unwrap_or(false) {
        MOUNT_FLAG_RO
    } else {
        0
    };
    let process = config.process.ok_or(OciResolveError::MissingProcess)?;
    let argv = process.args.unwrap_or_default();
    if argv.is_empty() {
        return Err(OciResolveError::MissingEntry);
    }
    let env = process.env.unwrap_or_default();
    let cwd = process.cwd.unwrap_or_else(|| "/".to_string());
    let entry_path = resolve_rootfs_entry(rootfs_path.as_str(), argv[0].as_str());
    let (image_bytes, rootfs_tree_digest, rootfs_uses_kernel_fallback) =
        match fs::global_fs().read_all_for_namespace(namespace, entry_path.as_str()) {
            Ok(bytes) => (
                bytes,
                compute_fs_tree_digest(namespace, rootfs_path.as_str(), "rootfs_tree_digest_read")?,
                false,
            ),
            Err(Error::NotFound) => {
                let bytes = crate::elf::read_rootfs_file(argv[0].as_str())
                    .ok_or(OciResolveError::MissingEntry)?;
                (
                    bytes,
                    compat_rootfs_fallback_tree_digest(argv[0].as_str()),
                    true,
                )
            }
            Err(err) => {
                record_oci_io_context("entry_read", entry_path.as_str());
                emit_oci_io_diag("entry_read", entry_path.as_str(), err);
                return Err(OciResolveError::Io(err));
            }
        };
    let image_kind = match detect_image_kind(&image_bytes) {
        Ok(kind) => kind,
        Err(err) if rootfs_uses_kernel_fallback => {
            let fallback_path = normalize_abs_path(argv[0].as_str());
            let fallback_bytes = crate::elf::read_rootfs_file(fallback_path.as_str())
                .ok_or(OciResolveError::MissingEntry)?;
            if fallback_bytes != image_bytes {
                return Err(err);
            }
            detect_image_kind(&fallback_bytes)?
        }
        Err(err) => {
            return Err(err);
        }
    };
    let mut mounts_out = Vec::new();
    if let Some(mounts) = config.mounts {
        for mount in mounts {
            mounts_out.push(parse_mount(bundle, mount)?);
        }
    }
    for mount in mounts_out.iter_mut() {
        if mount.kind == MountKind::BIND {
            mount.source_tree_digest = compute_fs_tree_digest(
                namespace,
                mount.source.as_str(),
                "bind_source_digest_read",
            )?;
        }
    }
    let mut resolved = OciResolvedBundle {
        bundle_ref: bundle.to_string(),
        image_kind,
        image_bytes,
        argv,
        env,
        cwd,
        rootfs_path,
        rootfs_tree_digest,
        rootfs_uses_kernel_fallback,
        rootfs_flags,
        rootfs_options: String::new(),
        mounts: mounts_out,
        import_digest: [0; 32],
    };
    resolved.import_digest = compute_import_digest(&resolved, resolved.env.as_slice());
    clear_oci_io_context();
    Ok(resolved)
}

pub fn compute_import_digest(bundle: &OciResolvedBundle, final_env: &[String]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"KAGIROI_OCI_IMPORT_V2");
    feed_string(&mut hasher, bundle.bundle_ref.as_str());
    feed_u32(&mut hasher, bundle.image_kind.0);
    feed_bytes(&mut hasher, bundle.image_bytes.as_slice());
    feed_string(&mut hasher, bundle.cwd.as_str());
    feed_string(&mut hasher, bundle.rootfs_path.as_str());
    feed_bytes(&mut hasher, &bundle.rootfs_tree_digest);
    feed_u32(&mut hasher, bundle.rootfs_uses_kernel_fallback as u32);
    feed_u32(&mut hasher, bundle.rootfs_flags);
    feed_string(&mut hasher, bundle.rootfs_options.as_str());
    feed_u32(&mut hasher, bundle.argv.len() as u32);
    for arg in bundle.argv.iter() {
        feed_string(&mut hasher, arg.as_str());
    }
    feed_u32(&mut hasher, final_env.len() as u32);
    for env in final_env.iter() {
        feed_string(&mut hasher, env.as_str());
    }
    feed_u32(&mut hasher, bundle.mounts.len() as u32);
    for mount in bundle.mounts.iter() {
        feed_u32(&mut hasher, mount.kind.0);
        feed_u32(&mut hasher, mount.flags);
        feed_string(&mut hasher, mount.source.as_str());
        feed_bytes(&mut hasher, &mount.source_tree_digest);
        feed_string(&mut hasher, mount.target.as_str());
        feed_string(&mut hasher, mount.fstype.as_str());
        feed_string(&mut hasher, mount.options.as_str());
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

pub fn finalize_launch_env(
    imported_env: &[String],
    req_env: &[String],
    runtime_hints: Option<&OciRuntimeEnvHints<'_>>,
) -> Vec<String> {
    let mut out = imported_env.to_vec();
    for entry in req_env.iter() {
        upsert_env_entry(&mut out, entry.as_str());
    }
    if let Some(hints) = runtime_hints {
        inject_runtime_env(hints, &mut out);
    }
    out
}

pub fn compute_launch_digest(
    bundle: &OciResolvedBundle,
    req_env: &[String],
    runtime_hints: Option<&OciRuntimeEnvHints<'_>>,
) -> [u8; 32] {
    let final_env = finalize_launch_env(bundle.env.as_slice(), req_env, runtime_hints);
    compute_import_digest(bundle, final_env.as_slice())
}

pub fn digest_safe_wayland_debug_request_env(
    imported_env: &[String],
    runtime_hints: &OciRuntimeEnvHints<'_>,
    import_arg_requests_client_debug: bool,
) -> Vec<String> {
    if runtime_hints.profile != AppRuntimeProfile::GTK4_STRICT
        && runtime_hints.profile != AppRuntimeProfile::GTK4_RELAXED
    {
        return Vec::new();
    }
    if import_arg_requests_client_debug || env_has_value(imported_env, "WAYLAND_DEBUG", "client") {
        return alloc::vec![String::from("WAYLAND_DEBUG=client")];
    }
    Vec::new()
}

fn feed_u32(hasher: &mut Sha256, value: u32) {
    hasher.update(value.to_le_bytes());
}

fn feed_bytes(hasher: &mut Sha256, value: &[u8]) {
    feed_u32(hasher, value.len() as u32);
    hasher.update(value);
}

fn feed_string(hasher: &mut Sha256, value: &str) {
    feed_bytes(hasher, value.as_bytes());
}

fn compat_rootfs_fallback_tree_digest(entry_path: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"KAGIROI_COMPAT_ROOTFS_FALLBACK_V1");
    feed_string(&mut hasher, normalize_abs_path(entry_path).as_str());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

fn normalize_abs_path(path: &str) -> String {
    let clean = path.trim();
    if clean.starts_with('/') {
        clean.to_string()
    } else {
        let mut out = String::with_capacity(clean.len() + 1);
        out.push('/');
        out.push_str(clean);
        out
    }
}

fn parse_mount(bundle: &str, mount: OciMount) -> Result<OciImportMount, OciResolveError> {
    let target = mount.destination.trim();
    if target.is_empty() {
        return Err(OciResolveError::InvalidConfig);
    }
    let target = if target.starts_with('/') {
        target.to_string()
    } else {
        format!("/{}", target)
    };
    let ty = mount.ty.unwrap_or_default();
    let ty_lower = ty.to_ascii_lowercase();
    let source_raw = mount.source.unwrap_or_default();
    let options = mount.options.unwrap_or_default();
    let (flags, options_str) = parse_mount_options(&options);
    let kind = match ty_lower.as_str() {
        "bind" => MountKind::BIND,
        "tmpfs" => MountKind::TMPFS,
        "proc" => MountKind::PROC,
        "" if !source_raw.is_empty() => MountKind::BIND,
        _ => return Err(OciResolveError::InvalidConfig),
    };
    let source = match kind {
        MountKind::BIND => {
            if source_raw.is_empty() {
                return Err(OciResolveError::InvalidConfig);
            }
            if is_abs(source_raw.as_str()) {
                return Err(OciResolveError::AbsoluteMountSource);
            }
            join_path(bundle, source_raw.as_str())
        }
        _ => source_raw,
    };
    Ok(OciImportMount {
        kind,
        flags,
        source,
        source_tree_digest: [0; 32],
        target,
        fstype: ty,
        options: options_str,
    })
}

fn parse_mount_options(options: &[String]) -> (u32, String) {
    let mut flags = 0u32;
    let mut passthrough: Vec<String> = Vec::new();
    for opt in options {
        match opt.as_str() {
            "ro" => flags |= MOUNT_FLAG_RO,
            "rw" => flags &= !MOUNT_FLAG_RO,
            "nosuid" => flags |= MOUNT_FLAG_NOSUID,
            "nodev" => flags |= MOUNT_FLAG_NODEV,
            "noexec" => flags |= MOUNT_FLAG_NOEXEC,
            "relatime" => flags |= MOUNT_FLAG_RELATIME,
            _ => passthrough.push(opt.clone()),
        }
    }
    (flags, passthrough.join(","))
}

fn resolve_rootfs_entry(rootfs: &str, entry: &str) -> String {
    let rel = if entry.starts_with('/') {
        entry.trim_start_matches('/')
    } else {
        entry
    };
    join_path(rootfs, rel)
}

fn compute_fs_tree_digest(
    namespace: NamespaceId,
    path: &str,
    io_step: &'static str,
) -> Result<[u8; 32], OciResolveError> {
    let clean = path.trim().trim_end_matches('/');
    if clean.is_empty() {
        return Err(OciResolveError::InvalidConfig);
    }
    let list = fs::global_fs().list_for_namespace(namespace);
    let mut paths: Vec<String> = Vec::new();
    for entry in list.iter() {
        if tree_digest_relative_path(clean, entry.name.as_str()).is_some() {
            paths.push(entry.name.as_str().to_string());
        }
    }
    if paths.is_empty() {
        return Err(OciResolveError::MissingEntry);
    }
    paths.sort_by(|lhs, rhs| {
        if lhs == rhs {
            Ordering::Equal
        } else if lhs < rhs {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    });
    let mut hasher = Sha256::new();
    hasher.update(b"KAGIROI_FS_TREE_V1");
    feed_string(&mut hasher, clean);
    let mut matched = 0u32;
    for full_path in paths.iter() {
        let Some(relative) = tree_digest_relative_path(clean, full_path.as_str()) else {
            continue;
        };
        let data = fs::global_fs()
            .read_all_for_namespace(namespace, full_path.as_str())
            .map_err(|err| match err {
                Error::NotFound => OciResolveError::MissingEntry,
                Error::InvalidArgument => OciResolveError::InvalidConfig,
                other => {
                    record_oci_io_context(io_step, full_path.as_str());
                    emit_oci_io_diag(io_step, full_path.as_str(), other);
                    OciResolveError::Io(other)
                }
            })?;
        matched = matched.saturating_add(1);
        feed_string(&mut hasher, relative);
        feed_bytes(&mut hasher, data.as_slice());
    }
    feed_u32(&mut hasher, matched);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Ok(out)
}

fn tree_digest_relative_path<'a>(prefix: &str, path: &'a str) -> Option<&'a str> {
    if path == prefix {
        return Some("");
    }
    if !path.starts_with(prefix) {
        return None;
    }
    let next = path.as_bytes().get(prefix.len())?;
    if *next != b'/' {
        return None;
    }
    path.get(prefix.len() + 1..)
}

fn join_path(base: &str, child: &str) -> String {
    let base_clean = base.trim_end_matches('/');
    let child_clean = child.trim_start_matches('/');
    if base_clean.is_empty() {
        return child_clean.to_string();
    }
    if child_clean.is_empty() {
        return base_clean.to_string();
    }
    format!("{}/{}", base_clean, child_clean)
}

fn is_abs(path: &str) -> bool {
    path.starts_with('/')
}

fn detect_image_kind(bytes: &[u8]) -> Result<ImageKind, OciResolveError> {
    if bytes.len() >= 4
        && bytes[0] == 0x7F
        && bytes[1] == b'E'
        && bytes[2] == b'L'
        && bytes[3] == b'F'
    {
        return Ok(ImageKind::ELF);
    }
    if bytes.len() >= 2 && bytes[0] == b'M' && bytes[1] == b'Z' {
        return Ok(ImageKind::PE);
    }
    Err(OciResolveError::UnsupportedImage)
}

fn parse_oci_config(bytes: &[u8]) -> Result<OciConfig, OciResolveError> {
    let (config, _used) = serde_json_core::de::from_slice::<OciConfigBorrowed<'_>>(bytes)
        .map_err(|_| OciResolveError::InvalidConfig)?;
    Ok(config.into())
}

fn inject_runtime_env(hints: &OciRuntimeEnvHints<'_>, envs: &mut Vec<String>) {
    let has_wayland = hints.profile != AppRuntimeProfile::NONE || hints.wayland_required;
    if has_wayland {
        insert_env_if_absent(envs, "XDG_RUNTIME_DIR", "/run/user/0");
        let wayland_display = hints
            .wayland_socket_name
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("wayland-0");
        insert_env_if_absent(envs, "WAYLAND_DISPLAY", wayland_display);
        insert_env_if_absent(envs, "XDG_SESSION_TYPE", "wayland");
        upsert_env(envs, "GDK_BACKEND", "wayland");
    }
    if hints.profile == AppRuntimeProfile::GTK4_STRICT
        || hints.profile == AppRuntimeProfile::GTK4_RELAXED
    {
        insert_env_if_absent(envs, "HOME", "/root");
        insert_env_if_absent(envs, "USER", "root");
        insert_env_if_absent(envs, "LOGNAME", "root");
        insert_env_if_absent(envs, "SHELL", "/bin/bash");
        insert_env_if_absent(
            envs,
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        );
        upsert_env(envs, "NO_AT_BRIDGE", "1");
        upsert_env(envs, "GSETTINGS_BACKEND", "memory");
        upsert_env(envs, "GIO_USE_VFS", "local");
        upsert_env(envs, "GTK_USE_PORTAL", "0");
        upsert_env(envs, "GTK_A11Y", "none");
        insert_env_if_absent(envs, "GSK_RENDERER", "cairo");
    }
    if hints.dbus_internal_bus {
        upsert_env(
            envs,
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/run/user/0/bus",
        );
    }
    if hints.ime_enabled {
        if let Some(method) = hints
            .ime_method
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            upsert_env(envs, "GTK_IM_MODULE", method);
        }
    }
    if has_wayland {
        let app_id = hints
            .wayland_app_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                hints
                    .package_app_id
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            });
        if let Some(app_id) = app_id {
            upsert_env(envs, "KAGIROI_APP_ID", app_id);
            upsert_env(envs, "G_APPLICATION_ID", app_id);
            upsert_env(envs, "GTK_APPLICATION_ID", app_id);
        }
    }
}

fn upsert_env(envs: &mut Vec<String>, key: &str, value: &str) {
    let mut entry = String::new();
    entry.push_str(key);
    entry.push('=');
    entry.push_str(value);
    if let Some(slot) = envs
        .iter_mut()
        .find(|candidate| env_key(candidate.as_str()) == Some(key))
    {
        *slot = entry;
        return;
    }
    envs.push(entry);
}

fn insert_env_if_absent(envs: &mut Vec<String>, key: &str, value: &str) {
    if envs
        .iter()
        .any(|candidate| env_key(candidate.as_str()) == Some(key))
    {
        return;
    }
    upsert_env(envs, key, value);
}

fn upsert_env_entry(envs: &mut Vec<String>, input: &str) {
    let candidate = input.trim();
    if candidate.is_empty() {
        return;
    }
    let Some(key) = env_key(candidate) else {
        return;
    };
    if let Some(slot) = envs
        .iter_mut()
        .find(|existing| env_key(existing.as_str()) == Some(key))
    {
        *slot = String::from(candidate);
    } else {
        envs.push(String::from(candidate));
    }
}

fn env_key(input: &str) -> Option<&str> {
    let (key, _) = input.split_once('=')?;
    if key.is_empty() { None } else { Some(key) }
}

fn env_has_value(envs: &[String], key: &str, value: &str) -> bool {
    envs.iter().any(|candidate| {
        candidate
            .split_once('=')
            .map(|(candidate_key, candidate_value)| {
                candidate_key == key && candidate_value.trim() == value
            })
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;
    use alloc::vec;

    static OCI_GLOBAL_FS_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn dummy_bundle() -> OciResolvedBundle {
        OciResolvedBundle {
            bundle_ref: String::from("/bundle"),
            image_kind: ImageKind::ELF,
            image_bytes: vec![0x7f, b'E', b'L', b'F'],
            argv: vec![String::from("/bin/app")],
            env: vec![String::from("A=1")],
            cwd: String::from("/"),
            rootfs_path: String::from("/bundle/rootfs"),
            rootfs_tree_digest: [1u8; 32],
            rootfs_uses_kernel_fallback: false,
            rootfs_flags: 0,
            rootfs_options: String::new(),
            mounts: vec![OciImportMount {
                kind: MountKind::PROC,
                flags: 0,
                source: String::new(),
                source_tree_digest: [0; 32],
                target: String::from("/proc"),
                fstype: String::from("proc"),
                options: String::new(),
            }],
            import_digest: [0; 32],
        }
    }

    #[test]
    fn parse_mount_rejects_absolute_bind_source() {
        let err = parse_mount(
            "/bundle",
            OciMount {
                destination: String::from("/data"),
                ty: Some(String::from("bind")),
                source: Some(String::from("/host/data")),
                options: None,
            },
        )
        .expect_err("absolute bind source must fail");
        assert_eq!(err, OciResolveError::AbsoluteMountSource);
    }

    #[test]
    fn import_digest_changes_with_every_part_of_the_bundle() {
        let base = dummy_bundle();
        let digest = compute_import_digest(&base, base.env.as_slice());
        let change: [fn(&mut OciResolvedBundle); 5] = [
            |b| b.env.push(String::from("B=2")),
            |b| b.bundle_ref = String::from("/other"),
            |b| b.rootfs_tree_digest = [9u8; 32],
            |b| b.rootfs_uses_kernel_fallback = true,
            |b| {
                b.mounts.push(OciImportMount {
                    kind: MountKind::BIND,
                    flags: 0,
                    source: String::from("/bundle/assets"),
                    source_tree_digest: [7u8; 32],
                    target: String::from("/assets"),
                    fstype: String::from("bind"),
                    options: String::new(),
                })
            },
        ];
        for (row, change) in change.into_iter().enumerate() {
            let mut bundle = dummy_bundle();
            change(&mut bundle);
            assert_ne!(
                digest,
                compute_import_digest(&bundle, bundle.env.as_slice()),
                "row {row}"
            );
        }
    }

    #[test]
    fn resolve_bundle_path_has_no_special_case() {
        let _guard = OCI_GLOBAL_FS_TEST_LOCK.lock();
        fs::init_global_fs_with_device(Box::new(fs::RamDisk::new(256 * 1024)));
        let err = resolve_oci_bundle(NamespaceId::root(), "/bundle").expect_err("must reject");
        assert_eq!(err, OciResolveError::MissingConfig);
    }

    #[test]
    fn compute_launch_digest_changes_when_request_env_changes() {
        let bundle = dummy_bundle();
        let lhs = compute_launch_digest(&bundle, &[], None);
        let rhs = compute_launch_digest(&bundle, &[String::from("A=2")], None);
        assert_ne!(lhs, rhs);
    }

    #[test]
    fn compute_launch_digest_changes_when_runtime_hints_change() {
        let bundle = dummy_bundle();
        let lhs = compute_launch_digest(
            &bundle,
            &[],
            Some(&OciRuntimeEnvHints {
                profile: AppRuntimeProfile::GTK4_STRICT,
                wayland_required: true,
                wayland_socket_name: Some("wayland-0"),
                wayland_app_id: Some("org.example.App"),
                package_app_id: Some("org.example.App"),
                dbus_internal_bus: true,
                ime_enabled: false,
                ime_method: None,
            }),
        );
        let rhs = compute_launch_digest(
            &bundle,
            &[],
            Some(&OciRuntimeEnvHints {
                profile: AppRuntimeProfile::GTK4_RELAXED,
                wayland_required: true,
                wayland_socket_name: Some("wayland-1"),
                wayland_app_id: Some("org.example.App"),
                package_app_id: Some("org.example.App"),
                dbus_internal_bus: true,
                ime_enabled: false,
                ime_method: None,
            }),
        );
        assert_ne!(lhs, rhs);
    }

    #[test]
    fn wayland_debug_client_request_env_preserves_v3_v2_digest_parity() {
        let mut bundle = dummy_bundle();
        bundle.env = vec![String::from("LANG=C"), String::from("WAYLAND_DEBUG=client")];
        let hints = OciRuntimeEnvHints {
            profile: AppRuntimeProfile::GTK4_STRICT,
            wayland_required: true,
            wayland_socket_name: Some("wayland-0"),
            wayland_app_id: Some("org.gtk.Demo4"),
            package_app_id: Some("org.gtk.Demo4"),
            dbus_internal_bus: false,
            ime_enabled: false,
            ime_method: None,
        };
        let request_env =
            digest_safe_wayland_debug_request_env(bundle.env.as_slice(), &hints, false);
        assert_eq!(request_env, vec![String::from("WAYLAND_DEBUG=client")]);

        let producer_final_env =
            finalize_launch_env(bundle.env.as_slice(), request_env.as_slice(), Some(&hints));
        let v3_request_env = finalize_launch_env(&[], request_env.as_slice(), Some(&hints));
        let v2_merged_env =
            finalize_launch_env(bundle.env.as_slice(), v3_request_env.as_slice(), None);
        assert_eq!(producer_final_env, v2_merged_env);
        assert!(
            !v2_merged_env
                .iter()
                .any(|item| item.starts_with("LD_PRELOAD="))
        );
        assert!(
            !v2_merged_env
                .iter()
                .any(|item| item.contains("KAGIROI_WAYLAND_PREBLOCK"))
        );
        assert_eq!(
            compute_launch_digest(&bundle, request_env.as_slice(), Some(&hints)),
            compute_import_digest(&bundle, v2_merged_env.as_slice())
        );
    }

    #[test]
    fn wayland_debug_request_env_is_gtk_only_and_no_debug_stays_compact() {
        let bundle = dummy_bundle();
        let gtk_hints = OciRuntimeEnvHints {
            profile: AppRuntimeProfile::GTK4_RELAXED,
            wayland_required: true,
            wayland_socket_name: Some("wayland-0"),
            wayland_app_id: Some("org.gtk.Demo4"),
            package_app_id: Some("org.gtk.Demo4"),
            dbus_internal_bus: false,
            ime_enabled: false,
            ime_method: None,
        };
        assert!(
            digest_safe_wayland_debug_request_env(bundle.env.as_slice(), &gtk_hints, false)
                .is_empty()
        );
        assert_eq!(
            digest_safe_wayland_debug_request_env(bundle.env.as_slice(), &gtk_hints, true),
            vec![String::from("WAYLAND_DEBUG=client")]
        );

        let none_hints = OciRuntimeEnvHints {
            profile: AppRuntimeProfile::NONE,
            wayland_required: false,
            wayland_socket_name: None,
            wayland_app_id: None,
            package_app_id: None,
            dbus_internal_bus: false,
            ime_enabled: false,
            ime_method: None,
        };
        let none_env = digest_safe_wayland_debug_request_env(
            &[String::from("WAYLAND_DEBUG=client")],
            &none_hints,
            true,
        );
        assert!(none_env.is_empty());
        let final_env = finalize_launch_env(&[], none_env.as_slice(), Some(&none_hints));
        assert!(!final_env.iter().any(|item| item.starts_with("LD_PRELOAD=")));
        assert!(
            !final_env
                .iter()
                .any(|item| item.contains("KAGIROI_WAYLAND_PREBLOCK"))
        );
    }

    #[test]
    fn finalize_launch_env_sets_the_gsk_renderer_only_for_gtk4() {
        for (profile, expected) in [
            (AppRuntimeProfile::GTK4_STRICT, true),
            (AppRuntimeProfile::GTK4_RELAXED, true),
            (AppRuntimeProfile::NONE, false),
        ] {
            let id = expected.then_some("org.gtk.Demo4");
            let env = finalize_launch_env(
                &[],
                &[],
                Some(&OciRuntimeEnvHints {
                    profile,
                    wayland_required: expected,
                    wayland_socket_name: expected.then_some("wayland-0"),
                    wayland_app_id: id,
                    package_app_id: id,
                    dbus_internal_bus: false,
                    ime_enabled: false,
                    ime_method: None,
                }),
            );
            assert_eq!(env.iter().any(|v| v == "GSK_RENDERER=cairo"), expected);
        }
    }

    #[test]
    fn finalize_launch_env_keeps_profile_none_package_id_out_of_wayland_identity() {
        let env = finalize_launch_env(
            &[],
            &[],
            Some(&OciRuntimeEnvHints {
                profile: AppRuntimeProfile::NONE,
                wayland_required: false,
                wayland_socket_name: None,
                wayland_app_id: None,
                package_app_id: Some("org.example.Cli"),
                dbus_internal_bus: false,
                ime_enabled: false,
                ime_method: None,
            }),
        );
        assert!(!env.iter().any(|item| item.starts_with("KAGIROI_APP_ID=")));
        assert!(!env.iter().any(|item| item.starts_with("G_APPLICATION_ID=")));
        assert!(
            !env.iter()
                .any(|item| item.starts_with("GTK_APPLICATION_ID="))
        );
    }

    #[test]
    fn finalize_launch_env_preserves_explicit_gsk_renderer_for_gtk4() {
        let env = finalize_launch_env(
            &[],
            &[String::from("GSK_RENDERER=ngl")],
            Some(&OciRuntimeEnvHints {
                profile: AppRuntimeProfile::GTK4_STRICT,
                wayland_required: true,
                wayland_socket_name: Some("wayland-0"),
                wayland_app_id: Some("org.gtk.Demo4"),
                package_app_id: Some("org.gtk.Demo4"),
                dbus_internal_bus: false,
                ime_enabled: false,
                ime_method: None,
            }),
        );
        assert!(env.iter().any(|item| item == "GSK_RENDERER=ngl"));
        assert!(!env.iter().any(|item| item == "GSK_RENDERER=cairo"));
    }

    #[test]
    fn resolve_oci_bundle_missing_entry_is_fail_closed() {
        let _guard = OCI_GLOBAL_FS_TEST_LOCK.lock();
        fs::init_global_fs_with_device(Box::new(fs::RamDisk::new(256 * 1024)));
        let err = resolve_oci_config(
            NamespaceId::root(),
            "/apps/oci/demo.bundle",
            OciConfig {
                process: Some(OciProcess {
                    args: Some(vec![String::from("/bin/app")]),
                    env: None,
                    cwd: Some(String::from("/")),
                }),
                root: Some(OciRoot {
                    path: String::from("rootfs"),
                    readonly: None,
                }),
                mounts: None,
            },
        )
        .expect_err("missing entry must fail");
        assert_eq!(err, OciResolveError::MissingEntry);
    }

    #[test]
    fn parse_oci_config_supports_borrowed_string_bridge() {
        let config = br#"{
            "root": {"path":"rootfs","readonly":false},
            "process": {
                "args": ["/usr/bin/gtk4-demo"],
                "env": ["GDK_BACKEND=wayland","NO_AT_BRIDGE=1"],
                "cwd": "/"
            },
            "mounts": [
                {"destination":"/proc","type":"proc"},
                {"destination":"/tmp","type":"tmpfs","options":["size=16m"]}
            ]
        }"#;

        let parsed = parse_oci_config(config).expect("parse");
        let process = parsed.process.expect("process");
        let root = parsed.root.expect("root");
        let mounts = parsed.mounts.expect("mounts");

        assert_eq!(root.path, "rootfs");
        assert_eq!(
            process.args.unwrap_or_default(),
            vec![String::from("/usr/bin/gtk4-demo")]
        );
        assert_eq!(
            process.env.unwrap_or_default(),
            vec![
                String::from("GDK_BACKEND=wayland"),
                String::from("NO_AT_BRIDGE=1")
            ]
        );
        assert_eq!(process.cwd.as_deref(), Some("/"));
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].destination, "/proc");
        assert_eq!(mounts[1].options.as_ref().map(|opts| opts.len()), Some(1));
        assert_eq!(
            mounts[1]
                .options
                .as_ref()
                .and_then(|opts| opts.first())
                .map(|opt| opt.as_str()),
            Some("size=16m")
        );
    }

    #[test]
    fn import_digest_changes_when_non_entry_rootfs_file_changes() {
        let _guard = OCI_GLOBAL_FS_TEST_LOCK.lock();
        fs::init_global_fs_with_device(Box::new(fs::RamDisk::new(512 * 1024)));
        fs::global_fs()
            .write_all_for_namespace(
                NamespaceId::root(),
                "/apps/oci/demo.bundle/rootfs/bin/app",
                b"\x7fELFdemo",
            )
            .expect("write entry");
        fs::global_fs()
            .write_all_for_namespace(
                NamespaceId::root(),
                "/apps/oci/demo.bundle/rootfs/lib/libhelper.so",
                b"helper-v1",
            )
            .expect("write helper");
        let config = OciConfig {
            process: Some(OciProcess {
                args: Some(vec![String::from("/bin/app")]),
                env: Some(vec![String::from("A=1")]),
                cwd: Some(String::from("/")),
            }),
            root: Some(OciRoot {
                path: String::from("rootfs"),
                readonly: None,
            }),
            mounts: None,
        };
        let before = resolve_oci_config(NamespaceId::root(), "/apps/oci/demo.bundle", config)
            .expect("resolve before")
            .import_digest;
        fs::global_fs()
            .write_all_for_namespace(
                NamespaceId::root(),
                "/apps/oci/demo.bundle/rootfs/lib/libhelper.so",
                b"helper-v2",
            )
            .expect("rewrite helper");
        let after = resolve_oci_config(
            NamespaceId::root(),
            "/apps/oci/demo.bundle",
            OciConfig {
                process: Some(OciProcess {
                    args: Some(vec![String::from("/bin/app")]),
                    env: Some(vec![String::from("A=1")]),
                    cwd: Some(String::from("/")),
                }),
                root: Some(OciRoot {
                    path: String::from("rootfs"),
                    readonly: None,
                }),
                mounts: None,
            },
        )
        .expect("resolve after")
        .import_digest;
        assert_ne!(before, after);
    }

    #[test]
    fn detect_image_kind_rejects_unknown_bytes() {
        let err = detect_image_kind(b"not-an-image").expect_err("must reject");
        assert_eq!(err, OciResolveError::UnsupportedImage);
    }
}

pub fn build_oci_user_config(
    profile: AppRuntimeProfile,
    wayland_debug: Option<&str>,
) -> alloc::string::String {
    build_oci_user_config_with_root_mode(profile, wayland_debug, false)
}

fn build_oci_user_config_with_root_mode(
    profile: AppRuntimeProfile,
    wayland_debug: Option<&str>,
    readonly: bool,
) -> alloc::string::String {
    let (exec_path, env_json) = if profile == AppRuntimeProfile::NONE {
        let env_json = match wayland_debug {
            Some("client") => alloc::string::String::from("[\"WAYLAND_DEBUG=client\"]"),
            _ => alloc::string::String::from("[]"),
        };
        ("/bin/sh", env_json)
    } else if profile == AppRuntimeProfile::GTK4_STRICT
        || profile == AppRuntimeProfile::GTK4_RELAXED
    {
        let env_json = match wayland_debug {
            Some("client") => alloc::string::String::from(
                "[\"GDK_BACKEND=wayland\",\"GSETTINGS_BACKEND=memory\",\"GIO_USE_VFS=local\",\"GTK_USE_PORTAL=0\",\"GTK_A11Y=none\",\"GSK_RENDERER=cairo\",\"NO_AT_BRIDGE=1\",\"WAYLAND_DEBUG=client\"]",
            ),
            _ => alloc::string::String::from(
                "[\"GDK_BACKEND=wayland\",\"GSETTINGS_BACKEND=memory\",\"GIO_USE_VFS=local\",\"GTK_USE_PORTAL=0\",\"GTK_A11Y=none\",\"GSK_RENDERER=cairo\",\"NO_AT_BRIDGE=1\"]",
            ),
        };
        ("/usr/bin/gtk4-demo", env_json)
    } else {
        let env_json = match wayland_debug {
            Some("client") => alloc::string::String::from("[\"WAYLAND_DEBUG=client\"]"),
            _ => alloc::string::String::from("[]"),
        };
        ("/bin/sh", env_json)
    };
    alloc::format!(
        "{{\"root\":{{\"path\":\"rootfs\",\"readonly\":{}}},\"process\":{{\"args\":[\"{}\"],\"env\":{},\"cwd\":\"/\"}},\"mounts\":[{{\"destination\":\"/proc\",\"type\":\"proc\"}},{{\"destination\":\"/tmp\",\"type\":\"tmpfs\",\"options\":[\"size=16m\"]}}]}}",
        readonly,
        exec_path,
        env_json.as_str()
    )
}
