// Strict-sink posture for the same-build embedded hello and pinned hello-hotload ELF.
// Capability ownership and one-shot trace binding remain in the transport.
use abi::spawn::{
    BudgetSpecV1, EntryKind, ImageKind, IntegrityPolicy, RootFsKind, RuntimeId, SandboxServiceKind,
    SpawnRequestRefV2,
};

pub(super) fn allows(req: &SpawnRequestRefV2<'_>, embedded: &[u8]) -> bool {
    if embedded.is_empty() || req.image_bytes() != embedded {
        return false;
    }
    let Ok(digest) = ioos::kex::parse_kex(embedded).and_then(|kex| kex.verified_image_digest())
    else {
        return false;
    };
    allows_identity_posture(
        req,
        embedded,
        &digest,
        ImageKind::KEX,
        RuntimeId::LINUX,
        hello_arguments(req),
    )
}

/// The diagnostic has no arguments. The exact hello may also be run from
/// the terminal with its own name and a single UTF-8 argument.
fn hello_arguments(req: &SpawnRequestRefV2<'_>) -> bool {
    req.argv().next().is_none()
        || libos_common::spawn_policy::hello_terminal_argv(req.argv().map(|arg| req.str_slice(arg)))
}

/// A distinct exact-build Linux CPU probe. It receives no root or endpoint
/// token; its MMIO grant is added by the creator before scheduler publication.
pub(super) fn allows_endpoint_mmio_probe(req: &SpawnRequestRefV2<'_>, embedded: &[u8]) -> bool {
    if embedded.is_empty() || req.image_bytes() != embedded {
        return false;
    }
    let Ok(digest) = ioos::kex::parse_kex(embedded).and_then(|kex| kex.verified_image_digest())
    else {
        return false;
    };
    allows_identity(req, embedded, &digest, ImageKind::KEX, RuntimeId::LINUX)
}

/// The same-build process IPC app. It receives no root; its IPC page and its
/// notify-only capability are added by the creator before it can run.
pub(super) fn allows_proc_ipc_demo(req: &SpawnRequestRefV2<'_>, embedded: &[u8]) -> bool {
    if embedded.is_empty() || req.image_bytes() != embedded {
        return false;
    }
    let Ok(digest) = ioos::kex::parse_kex(embedded).and_then(|kex| kex.verified_image_digest())
    else {
        return false;
    };
    allows_identity(req, embedded, &digest, ImageKind::KEX, RuntimeId::LINUX)
}

/// Separate exact-image GPU child. Root/binding/guard authority stays with its creator.
pub(super) fn allows_virtio_gpu_probe(req: &SpawnRequestRefV2<'_>, embedded: &[u8]) -> bool {
    if embedded.is_empty() || req.image_bytes() != embedded {
        return false;
    }
    let Ok(digest) = ioos::kex::parse_kex(embedded).and_then(|kex| kex.verified_image_digest())
    else {
        return false;
    };
    let mode = gpu_mode(req);
    allows_identity_posture(
        req,
        embedded,
        &digest,
        ImageKind::KEX,
        RuntimeId::LINUX,
        mode.is_some(),
    )
}

pub(super) fn gpu_mode(req: &SpawnRequestRefV2<'_>) -> Option<abi::gpu_arm::Mode> {
    let mut args = req.argv();
    match args.next() {
        None => Some(abi::gpu_arm::Mode::CpuClose),
        Some(arg) if req.str_slice(arg) == "--arm-close" && args.next().is_none() => {
            Some(abi::gpu_arm::Mode::ArmClose)
        }
        Some(arg) if req.str_slice(arg) == "--mapped-dma-close" && args.next().is_none() => {
            Some(abi::gpu_arm::Mode::MappedDmaClose)
        }
        Some(arg) if req.str_slice(arg) == "--frame-cycle-close" && args.next().is_none() => {
            Some(abi::gpu_arm::Mode::FrameCycleClose)
        }
        Some(arg) if req.str_slice(arg) == "--scanout-close" && args.next().is_none() => {
            Some(abi::gpu_arm::Mode::ScanoutClose)
        }
        Some(arg) if req.str_slice(arg) == "--negative-fault-close" && args.next().is_none() => {
            Some(abi::gpu_arm::Mode::NegativeFaultClose)
        }
        _ => None,
    }
}

pub(super) fn requires_gpu_admission(req: &SpawnRequestRefV2<'_>, embedded: &[u8]) -> bool {
    gpu_image_requires_v2(req.image_bytes(), embedded)
}

pub(super) fn gpu_image_requires_v2(image: &[u8], embedded: &[u8]) -> bool {
    !embedded.is_empty() && image == embedded
}

/// The caller supplies the fixed build's reference bytes, never the request's
/// claimed digest as authority. The runtime callsite remains feature-gated.
#[cfg(any(feature = "hello-hotload", kagiroi_linux_hello_probe, test))]
pub(super) fn allows_pinned_elf(req: &SpawnRequestRefV2<'_>, pinned: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    if pinned.get(..4) != Some(b"\x7fELF") || req.image_bytes() != pinned {
        return false;
    }
    allows_identity_posture(
        req,
        pinned,
        &Sha256::digest(pinned).into(),
        ImageKind::ELF,
        RuntimeId::LINUX,
        hello_arguments(req),
    )
}

// Pure request posture shared by admission and host serialization tests.
fn allows_identity(
    req: &SpawnRequestRefV2<'_>,
    embedded: &[u8],
    digest: &[u8; 32],
    image_kind: ImageKind,
    runtime: RuntimeId,
) -> bool {
    allows_identity_posture(
        req,
        embedded,
        digest,
        image_kind,
        runtime,
        req.argv().next().is_none(),
    )
}
fn allows_identity_posture(
    req: &SpawnRequestRefV2<'_>,
    embedded: &[u8],
    digest: &[u8; 32],
    image_kind: ImageKind,
    runtime: RuntimeId,
    argv_is_exact: bool,
) -> bool {
    let h = req.header;
    !embedded.is_empty()
        && req.image_bytes() == embedded
        && req.integrity_hash_bytes() == digest
        && h.flags == 0
        && h.reserved0 == 0
        && h.reserved1 == 0
        && h.runtime == runtime
        && h.domain.entry.kind == EntryKind::LIBOS
        && h.domain.entry.flags == 0
        && h.domain.flags == 0
        && h.domain.reserved == 0
        && h.sandbox.service_kind == SandboxServiceKind::USER
        && h.sandbox.flags == 0
        && h.sandbox.reserved == 0
        && h.image.kind == image_kind
        && h.image.flags == 0
        && h.integrity.policy == IntegrityPolicy::REQUIRE_HASH
        && h.integrity.hash_alg == 1
        && h.integrity.flags == 0
        && h.namespace_hint.is_unbound()
        && h.rootfs.kind == RootFsKind::NONE
        && h.rootfs.flags == 0
        && req.str_slice(h.rootfs.source).is_empty()
        && req.str_slice(h.rootfs.options).is_empty()
        && req.str_slice(h.cwd).is_empty()
        && h.budget == BudgetSpecV1::default()
        && h.caps.flags == 0
        && argv_is_exact
        && req.env().next().is_none()
        && req.mounts().next().is_none()
        && req.caps_required().next().is_none()
        && req.caps_optional().next().is_none()
        && req.event_rings().next().is_none()
}
