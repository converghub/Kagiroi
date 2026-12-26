#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LibOsFlavor {
    Posix,
    Windows,
    Storage,
    Network,
    Diagnostics,
    Orchestrator,
}

impl LibOsFlavor {
    fn inline_kex_image(self) -> Option<&'static [u8]> {
        match self {
            Self::Posix => Some(HELLO_BIN),
            Self::Windows => Some(WIN_HELLO_BIN),
            Self::Orchestrator => Some(ORCHESTRATOROS_BIN),
            // The receiving OrchestratorOS selects its own embedded service image.
            Self::Storage | Self::Network | Self::Diagnostics => None,
        }
    }

    pub(crate) fn log_tag(self) -> &'static str {
        match self {
            LibOsFlavor::Posix => "POSIX",
            LibOsFlavor::Windows => "WIN",
            LibOsFlavor::Storage => "STORAGE",
            LibOsFlavor::Network => "NETWORK",
            LibOsFlavor::Diagnostics => "DIAG",
            LibOsFlavor::Orchestrator => "ORCH",
        }
    }
}

fn build_spawn_request_for_orchestrator(
    flavor: LibOsFlavor,
    argv: &[&str],
) -> Result<Vec<u8>, libos_common::spawn_request::SpawnBuildError> {
    #[cfg(all(target_os = "none", feature = "hello-hotload"))]
    if flavor == LibOsFlavor::Posix {
        if let Some(payload) =
            crate::runtime::tasks::hello_world_process::selected_ordinary_request(argv)?
        {
            return Ok(payload);
        }
    }
    let runtime = match flavor {
        LibOsFlavor::Posix => RuntimeId::LINUX,
        LibOsFlavor::Windows => RuntimeId::WINDOWS,
        _ => RuntimeId::NATIVE,
    };
    let service_kind = match flavor {
        LibOsFlavor::Storage => SandboxServiceKind::STORAGE,
        LibOsFlavor::Network => SandboxServiceKind::NETWORK,
        LibOsFlavor::Diagnostics => SandboxServiceKind::DIAGNOSTICS,
        LibOsFlavor::Orchestrator => SandboxServiceKind::DISPLAY,
        LibOsFlavor::Posix | LibOsFlavor::Windows => SandboxServiceKind::USER,
    };
    let mut request = SpawnRequestBuilder::new();
    request
        .set_runtime(runtime)
        .set_entry_kind(EntryKind::LIBOS)
        .set_sandbox_service(service_kind)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH);
    if let Some(image) = flavor.inline_kex_image() {
        if image.is_empty() {
            return Err(libos_common::spawn_request::SpawnBuildError::Unavailable);
        }
        request.set_image(ImageKind::KEX, image);
    }
    for arg in argv {
        request.add_arg(arg);
    }
    request.build()
}

/// Build the only DisplayOS-owned part of process creation: a typed request.
///
/// Namespace policy, resource reservation, initial-image registration and the
/// effect-adjacent launch transaction are owned by OrchestratorOS. DisplayOS
/// deliberately has no local prepare/map/launch fallback.
pub(crate) fn spawn_request_payload_for_flavor(
    flavor: LibOsFlavor,
) -> Result<Vec<u8>, libos_common::spawn_request::SpawnBuildError> {
    build_spawn_request_for_orchestrator(flavor, &[])
}

/// Exact embedded hello observation uses V2; V1 cannot carry a strict sink.
pub(crate) fn hello_observation_spawn_request(
    verified_image_digest: &[u8; 32],
) -> Result<Vec<u8>, libos_common::spawn_request::SpawnBuildError> {
    exact_observation_spawn_request(HELLO_BIN, verified_image_digest, &[])
}

pub(crate) fn hello_terminal_spawn_request(
    digest: &[u8; 32],
    argv: &[&str],
) -> Result<Vec<u8>, libos_common::spawn_request::SpawnBuildError> {
    exact_observation_spawn_request(HELLO_BIN, digest, argv)
}

/// The same observed launch for the embedded process IPC app. What it is
/// granted is its launch contract's, which OrchestratorOS resolves; this
/// request names the exact image and nothing else.
pub(crate) fn proc_ipc_observation_spawn_request(
    verified_image_digest: &[u8; 32],
) -> Result<Vec<u8>, libos_common::spawn_request::SpawnBuildError> {
    exact_observation_spawn_request(PROC_IPC_DEMO_BIN, verified_image_digest, &[])
}

fn exact_observation_spawn_request(
    image: &[u8],
    verified_image_digest: &[u8; 32],
    argv: &[&str],
) -> Result<Vec<u8>, libos_common::spawn_request::SpawnBuildError> {
    if image.is_empty() {
        return Err(libos_common::spawn_request::SpawnBuildError::Unavailable);
    }
    let mut request = libos_common::spawn_request::SpawnRequestBuilderV2::new();
    request
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::LIBOS)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(verified_image_digest)
        .set_image(ImageKind::KEX, image);
    for arg in argv {
        request.add_arg(arg);
    }
    request.build()
}

/// OrchestratorOS independently matches the strict sink's exact built ELF.
#[cfg(any(feature = "hello-hotload", kagiroi_linux_hello_probe, test))]
pub(crate) fn hello_candidate_spawn_request(
    elf: &[u8],
    verified_image_digest: &[u8; 32],
    argv: &[&str],
) -> Result<Vec<u8>, libos_common::spawn_request::SpawnBuildError> {
    let mut request = libos_common::spawn_request::SpawnRequestBuilderV2::new();
    request
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::LIBOS)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(verified_image_digest)
        .set_image(ImageKind::ELF, elf);
    for arg in argv {
        request.add_arg(arg);
    }
    request.build()
}
