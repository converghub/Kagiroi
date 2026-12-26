extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use abi::namespace::NamespaceId;
use abi::spawn::{ImageKind, MountKind};
use importer_host::storage_dev as importer_storage_dev;
use ioos::oci::OciResolveError;
use kagiroi_compat_rt as importer_host;
use libos_common::Error;

#[derive(Debug)]
pub enum ImportError {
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

impl From<Error> for ImportError {
    fn from(err: Error) -> Self {
        ImportError::Io(err)
    }
}

#[derive(Debug)]
pub struct ImportMount {
    pub kind: MountKind,
    pub flags: u32,
    pub source: String,
    pub source_tree_digest: [u8; 32],
    pub target: String,
    pub fstype: String,
    pub options: String,
}

#[derive(Debug)]
pub struct OciImportResult {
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
    pub mounts: Vec<ImportMount>,
    pub import_digest: [u8; 32],
}

pub fn import_oci_bundle(
    namespace: NamespaceId,
    bundle_path: &str,
) -> Result<OciImportResult, ImportError> {
    let bundle = bundle_path.trim();
    if bundle.is_empty() {
        return Err(ImportError::InvalidPath);
    }
    if !importer_storage_dev::is_global_logfs_mounted() {
        // The importer only needs a storage-backed global_fs instance. Namespace-specific path
        // resolution still happens via read_all_for_namespace(namespace, ...), so mounting against
        // the target app namespace just trips cross-fs ACLs before bundle resolution begins.
        match importer_host::mount_global_logfs(
            NamespaceId::root(),
            importer_host::DEFAULT_STORAGE_CAPACITY,
        ) {
            Ok(_) => {}
            Err(err) => return Err(ImportError::Io(err)),
        }
    }
    let resolved = ioos::oci::resolve_oci_bundle(namespace, bundle).map_err(map_resolve_error)?;
    Ok(OciImportResult {
        image_kind: resolved.image_kind,
        image_bytes: resolved.image_bytes,
        argv: resolved.argv,
        env: resolved.env,
        cwd: resolved.cwd,
        rootfs_path: resolved.rootfs_path,
        rootfs_tree_digest: resolved.rootfs_tree_digest,
        rootfs_uses_kernel_fallback: resolved.rootfs_uses_kernel_fallback,
        rootfs_flags: resolved.rootfs_flags,
        rootfs_options: resolved.rootfs_options,
        mounts: resolved
            .mounts
            .into_iter()
            .map(|mount| ImportMount {
                kind: mount.kind,
                flags: mount.flags,
                source: mount.source,
                source_tree_digest: mount.source_tree_digest,
                target: mount.target,
                fstype: mount.fstype,
                options: mount.options,
            })
            .collect(),
        import_digest: resolved.import_digest,
    })
}

fn map_resolve_error(err: OciResolveError) -> ImportError {
    match err {
        OciResolveError::InvalidPath => ImportError::InvalidPath,
        OciResolveError::MissingConfig => ImportError::MissingConfig,
        OciResolveError::InvalidConfig => ImportError::InvalidConfig,
        OciResolveError::MissingRoot => ImportError::MissingRoot,
        OciResolveError::AbsoluteRootPath => ImportError::AbsoluteRootPath,
        OciResolveError::MissingProcess => ImportError::MissingProcess,
        OciResolveError::MissingEntry => ImportError::MissingEntry,
        OciResolveError::UnsupportedImage => ImportError::UnsupportedImage,
        OciResolveError::AbsoluteMountSource => ImportError::AbsoluteMountSource,
        OciResolveError::Io(io) => ImportError::Io(io),
    }
}
