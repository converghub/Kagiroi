//! Executes the production OCI V3 request assembler and ABI parser. These
//! host tests do not grant namespace admission or prove a guest GTK launch.
extern crate alloc;

#[path = "../src/orchestrator/oci_user_launch.rs"]
mod oci_user_launch;

use abi::namespace::NamespaceId;
use abi::spawn::{
    APP_PACKAGE_STORE_NIX, APP_PACKAGE_STORE_NONE, AppRuntimeProfile,
    DBUS_POLICY_FLAG_INTERNAL_BUS, EntryKind, IME_POLICY_FLAG_ENABLED, ImageKind, IntegrityPolicy,
    PORTAL_POLICY_FLAG_BRIDGE, RuntimeId, SandboxServiceKind, SpawnValidateError,
    WAYLAND_SESSION_FLAG_REQUIRED, validate_spawn_request_v3,
};
use ioos::oci::{OciResolvedBundle, OciRuntimeEnvHints};
use oci_user_launch::{OciUserLaunchOptions, OciUserSource, build_oci_user_spawn_v3};

const APP_ID: &str = "org.kagiroi.GraphicsGtk";
const BUNDLE_REF: &str = "/user/graphics-gtk.bundle";

fn bundle() -> OciResolvedBundle {
    OciResolvedBundle {
        bundle_ref: BUNDLE_REF.into(),
        image_kind: ImageKind::ELF,
        image_bytes: b"opaque-entry-fixture".to_vec(),
        argv: vec!["/usr/bin/gtk4-demo".into()],
        env: vec!["GDK_BACKEND=wayland".into(), "GSK_RENDERER=cairo".into()],
        cwd: "/".into(),
        rootfs_path: "/user/graphics-gtk.bundle/rootfs".into(),
        rootfs_tree_digest: [0x31; 32],
        rootfs_uses_kernel_fallback: true,
        rootfs_flags: 0,
        rootfs_options: String::new(),
        mounts: Vec::new(),
        import_digest: [0x42; 32],
    }
}

fn hints() -> OciRuntimeEnvHints<'static> {
    OciRuntimeEnvHints {
        profile: AppRuntimeProfile::GTK4_STRICT,
        wayland_required: true,
        wayland_socket_name: None,
        wayland_app_id: Some(APP_ID),
        package_app_id: Some(APP_ID),
        dbus_internal_bus: true,
        ime_enabled: true,
        ime_method: Some("ime"),
    }
}

#[test]
fn sealed_source_assembler_keeps_payload_separate_from_package_ref() {
    let resolved = bundle();
    let hints = hints();
    let source = ioos::oci::sealed_kernel_config::SealedKernelConfigV1::encode(
        NamespaceId::new(3),
        BUNDLE_REF,
        b"{\"root\":{\"readonly\":true}}",
        [0x18; 32],
    )
    .unwrap();
    let mut opts = options();
    opts.source = OciUserSource::SealedKernelConfigV1(&source);
    let payload = build_oci_user_spawn_v3(&resolved, &[], &hints, opts).unwrap();
    let req = validate_spawn_request_v3(&payload).unwrap();
    assert_eq!(req.header.image.kind, ImageKind::OCI);
    assert_eq!(
        req.header.image.flags,
        abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1
    );
    assert_eq!(req.image_bytes(), source);
    assert_eq!(req.str_slice(req.header.package_ref.ref_name), BUNDLE_REF);
    assert_eq!(
        req.integrity_hash_bytes(),
        ioos::oci::compute_launch_digest(&resolved, &[], Some(&hints))
    );
    assert_ne!(req.image_bytes(), BUNDLE_REF.as_bytes());
    // This deliberately untrusted source fixture proves builder/ABI fidelity;
    // it cannot satisfy the consumer's fixed namespace/config/entry admission.
}

fn options<'a>() -> OciUserLaunchOptions<'a> {
    OciUserLaunchOptions {
        source: OciUserSource::SharedPath(BUNDLE_REF),
        namespace: NamespaceId::new(114),
        image_ref: BUNDLE_REF,
        profile: AppRuntimeProfile::GTK4_STRICT,
        app_id: Some(APP_ID),
        wayland_flags: WAYLAND_SESSION_FLAG_REQUIRED,
        dbus_flags: DBUS_POLICY_FLAG_INTERNAL_BUS,
        portal_flags: PORTAL_POLICY_FLAG_BRIDGE,
        ime_method: Some("ime"),
        ime_flags: IME_POLICY_FLAG_ENABLED,
        dbus_allow: &[],
        dbus_deny: &[],
        portal_ifaces: &[],
        package_app_id: Some(APP_ID),
    }
}

#[test]
fn strict_oci_request_preserves_caller_policy_and_exact_launch_digest() {
    let resolved = bundle();
    let runtime_hints = hints();
    let request_env = vec!["WAYLAND_DEBUG=client".into(), "GSK_RENDERER=cairo".into()];
    let allow = vec!["portal".into(), "org.kagiroi.TestService".into()];
    let deny = vec!["org.kagiroi.Denied".into()];
    let interfaces = vec!["file".into()];
    let mut policy = options();
    policy.dbus_allow = &allow;
    policy.dbus_deny = &deny;
    policy.portal_ifaces = &interfaces;
    let payload = build_oci_user_spawn_v3(&resolved, &request_env, &runtime_hints, policy).unwrap();
    let request = validate_spawn_request_v3(&payload).unwrap();
    let header = request.header;
    assert_eq!(header.runtime, RuntimeId::LINUX);
    assert_eq!(header.domain.entry.kind, EntryKind::NATIVE);
    assert_eq!(header.sandbox.service_kind, SandboxServiceKind::USER);
    assert_eq!(header.integrity.policy, IntegrityPolicy::REQUIRE_HASH);
    assert_eq!(header.namespace_hint, NamespaceId::new(114));
    assert_eq!(header.image.kind, ImageKind::OCI);
    assert_eq!(request.image_bytes(), BUNDLE_REF.as_bytes());
    assert_eq!(header.runtime_profile, AppRuntimeProfile::GTK4_STRICT);
    assert_eq!(header.wayland.flags, WAYLAND_SESSION_FLAG_REQUIRED);
    assert_eq!(request.str_slice(header.wayland.app_id), APP_ID);
    assert_eq!(request.str_slice(header.wayland.socket_name), "");
    assert_eq!(header.dbus.flags, DBUS_POLICY_FLAG_INTERNAL_BUS);
    assert_eq!(header.portal.flags, PORTAL_POLICY_FLAG_BRIDGE);
    assert_eq!(header.ime.flags, IME_POLICY_FLAG_ENABLED);
    assert_eq!(request.str_slice(header.ime.method), "ime");
    assert_eq!(header.package_ref.store_kind, APP_PACKAGE_STORE_NIX);
    assert_eq!(request.str_slice(header.package_ref.app_id), APP_ID);
    assert_eq!(request.str_slice(header.package_ref.ref_name), BUNDLE_REF);
    assert_eq!(
        request
            .env()
            .map(|s| request.str_slice(s))
            .collect::<Vec<_>>(),
        request_env
    );
    assert_eq!(
        request
            .dbus_allow_services()
            .map(|s| request.str_slice(s))
            .collect::<Vec<_>>(),
        allow
    );
    assert_eq!(
        request
            .dbus_deny_services()
            .map(|s| request.str_slice(s))
            .collect::<Vec<_>>(),
        deny
    );
    assert_eq!(
        request
            .portal_allowed_interfaces()
            .map(|s| request.str_slice(s))
            .collect::<Vec<_>>(),
        interfaces
    );
    assert_eq!(request.argv().count(), 0);
    assert_eq!(request.mounts().count(), 0);
    assert_eq!(
        request.integrity_hash_bytes(),
        ioos::oci::compute_launch_digest(&resolved, &request_env, Some(&runtime_hints))
    );
}

#[test]
fn assembler_does_not_infer_policy_or_package_rights_from_runtime_hints() {
    let mut policy = options();
    policy.profile = AppRuntimeProfile::NONE;
    policy.app_id = None;
    policy.wayland_flags = 0;
    policy.dbus_flags = 0;
    policy.portal_flags = 0;
    policy.ime_method = None;
    policy.ime_flags = 0;
    policy.package_app_id = None;
    let payload = build_oci_user_spawn_v3(&bundle(), &[], &hints(), policy).unwrap();
    let request = validate_spawn_request_v3(&payload).unwrap();
    let header = request.header;
    assert_eq!(header.runtime_profile, AppRuntimeProfile::NONE);
    assert_eq!(header.wayland.flags, 0);
    assert_eq!(header.dbus.flags, 0);
    assert_eq!(header.portal.flags, 0);
    assert_eq!(header.ime.flags, 0);
    assert_eq!(request.str_slice(header.wayland.app_id), "");
    assert_eq!(request.str_slice(header.ime.method), "");
    assert_eq!(header.package_ref.store_kind, APP_PACKAGE_STORE_NONE);
    assert_eq!(request.str_slice(header.package_ref.app_id), "");
    assert_eq!(request.str_slice(header.package_ref.ref_name), "");
    assert_eq!(request.env().count(), 0);
    assert_eq!(request.dbus_allow_services().count(), 0);
    assert_eq!(request.portal_allowed_interfaces().count(), 0);
}

#[test]
fn launch_hash_binds_request_env_and_rootfs_fallback_identity() {
    let digest_for = |resolved: &OciResolvedBundle, env: &[String]| {
        let payload = build_oci_user_spawn_v3(resolved, env, &hints(), options()).unwrap();
        validate_spawn_request_v3(&payload)
            .unwrap()
            .integrity_hash_bytes()
            .to_vec()
    };
    let original = bundle();
    let original_digest = digest_for(&original, &[]);
    assert_ne!(
        original_digest,
        digest_for(&original, &["WAYLAND_DEBUG=client".into()])
    );
    let mut different_rootfs = original.clone();
    different_rootfs.rootfs_tree_digest = [0x62; 32];
    assert_ne!(original_digest, digest_for(&different_rootfs, &[]));
    different_rootfs = original.clone();
    different_rootfs.rootfs_uses_kernel_fallback = false;
    assert_ne!(original_digest, digest_for(&different_rootfs, &[]));
}

#[test]
fn abi_rejects_unknown_runtime_profile_and_policy_flags() {
    for field in 0..5 {
        let mut policy = options();
        match field {
            0 => policy.profile = AppRuntimeProfile(999),
            1 => policy.wayland_flags |= 1 << 31,
            2 => policy.dbus_flags |= 1 << 31,
            3 => policy.portal_flags |= 1 << 31,
            _ => policy.ime_flags |= 1 << 31,
        }
        let payload = build_oci_user_spawn_v3(&bundle(), &[], &hints(), policy).unwrap();
        assert!(matches!(
            validate_spawn_request_v3(&payload),
            Err(SpawnValidateError::BadFlags)
        ));
    }
}

#[test]
fn assembler_preserves_namespace_sentinels_for_caller_admission() {
    // Admission belongs to the shell and OrchestratorOS, not serialization.
    // Never silently replace an inadmissible namespace with the staging ID.
    for namespace in [NamespaceId::root(), NamespaceId::unbound()] {
        let mut policy = options();
        policy.namespace = namespace;
        let payload = build_oci_user_spawn_v3(&bundle(), &[], &hints(), policy).unwrap();
        assert_eq!(
            validate_spawn_request_v3(&payload)
                .unwrap()
                .header
                .namespace_hint,
            namespace
        );
    }
}

#[test]
fn shared_config_staging_keeps_bundle_identity_and_writes_one_config_only() {
    use libos_common::fs;
    use oci_user_launch::{build_oci_user_config, stage_oci_user_config, user_bundle_ref};
    let first = user_bundle_ref(Some("org.gtk.Demo4"), "/first/source");
    assert_eq!(
        first,
        user_bundle_ref(Some("org.gtk.Demo4"), "/other/source")
    );
    assert_ne!(
        first,
        user_bundle_ref(Some("org.gtk.Other"), "/first/source")
    );
    let gtk = build_oci_user_config(AppRuntimeProfile::GTK4_STRICT, None);
    let debug = build_oci_user_config(AppRuntimeProfile::GTK4_STRICT, Some("client"));
    let plain = build_oci_user_config(AppRuntimeProfile::NONE, None);
    assert!(gtk.contains("\"args\":[\"/usr/bin/gtk4-demo\"]"));
    assert!(gtk.contains("GSK_RENDERER=cairo"));
    assert!(!gtk.contains("WAYLAND_DEBUG"));
    assert!(debug.contains("WAYLAND_DEBUG=client"));
    assert!(plain.contains("\"args\":[\"/bin/sh\"]"));
    assert!(!plain.contains("GDK_BACKEND"));
    // Memory FS persistence only. Root namespace here is a host fixture and
    // is never admitted by the dedicated Mac GTK launch contract.
    fs::init_global_fs_with_device(Box::new(fs::RamDisk::new(256 * 1024)));
    assert_eq!(
        stage_oci_user_config(NamespaceId::root(), &first, &gtk),
        Ok(1)
    );
    let config_path = format!("{first}/config.json");
    assert_eq!(
        fs::global_fs().read_all(&config_path).unwrap().as_slice(),
        gtk.as_bytes()
    );
    let entry_path = format!("{first}/rootfs/usr/bin/gtk4-demo");
    assert!(matches!(
        fs::global_fs().read_all(&entry_path),
        Err(libos_common::Error::NotFound)
    ));
}
