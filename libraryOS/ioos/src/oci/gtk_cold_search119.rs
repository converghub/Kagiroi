//! Exact private diagnostic recipe. Ordinary sealed GTK OCI admission is unchanged.
extern crate alloc;
use super::sealed_kernel_config::{self as sealed, SealedKernelConfigV1};
use abi::{namespace::NamespaceId, spawn::*};
use alloc::{string::String, vec::Vec};
use libos_common::{
    gtk_cold_capture::{RUN_PATH, run_digest},
    spawn_request::{SpawnRequestBuilderV2, SpawnRequestBuilderV3},
};
use sha2::{Digest, Sha256};

pub const DSO_PATH: &str = "/usr/lib/libgtk-cold-search119.so";
pub const DSO_SHA256: [u8; 32] = [
    0x96, 0x1b, 0x15, 0x9f, 0xcf, 0x65, 0xc9, 0xd9, 0x4f, 0xc9, 0x17, 0xaa, 0xca, 0x19, 0x0a, 0xd7,
    0x32, 0x74, 0xef, 0xe4, 0xb9, 0x8d, 0x5c, 0x6b, 0x2c, 0x04, 0x89, 0xc3, 0x46, 0xcd, 0xa1, 0x01,
];

pub struct Recipe {
    pub v3: Vec<u8>,
    pub v2: Vec<u8>,
    pub launch_digest: [u8; 32],
    pub run: [u8; 32],
}
/// Display owns only the small transport request. The ELF-bearing V2 belongs
/// to the accepting Orchestrator and is never materialized for this result.
pub struct LaunchRecipe {
    pub v3: Vec<u8>,
    pub launch_digest: [u8; 32],
    pub run: [u8; 32],
}
struct PreparedSource {
    launch: LaunchRecipe,
    resolved: super::OciResolvedBundle,
    env: Vec<String>,
}
fn prepare_source(mut read: impl FnMut(&str) -> Option<Vec<u8>>) -> Option<PreparedSource> {
    let run_bytes = read(RUN_PATH)?;
    let run = run_digest(&run_bytes)?;
    if <[u8; 32]>::from(Sha256::digest(read(DSO_PATH)?)) != DSO_SHA256 {
        return None;
    }
    let namespace = NamespaceId::new(libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID);
    let bundle = super::user_bundle_ref(Some(sealed::GTK_APP_ID), "");
    let source = SealedKernelConfigV1::encode(
        namespace,
        &bundle,
        sealed::gtk_config().as_bytes(),
        sealed::GTK_ENTRY_SHA256,
    )
    .ok()?;
    let resolved =
        sealed::resolve_gtk_source(&source, namespace, &bundle, |path| read(path)).ok()?;
    let env = alloc::vec![
        String::from("LD_PRELOAD=/usr/lib/libgtk-cold-search119.so"),
        alloc::format!(
            "KAGIROI_GTK_COLD_SEARCH_RUN={}",
            core::str::from_utf8(&run_bytes).ok()?
        )
    ];
    let hints = sealed::gtk_runtime_hints();
    let launch_digest = super::compute_launch_digest(&resolved, &env, Some(&hints));
    let mut b = SpawnRequestBuilderV3::new();
    b.set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&launch_digest)
        .set_namespace_hint(namespace)
        .set_image_with_flags(ImageKind::OCI, &source, IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1)
        .set_runtime_profile(AppRuntimeProfile::GTK4_STRICT)
        .set_wayland_session(
            None,
            Some(sealed::GTK_APP_ID),
            WAYLAND_SESSION_FLAG_REQUIRED,
        )
        .set_dbus_flags(DBUS_POLICY_FLAG_INTERNAL_BUS)
        .set_portal_flags(PORTAL_POLICY_FLAG_BRIDGE)
        .set_ime_method(Some("ime"), IME_POLICY_FLAG_ENABLED)
        .add_dbus_allow_service("portal")
        .add_portal_allowed_interface("file")
        .set_package_nix(sealed::GTK_APP_ID, Some(&bundle));
    for value in &env {
        b.add_env(value);
    }
    let v3 = b.build().ok()?;
    Some(PreparedSource {
        launch: LaunchRecipe {
            v3,
            launch_digest,
            run,
        },
        resolved,
        env,
    })
}

pub fn prepare_launch(read: impl FnMut(&str) -> Option<Vec<u8>>) -> Option<LaunchRecipe> {
    Some(prepare_source(read)?.launch)
}

pub fn prepare_admission(
    read: impl FnMut(&str) -> Option<Vec<u8>>,
    original_validated_v3: &[u8],
) -> Option<Recipe> {
    let PreparedSource {
        launch,
        resolved,
        env,
    } = prepare_source(read)?;
    // Reject every foreign byte before allocating the large V2 body. The
    // caller retains its independent final exact-V3 comparison as well.
    if launch.v3 != original_validated_v3 {
        return None;
    }
    let hints = sealed::gtk_runtime_hints();
    let mut b = SpawnRequestBuilderV2::new();
    b.set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_namespace_hint(NamespaceId::unbound())
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&sealed::GTK_ENTRY_SHA256)
        .set_image(ImageKind::ELF, &resolved.image_bytes)
        .set_rootfs_path_with_flags(
            &resolved.rootfs_path,
            Some(&resolved.rootfs_options),
            resolved.rootfs_flags,
        )
        .set_cwd(&resolved.cwd);
    for arg in &resolved.argv {
        b.add_arg(arg);
    }
    for value in super::finalize_launch_env(&resolved.env, &env, Some(&hints)) {
        b.add_env(&value);
    }
    for m in &resolved.mounts {
        b.add_mount(
            m.kind,
            m.flags,
            &m.source,
            &m.target,
            &m.fstype,
            (!m.options.is_empty()).then_some(m.options.as_str()),
        );
    }
    Some(Recipe {
        v3: launch.v3,
        v2: b.build().ok()?,
        launch_digest: launch.launch_digest,
        run: launch.run,
    })
}
