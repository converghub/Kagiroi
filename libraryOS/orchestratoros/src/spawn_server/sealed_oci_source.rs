//! Explicit V3 source admission before any process effect. The external V2
//! decoder rejects this source flag; only verified entry bytes reach V2 here.
extern crate alloc;
use abi::spawn::*;
use ioos::oci::sealed_kernel_config::{
    CodecError, GTK_APP_ID, GTK_ENTRY_SHA256, ResolveError, SealedKernelConfigV1,
};
use libos_common::spawn_request::SpawnRequestBuilderV2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AdmissionError {
    Policy,
    Source(CodecError),
    Resolve(ResolveError),
    Integrity,
    Build,
}

impl AdmissionError {
    pub(super) fn reason(self) -> u32 {
        match self {
            Self::Policy => SPAWN_REASON_POLICY_DENY,
            Self::Integrity
            | Self::Resolve(ResolveError::EntryClaim | ResolveError::EntryDigest) => {
                SPAWN_REASON_BAD_INTEGRITY
            }
            Self::Resolve(ResolveError::EntryMissing | ResolveError::EntryKind) => {
                SPAWN_REASON_BAD_IMAGE
            }
            Self::Source(_) | Self::Resolve(_) | Self::Build => SPAWN_REASON_BAD_REQUEST,
        }
    }
}

pub(super) fn selected(req: &SpawnRequestRefV3<'_>) -> bool {
    req.header.image.flags == IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1
}

pub(super) fn validate<'a>(
    req: &SpawnRequestRefV3<'a>,
) -> Result<SealedKernelConfigV1<'a>, AdmissionError> {
    if !selected(req)
        || req.header.image.kind != ImageKind::OCI
        || req.header.runtime != RuntimeId::LINUX
        || req.header.domain.entry.kind != EntryKind::NATIVE
        || req.header.sandbox.service_kind != SandboxServiceKind::USER
        || req.header.runtime_profile != AppRuntimeProfile::GTK4_STRICT
        || req.header.namespace_hint.raw()
            != libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID
        || req.header.integrity.policy != IntegrityPolicy::REQUIRE_HASH
        || req.integrity_hash_bytes().len() != 32
        || req.header.package_ref.store_kind != APP_PACKAGE_STORE_NIX
        || req.str_slice(req.header.package_ref.app_id) != GTK_APP_ID
        || req.str_slice(req.header.wayland.app_id) != GTK_APP_ID
        || !req.str_slice(req.header.wayland.socket_name).is_empty()
        || req.header.wayland.flags != WAYLAND_SESSION_FLAG_REQUIRED
        || req.header.dbus.flags != DBUS_POLICY_FLAG_INTERNAL_BUS
        || req.header.portal.flags != PORTAL_POLICY_FLAG_BRIDGE
        || req.header.ime.flags != IME_POLICY_FLAG_ENABLED
        || req.str_slice(req.header.ime.method) != "ime"
        || req.header.flags != 0
        || req.header.reserved0 != 0
        || req.header.reserved1 != 0
        || req.header.domain.entry.flags != 0
        || req.header.domain.flags != 0
        || req.header.domain.reserved != 0
        || req.header.sandbox.flags != 0
        || req.header.sandbox.reserved != 0
        || req.header.caps.flags != 0
        || req.header.integrity.flags != 0
        || req.header.integrity.hash_alg != 1 // ABI SHA-256
        || req.header.wayland.reserved0 != 0
        || req.header.rootfs.kind != RootFsKind::NONE
        || req.header.rootfs.flags != 0
        || !req.str_slice(req.header.rootfs.source).is_empty()
        || !req.str_slice(req.header.rootfs.options).is_empty()
        || !req.str_slice(req.header.cwd).is_empty()
        || req.event_rings().count() != 0
        || req.argv().count() != 0
        || req.env().count() != 0
        || req.mounts().count() != 0
        || req.caps_required().count() != 0
        || req.caps_optional().count() != 0
        || req
            .dbus_allow_services()
            .map(|s| req.str_slice(s))
            .ne(["portal"])
        || req.dbus_deny_services().count() != 0
        || req
            .portal_allowed_interfaces()
            .map(|s| req.str_slice(s))
            .ne(["file"])
    {
        return Err(AdmissionError::Policy);
    }
    let source = SealedKernelConfigV1::decode(req.image_bytes()).map_err(AdmissionError::Source)?;
    let package_ref = req.str_slice(req.header.package_ref.ref_name);
    let canonical_ref = ioos::oci::user_bundle_ref(Some(GTK_APP_ID), "");
    if source.namespace != req.header.namespace_hint
        || package_ref != canonical_ref
        || source.bundle_ref != package_ref
        || source.expected_entry_sha256 != GTK_ENTRY_SHA256
    {
        return Err(AdmissionError::Policy);
    }
    Ok(source)
}

pub(super) fn build_internal_v2(
    req: &SpawnRequestRefV3<'_>,
    read_kernel: impl FnOnce(&str) -> Option<alloc::vec::Vec<u8>>,
) -> Result<alloc::vec::Vec<u8>, AdmissionError> {
    let source = validate(req)?;
    let resolved = ioos::oci::sealed_kernel_config::resolve_gtk_source(
        req.image_bytes(),
        req.header.namespace_hint,
        source.bundle_ref,
        read_kernel,
    )
    .map_err(AdmissionError::Resolve)?;
    let hints = ioos::oci::sealed_kernel_config::gtk_runtime_hints();
    let digest = ioos::oci::compute_launch_digest(&resolved, &[], Some(&hints));
    if req.integrity_hash_bytes() != digest {
        return Err(AdmissionError::Integrity);
    }
    let env = ioos::oci::finalize_launch_env(&resolved.env, &[], Some(&hints));
    let mut builder = SpawnRequestBuilderV2::new();
    builder
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        // The V3 namespace binds the OCI source, not the new process. The
        // canonical user plan owns its distinct dynamic namespace lease.
        .set_namespace_hint(abi::namespace::NamespaceId::unbound())
        .set_budget(req.header.budget)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&GTK_ENTRY_SHA256)
        .set_image(ImageKind::ELF, &resolved.image_bytes)
        .set_rootfs_path_with_flags(
            &resolved.rootfs_path,
            Some(&resolved.rootfs_options),
            resolved.rootfs_flags,
        )
        .set_cwd(&resolved.cwd);
    for arg in &resolved.argv {
        builder.add_arg(arg);
    }
    for value in &env {
        builder.add_env(value);
    }
    for mount in &resolved.mounts {
        builder.add_mount(
            mount.kind,
            mount.flags,
            &mount.source,
            &mount.target,
            &mount.fstype,
            (!mount.options.is_empty()).then_some(mount.options.as_str()),
        );
    }
    builder.build().map_err(|_| AdmissionError::Build)
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::namespace::NamespaceId;
    use alloc::vec::Vec;
    use libos_common::spawn_request::SpawnRequestBuilderV3;
    use sha2::{Digest, Sha256};

    fn source(namespace: NamespaceId, bundle_ref: &str) -> Vec<u8> {
        let config = ioos::oci::sealed_kernel_config::gtk_config();
        SealedKernelConfigV1::encode(namespace, bundle_ref, config.as_bytes(), GTK_ENTRY_SHA256)
            .unwrap()
    }

    fn request<'a>(image: &'a [u8], bundle_ref: &str, hash: &'a [u8]) -> SpawnRequestBuilderV3<'a> {
        let mut builder = SpawnRequestBuilderV3::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::NATIVE)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_namespace_hint(NamespaceId::new(3))
            .set_image_with_flags(ImageKind::OCI, image, IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1)
            .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
            .set_integrity_hash(hash)
            .set_runtime_profile(AppRuntimeProfile::GTK4_STRICT)
            .set_wayland_session(None, Some(GTK_APP_ID), WAYLAND_SESSION_FLAG_REQUIRED)
            .set_dbus_flags(DBUS_POLICY_FLAG_INTERNAL_BUS)
            .add_dbus_allow_service("portal")
            .set_portal_flags(PORTAL_POLICY_FLAG_BRIDGE)
            .add_portal_allowed_interface("file")
            .set_ime_method(Some("ime"), IME_POLICY_FLAG_ENABLED)
            .set_package_nix(GTK_APP_ID, Some(bundle_ref));
        builder
    }

    #[test]
    fn sealed_admission_checks_actual_decoded_policy_and_canonical_source_ref() {
        let canonical = ioos::oci::user_bundle_ref(Some(GTK_APP_ID), "");
        let image = source(NamespaceId::new(3), &canonical);
        let bytes = request(&image, &canonical, &[0x42; 32]).build().unwrap();
        let req = validate_spawn_request_v3(&bytes).unwrap();
        assert!(validate(&req).is_ok());
        for bundle_ref in [
            "/user/other.bundle",
            "/user/../gtk.bundle",
            " /user/gtk.bundle",
        ] {
            let image = source(NamespaceId::new(3), bundle_ref);
            let bytes = request(&image, bundle_ref, &[0x42; 32]).build().unwrap();
            assert_eq!(
                validate(&validate_spawn_request_v3(&bytes).unwrap()),
                Err(AdmissionError::Policy)
            );
        }
        for namespace in [
            NamespaceId::new(0),
            NamespaceId::unbound(),
            NamespaceId::new(4),
        ] {
            let image = source(namespace, &canonical);
            let bytes = request(&image, &canonical, &[0x42; 32]).build().unwrap();
            assert_eq!(
                validate(&validate_spawn_request_v3(&bytes).unwrap()),
                Err(AdmissionError::Policy)
            );
        }
    }

    #[test]
    fn sealed_admission_rejects_unsupported_fields_before_kernel_read() {
        let canonical = ioos::oci::user_bundle_ref(Some(GTK_APP_ID), "");
        let image = source(NamespaceId::new(3), &canonical);
        for case in 0..8 {
            let mut builder = request(&image, &canonical, &[0x42; 32]);
            match case {
                0 => {
                    builder.set_cwd("/tmp");
                }
                1 => {
                    builder.add_arg("/bin/sh");
                }
                2 => {
                    builder.add_env("GSK_RENDERER=gl");
                }
                3 => {
                    builder.add_event_ring(EventRingSpecV1 {
                        ring_ptr: 0x1000,
                        ring_len: 4096,
                        ..EventRingSpecV1::default()
                    });
                }
                4 => {
                    builder.set_rootfs_path("/shared/rootfs", Some("rw"));
                }
                5 => {
                    builder.add_mount(MountKind::BIND, 0, "/shared", "/data", "bind", None);
                }
                6 => {
                    builder.add_required_cap(1, 1, abi::capability::CapabilityDomain::default());
                }
                _ => {
                    builder.add_optional_cap(1, 1, abi::capability::CapabilityDomain::default());
                }
            }
            let bytes = builder.build().unwrap();
            let req = validate_spawn_request_v3(&bytes).unwrap();
            assert_eq!(
                build_internal_v2(&req, |_| panic!("unsupported request reached reader")),
                Err(AdmissionError::Policy),
                "case {case}"
            );
        }
    }

    #[test]
    fn sealed_admission_rejects_header_extensions_instead_of_dropping_them() {
        let canonical = ioos::oci::user_bundle_ref(Some(GTK_APP_ID), "");
        let image = source(NamespaceId::new(3), &canonical);
        let bytes = request(&image, &canonical, &[0x42; 32]).build().unwrap();
        for case in 0..13 {
            let mut req = validate_spawn_request_v3(&bytes).unwrap();
            // These opaque header fields are not all rejected by the ABI
            // decoder. The source consumer itself must deny nondefault values.
            match case {
                0 => req.header.domain.entry.flags = 1,
                1 => req.header.domain.flags = 1,
                2 => req.header.domain.reserved = 1,
                3 => req.header.sandbox.flags = 1,
                4 => req.header.sandbox.reserved = 1,
                5 => req.header.caps.flags = 1,
                6 => req.header.integrity.flags = 1,
                7 => {
                    req.header.wayland.reserved0 = WAYLAND_SESSION_EXT_RESERVED0_APP_SOCKET_OVERRIDE
                }
                8 => req.header.rootfs.flags = MOUNT_FLAG_RO,
                9 => req.header.rootfs.source = req.header.package_ref.ref_name,
                10 => req.header.rootfs.options = req.header.package_ref.ref_name,
                11 => req.header.reserved0 = 1,
                _ => req.header.reserved1 = 1,
            }
            assert_eq!(
                build_internal_v2(&req, |_| panic!("header extension reached reader")),
                Err(AdmissionError::Policy),
                "case {case}"
            );
        }
    }

    #[test]
    fn sealed_admission_rejects_entry_shadow_and_missing_entry_without_process_effect() {
        let canonical = ioos::oci::user_bundle_ref(Some(GTK_APP_ID), "");
        let image = source(NamespaceId::new(3), &canonical);
        let bytes = request(&image, &canonical, &[0x42; 32]).build().unwrap();
        let req = validate_spawn_request_v3(&bytes).unwrap();
        assert_eq!(
            build_internal_v2(&req, |_| None),
            Err(AdmissionError::Resolve(ResolveError::EntryMissing))
        );
        assert_eq!(
            build_internal_v2(&req, |_| Some(b"\x7fELFshadow".to_vec())),
            Err(AdmissionError::Resolve(ResolveError::EntryDigest))
        );
    }

    #[test]
    fn sealed_admission_does_not_sniff_untagged_shared_path_bytes() {
        let canonical = ioos::oci::user_bundle_ref(Some(GTK_APP_ID), "");
        let image = source(NamespaceId::new(3), &canonical);
        let mut builder = request(&image, &canonical, &[0x42; 32]);
        builder.set_image(ImageKind::OCI, &image);
        let bytes = builder.build().unwrap();
        let req = validate_spawn_request_v3(&bytes).unwrap();
        assert!(!selected(&req));
        assert_eq!(validate(&req), Err(AdmissionError::Policy));
    }

    #[test]
    #[ignore = "requires approved dist/compat/rootfs.cpio and --features ioos/embed-rootfs-cpio; host-only"]
    fn pinned_rootfs_admission_verifies_launch_digest_before_internal_elf_conversion() {
        let canonical = ioos::oci::user_bundle_ref(Some(GTK_APP_ID), "");
        let image = source(NamespaceId::new(3), &canonical);
        let resolved = ioos::oci::sealed_kernel_config::resolve_gtk_source(
            &image,
            NamespaceId::new(3),
            &canonical,
            ioos::elf::read_kernel_rootfs_only_file,
        )
        .unwrap();
        let hints = ioos::oci::sealed_kernel_config::gtk_runtime_hints();
        let digest = ioos::oci::compute_launch_digest(&resolved, &[], Some(&hints));
        let mut builder = request(&image, &canonical, &digest);
        let budget = BudgetSpecV1 {
            cpu_weight: 7,
            mem_bytes: 4096,
            ..BudgetSpecV1::default()
        };
        builder.set_budget(budget);
        let bytes = builder.build().unwrap();
        let req = validate_spawn_request_v3(&bytes).unwrap();
        let converted = build_internal_v2(&req, ioos::elf::read_kernel_rootfs_only_file).unwrap();
        let v2 = validate_spawn_request_v2(&converted).unwrap();
        assert_eq!(v2.header.image.kind, ImageKind::ELF);
        assert_eq!(v2.header.image.flags, 0);
        assert!(v2.header.namespace_hint.is_unbound());
        assert_eq!(req.header.namespace_hint, NamespaceId::new(3));
        let mut plan = crate::spawn_server::build_spawn_plan_base(
            budget,
            SandboxServiceKind::USER,
            crate::spawn_server::SpawnFlavor::UserPosix,
        )
        .unwrap();
        let leased = plan.dynamic_namespace_identity().unwrap();
        assert!(leased.namespace_id >= 100);
        crate::spawn_server::apply_namespace_hint_policy_to_spawn_plan(
            17,
            SandboxServiceKind::USER,
            v2.header.namespace_hint,
            &mut plan,
        )
        .unwrap();
        assert_eq!(plan.dynamic_namespace_identity(), Some(leased));
        assert!(
            crate::spawn_server::apply_namespace_hint_policy_to_spawn_plan(
                18,
                SandboxServiceKind::USER,
                req.header.namespace_hint,
                &mut plan,
            )
            .is_err()
        );
        assert_eq!(v2.header.budget, budget);
        assert_eq!(v2.header.domain.entry.kind, EntryKind::NATIVE);
        assert_eq!(v2.header.sandbox.service_kind, SandboxServiceKind::USER);
        assert_eq!(v2.integrity_hash_bytes(), GTK_ENTRY_SHA256);
        assert_eq!(
            <[u8; 32]>::from(Sha256::digest(v2.image_bytes())),
            GTK_ENTRY_SHA256
        );
        assert_eq!(
            v2.argv().map(|s| v2.str_slice(s)).collect::<Vec<_>>(),
            [ioos::oci::sealed_kernel_config::GTK_ENTRY_PATH]
        );
        assert_eq!(v2.str_slice(v2.header.cwd), "/");
        assert_eq!(
            v2.str_slice(v2.header.rootfs.options),
            ioos::oci::sealed_kernel_config::KERNEL_ONLY_OPTION
        );
        assert_eq!(v2.header.rootfs.flags, MOUNT_FLAG_RO);
        assert_eq!(
            v2.env().map(|s| v2.str_slice(s)).collect::<Vec<_>>(),
            ioos::oci::finalize_launch_env(&resolved.env, &[], Some(&hints))
        );
        for altered in [[0x42; 32], resolved.import_digest] {
            let bytes = request(&image, &canonical, &altered).build().unwrap();
            let req = validate_spawn_request_v3(&bytes).unwrap();
            assert_eq!(
                build_internal_v2(&req, ioos::elf::read_kernel_rootfs_only_file),
                Err(AdmissionError::Integrity)
            );
        }
    }
}
