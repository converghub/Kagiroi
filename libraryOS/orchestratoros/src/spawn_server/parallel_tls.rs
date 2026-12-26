//! One immutable CPython invocation in the opt-in network conformance guest.
use super::SpawnFlavor;
use abi::spawn::{
    AppRuntimeProfile, EntryKind, IMAGE_REF_FLAG_PATH_REF, ImageKind, IntegrityPolicy, RootFsKind,
    RuntimeId, SandboxServiceKind, SpawnRequestRefV2,
};

const PATH: &[u8] = b"/usr/bin/python3.11";
const DIGEST: &[u8; 32] =
    include_bytes!("../../../../tests/fixtures/network_authority/parallel_tls/python3.11.digest");
const COMMAND: &str =
    include_str!("../../../../tests/fixtures/network_authority/parallel_tls/python-command.txt");
const PROGRAM: &str =
    include_str!("../../../../tests/fixtures/network_authority/parallel_tls/client.b64");
const WIDTH: usize = 200;

fn arguments() -> impl Iterator<Item = &'static str> {
    ["python3.11", "-I", "-S", "-B", "-c", COMMAND.trim_end()]
        .into_iter()
        .chain(
            PROGRAM
                .trim_end()
                .as_bytes()
                .chunks(WIDTH)
                .map(|bytes| core::str::from_utf8(bytes).expect("fixed ASCII TLS program")),
        )
}

fn environment() -> alloc::vec::Vec<alloc::string::String> {
    let profile = ioos::oci::OciRuntimeEnvHints {
        profile: AppRuntimeProfile::NONE,
        wayland_required: false,
        wayland_socket_name: None,
        wayland_app_id: None,
        package_app_id: None,
        dbus_internal_bus: false,
        ime_enabled: false,
        ime_method: None,
    };
    ioos::oci::finalize_launch_env(&[], &[], Some(&profile))
}

pub(super) fn matches(req: &SpawnRequestRefV2<'_>, flavor: SpawnFlavor) -> bool {
    let h = &req.header;
    flavor == SpawnFlavor::UserPosix
        && h.runtime == RuntimeId::LINUX
        && h.domain.entry.kind == EntryKind::NATIVE
        && h.sandbox.service_kind == SandboxServiceKind::USER
        && h.sandbox.flags == 0
        && h.flags == 0
        && h.rootfs.kind == RootFsKind::NONE
        && h.namespace_hint.is_unbound()
        && h.image.kind == ImageKind::ELF
        && h.image.flags == IMAGE_REF_FLAG_PATH_REF
        && h.integrity.policy == IntegrityPolicy::REQUIRE_HASH
        && req.image_bytes() == PATH
        && req.integrity_hash_bytes() == DIGEST
        && req.str_slice(h.cwd) == "/"
        && req.mounts().next().is_none()
        && req.event_rings().next().is_none()
        && req.caps_required().next().is_none()
        && req.caps_optional().next().is_none()
        && req.argv().map(|entry| req.str_slice(entry)).eq(arguments())
        && req
            .env()
            .map(|entry| req.str_slice(entry))
            .eq(environment().iter().map(|entry| entry.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use libos_common::spawn_request::SpawnRequestBuilderV2;
    #[test]
    fn requires_the_exact_interpreter_source_options_and_startup_environment() {
        let test = |path: &[u8], digest: &[u8], change: Option<usize>, extra_env: bool| {
            let mut b = SpawnRequestBuilderV2::new();
            b.set_runtime(RuntimeId::LINUX)
                .set_entry_kind(EntryKind::NATIVE)
                .set_sandbox_service(SandboxServiceKind::USER)
                .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
                .set_integrity_hash(digest)
                .set_namespace_hint(abi::namespace::NamespaceId::unbound())
                .set_cwd("/")
                .set_image_with_flags(ImageKind::ELF, path, IMAGE_REF_FLAG_PATH_REF);
            for (index, arg) in arguments().enumerate() {
                b.add_arg(if change == Some(index) { "other" } else { arg });
            }
            for entry in environment() {
                b.add_env(&entry);
            }
            if extra_env {
                b.add_env("PYTHONPATH=/tmp");
            }
            let wire = b.build().unwrap();
            let req = abi::spawn::validate_spawn_request_v2(&wire).unwrap();
            matches(&req, SpawnFlavor::UserPosix)
        };
        assert!(test(PATH, DIGEST, None, false));
        for pos in [0, 1, 5, 6, arguments().count() - 1] {
            assert!(!test(PATH, DIGEST, Some(pos), false));
        }
        assert!(!test(PATH, DIGEST, None, true));
        assert!(!test(PATH, &[0; 32], None, false));
        assert!(!test(b"/tmp/python", DIGEST, None, false));
    }
}
