//! V3 explicitly selects this codec using IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1.
//! A decoded envelope is untrusted data, not source/namespace/launch authority.
//! Shared path bytes are never sniffed or decoded through this format.
extern crate alloc;
use abi::namespace::NamespaceId;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub const HEADER_BYTES: usize = 96;
pub const MAX_BUNDLE_REF_BYTES: usize = 128;
pub const MAX_CONFIG_BYTES: usize = 2048;
pub use libos_common::mac_graphics_gtk_surface::{GTK_APP_ID, GTK_ENTRY_PATH, GTK_ENTRY_SHA256};
pub const KERNEL_ONLY_OPTION: &str = "kagiroi-kernel-rootfs-only=1";
const MAGIC: &[u8; 8] = b"KGOCIS01";
const VERSION: u16 = 1;
const KERNEL_READONLY_SOURCE: u16 = 1;

pub fn gtk_config() -> alloc::string::String {
    super::build_oci_user_config_with_root_mode(
        abi::spawn::AppRuntimeProfile::GTK4_STRICT,
        None,
        true,
    )
}

pub fn gtk_runtime_hints() -> super::OciRuntimeEnvHints<'static> {
    super::OciRuntimeEnvHints {
        profile: abi::spawn::AppRuntimeProfile::GTK4_STRICT,
        wayland_required: true,
        wayland_socket_name: None,
        wayland_app_id: Some(GTK_APP_ID),
        package_app_id: Some(GTK_APP_ID),
        dbus_internal_bus: true,
        ime_enabled: true,
        ime_method: Some("ime"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecError {
    Header,
    Version,
    SourceKind,
    Reserved,
    Size,
    BundleRef,
    Digest,
    Allocation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveError {
    Codec(CodecError),
    Namespace,
    BundleRef,
    Config,
    EntryClaim,
    EntryMissing,
    EntryDigest,
    EntryKind,
}

/// Resolve the fixed GTK source through an explicitly supplied kernel reader.
/// The actual returned entry bytes are hashed; decoding a digest claim cannot
/// substitute a private/shared FS entry or authorize process creation.
pub fn resolve_gtk_source(
    bytes: &[u8],
    namespace: NamespaceId,
    bundle_ref: &str,
    read_kernel: impl FnOnce(&str) -> Option<Vec<u8>>,
) -> Result<super::OciResolvedBundle, ResolveError> {
    use abi::spawn::{ImageKind, MOUNT_FLAG_RO};
    use alloc::string::ToString;
    let source = SealedKernelConfigV1::decode(bytes).map_err(ResolveError::Codec)?;
    if namespace.raw() != libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID
        || source.namespace != namespace
    {
        return Err(ResolveError::Namespace);
    }
    let canonical_ref = super::user_bundle_ref(Some(GTK_APP_ID), "");
    if source.bundle_ref != bundle_ref || bundle_ref != canonical_ref {
        return Err(ResolveError::BundleRef);
    }
    let config = gtk_config();
    if source.config_bytes != config.as_bytes() {
        return Err(ResolveError::Config);
    }
    if source.expected_entry_sha256 != GTK_ENTRY_SHA256 {
        return Err(ResolveError::EntryClaim);
    }
    let image_bytes = read_kernel(GTK_ENTRY_PATH).ok_or(ResolveError::EntryMissing)?;
    if <[u8; 32]>::from(Sha256::digest(&image_bytes)) != GTK_ENTRY_SHA256 {
        return Err(ResolveError::EntryDigest);
    }
    let image_kind = super::detect_image_kind(&image_bytes).map_err(|_| ResolveError::EntryKind)?;
    if image_kind != ImageKind::ELF {
        return Err(ResolveError::EntryKind);
    }
    let parsed = super::parse_oci_config(source.config_bytes).map_err(|_| ResolveError::Config)?;
    let process = parsed.process.ok_or(ResolveError::Config)?;
    let argv = process.args.ok_or(ResolveError::Config)?;
    if argv.len() != 1 || argv[0] != GTK_ENTRY_PATH {
        return Err(ResolveError::Config);
    }
    let mut mounts = Vec::new();
    for mount in parsed.mounts.unwrap_or_default() {
        let mapped = super::parse_mount(bundle_ref, mount).map_err(|_| ResolveError::Config)?;
        if mapped.kind == abi::spawn::MountKind::BIND {
            return Err(ResolveError::Config);
        }
        mounts.push(mapped);
    }
    // This stamp identifies the selected reader/entry, not an immutable
    // whole-tree guarantee. The run's rootfs/ELF fences remain separate.
    let mut stamp = Sha256::new();
    stamp.update(b"KAGIROI_EXPLICIT_KERNEL_OCI_SOURCE_V1");
    stamp.update(GTK_ENTRY_SHA256);
    let mut resolved = super::OciResolvedBundle {
        bundle_ref: bundle_ref.to_string(),
        image_kind,
        image_bytes,
        argv,
        env: process.env.unwrap_or_default(),
        cwd: process.cwd.unwrap_or_else(|| "/".to_string()),
        rootfs_path: super::join_path(bundle_ref, "rootfs"),
        rootfs_tree_digest: stamp.finalize().into(),
        // Existing downstream metadata denotes kernel-sourced main bytes.
        // The explicit kernel-only option, not this historical bool, selects
        // the interpreter reader for this source.
        rootfs_uses_kernel_fallback: true,
        rootfs_flags: MOUNT_FLAG_RO,
        rootfs_options: KERNEL_ONLY_OPTION.to_string(),
        mounts,
        import_digest: [0; 32],
    };
    resolved.import_digest = super::compute_import_digest(&resolved, &resolved.env);
    Ok(resolved)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SealedKernelConfigV1<'a> {
    pub namespace: NamespaceId,
    pub bundle_ref: &'a str,
    pub config_bytes: &'a [u8],
    pub config_sha256: [u8; 32],
    pub expected_entry_sha256: [u8; 32],
}

fn check_lengths(bundle: usize, config: usize) -> Result<usize, CodecError> {
    if bundle == 0 || bundle > MAX_BUNDLE_REF_BYTES || config == 0 || config > MAX_CONFIG_BYTES {
        return Err(CodecError::Size);
    }
    HEADER_BYTES
        .checked_add(bundle)
        .and_then(|len| len.checked_add(config))
        .ok_or(CodecError::Size)
}

impl<'a> SealedKernelConfigV1<'a> {
    pub fn encode(
        namespace: NamespaceId,
        bundle_ref: &str,
        config_bytes: &[u8],
        expected_entry_sha256: [u8; 32],
    ) -> Result<Vec<u8>, CodecError> {
        let size = check_lengths(bundle_ref.len(), config_bytes.len())?;
        if bundle_ref.as_bytes().contains(&0) {
            return Err(CodecError::BundleRef);
        }
        if expected_entry_sha256 == [0; 32] {
            return Err(CodecError::Digest);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| CodecError::Allocation)?;
        bytes.resize(HEADER_BYTES, 0);
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8..10].copy_from_slice(&VERSION.to_le_bytes());
        bytes[10..12].copy_from_slice(&KERNEL_READONLY_SOURCE.to_le_bytes());
        bytes[12..16].copy_from_slice(&namespace.raw().to_le_bytes());
        bytes[16..20].copy_from_slice(&(bundle_ref.len() as u32).to_le_bytes());
        bytes[20..24].copy_from_slice(&(config_bytes.len() as u32).to_le_bytes());
        bytes[32..64].copy_from_slice(&Sha256::digest(config_bytes));
        bytes[64..96].copy_from_slice(&expected_entry_sha256);
        bytes.extend_from_slice(bundle_ref.as_bytes());
        bytes.extend_from_slice(config_bytes);
        Ok(bytes)
    }

    pub fn decode(bytes: &'a [u8]) -> Result<Self, CodecError> {
        if bytes.len() < HEADER_BYTES || &bytes[..8] != MAGIC {
            return Err(CodecError::Header);
        }
        if u16::from_le_bytes(bytes[8..10].try_into().unwrap()) != VERSION {
            return Err(CodecError::Version);
        }
        if u16::from_le_bytes(bytes[10..12].try_into().unwrap()) != KERNEL_READONLY_SOURCE {
            return Err(CodecError::SourceKind);
        }
        if bytes[24..32].iter().any(|&byte| byte != 0) {
            return Err(CodecError::Reserved);
        }
        let namespace = NamespaceId::new(u32::from_le_bytes(bytes[12..16].try_into().unwrap()));
        let bundle_len = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
        let config_len = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
        if check_lengths(bundle_len, config_len)? != bytes.len() {
            return Err(CodecError::Size);
        }
        let config_offset = HEADER_BYTES + bundle_len;
        let bundle_ref = core::str::from_utf8(&bytes[HEADER_BYTES..config_offset])
            .map_err(|_| CodecError::BundleRef)?;
        if bundle_ref.as_bytes().contains(&0) {
            return Err(CodecError::BundleRef);
        }
        let config_bytes = &bytes[config_offset..];
        let config_sha256: [u8; 32] = bytes[32..64].try_into().unwrap();
        let expected_entry_sha256: [u8; 32] = bytes[64..96].try_into().unwrap();
        if config_sha256 != <[u8; 32]>::from(Sha256::digest(config_bytes))
            || expected_entry_sha256 == [0; 32]
        {
            return Err(CodecError::Digest);
        }
        Ok(Self {
            namespace,
            bundle_ref,
            config_bytes,
            config_sha256,
            expected_entry_sha256,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire() -> Vec<u8> {
        SealedKernelConfigV1::encode(
            NamespaceId::new(3),
            "/user/gtk.bundle",
            b"{\"process\":{}}",
            [0x18; 32],
        )
        .unwrap()
    }

    fn gtk_wire(
        namespace: NamespaceId,
        bundle_ref: &str,
        config: &[u8],
        entry: [u8; 32],
    ) -> Vec<u8> {
        SealedKernelConfigV1::encode(namespace, bundle_ref, config, entry).unwrap()
    }

    #[test]
    fn sealed_config_declares_readonly_while_shared_config_bytes_are_preserved() {
        let shared =
            super::super::build_oci_user_config(abi::spawn::AppRuntimeProfile::GTK4_STRICT, None);
        let sealed = gtk_config();
        assert_eq!(
            sealed.replacen("\"readonly\":true", "\"readonly\":false", 1),
            shared
        );
        assert_eq!(
            super::super::parse_oci_config(sealed.as_bytes())
                .unwrap()
                .root
                .unwrap()
                .readonly,
            Some(true)
        );
        assert_eq!(
            super::super::parse_oci_config(shared.as_bytes())
                .unwrap()
                .root
                .unwrap()
                .readonly,
            Some(false)
        );
        let canonical = super::super::user_bundle_ref(Some(GTK_APP_ID), "");
        let namespace = NamespaceId::new(3);
        let bytes = gtk_wire(namespace, &canonical, shared.as_bytes(), GTK_ENTRY_SHA256);
        assert!(matches!(
            resolve_gtk_source(&bytes, namespace, &canonical, |_| panic!(
                "writable source config reached reader"
            )),
            Err(ResolveError::Config)
        ));
    }

    #[test]
    fn fixed_resolver_rejects_namespace_and_noncanonical_ref_before_read() {
        let canonical = super::super::user_bundle_ref(Some(GTK_APP_ID), "");
        let config = gtk_config();
        for namespace in [
            NamespaceId::new(0),
            NamespaceId::unbound(),
            NamespaceId::new(4),
        ] {
            let bytes = gtk_wire(namespace, &canonical, config.as_bytes(), GTK_ENTRY_SHA256);
            assert!(matches!(
                resolve_gtk_source(&bytes, namespace, &canonical, |_| panic!(
                    "invalid namespace reached reader"
                )),
                Err(ResolveError::Namespace)
            ));
        }
        for bundle_ref in [
            "/user/other.bundle",
            "/user/../gtk.bundle",
            "/user//gtk.bundle",
        ] {
            let namespace = NamespaceId::new(3);
            let bytes = gtk_wire(namespace, bundle_ref, config.as_bytes(), GTK_ENTRY_SHA256);
            assert!(matches!(
                resolve_gtk_source(&bytes, namespace, bundle_ref, |_| panic!(
                    "noncanonical ref reached reader"
                )),
                Err(ResolveError::BundleRef)
            ));
        }
    }

    #[test]
    fn fixed_resolver_rejects_config_and_entry_claim_before_read() {
        let canonical = super::super::user_bundle_ref(Some(GTK_APP_ID), "");
        let config = gtk_config();
        let namespace = NamespaceId::new(3);
        let altered = gtk_wire(
            namespace,
            &canonical,
            b"{\"process\":{\"args\":[\"/bin/sh\"]}}",
            GTK_ENTRY_SHA256,
        );
        assert!(matches!(
            resolve_gtk_source(&altered, namespace, &canonical, |_| panic!(
                "altered config reached reader"
            )),
            Err(ResolveError::Config)
        ));
        let altered = gtk_wire(namespace, &canonical, config.as_bytes(), [0x42; 32]);
        assert!(matches!(
            resolve_gtk_source(&altered, namespace, &canonical, |_| panic!(
                "altered entry claim reached reader"
            )),
            Err(ResolveError::EntryClaim)
        ));
    }

    #[test]
    fn fixed_resolver_missing_entry_and_same_path_shadow_cannot_satisfy_pin() {
        let canonical = super::super::user_bundle_ref(Some(GTK_APP_ID), "");
        let config = gtk_config();
        let namespace = NamespaceId::new(3);
        let bytes = gtk_wire(namespace, &canonical, config.as_bytes(), GTK_ENTRY_SHA256);
        assert!(matches!(
            resolve_gtk_source(&bytes, namespace, &canonical, |path| {
                assert_eq!(path, GTK_ENTRY_PATH);
                None
            }),
            Err(ResolveError::EntryMissing)
        ));
        assert!(matches!(
            resolve_gtk_source(&bytes, namespace, &canonical, |path| {
                assert_eq!(path, GTK_ENTRY_PATH);
                Some(b"\x7fELFshadow".to_vec())
            }),
            Err(ResolveError::EntryDigest)
        ));
    }

    #[test]
    #[ignore = "requires approved dist/compat/rootfs.cpio and --features embed-rootfs-cpio; host-only"]
    fn pinned_rootfs_source_resolves_actual_gtk_entry_and_launch_digest() {
        let canonical = super::super::user_bundle_ref(Some(GTK_APP_ID), "");
        let config = gtk_config();
        let namespace = NamespaceId::new(3);
        let bytes = gtk_wire(namespace, &canonical, config.as_bytes(), GTK_ENTRY_SHA256);
        let resolved = resolve_gtk_source(
            &bytes,
            namespace,
            &canonical,
            crate::elf::read_kernel_rootfs_only_file,
        )
        .unwrap();
        assert_eq!(
            <[u8; 32]>::from(Sha256::digest(&resolved.image_bytes)),
            GTK_ENTRY_SHA256
        );
        assert_eq!(resolved.argv.as_slice(), [GTK_ENTRY_PATH]);
        assert_eq!(resolved.rootfs_options, KERNEL_ONLY_OPTION);
        assert_eq!(resolved.rootfs_flags, abi::spawn::MOUNT_FLAG_RO);
        let digest =
            super::super::compute_launch_digest(&resolved, &[], Some(&gtk_runtime_hints()));
        let mut changed = resolved.clone();
        changed.rootfs_options.clear();
        assert_ne!(
            digest,
            super::super::compute_launch_digest(&changed, &[], Some(&gtk_runtime_hints()))
        );
    }

    #[test]
    fn explicit_codec_preserves_untrusted_source_fields_and_exact_payload() {
        let wire = wire();
        let source = SealedKernelConfigV1::decode(&wire).unwrap();
        assert_eq!(source.namespace, NamespaceId::new(3));
        assert_eq!(source.bundle_ref, "/user/gtk.bundle");
        assert_eq!(source.config_bytes, b"{\"process\":{}}");
        assert_eq!(
            source.config_sha256,
            <[u8; 32]>::from(Sha256::digest(source.config_bytes))
        );
        assert_eq!(source.expected_entry_sha256, [0x18; 32]);
    }

    #[test]
    fn decoder_rejects_magic_version_source_reserved_digest_and_trailing_bytes() {
        for field in 0..7 {
            let mut wire = wire();
            match field {
                0 => wire[0] ^= 1,
                1 => wire[8] = 2,
                2 => wire[10] = 2,
                3 => wire[24] = 1,
                4 => wire[32] ^= 1,
                5 => wire[64..96].fill(0),
                _ => wire.push(0),
            }
            assert!(SealedKernelConfigV1::decode(&wire).is_err());
        }
        let wire = wire();
        for len in 0..wire.len() {
            assert!(SealedKernelConfigV1::decode(&wire[..len]).is_err());
        }
    }

    #[test]
    fn encoder_and_decoder_enforce_independent_ref_config_and_utf8_bounds() {
        assert!(SealedKernelConfigV1::encode(NamespaceId::new(3), "", b"{}", [1; 32]).is_err());
        assert!(SealedKernelConfigV1::encode(NamespaceId::new(3), "/ref", &[], [1; 32]).is_err());
        assert!(
            SealedKernelConfigV1::encode(
                NamespaceId::new(3),
                "/ref",
                &[0; MAX_CONFIG_BYTES + 1],
                [1; 32]
            )
            .is_err()
        );
        assert!(
            SealedKernelConfigV1::encode(NamespaceId::new(3), "/ref\0tail", b"{}", [1; 32])
                .is_err()
        );
        let mut bytes = wire();
        bytes[HEADER_BYTES] = 0xff;
        assert_eq!(
            SealedKernelConfigV1::decode(&bytes),
            Err(CodecError::BundleRef)
        );
        let mut bytes = wire();
        bytes[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(SealedKernelConfigV1::decode(&bytes), Err(CodecError::Size));
    }

    #[test]
    fn codec_never_substitutes_or_admits_namespace_or_entry_digest_claims() {
        for namespace in [NamespaceId::root(), NamespaceId::unbound()] {
            let bytes = SealedKernelConfigV1::encode(namespace, "/ref", b"{}", [0x42; 32]).unwrap();
            let data = SealedKernelConfigV1::decode(&bytes).unwrap();
            assert_eq!(data.namespace, namespace); // consumer must reject these
            assert_eq!(data.expected_entry_sha256, [0x42; 32]); // not entry verification
        }
    }
}
