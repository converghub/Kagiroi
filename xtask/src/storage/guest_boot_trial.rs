//! Cold boot a verified, guest-produced image with a fresh StorageOS disk.
pub(crate) mod dev_evidence;
mod feature;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod kex;
pub(crate) mod lineage;
mod packer;
#[cfg(unix)]
pub(crate) mod restore;
mod service_placements;
mod updater;

use super::persist_reboot::{StoragePersistArgs, StoragePersistScenario, verify_generation_boot};
use crate::{
    TargetArch,
    qemu::run::{StrictNoBuildAarch64ArtifactSnapshot, capture_guest_boot_artifacts},
};
use anyhow::{Context, Result, ensure};
use kagiroi_task_runtime::{
    FileTaskStore, TaskEventV1, TaskState,
    guest_build::{GuestBuildOutcomeV1, GuestBuildReceiptV1, GuestBuildWorkload},
    runner::read_artifact_for_snapshot,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

/// Canonical bytes of the seven repository inputs produced by guest KXPS code generation.
pub(crate) fn codegen_outputs() -> Vec<u8> {
    let mut output = Vec::new();
    let outputs: [(&str, &[u8]); 7] = [
        (
            "gen/kernel_bindings.rs",
            include_bytes!("../../../gen/kernel_bindings.rs"),
        ),
        (
            "gen/kernel_caps_init.rs",
            include_bytes!("../../../gen/kernel_caps_init.rs"),
        ),
        (
            "gen/kernel_namespace_acl.rs",
            include_bytes!("../../../gen/kernel_namespace_acl.rs"),
        ),
        (
            "gen/kernel_resource_quotas.rs",
            include_bytes!("../../../gen/kernel_resource_quotas.rs"),
        ),
        (
            "gen/kernel_spec_hash.rs",
            include_bytes!("../../../gen/kernel_spec_hash.rs"),
        ),
        (
            "gen/libos_xchan.rs",
            include_bytes!("../../../gen/libos_xchan.rs"),
        ),
        (
            "gen/orch_topology.toml",
            include_bytes!("../../../gen/orch_topology.toml"),
        ),
    ];
    for (name, bytes) in outputs {
        output.extend_from_slice(name.as_bytes());
        output.push(0);
        output.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        output.extend_from_slice(bytes);
    }
    output
}

/// An explicit source selection for one offline guest OS build.
#[derive(
    Clone,
    Copy,
    Default,
    Debug,
    PartialEq,
    Eq,
    clap::ValueEnum,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SourceCase {
    #[default]
    Original,
    OneProcess,
    TwoProcesses,
    /// Build all base binaries once, then rebuild only the edited DiagnosticsOS.
    EditOneProcess,
    /// Initial volume only. Return the locally edited ELF and signed KEX without building a kernel.
    EditService,
    /// Have the running guest generate the updater embedded in its successor.
    EvolveUpdater,
    /// Have the running guest implement a new updater capability.
    EvolveFeatures,
    /// Reproduce the verified feature image of an existing parent.
    ReplayFeatures,
    /// Recover updates even when some repair fragments are also lost.
    ExtendRecovery,
    /// Run the packaged supervisor transition and failure test on the founder.
    SwapSupervisor,
    /// Generate an allocation-saving serializer in the running S3 build.
    EvolvePacker,
    /// Use the parent's exact generated serializer on the final rebuild.
    ReplayPacker,
}
impl SourceCase {
    const TELEMETRY: &str = include_str!("../../../libraryOS/diagnosticsos/src/telemetry.rs");

    pub(super) fn feature(self) -> bool {
        matches!(
            self,
            Self::EvolveFeatures | Self::ReplayFeatures | Self::ExtendRecovery
        )
    }

    fn packer(self) -> bool {
        matches!(self, Self::EvolvePacker | Self::ReplayPacker)
    }

    pub(crate) fn initial_uses_updater_seed(self) -> Result<bool> {
        ensure!(
            !matches!(self, Self::ReplayFeatures | Self::ExtendRecovery),
            "GUEST_FEATURE_PARENT_REQUIRED"
        );
        ensure!(self != Self::ReplayPacker, "GUEST_PACKER_PARENT_REQUIRED");
        Ok(matches!(
            self,
            Self::EvolveUpdater | Self::EvolveFeatures | Self::EvolvePacker
        ))
    }

    fn require_rebuild_parent(self, parent: Self) -> Result<()> {
        ensure!(
            self.packer() == parent.packer() && parent != Self::ReplayPacker,
            "GUEST_PACKER_MODE_CHANGE"
        );
        ensure!(
            self != Self::SwapSupervisor && parent != Self::SwapSupervisor,
            "GUEST_SUPERVISOR_FOUNDER_ONLY"
        );
        ensure!(
            self.feature() == parent.feature(),
            "GUEST_FEATURE_MODE_CHANGE"
        );
        ensure!(
            (self == Self::EvolveUpdater) == (parent == Self::EvolveUpdater),
            "GUEST_UPDATER_MODE_CHANGE"
        );
        Ok(())
    }

    fn verify(context: &Value, steps: &[Value]) -> Result<(Self, Option<String>)> {
        let witness = steps
            .iter()
            .find(|s| s["output"] == "spec_hash.hex")
            .context("GUEST_BUILD_SOURCE_JOURNAL")?;
        let tree = witness["source_tree_sha256"].as_str().map(str::to_owned);
        let Some(selection) = context.get("guest_build_source") else {
            ensure!(
                witness.get("diagnostics_source").is_none()
                    && !steps.iter().any(|s| s.get("updater").is_some()
                        || s.get("feature_update").is_some()
                        || s.get("packer_update").is_some()
                        || s.get("packer_measure").is_some()
                        || s.get("supervisor_handoff").is_some()),
                "GUEST_BUILD_SOURCE_UNBOUND"
            );
            return Ok((Self::Original, tree));
        };
        ensure!(
            steps
                .get(1)
                .is_some_and(|s| s["output"] == "generation-probe")
                && steps
                    .get(2)
                    .is_some_and(|s| s["output"] == "generation-probe.stdout"),
            "GUEST_BUILD_FRESH_PROBE_MISSING"
        );
        let source: Self = serde_json::from_value(selection.clone())?;
        ensure!(source != Self::EditService, "GUEST_SERVICE_NOT_BOOTABLE");
        packer::check_selection(source, context, witness, steps)?;
        let supervisor = source == Self::SwapSupervisor;
        ensure!(
            steps
                .iter()
                .filter(|s| s.get("supervisor_handoff").is_some())
                .count()
                == usize::from(supervisor)
                && (!supervisor
                    || (context.get("parent_guest_build").is_none()
                        && steps.len() == 31
                        && steps.get(4) == Some(witness)
                        && witness["supervisor_handoff"].is_object())),
            "GUEST_SUPERVISOR_UNBOUND"
        );
        ensure!(
            !matches!(source, Self::ReplayFeatures | Self::ExtendRecovery)
                || context["parent_guest_build"].is_object(),
            "GUEST_FEATURE_PARENT_REQUIRED"
        );
        ensure!(
            steps
                .iter()
                .filter(|s| s.get("feature_update").is_some())
                .count()
                == usize::from(source.feature())
                && (!source.feature()
                    || (steps.get(4) == Some(witness) && witness["feature_update"].is_object())),
            "GUEST_FEATURE_UNBOUND"
        );
        let (witness, tree) = if source == Self::EditOneProcess {
            let edited = steps.get(22).context("GUEST_BUILD_EDIT_MISSING")?;
            ensure!(
                witness["diagnostics_source"]["selection"] == "original"
                    && edited["program"] == "diagnosticsos"
                    && edited["source_tree_sha256"] != witness["source_tree_sha256"],
                "GUEST_BUILD_EDIT_BASELINE"
            );
            (
                edited,
                edited["source_tree_sha256"].as_str().map(str::to_owned),
            )
        } else {
            (witness, tree)
        };
        let evolving = source == Self::EvolveUpdater;
        ensure!(
            steps.iter().filter(|s| s.get("updater").is_some()).count() == usize::from(evolving)
                && (!evolving
                    || (witness["updater"].is_object()
                        && witness["updater"]["native"].is_object()
                        && steps
                            .get(5)
                            .is_some_and(|s| s["output"] == "libkagiroi_spans.so"))),
            "GUEST_UPDATER_UNBOUND"
        );
        let telemetry = if evolving || source.feature() || source.packer() || supervisor {
            Self::Original
        } else {
            source
        };
        telemetry.verify_selection(&witness["diagnostics_source"])?;
        Ok((source, tree))
    }

    pub(super) fn verify_selection(self, selected: &Value) -> Result<()> {
        let limit = self.limit();
        let original = Self::TELEMETRY;
        const LIMIT: &str = "pub const TELEMETRY_PROC_ENTRIES: usize = 32;";
        ensure!(
            original.matches(LIMIT).count() == 1,
            "GUEST_BUILD_SOURCE_BASELINE"
        );
        let changed = original.replace(
            LIMIT,
            &format!("pub const TELEMETRY_PROC_ENTRIES: usize = {limit};"),
        );
        ensure!(
            selected["selection"] == serde_json::to_value(self)?
                && selected["path"] == "libraryOS/diagnosticsos/src/telemetry.rs"
                && selected["telemetry_process_limit"] == limit
                && selected["base_sha256"] == hex::encode(Sha256::digest(original.as_bytes()))
                && selected["source_sha256"] == hex::encode(Sha256::digest(changed.as_bytes())),
            "GUEST_BUILD_SOURCE_MISMATCH"
        );
        Ok(())
    }

    fn limit(self) -> u32 {
        use SourceCase::*;
        match self {
            Original | EvolveUpdater | EvolveFeatures | ReplayFeatures | ExtendRecovery
            | SwapSupervisor | EvolvePacker | ReplayPacker => 32,
            OneProcess | EditOneProcess | EditService => 1,
            TwoProcesses => 2,
        }
    }
    pub(crate) fn wire(self) -> abi::storage::workspace_image::BuildSource {
        use abi::storage::workspace_image::BuildSource;
        match self {
            Self::Original => BuildSource::Original,
            Self::OneProcess => BuildSource::OneProcess,
            Self::TwoProcesses => BuildSource::TwoProcesses,
            Self::EditOneProcess => BuildSource::EditOneProcess,
            Self::EditService => BuildSource::EditService,
            Self::EvolveUpdater => BuildSource::EvolveUpdater,
            Self::EvolveFeatures => BuildSource::EvolveFeatures,
            Self::ReplayFeatures => BuildSource::ReplayFeatures,
            Self::ExtendRecovery => BuildSource::ExtendRecovery,
            Self::SwapSupervisor => BuildSource::SwapSupervisor,
            Self::EvolvePacker => BuildSource::EvolvePacker,
            Self::ReplayPacker => BuildSource::ReplayPacker,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageBuildMode {
    Full,
    GenerationProbe,
    CodegenDiagnostic,
}

pub(crate) struct ImageBuild<'a> {
    pub(crate) mode: ImageBuildMode,
    pub(crate) parent: Option<&'a GuestKernel>,
    pub(crate) probe_media_root: Option<&'a Path>,
    pub(crate) source: SourceCase,
}

pub(crate) struct GuestKernel {
    pub(crate) source: SourceCase,
    process_limit: Option<u32>,
    pub(crate) artifacts: StrictNoBuildAarch64ArtifactSnapshot,
    pub(crate) hello: abi::proof::Digest256,
    pub(crate) raw_sha256: String,
    pub(crate) producer_task: String,
    pub(crate) capture_sha256: String,
    producer_generation: String,
    source_tree_sha256: Option<String>,
    producer_repository: PathBuf,
    founder: bool,
    supervisor_handoff: Option<Value>,
    pub(crate) guest_proposal: Option<Value>,
    updater: Option<updater::Report>,
    pub(super) feature_update: Option<Value>,
    packer_update: Option<Value>,
    raw: PathBuf,
    rootfs_bytes: u64,
    rootfs_digest: [u8; 32],
}

/// Bind the launcher identity to the same guest ELF that produced the
/// signed KEX. Only pre-revision-B journals used the KEX as the launcher.
fn hello_identity(step: &Value, observation: &Value) -> Result<abi::proof::Digest256> {
    let bytes = hex::decode(step["kex_hex"].as_str().context("GUEST_BOOT_HELLO_BYTES")?)?;
    let file = crate::cmd::kex::KexFile::hash(&bytes)?;
    ensure!(
        hex::encode(file.file_sha256()?) == step["sha256"],
        "GUEST_BOOT_HELLO_CHANGED"
    );
    let arch = TargetArch::Aarch64;
    let (signed, _) = file.verify(arch)?;
    if observation.get("base_program_count").is_none() {
        ensure!(
            step.get("probe_elf_hex").is_none(),
            "GUEST_BOOT_HELLO_REVISION"
        );
        return Ok(signed);
    }
    let elf = hex::decode(
        step["probe_elf_hex"]
            .as_str()
            .context("GUEST_BOOT_HELLO_ELF")?,
    )?;
    let digest = Sha256::digest(&elf);
    ensure!(
        observation["base_program_count"] == crate::cmd::build::GUEST_BASE_PROGRAMS.len()
            && bytes.len() <= 384 * 1024
            && elf.len() + bytes.len() <= 448 * 1024
            && step["input_elf_sha256"] == hex::encode(digest),
        "GUEST_BOOT_HELLO_ELF_CHANGED"
    );
    let (projection, _) =
        crate::cmd::kex::signed_kex_projection(Path::new("hello_world"), &elf, arch, 64)?;
    ensure!(projection == bytes, "GUEST_BOOT_HELLO_PROJECTION");
    Ok(abi::proof::Digest256::from_bytes(digest.into()))
}

/// The Task reducer and artifact store are the only authorities for a
/// completed producer. Each consumer still requires its own result type.
struct Producer {
    id: String,
    source: kagiroi_task_runtime::SourceIdentityV1,
    receipt: GuestBuildReceiptV1,
    service_bundle: Option<Vec<u8>>,
    bytes: Vec<u8>,
    capture: Value,
}

impl Producer {
    fn load(task: &Path) -> Result<Self> {
        let task = task.canonicalize()?;
        let id = task
            .file_name()
            .and_then(|s| s.to_str())
            .context("GUEST_BOOT_TASK_ID")?;
        let store = FileTaskStore::open(task.parent().context("GUEST_BOOT_TASK_STORE")?)?;
        let snapshot = store.load(id)?;
        ensure!(
            snapshot.state == TaskState::Completed
                && snapshot.guest_actual
                && snapshot.verification_passed,
            "GUEST_BOOT_TASK_NOT_COMPLETED"
        );
        let Some(TaskEventV1::GuestBuildFinished { receipt }) =
            snapshot.events.last().map(|e| &e.payload)
        else {
            anyhow::bail!("GUEST_BOOT_TASK_RECEIPT_MISSING");
        };
        ensure!(
            receipt.input.workload == GuestBuildWorkload::KernelImage,
            "GUEST_BOOT_WORKLOAD_MISMATCH"
        );
        let bytes = read_artifact_for_snapshot(&store, &snapshot, "guest-build-capture.json")?;
        let capture: Value = serde_json::from_slice(&bytes)?;
        let source = &capture["expected_context"]["source_generation"];
        ensure!(
            source == &receipt.input.source_generation
                && capture["cleanup"]["embedded_receipt"]["qemu_child_terminal_observed"] == true
                && capture["cleanup"]["embedded_receipt"]["complete"] == true,
            "GUEST_BOOT_PRODUCER_UNBOUND"
        );
        let service_bundle = receipt
            .service_bundle
            .as_ref()
            .map(|item| read_artifact_for_snapshot(&store, &snapshot, &item.name))
            .transpose()?;
        Ok(Self {
            service_bundle,
            id: id.to_owned(),
            source: snapshot.request.source,
            receipt: receipt.clone(),
            bytes,
            capture,
        })
    }
}

impl GuestKernel {
    pub(crate) fn input(&self) -> Result<(fs::File, u64, [u8; 32])> {
        let mut raw = fs::File::open(&self.raw)?;
        let start = raw
            .metadata()?
            .len()
            .checked_sub(self.rootfs_bytes)
            .context("GUEST_BOOT_INPUT_EXTENT")?;
        raw.seek(SeekFrom::Start(start))?;
        Ok((raw, self.rootfs_bytes, self.rootfs_digest))
    }

    pub(crate) fn load(task: &Path, build_dir: &Path) -> Result<Self> {
        Self::load_with(task, build_dir, |_, _| Ok(()))
    }

    // Only explicit recovery supplies a writer, after the terminal Task and
    // capture are bound, and before all the ordinary loader checks.
    fn load_with(
        task: &Path,
        build_dir: &Path,
        prepare: impl FnOnce(&Value, &[u8]) -> Result<()>,
    ) -> Result<Self> {
        let Producer {
            id,
            source: origin,
            receipt,
            service_bundle: _,
            bytes,
            capture,
        } = Producer::load(task)?;
        let GuestBuildOutcomeV1::VerifiedImage { image_sha256 } = &receipt.outcome else {
            anyhow::bail!("GUEST_BOOT_IMAGE_NOT_VERIFIED")
        };
        let boot = &capture["workspace_disk_readback"]["boot"];
        ensure!(
            boot["sha256"].as_str() == Some(image_sha256.as_str()),
            "GUEST_BOOT_PRODUCER_UNBOUND"
        );
        prepare(&capture, &bytes)?;
        let root = build_dir.canonicalize()?;
        ensure!(
            fs::read(root.join("initial-export-capture.json"))? == bytes,
            "GUEST_BOOT_FOREIGN_BUILD"
        );
        let elf = boot["elf_sha256"]
            .as_str()
            .context("GUEST_BOOT_ELF_DIGEST")?;
        let candidate = capture_guest_boot_artifacts(&root.join("boot"), elf, image_sha256)?;
        let journal = fs::read(root.join("boot/build-steps.json"))?;
        ensure!(
            journal.len() <= 1024 * 1024
                && boot["journal_sha256"] == hex::encode(Sha256::digest(&journal)),
            "GUEST_BOOT_JOURNAL_CHANGED"
        );
        let steps: Vec<Value> = serde_json::from_slice(&journal)?;
        let (source, source_tree_sha256) =
            SourceCase::verify(&capture["expected_context"], &steps)?;
        let candidates = steps
            .iter()
            .filter(|step| step["output"] == "hello_world.kex")
            .collect::<Vec<_>>();
        ensure!(candidates.len() == 1, "GUEST_BOOT_HELLO_AMBIGUOUS");
        let observed = &capture["capture"]["milestones"]["self_host_s3_result"]["decoded"];
        let hello = hello_identity(candidates[0], observed)?;
        let disk = &capture["workspace_disk_readback"];
        let rootfs_bytes = disk["input_bytes"]
            .as_u64()
            .filter(|v| *v > 0 && *v <= abi::storage::build_volume::EXTENT_BYTES)
            .context("GUEST_BOOT_INPUT_BYTES")?;
        let rootfs_digest = hex::decode(
            disk["input_sha256"]
                .as_str()
                .context("GUEST_BOOT_INPUT_DIGEST")?,
        )?
        .try_into()
        .map_err(|_| anyhow::anyhow!("GUEST_BOOT_INPUT_DIGEST"))?;
        let request = &capture["capture"]["milestones"]["self_host_s3_result"]["decoded"]["guest_update_proposal"];
        ensure!(
            (source == SourceCase::EditOneProcess) == (observed["service_edit"] == true),
            "GUEST_BUILD_EDIT_MODE"
        );
        let guest_proposal = if request.is_null() {
            None
        } else {
            let name =
                hex::encode(&Sha256::digest(receipt.input.owner_episode_digest.as_bytes())[..16]);
            ensure!(
                request.as_object().is_some_and(|obj| obj.len() == 4)
                    && request["operation"] == "request_trial"
                    && request["profile"] == "aarch64-self-host-v1"
                    && request["parent_kernel_sha256"] == receipt.input.kernel_sha256
                    && request["build_name"] == name,
                "GUEST_BOOT_PROPOSAL_BINDING"
            );
            Some(
                serde_json::json!({"operation":"request_trial","profile":"aarch64-self-host-v1","candidate_raw_sha256":image_sha256,
                "parent_kernel_sha256":receipt.input.kernel_sha256,"build_name":name,"producer_task":id}),
            )
        };
        let updater = if source == SourceCase::EvolveUpdater {
            let challenge = request["build_name"]
                .as_str()
                .context("GUEST_UPDATER_PROPOSAL")?;
            Some(updater::verify(&steps, candidates[0], challenge)?)
        } else {
            None
        };
        let feature_update = if source.feature() {
            Some(feature::verify(
                &steps,
                candidates[0],
                request["build_name"]
                    .as_str()
                    .context("GUEST_FEATURE_CHALLENGE")?,
                &capture,
                source,
            )?)
        } else {
            None
        };
        let packer_update = if source.packer() {
            Some(packer::verify(
                &steps,
                candidates[0],
                request["build_name"]
                    .as_str()
                    .context("GUEST_PACKER_CHALLENGE")?,
                &capture,
                source,
            )?)
        } else {
            None
        };
        let supervisor_handoff = if source == SourceCase::SwapSupervisor {
            let run = &capture["capture"]["milestones"]["self_host_s3_result"];
            let pid = observed["driver"]
                .as_u64()
                .filter(|p| *p > 0)
                .context("SUPERVISOR_DRIVER")?;
            let challenge = request["build_name"]
                .as_str()
                .context("SUPERVISOR_CHALLENGE")?;
            ensure!(
                run["exit_status"] == 0
                    && run["spawned_pid"] != pid
                    && run["spawned_pid"] == disk["root_pid"],
                "SUPERVISOR_EXECUTION"
            );
            let input = serde_json::to_vec(&serde_json::json!({
                "record":steps[4]["supervisor_handoff"],"driver_pid":pid,"challenge":challenge
            }))?;
            let observation: Value = updater::replay(&input, source)?;
            ensure!(
                observation["schema"] == "kagiroi.self_host.swap_review.v2"
                    && observation["preflight_rejected"] == true
                    && observation["comparisons"].as_array().map(Vec::len) == Some(2)
                    && observation["inherited_steps"] == serde_json::json!([4, 4, 6])
                    && observation["challenge"] == challenge
                    && observation["driver_pid"] == pid
                    && observation["commits"] == 6
                    && observation["automatic_rollback"] == true
                    && observation["acceptance_eligible"] == false
                    && observation["release_proof"] == false,
                "SUPERVISOR_REVIEW"
            );
            Some(observation)
        } else {
            None
        };
        Ok(Self {
            source,
            updater,
            feature_update,
            packer_update,
            supervisor_handoff,
            process_limit: capture["expected_context"]
                .get("guest_build_source")
                .map(|_| source.limit()),
            guest_proposal,
            artifacts: candidate,
            hello,
            raw_sha256: image_sha256.clone(),
            producer_task: id,
            capture_sha256: receipt.capture.sha256.clone(),
            producer_generation: receipt.input.source_generation.clone(),
            source_tree_sha256,
            producer_repository: PathBuf::from(&origin.repository),
            founder: matches!(source, SourceCase::Original | SourceCase::SwapSupervisor)
                && capture["expected_context"]["guest_build_source"]
                    == serde_json::to_value(source)?
                && capture["expected_context"]["parent_guest_build"].is_null()
                && capture["expected_context"]["git_commit"] == origin.commit,
            raw: root.join("boot/uefi-aarch64.bin"),
            rootfs_bytes,
            rootfs_digest,
        })
    }
}

pub(crate) async fn run(
    task: &Path,
    build_dir: &Path,
    artifact_dir: &Path,
    register_for_dev_loop: bool,
    arch: TargetArch,
    qemu: Option<String>,
) -> Result<()> {
    ensure!(arch == TargetArch::Aarch64, "GUEST_BOOT_ARCH");
    let guest = GuestKernel::load(task, build_dir)?;
    run_health(&guest, artifact_dir, arch, qemu).await?;
    if register_for_dev_loop {
        dev_evidence::register(&guest, task, build_dir)?;
    }
    Ok(())
}

async fn run_health(
    guest: &GuestKernel,
    artifact_dir: &Path,
    arch: TargetArch,
    qemu: Option<String>,
) -> Result<()> {
    let candidate = &guest.artifacts;
    let args = StoragePersistArgs {
        arch,
        qemu_binary: qemu,
        release: false,
        no_build: true,
        scenario: StoragePersistScenario::Readback,
        artifact_dir: artifact_dir.into(),
        timeout_secs: 180,
    };
    let report = verify_generation_boot(args, candidate, guest.process_limit).await?;
    ensure!(
        report["guest_built_kernel_sha256"] == candidate.kernel_sha256(),
        "GUEST_BOOT_KERNEL_MISMATCH"
    );
    let phases = report["phases"]
        .as_array()
        .context("GUEST_BOOT_STORAGE_PHASES")?;
    let boots: Vec<_> = phases
        .iter()
        .filter_map(|phase| phase["guest_capture"]["boot_identity"].as_str())
        .collect();
    ensure!(
        boots.len() == 2 && boots[0] != boots[1] && report["verdict"]["status"] == "pass",
        "GUEST_BOOT_STORAGE_TRIAL_INCOMPLETE"
    );
    let mut out = tempfile::NamedTempFile::new_in(artifact_dir)?;
    let mut trial = serde_json::json!({"schema":"kagiroi.guest_image_trial.v1","source":guest.source,"producer_task":guest.producer_task,"guest_proposal":guest.guest_proposal,
        "capture_sha256":guest.capture_sha256,"raw_sha256":guest.raw_sha256,"kernel_elf_sha256":candidate.kernel_sha256(),
        "trial_run_id":report["run_id"],"boot_identities":boots,"storage_report_sha256":hex::encode(Sha256::digest(
            fs::read(artifact_dir.join(super::persist_reboot::STORAGE_PERSIST_REPORT_FILE))?)),"release_proof":false});
    if let Some(observed) = &guest.supervisor_handoff {
        trial["supervisor_handoff"] = observed.clone();
    }
    serde_json::to_writer(out.as_file_mut(), &trial)?;
    out.flush()?;
    out.as_file().sync_all()?;
    out.persist_noclobber(artifact_dir.join("guest-image-trial.json"))?;
    fs::File::open(artifact_dir)?.sync_all()?;
    Ok(())
}

pub(crate) async fn rebuild(
    source: SourceCase,
    task: &Path,
    build_dir: &Path,
    artifact_dir: &Path,
    arch: TargetArch,
    qemu: Option<String>,
) -> Result<()> {
    ensure!(arch == TargetArch::Aarch64, "GUEST_BOOT_ARCH");
    ensure!(
        source != SourceCase::EditService,
        "GUEST_SERVICE_FOUNDER_ONLY"
    );
    let parent = GuestKernel::load(task, build_dir)?;
    source.require_rebuild_parent(parent.source)?;
    if source == SourceCase::EvolvePacker {
        let prior = parent
            .packer_update
            .as_ref()
            .context("GUEST_PACKER_PARENT_REQUIRED")?;
        ensure!(
            prior["edits"]
                .as_array()
                .context("GUEST_PACKER_EDITS")?
                .len()
                < packer::SITES,
            "GUEST_PACKER_EXHAUSTED"
        );
    }
    if matches!(
        source,
        SourceCase::ExtendRecovery | SourceCase::EvolveFeatures
    ) {
        let previous = parent
            .feature_update
            .as_ref()
            .context("GUEST_FEATURE_PARENT_REQUIRED")?;
        ensure!(
            (previous["coverage"] == 255) == (source == SourceCase::ExtendRecovery),
            "GUEST_FEATURE_REQUIREMENT"
        );
    }
    let mut root = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        root.mode(0o700);
    }
    root.create(artifact_dir)?;
    run_health(
        &parent,
        &artifact_dir.join("parent-health"),
        arch,
        qemu.clone(),
    )
    .await?;
    crate::cmd::run::build_next_guest_image(
        &parent,
        source,
        false,
        artifact_dir.join("child-build"),
        None,
        arch,
        qemu,
    )
    .await
}

pub(crate) async fn probe(
    task: &Path,
    build_dir: &Path,
    artifact_dir: &Path,
    arch: TargetArch,
    qemu: Option<String>,
) -> Result<()> {
    ensure!(arch == TargetArch::Aarch64, "GUEST_BOOT_ARCH");
    let parent = GuestKernel::load(task, build_dir)?;
    crate::cmd::run::build_next_guest_image(
        &parent,
        SourceCase::Original,
        true,
        artifact_dir.into(),
        None,
        arch,
        qemu,
    )
    .await
}

#[cfg(test)]
mod source_tests {
    use super::*;
    use clap::ValueEnum;
    use serde_json::json;

    #[test]
    fn feature_builds_require_a_matching_family_and_replay_requires_a_parent() {
        use SourceCase::*;
        assert!(EvolveFeatures.initial_uses_updater_seed().unwrap());
        assert!(EvolveUpdater.initial_uses_updater_seed().unwrap());
        assert!(ReplayFeatures.initial_uses_updater_seed().is_err());
        assert!(ExtendRecovery.initial_uses_updater_seed().is_err());
        assert!(!Original.initial_uses_updater_seed().unwrap());
        for (name, source, tag) in [
            ("evolve-features", EvolveFeatures, 32),
            ("replay-features", ReplayFeatures, 33),
            ("extend-recovery", ExtendRecovery, 48),
        ] {
            assert_eq!(SourceCase::from_str(name, false).unwrap(), source);
            assert_eq!(source.wire() as u8, tag);
            for parent in [EvolveFeatures, ReplayFeatures] {
                source.require_rebuild_parent(parent).unwrap();
            }
            for other in [
                Original,
                OneProcess,
                TwoProcesses,
                EditOneProcess,
                EvolveUpdater,
            ] {
                assert!(source.require_rebuild_parent(other).is_err());
                assert!(other.require_rebuild_parent(source).is_err());
            }
        }
        assert!(EvolveUpdater.require_rebuild_parent(Original).is_err());
        assert!(Original.require_rebuild_parent(EvolveUpdater).is_err());
        TwoProcesses.require_rebuild_parent(OneProcess).unwrap();
    }

    #[test]
    fn supervisor_requires_exactly_one_bound_founder_handoff() {
        use SourceCase::*;
        assert_eq!(
            SourceCase::from_str("swap-supervisor", false).unwrap(),
            SwapSupervisor
        );
        assert_eq!(SwapSupervisor.wire() as u8, 64);
        assert!(!SwapSupervisor.initial_uses_updater_seed().unwrap());
        for other in [Original, SwapSupervisor, EvolveFeatures, EvolveUpdater] {
            assert!(SwapSupervisor.require_rebuild_parent(other).is_err());
            assert!(other.require_rebuild_parent(SwapSupervisor).is_err());
        }
        let original = json!({"guest_build_source":"original"});
        let swap = json!({"guest_build_source":"swap_supervisor"});
        let mut steps = vec![json!({}); 31];
        steps[1] = json!({"output":"generation-probe"});
        steps[2] = json!({"output":"generation-probe.stdout"});
        let sha = hex::encode(Sha256::digest(SourceCase::TELEMETRY.as_bytes()));
        steps[4] = json!({"output":"spec_hash.hex","diagnostics_source":{
            "selection":"original","path":"libraryOS/diagnosticsos/src/telemetry.rs",
            "telemetry_process_limit":32,"base_sha256":sha,"source_sha256":sha}});
        SourceCase::verify(&original, &steps).unwrap();
        assert!(SourceCase::verify(&swap, &steps).is_err());
        steps[4]["supervisor_handoff"] = json!({});
        SourceCase::verify(&swap, &steps).unwrap();
        assert!(SourceCase::verify(&original, &steps).is_err());
        assert!(
            SourceCase::verify(
                &json!({"guest_build_source":"swap_supervisor",
            "parent_guest_build":{}}),
                &steps
            )
            .is_err()
        );
        steps[5]["supervisor_handoff"] = json!({});
        assert!(SourceCase::verify(&swap, &steps).is_err());
    }

    #[test]
    fn feature_witness_is_exclusive_and_bound_to_the_generation_step() {
        let digest = hex::encode(Sha256::digest(SourceCase::TELEMETRY.as_bytes()));
        let mut steps = vec![
            json!({}),
            json!({"output":"generation-probe"}),
            json!({"output":"generation-probe.stdout"}),
            json!({}),
            json!({
                "output":"spec_hash.hex",
                "feature_update":{},
                "diagnostics_source":{
                    "selection":"original","path":"libraryOS/diagnosticsos/src/telemetry.rs",
                    "telemetry_process_limit":32,"base_sha256":digest,"source_sha256":digest
                }
            }),
        ];
        let generate = json!({"guest_build_source":"evolve_features"});
        let mut replay = json!({"guest_build_source":"replay_features"});
        SourceCase::verify(&generate, &steps).unwrap();
        assert!(SourceCase::verify(&replay, &steps).is_err());
        replay["parent_guest_build"] = json!({"task":"parent"});
        SourceCase::verify(&replay, &steps).unwrap();
        for source in ["original", "evolve_updater"] {
            assert!(SourceCase::verify(&json!({"guest_build_source":source}), &steps).is_err());
        }
        for pointer in ["/feature_update", "/diagnostics_source/selection"] {
            let mut changed = steps.clone();
            *changed[4].pointer_mut(pointer).unwrap() = Value::Null;
            assert!(SourceCase::verify(&generate, &changed).is_err());
        }
        let mut missing = steps.clone();
        missing[4].as_object_mut().unwrap().remove("feature_update");
        assert!(SourceCase::verify(&generate, &missing).is_err());
        steps[3]["feature_update"] = json!({});
        assert!(SourceCase::verify(&generate, &steps).is_err());
        steps[3] = json!({"updater":{}});
        assert!(SourceCase::verify(&generate, &steps).is_err());
        steps[3] = json!({});
        steps.swap(3, 4);
        assert!(SourceCase::verify(&generate, &steps).is_err());
        steps[3]
            .as_object_mut()
            .unwrap()
            .remove("diagnostics_source");
        assert!(SourceCase::verify(&json!({}), &steps).is_err());
    }
}
