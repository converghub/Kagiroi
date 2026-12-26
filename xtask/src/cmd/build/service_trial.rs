//! Cold-boot materialization for a DiagnosticsOS binary built in a disposable guest.
use super::*;
use kagiroi_task_runtime::{
    FileTaskStore, TaskEventV1, TaskState,
    guest_build::{GuestBuildOutcomeV1, GuestBuildWorkload},
    runner::read_artifact_for_snapshot,
};
use serde_json::{Value, json};

pub(super) struct GuestService {
    pub(super) path: PathBuf,
    pub(super) bytes: Vec<u8>,
    provenance: Value,
}

// S2b can also run without a workspace disk. If one was requested, the
// streamed ELF alone cannot establish that the workspace was read back.
pub(crate) fn service_readback_matches(record: &Value) -> bool {
    let result = &record["capture"]["milestones"]["self_host_s2b_build_result"];
    let disk = &record["workspace_disk_readback"];
    if result["verified_service_files"] != json!(["diagnosticsos.elf"]) {
        return false;
    }
    let Some(size) = record["expected_context"].get("private_workspace_disk_bytes") else {
        return disk.is_null()
            && record["workspace_disk_error"].is_null()
            && record.get("workspace_block_io").is_none();
    };
    let service = match disk["file"].as_str() {
        Some("diagnosticsos.elf") => disk["service_reused"].is_boolean(),
        // Older completed captures materialized a second copy.
        Some("guest-built.bin") => disk.get("service_reused").is_none(),
        _ => false,
    };
    size.as_u64() == Some(abi::storage::workspace_image::DISK_BYTES)
        && record.get("workspace_disk_error") == Some(&Value::Null)
        && service
        && disk["boot"].is_null()
        && ["sha256", "input_sha256", "map_sha256"]
            .iter()
            .all(|field| {
                disk[*field]
                    .as_str()
                    .is_some_and(|digest| validate_bare_sha256(field, digest).is_ok())
            })
        && disk["input_bytes"]
            .as_u64()
            .is_some_and(|n| (1..=abi::storage::build_volume::EXTENT_BYTES).contains(&n))
        && disk["sha256"] == result["decoded"]["elf_sha256"]
        && disk["root_pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .is_some_and(abi::proc::is_dynamic_pid_v1)
        && disk["root_pid"] == result["spawned_pid"]
        && disk["workspace_generation"].as_u64().is_some_and(|n| n > 0)
        && disk["bytes"]
            .as_u64()
            .is_some_and(|n| (64..=2 * 1024 * 1024).contains(&n))
}

impl GuestService {
    fn load(task: &Path, path: &Path) -> Result<Self> {
        let task = task.canonicalize()?;
        let id = task
            .file_name()
            .and_then(|name| name.to_str())
            .context("missing task ID")?;
        let store = FileTaskStore::open(task.parent().context("missing task store")?)?;
        let snapshot = store.load(id)?;
        ensure!(
            snapshot.state == TaskState::Completed
                && snapshot.guest_actual
                && snapshot.verification_passed,
            "SERVICE_TRIAL_GUEST_TASK_INCOMPLETE"
        );
        let Some(TaskEventV1::GuestBuildFinished { receipt }) =
            snapshot.events.last().map(|event| &event.payload)
        else {
            bail!("SERVICE_TRIAL_GUEST_BUILD_RECEIPT_MISSING");
        };
        let GuestBuildOutcomeV1::Verified { elf_sha256 } = &receipt.outcome else {
            bail!("SERVICE_TRIAL_GUEST_BUILD_UNVERIFIED");
        };
        ensure!(
            receipt.input.workload == GuestBuildWorkload::DiagnosticsServiceBuild,
            "SERVICE_TRIAL_WRONG_WORKLOAD"
        );
        let capture: Value = serde_json::from_slice(&read_artifact_for_snapshot(
            &store,
            &snapshot,
            "guest-build-capture.json",
        )?)?;
        let result = &capture["capture"]["milestones"]["self_host_s2b_build_result"];
        let decoded = &result["decoded"];
        ensure!(
            service_readback_matches(&capture)
                && decoded["service_compiled"] == true
                && decoded["elf_sha256"].as_str() == Some(elf_sha256)
                && matches!(decoded["variant"].as_str(), Some("candidate" | "baseline")),
            "SERVICE_TRIAL_CAPTURE_MISMATCH"
        );
        let file = fs::File::open(path)?;
        ensure!(file.metadata()?.is_file(), "SERVICE_TRIAL_ELF_NOT_FILE");
        let mut bytes = Vec::new();
        file.take(2 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        ensure!(
            (64..=2 * 1024 * 1024).contains(&bytes.len())
                && capture["workspace_disk_readback"]["bytes"]
                    .as_u64()
                    .is_none_or(|n| n == bytes.len() as u64)
                && hex::encode(Sha256::digest(&bytes)) == *elf_sha256,
            "SERVICE_TRIAL_ELF_DIGEST_MISMATCH"
        );
        let provenance = json!({"task":id, "input":receipt.input, "capture_sha256":receipt.capture.sha256,
            "built":decoded, "source_commit":snapshot.request.source.commit});
        Ok(Self {
            path: path.to_owned(),
            bytes,
            provenance,
        })
    }
}

pub(crate) fn build(arch: TargetArch, task: &Path, elf: &Path, record: &Path) -> Result<()> {
    ensure!(
        arch == TargetArch::Aarch64
            && !build_cache_enabled()
            && cargo_profile_dir(false) == "dev-fast"
            && env::var("DISPLAYOS_FEATURES").as_deref() == Ok("self-host-service-trial")
            && env::var("HELLO_WORLD_FEATURES")
                .unwrap_or_default()
                .is_empty(),
        "SERVICE_TRIAL_FIXED_PROFILE_REQUIRED"
    );
    ensure!(!record.exists(), "SERVICE_TRIAL_RECORD_ALREADY_EXISTS");
    let service = GuestService::load(task, elf)?;
    crate::cmd::regen::ensure_codegen(
        Path::new("kxps.toml"),
        Path::new("gen"),
        crate::cmd::regen::RegenMode::RegenIfNeeded,
    )?;
    with_build_all_image_profile(arch, false, || {
        build_user_programs_with_service(arch, false, Some(&service))?;
        build_kernel(arch, false)?;
        build_boot_image(arch, false)
    })?;
    let (kex, _) = kex::signed_kex_projection(
        &service.path,
        &service.bytes,
        arch,
        kex_stack_pages_for("diagnosticsos"),
    )?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let placement =
        storage_placements::service_trial(&fs::read(out_paths::out_uefi_path(arch))?, &kex)?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let placement: Value = anyhow::bail!("SERVICE_TRIAL_HOST_UNSUPPORTED");
    let kex_dir = kex::kex_dir_for_build(arch, false);
    let mut peers = std::collections::BTreeMap::new();
    for name in GUEST_BASE_PROGRAMS
        .into_iter()
        .chain(["displayos", ORCH_RECOVERY_KEX_NAME])
    {
        if name != "diagnosticsos" {
            let bytes = fs::read(kex_dir.join(format!("{name}.kex")))?;
            peers.insert(name, hex::encode(Sha256::digest(&bytes)));
        }
    }
    let output = json!({"schema":"kagiroi.self_host.service_trial_image.v1","service":"diagnosticsos",
        "producer":service.provenance, "placement":placement, "peer_kex_sha256":peers,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
    let parent = record
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&serde_json::to_vec_pretty(&output)?)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(record)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
