//! Shared typed OCI V3 user request assembly. Policy defaults and namespace
//! admission stay with the caller; resolving and spawning grant no new rights.
use abi::namespace::NamespaceId;
use abi::spawn::{
    AppRuntimeProfile, EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind,
};
use alloc::string::String;
use alloc::vec::Vec;
use ioos::oci::{OciResolvedBundle, OciRuntimeEnvHints};
use libos_common::spawn_request::{SpawnBuildError, SpawnRequestBuilderV3};

pub(crate) enum OciUserSource<'a> {
    SharedPath(&'a str),
    #[cfg(any(feature = "mac-graphics-workload", test))]
    SealedKernelConfigV1(&'a [u8]),
}

pub(crate) struct OciUserLaunchOptions<'a> {
    pub(crate) namespace: NamespaceId,
    pub(crate) image_ref: &'a str,
    pub(crate) source: OciUserSource<'a>,
    pub(crate) profile: AppRuntimeProfile,
    pub(crate) app_id: Option<&'a str>,
    pub(crate) wayland_flags: u32,
    pub(crate) dbus_flags: u32,
    pub(crate) portal_flags: u32,
    pub(crate) ime_method: Option<&'a str>,
    pub(crate) ime_flags: u32,
    pub(crate) dbus_allow: &'a [String],
    pub(crate) dbus_deny: &'a [String],
    pub(crate) portal_ifaces: &'a [String],
    pub(crate) package_app_id: Option<&'a str>,
}

pub(crate) fn build_oci_user_spawn_v3(
    resolved: &OciResolvedBundle,
    request_env: &[String],
    runtime_hints: &OciRuntimeEnvHints<'_>,
    options: OciUserLaunchOptions<'_>,
) -> Result<Vec<u8>, SpawnBuildError> {
    let launch_digest =
        ioos::oci::compute_launch_digest(resolved, request_env, Some(runtime_hints));
    let mut builder = SpawnRequestBuilderV3::new();
    let (image_bytes, image_flags) = match options.source {
        OciUserSource::SharedPath(path) => (path.as_bytes(), 0),
        #[cfg(any(feature = "mac-graphics-workload", test))]
        OciUserSource::SealedKernelConfigV1(bytes) => {
            (bytes, abi::spawn::IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1)
        }
    };
    builder
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(launch_digest.as_slice())
        .set_namespace_hint(options.namespace)
        .set_image_with_flags(ImageKind::OCI, image_bytes, image_flags)
        .set_runtime_profile(options.profile)
        .set_wayland_session(None, options.app_id, options.wayland_flags)
        .set_dbus_flags(options.dbus_flags)
        .set_portal_flags(options.portal_flags)
        .set_ime_method(options.ime_method, options.ime_flags);
    for env in request_env {
        builder.add_env(env.as_str());
    }
    for service in options.dbus_allow {
        builder.add_dbus_allow_service(service.as_str());
    }
    for service in options.dbus_deny {
        builder.add_dbus_deny_service(service.as_str());
    }
    for iface in options.portal_ifaces {
        builder.add_portal_allowed_interface(iface.as_str());
    }
    if let Some(app_id) = options.package_app_id {
        builder.set_package_nix(app_id, Some(options.image_ref));
    } else {
        builder.set_package_none();
    }
    builder.build()
}

pub(crate) fn user_bundle_ref(
    app_id: Option<&str>,
    source_bundle_path: &str,
) -> alloc::string::String {
    ioos::oci::user_bundle_ref(app_id, source_bundle_path)
}

pub(crate) fn build_oci_user_config(
    profile: AppRuntimeProfile,
    wayland_debug: Option<&str>,
) -> String {
    ioos::oci::build_oci_user_config(profile, wayland_debug)
}

pub(crate) fn stage_oci_user_config(
    namespace: NamespaceId,
    bundle_ref: &str,
    config: &str,
) -> Result<usize, libos_common::Error> {
    let base = bundle_ref.trim_end_matches('/');
    let config_path = if base.is_empty() {
        String::from("config.json")
    } else {
        alloc::format!("{}/config.json", base)
    };
    libos_common::fs::global_fs().write_all_for_namespace(
        namespace,
        config_path.as_str(),
        config.as_bytes(),
    )?;
    Ok(1)
}
