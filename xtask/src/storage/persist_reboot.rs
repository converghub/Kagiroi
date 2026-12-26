//! `storage-persist`: boot the standard image repeatedly on one run-owned raw
//! virtio-blk image and decide, from structured data only, whether a saved
//! file was read back with a matching digest.
//!
//! Pair ACKed, exact-process KLog2 receipts with the KGAUTH01 journal and
//! a run-owned image. The result is a local diagnostic.

#[cfg(unix)]
pub(crate) mod protected_data;

use super::persist_stop::{StorageWriteStop, StorageWriteStopWitness};
use super::persist_window::{StorageFileProbe, StorageFileVersion, StorageOperation};
use super::virtio_blk::VirtioBlkConfig;
use crate::cmd::run::{
    InitialExportTargetImage, RunContext, run_initial_export_storage_capture_owned,
};
use crate::cmd::storage_authority::{
    StorageFileRecordView, seed_full_storage_file_lane, storage_file_records_from_disk_image,
};
use crate::env::arch::TargetArch;
use abi::klog2::{KlogEventId, KlogStorageFileRejectedV1};
use abi::storage::file_record::{FILE_BLOCK_BYTES, FILE_DATA_BLOCKS, FILE_DATA_START_LBA};
use abi::storage_channel::{StorageFileRejectionV1, file_payload_digest};
use anyhow::{Context, Result, bail, ensure};
use kagiroi_proof::runtime_chunk::RuntimeEvent;
use kagiroi_proof::storage_file::{
    decode_storage_file_completed_payload_v1, verify_storage_file_readback_v1,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const STORAGE_PERSIST_REPORT_SCHEMA: &str = "kagiroi.storage.persist_reboot.v1";
pub const STORAGE_PERSIST_REPORT_FILE: &str = "storage-persist-report.json";
pub const STORAGE_PERSIST_DISK_FILE: &str = "disk.img";
/// Covers the 4 MiB legacy lane, both KGAUTH01 planes (LBA 8192, 2 x 64 KiB)
/// and the 1 MiB StorageOS file data lane that follows them.
pub const STORAGE_PERSIST_DISK_BYTES: u64 = 8 * 1024 * 1024;
const SECTOR_BYTES: u64 = FILE_BLOCK_BYTES as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum StoragePersistScenario {
    Readback,
    ServiceContinuity,
    BuildWorkspace,
    ShellComposition,
    ShellRemount,
    CapacityExhausted,
    StopBeforeFlush,
    StopMidWrite,
    OverwriteReadback,
    OverwriteStopBeforeFlush,
    OverwriteStopMidWrite,
}

impl StoragePersistScenario {
    fn label(self) -> &'static str {
        match self {
            Self::Readback => "readback",
            Self::ServiceContinuity => "service-continuity",
            Self::BuildWorkspace => "build-workspace",
            Self::ShellComposition => "shell-composition",
            Self::ShellRemount => "shell-remount",
            Self::CapacityExhausted => "capacity-exhausted",
            Self::StopBeforeFlush => "stop-before-flush",
            Self::StopMidWrite => "stop-mid-write",
            Self::OverwriteReadback => "overwrite-readback",
            Self::OverwriteStopBeforeFlush => "overwrite-stop-before-flush",
            Self::OverwriteStopMidWrite => "overwrite-stop-mid-write",
        }
    }

    fn overwrites(self) -> bool {
        matches!(
            self,
            Self::OverwriteReadback | Self::OverwriteStopBeforeFlush | Self::OverwriteStopMidWrite
        )
    }

    fn write_stop(self, version: StorageFileVersion) -> Option<StorageWriteStop> {
        use StorageFileVersion::{Original, Replacement};
        match (self, version) {
            (Self::StopBeforeFlush, Original) => Some(StorageWriteStop::BeforeFlush),
            (Self::StopMidWrite, Original) => Some(StorageWriteStop::MidWrite),
            (Self::OverwriteStopBeforeFlush, Replacement) => {
                Some(StorageWriteStop::OverwriteBeforeFlush)
            }
            (Self::OverwriteStopMidWrite, Replacement) => Some(StorageWriteStop::OverwriteMidWrite),
            _ => None,
        }
    }

    fn read_version(self) -> StorageFileVersion {
        match self {
            Self::OverwriteReadback => StorageFileVersion::Replacement,
            _ => StorageFileVersion::Original,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StoragePersistArgs {
    pub arch: TargetArch,
    pub qemu_binary: Option<String>,
    pub release: bool,
    pub no_build: bool,
    pub scenario: StoragePersistScenario,
    pub artifact_dir: PathBuf,
    pub timeout_secs: u64,
}

#[derive(Clone, Debug)]
struct PhaseObservation {
    label: &'static str,
    run_error: Option<String>,
    image_before_sha256: Option<String>,
    image_sha256: String,
    snapshot_error: Option<String>,
    files: Option<Vec<StorageFileRecordView>>,
    guest: Option<PhaseGuest>,
}

#[derive(Clone, Debug)]
struct PhaseGuest {
    event: Option<RuntimeEvent>,
    write_stop: Option<StorageWriteStopWitness>,
    name_digest: [u8; 32],
    boot_identity: String,
    action_id: String,
    source_generation: String,
    artifact_snapshot_digest: String,
}

impl PhaseGuest {
    fn rejection(&self) -> Option<KlogStorageFileRejectedV1> {
        let event = self.event.as_ref()?;
        (event.event_id == KlogEventId::StorageFileRejected as u32)
            .then(|| KlogStorageFileRejectedV1::decode(&event.payload))
            .flatten()
    }

    fn reboot_matches(&self, other: &Self) -> bool {
        self.boot_identity != other.boot_identity
            && self.action_id == other.action_id
            && self.source_generation == other.source_generation
            && self.artifact_snapshot_digest == other.artifact_snapshot_digest
    }
}

pub(crate) struct RunOwnedImage {
    input: Option<abi::storage::build_volume::BuildVolume>,
    bytes: u64,
    path: PathBuf,
    file: fs::File,
}

pub(crate) struct StorageCapture<'a> {
    pub(crate) guest_image: Option<&'a crate::qemu::run::StrictNoBuildAarch64ArtifactSnapshot>,
    disk: &'a RunOwnedImage,
    target_image: Option<&'a InitialExportTargetImage<'a>>,
    run_id: &'a str,
    image_before_sha256: &'a str,
    label: &'static str,
    write_stop: Option<StorageWriteStop>,
    scenario: StoragePersistScenario,
    pub(crate) probe: StorageFileProbe,
}

impl StorageCapture<'_> {
    pub(crate) fn label(&self) -> &'static str {
        self.label
    }

    pub(crate) fn expected(&self) -> Value {
        let mut value = self.probe.expected();
        value["storage_run_id"] = json!(self.run_id);
        value["boot_phase"] = json!(self.label());
        value["disk_before_sha256"] = json!(self.image_before_sha256);
        value["scenario"] = json!(self.scenario.label());
        if let Some(stop) = self.write_stop() {
            value["write_stop"] = stop.input();
        }
        value
    }

    pub(crate) fn verify_prepared_image(&self, expected: &Value) -> Result<()> {
        if let Some(guest) = self.guest_image {
            ensure!(
                expected["kernel_sha256"] == guest.kernel_sha256()
                    && expected["artifact_snapshot_digest"] == guest.binding_digest_v1(),
                "GUEST_BOOT_STORAGE_SOURCE"
            );
        }
        if let Some(image) = self.target_image {
            image.verify_prepared(expected)?;
        }
        Ok(())
    }

    pub(crate) fn write_stop(&self) -> Option<StorageWriteStop> {
        self.write_stop
    }

    pub(crate) fn disk_config(&self) -> Result<VirtioBlkConfig> {
        self.disk.verify_path()?;
        ensure!(
            sha256_file(&self.disk.path)? == self.image_before_sha256,
            "STORAGE_CAPTURE_DISK_CHANGED_BEFORE_BOOT"
        );
        let mut config = VirtioBlkConfig::with_image(&self.disk.path);
        config.write_stop = self.write_stop();
        Ok(config)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoragePersistVerdict {
    pub status: &'static str,
    pub blocking_reason: &'static str,
    pub upstream_blockers: Vec<&'static str>,
}

fn verify_loaded_storage_image(
    image: &InitialExportTargetImage<'_>,
    expected: &Value,
    binding: &Value,
) -> Result<()> {
    image.verify_prepared(expected)?;
    ensure!(
        binding["kernel_sha256"].as_str() == Some(image.kernel_sha256),
        "STORAGE_CAPTURE_TARGET_IMAGE_MISMATCH"
    );
    Ok(())
}

pub async fn run_storage_persist(args: StoragePersistArgs) -> Result<()> {
    run_storage_persist_owned(args, None).await.map(drop)
}

/// A successful return derives from the live capture handles and the held disk
/// file. A previously serialized storage report cannot enter this path.
pub(crate) async fn run_storage_persist_owned(
    args: StoragePersistArgs,
    target_image: Option<&InitialExportTargetImage<'_>>,
) -> Result<Value> {
    run_storage_persist_image(args, target_image, None).await
}

pub(super) async fn run_storage_persist_image(
    args: StoragePersistArgs,
    target_image: Option<&InitialExportTargetImage<'_>>,
    guest_image: Option<&crate::qemu::run::StrictNoBuildAarch64ArtifactSnapshot>,
) -> Result<Value> {
    run_storage_persist_source(args, target_image, guest_image, None, true, None).await
}

pub(super) async fn run_storage_persist_trial(
    args: StoragePersistArgs,
    image: &crate::qemu::run::StrictNoBuildAarch64ArtifactSnapshot,
    nonce: &str,
) -> Result<Value> {
    ensure!(
        nonce.len() == 64
            && nonce
                .bytes()
                .all(|n| n.is_ascii_digit() || (b'a'..=b'f').contains(&n)),
        "STORAGE_TRIAL_NONCE"
    );
    run_storage_persist_source(args, None, Some(image), Some(nonce), true, None).await
}

pub(super) async fn run_selected_boot(
    args: StoragePersistArgs,
    image: &crate::qemu::run::StrictNoBuildAarch64ArtifactSnapshot,
) -> Result<Value> {
    run_storage_persist_source(args, None, Some(image), None, false, None).await
}

pub(super) async fn verify_generation_boot(
    args: StoragePersistArgs,
    image: &crate::qemu::run::StrictNoBuildAarch64ArtifactSnapshot,
    process_limit: Option<u32>,
) -> Result<Value> {
    run_storage_persist_source(args, None, Some(image), None, true, process_limit).await
}

async fn run_storage_persist_source(
    args: StoragePersistArgs,
    target_image: Option<&InitialExportTargetImage<'_>>,
    guest_image: Option<&crate::qemu::run::StrictNoBuildAarch64ArtifactSnapshot>,
    trial_nonce: Option<&str>,
    guest_produced: bool,
    process_limit: Option<u32>,
) -> Result<Value> {
    let StoragePersistArgs {
        arch,
        qemu_binary,
        release,
        no_build,
        scenario,
        artifact_dir,
        timeout_secs,
    } = args;
    ensure!(
        no_build,
        "STORAGE_CAPTURE_REQUIRES_PREBUILT_IMAGE: run build-all, then pass --no-build"
    );
    crate::cmd::initial_export::admitted_ram_backend_path(&artifact_dir.join("boot1"))?;
    if let Some(parent) = artifact_dir
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let mut root = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        root.mode(0o700);
    }
    root.create(&artifact_dir).with_context(|| {
        format!(
            "create fresh storage capture root {}",
            artifact_dir.display()
        )
    })?;
    let artifact_dir = fs::canonicalize(artifact_dir)?;
    let disk_bytes = if scenario == StoragePersistScenario::BuildWorkspace {
        abi::storage::build_volume::DISK_BYTES
    } else {
        STORAGE_PERSIST_DISK_BYTES
    };
    let mut disk =
        create_sized_run_owned_image(&artifact_dir.join(STORAGE_PERSIST_DISK_FILE), disk_bytes)?;
    let initial_files = if scenario == StoragePersistScenario::CapacityExhausted {
        seed_full_storage_file_lane(&mut disk.file)?;
        let files = storage_file_records_from_disk_image(&disk.path)?;
        ensure!(
            full_lane_fixture(files.as_deref()),
            "STORAGE_CAPACITY_FIXTURE_INVALID"
        );
        files
    } else {
        None
    };
    let run_id = if let Some(nonce) = trial_nonce {
        format!("storage-persist-trial-{nonce}")
    } else {
        format!(
            "storage-persist-{}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            std::process::id()
        )
    };
    let volume = if scenario == StoragePersistScenario::BuildWorkspace {
        let name = hex::encode(&Sha256::digest(run_id.as_bytes())[..16])
            .into_bytes()
            .try_into()
            .unwrap();
        Some(super::build_volume::provision(&mut disk.file, name)?)
    } else {
        None
    };
    let mut phases = vec![PhaseObservation {
        label: "created",
        run_error: None,
        image_before_sha256: None,
        image_sha256: sha256_file(&disk.path)?,
        snapshot_error: None,
        files: initial_files,
        guest: None,
    }];
    let mut interruption = None;
    let ctx = RunContext {
        qemu_gdb_capture: None,
        arch,
        qemu_binary,
    };
    use StorageFileVersion::{Original, Replacement};
    use StorageOperation::{Read, Save};
    let boot_read = (Read, scenario.read_version());
    let regular_boots = [(Save, Original), boot_read];
    let overwrite_boots = [(Save, Original), (Save, Replacement), boot_read];
    let service = scenario == StoragePersistScenario::ServiceContinuity;
    let service_boots = [
        (Save, Original),
        (Save, Original),
        (Save, Replacement),
        (Read, Replacement),
    ];
    let boots = if service {
        service_boots.as_slice()
    } else if scenario.overwrites() {
        overwrite_boots.as_slice()
    } else {
        regular_boots.as_slice()
    };
    for (label, &(operation, version)) in
        ["boot1", "boot2", "boot3", "boot4"].into_iter().zip(boots)
    {
        disk.verify_path()?;
        let image_before = sha256_file(&disk.path)?;
        let write_stop = match operation {
            Save => scenario.write_stop(version),
            Read => None,
        };
        let mut probe = match scenario {
            StoragePersistScenario::ServiceContinuity => super::persist_window::service::probe(
                &run_id,
                label,
                phases
                    .last()
                    .and_then(|p| p.files.as_deref())
                    .unwrap_or_default(),
                &phases
                    .iter()
                    .filter_map(|p| Some((p.guest.as_ref()?.event.as_ref()?, service_file(p)?)))
                    .collect::<Vec<_>>(),
            )?,
            StoragePersistScenario::BuildWorkspace => {
                StorageFileProbe::build_volume(volume.context("missing build volume")?, operation)
            }
            StoragePersistScenario::ShellComposition | StoragePersistScenario::ShellRemount => {
                StorageFileProbe::shell_composition(
                    operation,
                    scenario == StoragePersistScenario::ShellRemount,
                )
            }
            _ => StorageFileProbe::new(&run_id, operation, version),
        };
        probe.process_limit = process_limit;
        if let Some(point) = write_stop {
            let expected =
                interrupted_image_digest(&disk.path, &image_before, point, probe.payload())?;
            interruption = Some((point, expected));
        }
        let capture = StorageCapture {
            guest_image,
            disk: &disk,
            target_image,
            run_id: &run_id,
            image_before_sha256: &image_before,
            label,
            write_stop,
            scenario,
            probe,
        };
        let run = async {
            ensure!(!release, "STORAGE_CAPTURE_DEBUG_PROFILE_REQUIRED");
            ensure!(
                Some(&image_before) == phases.last().map(|phase| &phase.image_sha256),
                "STORAGE_CAPTURE_DISK_CHANGED_BEFORE_BOOT"
            );
            let mut fresh = run_initial_export_storage_capture_owned(
                ctx.clone(),
                timeout_secs,
                artifact_dir.join(label),
                &capture,
            )
            .await?;
            let binding = &fresh.record()["capture"]["binding"];
            let boot_identity = binding["qemu_process_start_identity_digest"]
                .as_str()
                .context("STORAGE_CAPTURE_BOOT_IDENTITY_MISSING")?
                .to_owned();
            let expected = fresh.expected();
            ensure!(
                expected["operation"] == capture.expected(),
                "STORAGE_CAPTURE_PHASE_BINDING_INVALID"
            );
            if let Some(guest) = guest_image {
                ensure!(
                    binding["kernel_sha256"] == guest.kernel_sha256()
                        && expected["artifact_snapshot_digest"] == guest.binding_digest_v1(),
                    "GUEST_BOOT_STORAGE_RECEIPT"
                );
            }
            if let Some(target_image) = target_image {
                verify_loaded_storage_image(target_image, expected, binding)?;
            }
            let field = |key: &str| -> Result<String> {
                Ok(expected[key]
                    .as_str()
                    .context("STORAGE_CAPTURE_BINDING_MISSING")?
                    .to_owned())
            };
            let action_id = field("action_id")?;
            let source_generation = field("source_generation")?;
            let artifact_snapshot_digest = field("artifact_snapshot_digest")?;
            let event = fresh.take_storage_event();
            let write_stop = fresh.take_storage_write_stop();
            let observed_stop = write_stop.as_ref().map(|witness| witness.point);
            ensure!(
                observed_stop == capture.write_stop() && event.is_some() == observed_stop.is_none(),
                "STORAGE_CAPTURE_TERMINAL_KIND_INVALID"
            );
            Ok::<_, anyhow::Error>(PhaseGuest {
                boot_identity,
                action_id,
                source_generation,
                artifact_snapshot_digest,
                event,
                write_stop,
                name_digest: capture.probe.name_digest(),
            })
        }
        .await;
        disk.verify_path()?;
        let (files, snapshot_error) = match storage_file_records_from_disk_image(&disk.path) {
            Ok(files) => (files, None),
            Err(err) => (None, Some(format!("{err:#}"))),
        };
        let (guest, run_error) = match run {
            Ok(guest) => (Some(guest), None),
            Err(err) => (None, Some(format!("{err:#}"))),
        };
        let image_after = sha256_file(&disk.path)?;
        let observed = PhaseObservation {
            label,
            run_error,
            image_before_sha256: Some(image_before),
            image_sha256: image_after,
            snapshot_error,
            files,
            guest,
        };
        let reboot = match (operation, version, scenario.overwrites()) {
            (Save, _, _) if service => service_save(&observed),
            (Read, _, _) => false,
            (Save, Original, true) => original_save_matches(&phases[0], &observed),
            (Save, Replacement, true) => {
                overwrite_matches(&phases[1], &observed, interruption.as_ref())
            }
            (Save, _, false) => match &interruption {
                Some((point, expected)) => {
                    interrupted_save_matches(&phases[0], &observed, *point, expected)
                }
                None if scenario == StoragePersistScenario::CapacityExhausted => {
                    capacity_save_rejection_matches(&phases[0], &observed)
                }
                None => regular_saved_file(&observed, volume.is_some()).is_some(),
            },
        };
        phases.push(observed);
        if !reboot {
            break;
        }
    }
    let readback = on_image_readback(&disk.path, phases.last().and_then(|p| p.files.as_deref()))?;
    let mut verdict = if service {
        evaluate_service(&phases, &readback)
    } else if scenario.overwrites() {
        evaluate_overwrite(&phases, &readback, interruption.as_ref())
    } else {
        match &interruption {
            Some((point, expected)) => evaluate_interruption(&phases, *point, expected),
            None if scenario == StoragePersistScenario::CapacityExhausted => {
                evaluate_capacity(&phases, &readback)
            }
            None if volume.is_some() => evaluate_regular(&phases, &readback, true),
            None => evaluate(&phases, &readback),
        }
    };
    let media_error = volume
        .filter(|_| verdict.status == "pass")
        .and_then(|volume| super::build_volume::check(&mut disk.file, volume).err());
    if media_error.is_some() {
        verdict = blocked("build_volume_media_verification_failed");
    }
    let mut report = report_value(&run_id, arch, &disk.path, &phases, &readback, &verdict);
    report["scenario"] = json!(scenario.label());
    if let Some(image) = guest_image {
        let (kernel, snapshot) = if guest_produced {
            ("guest_built_kernel_sha256", "guest_built_artifact_snapshot")
        } else {
            ("selected_kernel_sha256", "selected_artifact_snapshot")
        };
        report[kernel] = json!(image.kernel_sha256());
        report[snapshot] = json!(image.binding_digest_v1());
    }
    if let Some(volume) = volume {
        report["build_volume"] = json!({"input_and_output_bytes_each":volume.bytes,"input_sha256":hex(&volume.digest),"name":std::str::from_utf8(&volume.name)?,"reserved_disk_bytes":disk.bytes,"independent_media_verified":verdict.status == "pass","media_error":media_error.map(|e|format!("{e:#}"))});
    }
    if let Some((_, expected)) = interruption {
        report["expected_disk_sha256_at_interruption"] = json!(expected);
    }
    let report_path = artifact_dir.join(STORAGE_PERSIST_REPORT_FILE);
    {
        use std::io::Write;
        let mut report_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&report_path)?;
        report_file.write_all(&serde_json::to_vec_pretty(&report)?)?;
        report_file.sync_all()?;
    }
    println!(
        "storage-persist: run_id={} verdict={} blocking_reason={} report={}",
        run_id,
        verdict.status,
        verdict.blocking_reason,
        report_path.display()
    );
    if verdict.status != "pass" {
        bail!(
            "storage-persist verdict={} blocking_reason={} report={}",
            verdict.status,
            verdict.blocking_reason,
            report_path.display()
        );
    }
    Ok(report)
}

fn interrupted_image_digest(
    disk: &Path,
    image_before_sha256: &str,
    point: StorageWriteStop,
    payload: &[u8],
) -> Result<String> {
    let Some(data_lba) = point.flushed_data_lba() else {
        return Ok(image_before_sha256.to_owned());
    };
    let mut bytes = fs::read(disk)?;
    ensure!(
        bytes.len() as u64 == STORAGE_PERSIST_DISK_BYTES
            && format!("sha256:{:x}", Sha256::digest(&bytes)) == image_before_sha256,
        "STORAGE_CAPTURE_DISK_CHANGED_BEFORE_BOOT"
    );
    let start = (data_lba * SECTOR_BYTES) as usize;
    let block = &mut bytes[start..start + FILE_BLOCK_BYTES];
    ensure!(
        payload.len() <= block.len(),
        "STORAGE_CAPTURE_PAYLOAD_TOO_LARGE"
    );
    block.fill(0);
    block[..payload.len()].copy_from_slice(payload);
    Ok(format!("sha256:{:x}", Sha256::digest(bytes)))
}

#[cfg(test)]
fn create_run_owned_image(disk: &Path) -> Result<RunOwnedImage> {
    create_sized_run_owned_image(disk, STORAGE_PERSIST_DISK_BYTES)
}

fn create_sized_run_owned_image(disk: &Path, bytes: u64) -> Result<RunOwnedImage> {
    ensure!(
        disk.to_str()
            .is_some_and(|path| !path.contains([',', '\n', '\r'])),
        "STORAGE_CAPTURE_DISK_PATH_INVALID"
    );
    let mut opts = fs::OpenOptions::new();
    opts.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(disk).with_context(|| {
        format!(
            "storage-persist needs a fresh run-owned image; {} already exists",
            disk.display()
        )
    })?;
    if bytes == abi::storage::workspace_image::DISK_BYTES
        || bytes == abi::storage::build_volume::DISK_BYTES
        || bytes == abi::storage::workspace_pages::DISK_BYTES
    {
        super::build_volume::reserve(&file, bytes)?;
    }
    file.set_len(bytes)
        .with_context(|| format!("size {}", disk.display()))?;
    file.sync_all()?;
    Ok(RunOwnedImage {
        input: None,
        bytes,
        path: disk.to_path_buf(),
        file,
    })
}

fn futex_workspace_observation(page: &[u8; 4096], parent: i64) -> Result<Value> {
    let fields: [i32; 7] = std::array::from_fn(|i| {
        i32::from_le_bytes(page[8 + i * 4..12 + i * 4].try_into().unwrap())
    });
    let [pid, child, moved, source_wake, dest_wake, waited, status] = fields;
    ensure!(
        &page[..8] == b"FUTXWS01"
            && page[36..].iter().all(|b| *b == 0)
            && pid > 0
            && i64::from(pid) == parent
            && child > 0
            && child != pid
            && moved == 1
            && source_wake == 0
            && dest_wake == 1
            && waited == child
            && status == 0,
        "FUTEX_WORKSPACE_READBACK_MISMATCH: {fields:?}"
    );
    Ok(
        json!({"pid":pid,"child":child,"requeued":moved,"source_wake":source_wake,
        "destination_wake":dest_wake,"waited":waited,"wait_status":status,
        "page_sha256":hex(&Sha256::digest(page))}),
    )
}

#[cfg(test)]
#[test]
fn futex_workspace_disk_requires_matching_waiter_parent_and_complete_zero_tail() {
    let mut page = [0; 4096];
    page[..8].copy_from_slice(b"FUTXWS01");
    for (slot, n) in page[8..36]
        .chunks_exact_mut(4)
        .zip([11i32, 12, 1, 0, 1, 12, 0])
    {
        slot.copy_from_slice(&n.to_le_bytes());
    }
    futex_workspace_observation(&page, 11).unwrap();
    assert!(futex_workspace_observation(&page, 12).is_err());
    for offset in [0, 8, 12, 16, 20, 24, 28, 32, 36, 4095] {
        let mut invalid = page;
        invalid[offset] ^= 1;
        assert!(futex_workspace_observation(&invalid, 11).is_err());
    }
}

impl RunOwnedImage {
    pub(crate) fn new_workspace(root: &Path) -> Result<Self> {
        let mut disk = create_sized_run_owned_image(
            &root.join("workspace.img"),
            abi::storage::workspace_pages::DISK_BYTES,
        )?;
        disk.file.seek(SeekFrom::Start(
            abi::storage::build_volume::HEADER_LBA * SECTOR_BYTES,
        ))?;
        disk.file
            .write_all(&abi::storage::workspace_pages::media_header())?;
        disk.file.sync_all()?;
        Ok(disk)
    }

    /// With the VMM fenced, verify the complete physical pages written by the
    /// fixed M0b workload. The entire device was newly allocated and zero.
    pub(crate) fn verify_workspace_probe(&self, observation: &Value) -> Result<Value> {
        self.verify_path()?;
        let mut file = &self.file;
        let wire = abi::storage::workspace_pages::DATA_LBA * SECTOR_BYTES;
        file.seek(SeekFrom::Start(wire))?;
        let mut pages = [0u8; 8192];
        file.read_exact(&mut pages)?;
        let mut expected = [0u8; 8192];
        expected[..8].copy_from_slice(b"237-m0b!");
        let marker = b"K237/disk-workspace";
        expected[4096 + 17..4096 + 17 + marker.len()].copy_from_slice(marker);
        ensure!(
            pages == expected,
            "WORKSPACE_DISK_PHYSICAL_READBACK_MISMATCH"
        );
        Ok({
            let mut page = [0; 4096];
            file.read_exact(&mut page)?;
            let parent = observation["spawned_pid"]
                .as_i64()
                .context("WORKSPACE_DISK_PROBE_PID_MISSING")?;
            let witness = futex_workspace_observation(&page, parent)?;
            json!({"logical_offset":(128 << 20)+17,"physical_pages":3,
                       "original_pages_sha256":hex(&Sha256::digest(&pages)),
                       "readback_sha256":hex(&Sha256::new().chain_update(pages).chain_update(page).finalize()),
                       "futex_workspace":witness,"media_bytes":self.bytes})
        })
    }

    pub(crate) fn new_image_workspace(
        root: &Path,
        owner: &str,
        running_kernel: &str,
        source: abi::storage::workspace_image::BuildSource,
        parent: Option<&super::guest_boot_trial::GuestKernel>,
    ) -> Result<Self> {
        use abi::storage::workspace_image as image;
        let mut disk =
            create_sized_run_owned_image(&root.join("workspace.img"), image::DISK_BYTES)?;
        let name = hex(&Sha256::digest(owner.as_bytes())[..16])
            .into_bytes()
            .try_into()
            .expect("32 hex characters");
        disk.input = Some(if let Some(parent) = parent {
            let (raw, bytes, digest) = parent.input()?;
            super::build_volume::provision_held_input(
                &mut disk.file,
                name,
                image::DISK_BYTES,
                image::INPUT_LBA,
                image::INPUT_HEADER_LBA,
                raw,
                bytes,
                digest,
            )?
        } else {
            super::build_volume::provision_input(
                &mut disk.file,
                name,
                image::DISK_BYTES,
                image::INPUT_LBA,
                image::INPUT_HEADER_LBA,
            )?
        });
        let parent = image::BootParent {
            kernel_elf_sha256: hex::decode(running_kernel)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("GUEST_PARENT_DIGEST_INVALID"))?,
            build_name: name,
            source,
        };
        disk.file
            .seek(SeekFrom::Start(image::PARENT_LBA * SECTOR_BYTES))?;
        disk.file
            .write_all(&parent.encode(disk.input.context("BUILD_FILE_INPUT_MISSING")?))?;
        disk.file.seek(SeekFrom::Start(
            abi::storage::build_volume::HEADER_LBA * SECTOR_BYTES,
        ))?;
        disk.file.write_all(&image::header())?;
        disk.file.sync_all()?;
        Ok(disk)
    }

    pub(crate) fn captured_build_file(&self, capture: &Value, output_dir: &Path) -> Result<Value> {
        use super::workspace_image::Product;
        let milestones = &capture["milestones"];
        let (observed, digest_key, product) = if let Some(probe) =
            milestones.get("codegen_diagnostic_result")
        {
            let decoded = &probe["decoded"];
            let input = self.input.context("CODEGEN_DIAGNOSTIC_INPUT")?;
            ensure!(
                decoded["generated_files"] == 7
                    && decoded["build_name"]
                        .as_str()
                        .is_some_and(|name| name.as_bytes() == input.name)
                    && decoded["parent_kernel_sha256"] == capture["binding"]["kernel_sha256"]
                    && decoded["outputs_sha256"]
                        == hex::encode(Sha256::digest(super::guest_boot_trial::codegen_outputs())),
                "CODEGEN_DIAGNOSTIC_OUTPUTS_OR_PARENT_MISMATCH"
            );
            let digest_key = if decoded["artifact_sha256"].is_string() {
                "artifact_sha256"
            } else {
                "outputs_sha256"
            };
            (probe, digest_key, Product::Binary)
        } else if let Some(image) = milestones.get("self_host_s3_result") {
            if image["decoded"]["service_only"] == true {
                let decoded = &image["decoded"];
                ensure!(
                    decoded["image_built"] == false
                        && decoded["parent_kernel_sha256"] == capture["binding"]["kernel_sha256"],
                    "GUEST_EDIT_PARENT_MISMATCH"
                );
                (image, "bundle_sha256", Product::ServiceEdit(decoded))
            } else if image["decoded"]["minimal_compile"] == true
                && image["decoded"]["image_built"] == false
            {
                (image, "elf_sha256", Product::Binary)
            } else if image["decoded"]["needs_read_only_dependency"] == true
                && image["decoded"]["image_built"] == false
            {
                (image, "dependency_sha256", Product::Binary)
            } else {
                ensure!(
                    image["decoded"]["image_built"] == true,
                    "BUILD_IMAGE_COMPILATION_INCOMPLETE"
                );
                (image, "capsule_sha256", Product::Boot(&image["decoded"]))
            }
        } else {
            let service = &milestones["self_host_s2b_build_result"];
            ensure!(
                service["decoded"]["service_compiled"] == true
                    && service["verified_service_files"] == json!(["diagnosticsos.elf"]),
                "BUILD_FILE_GUEST_COMPILATION_INCOMPLETE"
            );
            (service, "elf_sha256", Product::DiagnosticsService)
        };
        let digest = observed["decoded"][digest_key]
            .as_str()
            .context("BUILD_FILE_GUEST_DIGEST_MISSING")?;
        let root = observed["spawned_pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .context("BUILD_FILE_GUEST_PID_MISSING")?;
        ensure!(
            observed["exit_status"] == 0,
            "BUILD_FILE_GUEST_EXIT_FAILURE"
        );
        self.verify_path()?;
        let input = self.input.context("BUILD_FILE_INPUT_MISSING")?;
        let mut readback =
            super::workspace_image::extract(&self.file, output_dir, input, root, digest, product)?;
        if digest_key == "artifact_sha256" {
            let expected = super::guest_boot_trial::codegen_outputs();
            let bytes = readback["bytes"].as_u64().context("CODEGEN_REPORT_SIZE")?;
            ensure!(
                bytes > expected.len() as u64 && bytes - expected.len() as u64 <= 2 << 20,
                "CODEGEN_REPORT_SIZE"
            );
            let contents = fs::read(output_dir.join("guest-built.bin"))?;
            let timing = contents
                .strip_prefix(expected.as_slice())
                .context("CODEGEN_OUTPUT_BYTES_MISMATCH")?;
            let result = &observed["decoded"];
            if result["macro_sha256"].is_string() {
                let jobs = result["jobs"].as_u64().context("CODEGEN_JOBS_MISSING")?;
                let mut rows = std::str::from_utf8(timing)?
                    .lines()
                    .filter_map(|s| s.strip_prefix("<td>Max concurrency:</td><td>"));
                let row = rows.next().context("CODEGEN_CARGO_CONCURRENCY_MISSING")?;
                ensure!(
                    rows.next().is_none()
                        && row
                            .split_once(" (jobs=")
                            .and_then(|(_, meta)| meta.split_once(" ncpu="))
                            .and_then(|(value, _)| value.parse::<u64>().ok())
                            == Some(jobs),
                    "CODEGEN_CARGO_JOBS_MISMATCH"
                );
            }
            let mut report = fs::File::create_new(output_dir.join("cargo-timing.html"))?;
            report.write_all(timing)?;
            report.sync_all()?;
            readback["cargo_timing_file"] = serde_json::json!("cargo-timing.html");
            readback["cargo_timing_sha256"] =
                serde_json::json!(hex::encode(Sha256::digest(timing)));
        }
        Ok(readback)
    }

    pub(crate) fn workspace_config(&self) -> Result<VirtioBlkConfig> {
        self.verify_path()?;
        Ok(VirtioBlkConfig::with_image(&self.path))
    }

    fn verify_path(&self) -> Result<()> {
        let opened = self.file.metadata()?;
        let path = fs::symlink_metadata(&self.path)?;
        ensure!(
            path.is_file() && opened.len() == self.bytes && path.len() == self.bytes,
            "STORAGE_CAPTURE_DISK_IDENTITY_INVALID"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                path.dev() == opened.dev()
                    && path.ino() == opened.ino()
                    && path.nlink() == 1
                    && path.mode() & 0o777 == 0o600,
                "STORAGE_CAPTURE_DISK_IDENTITY_INVALID"
            );
        }
        Ok(())
    }
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hasher = crate::util::host_sha256::HostSha256::new("STORAGE_DISK")?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n])?;
    }
    Ok(format!("sha256:{}", hex(&hasher.finalize()?)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OnImageReadback {
    name_digest: String,
    payload_digest_matches: bool,
    byte_len: u32,
}

/// Host-side re-read of each committed record's content from the image.
/// Diagnostic only: the guest readback receipt is the acceptance input.
fn on_image_readback(
    disk: &Path,
    files: Option<&[StorageFileRecordView]>,
) -> Result<Vec<OnImageReadback>> {
    let Some(files) = files else {
        return Ok(Vec::new());
    };
    let mut image = fs::File::open(disk).with_context(|| format!("open {}", disk.display()))?;
    let mut out = Vec::new();
    for view in files {
        let record = &view.record;
        let mut content = vec![0u8; record.byte_len as usize];
        image.seek(SeekFrom::Start(record.data_lba * SECTOR_BYTES))?;
        let matches = image.read_exact(&mut content).is_ok()
            && file_payload_digest(&content) == record.payload_digest;
        out.push(OnImageReadback {
            name_digest: hex(&record.name_digest),
            payload_digest_matches: matches,
            byte_len: record.byte_len,
        });
    }
    Ok(out)
}

fn blocked(reason: &'static str) -> StoragePersistVerdict {
    StoragePersistVerdict {
        status: "blocked",
        blocking_reason: reason,
        upstream_blockers: vec![reason],
    }
}

fn pass() -> StoragePersistVerdict {
    StoragePersistVerdict {
        status: "pass",
        blocking_reason: "none",
        upstream_blockers: Vec::new(),
    }
}

fn evaluate(phases: &[PhaseObservation], readback: &[OnImageReadback]) -> StoragePersistVerdict {
    evaluate_regular(phases, readback, false)
}

fn evaluate_regular(
    phases: &[PhaseObservation],
    readback: &[OnImageReadback],
    build: bool,
) -> StoragePersistVerdict {
    if phases.iter().any(|phase| phase.run_error.is_some()) {
        return blocked("boot_phase_failed");
    }
    let Some(after_boot1) = phases.iter().find(|phase| phase.label == "boot1") else {
        return blocked("boot_phase_missing");
    };
    if after_boot1
        .guest
        .as_ref()
        .and_then(PhaseGuest::rejection)
        .is_some()
    {
        return blocked("guest_save_rejected");
    }
    if after_boot1.snapshot_error.is_some() {
        return blocked("storage_snapshot_invalid");
    }
    let Some(saved_files) = after_boot1.files.as_deref() else {
        return blocked("storage_snapshot_absent");
    };
    if saved_files.is_empty() {
        return blocked("no_committed_file");
    }
    let Some(save) = after_boot1.guest.as_ref() else {
        return blocked("guest_save_readback_evidence_absent");
    };
    let Some(saved_file) = regular_saved_file(after_boot1, build) else {
        return blocked("guest_save_receipt_does_not_match_snapshot");
    };
    let Some(after_boot2) = phases.iter().find(|phase| phase.label == "boot2") else {
        return blocked("boot_phase_missing");
    };
    verify_saved_readback_kind(save, saved_file, after_boot1, after_boot2, readback, build)
}

/// Ignore only independent shell history alongside the ordinary probe.
/// Build volumes and a probe of history itself require the exact singleton.
/// Every recovered record still participates in media verification.
fn regular_probe_file(phase: &PhaseObservation, build: bool) -> Option<&StorageFileRecordView> {
    let name = phase.guest.as_ref()?.name_digest;
    let history = shell_history_digest();
    let mut records = phase
        .files
        .as_deref()?
        .iter()
        .filter(|row| build || name == history || row.record.name_digest != history);
    let file = records.next()?;
    (file.record.name_digest == name && records.next().is_none()).then_some(file)
}

fn regular_saved_file(phase: &PhaseObservation, build: bool) -> Option<&StorageFileRecordView> {
    let file = regular_probe_file(phase, build)?;
    let opcode = if build {
        abi::storage::build_volume::COPY
    } else {
        abi::storage_channel::STORAGE_CHANNEL_OP_FILE_SAVE_V1
    };
    save_matches_snapshot_opcode(
        phase.guest.as_ref(),
        Some(std::slice::from_ref(file)),
        opcode,
    )
    .then_some(file)
}

fn verify_saved_readback(
    save: &PhaseGuest,
    saved: &StorageFileRecordView,
    previous_boot: &PhaseObservation,
    read: &PhaseObservation,
    readback: &[OnImageReadback],
) -> StoragePersistVerdict {
    verify_saved_readback_kind(save, saved, previous_boot, read, readback, false)
}

fn verify_saved_readback_kind(
    save: &PhaseGuest,
    saved: &StorageFileRecordView,
    previous_boot: &PhaseObservation,
    read: &PhaseObservation,
    readback: &[OnImageReadback],
    build: bool,
) -> StoragePersistVerdict {
    let Some(loaded) = read.guest.as_ref() else {
        return blocked("guest_save_readback_evidence_absent");
    };
    if loaded.rejection().is_some() {
        return blocked("guest_readback_rejected");
    }
    if !save.reboot_matches(loaded)
        || read.image_before_sha256.as_ref() != Some(&previous_boot.image_sha256)
    {
        return blocked("guest_reboot_binding_invalid");
    }
    if read.snapshot_error.is_some() {
        return blocked("storage_snapshot_invalid");
    }
    let Some(recovered_files) = read.files.as_deref() else {
        return blocked("storage_snapshot_absent");
    };
    if regular_probe_file(read, build) != Some(saved) {
        return blocked("committed_file_record_changed_after_reboot");
    }
    if readback.len() != recovered_files.len()
        || readback.iter().any(|entry| !entry.payload_digest_matches)
    {
        return blocked("on_image_readback_digest_mismatch");
    }
    let (Some(save_event), Some(load_event)) = (&save.event, &loaded.event) else {
        return blocked("guest_save_readback_evidence_absent");
    };
    let verify = if build {
        kagiroi_proof::storage_file::verify_build_volume_readback
    } else {
        verify_storage_file_readback_v1
    };
    if verify(
        save_event,
        load_event,
        &saved.record,
        &saved.save_receipt_digest,
    )
    .is_err()
    {
        return blocked("guest_save_readback_receipt_mismatch");
    }
    pass()
}

fn service_file(p: &PhaseObservation) -> Option<&StorageFileRecordView> {
    let name = p.guest.as_ref()?.name_digest;
    p.files
        .as_deref()?
        .iter()
        .find(|r| r.record.name_digest == name)
}

fn service_save(p: &PhaseObservation) -> bool {
    service_file(p)
        .is_some_and(|r| save_matches_snapshot(p.guest.as_ref(), Some(std::slice::from_ref(r))))
}

fn shell_history_digest() -> [u8; 32] {
    abi::storage_channel::file_name_digest(
        abi::storage_channel::STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1,
        b"shell_history.txt",
    )
}

fn evaluate_service(
    phases: &[PhaseObservation],
    readback: &[OnImageReadback],
) -> StoragePersistVerdict {
    let [created, made, checkpoint, done, loaded] = phases else {
        return blocked("service_boots_incomplete");
    };
    let boots = &phases[1..];
    if created.files.is_some()
        || boots
            .iter()
            .any(|p| p.run_error.is_some() || p.snapshot_error.is_some() || p.guest.is_none())
        || !phases
            .windows(2)
            .all(|pair| pair[1].image_before_sha256.as_ref() == Some(&pair[0].image_sha256))
    {
        return blocked("service_boot_or_disk_lineage_invalid");
    }
    for (i, boot) in boots.iter().enumerate() {
        if !boots[..i].iter().all(|prev| {
            prev.guest
                .as_ref()
                .unwrap()
                .reboot_matches(boot.guest.as_ref().unwrap())
        }) {
            return blocked("service_boot_identity_reused_or_image_changed");
        }
    }
    let (Some(tool), Some(first), Some(last)) = (
        service_file(made),
        service_file(checkpoint),
        service_file(done),
    ) else {
        return blocked("service_journal_absent");
    };
    // The shell can write its independent input history while the foreground job
    // runs. Only that named record may vary; the job and recipe retain their
    // exact StorageOS revisions and commit receipts on the final read.
    let history = shell_history_digest();
    let matches_files = |phase: &PhaseObservation, expected: &[&StorageFileRecordView]| {
        phase.files.as_deref().is_some_and(|files| {
            expected.iter().all(|row| files.contains(row))
                && files
                    .iter()
                    .all(|row| row.record.name_digest == history || expected.contains(&row))
        })
    };
    if ![made, checkpoint, done].into_iter().all(service_save)
        || !matches_files(made, &[tool])
        || !matches_files(checkpoint, &[tool, first])
        || !matches_files(done, &[tool, last])
        || !matches_files(loaded, &[tool, last])
        || first.record.name_digest != last.record.name_digest
        || first.record.name_digest == tool.record.name_digest
        || first.record.revision >= last.record.revision
        || first.record.payload_digest == last.record.payload_digest
        || loaded.files.as_ref().map(Vec::len) != Some(readback.len())
        || !readback.iter().all(|r| r.payload_digest_matches)
    {
        return blocked("service_journal_transition_invalid");
    }
    let event = |p: &PhaseObservation| p.guest.as_ref().and_then(|g| g.event.clone());
    let (Some(save), Some(load)) = (event(done), event(loaded)) else {
        return blocked("service_receipt_absent");
    };
    if verify_storage_file_readback_v1(&save, &load, &last.record, &last.save_receipt_digest)
        .is_err()
    {
        return blocked("service_final_readback_mismatch");
    }
    pass()
}

fn original_save_matches(created: &PhaseObservation, original: &PhaseObservation) -> bool {
    created.files.is_none()
        && original.image_before_sha256.as_ref() == Some(&created.image_sha256)
        && original.image_sha256 != created.image_sha256
        && original.snapshot_error.is_none()
        && matches!(original.files.as_deref(), Some([file])
            if file.record.revision == 1
                && file.record.data_lba == FILE_DATA_START_LBA
                && file.record.block_count == 1)
        && save_matches_snapshot(original.guest.as_ref(), original.files.as_deref())
}

fn overwrite_matches(
    original: &PhaseObservation,
    overwrite: &PhaseObservation,
    interruption: Option<&(StorageWriteStop, String)>,
) -> bool {
    let (Some(original_guest), Some(overwrite_guest)) = (&original.guest, &overwrite.guest) else {
        return false;
    };
    if !original_guest.reboot_matches(overwrite_guest)
        || original_guest.name_digest != overwrite_guest.name_digest
        || overwrite.image_before_sha256.as_ref() != Some(&original.image_sha256)
    {
        return false;
    }
    if let Some((point, expected)) = interruption {
        return interrupted_save_matches(original, overwrite, *point, expected);
    }
    let (Some([old]), Some([new])) = (original.files.as_deref(), overwrite.files.as_deref()) else {
        return false;
    };
    new.record.revision == old.record.revision + 1
        && new.record.data_lba == old.record.data_lba + u64::from(old.record.block_count)
        && new.record.name_digest == old.record.name_digest
        && new.record.payload_digest != old.record.payload_digest
        && overwrite.snapshot_error.is_none()
        && save_matches_snapshot(Some(overwrite_guest), overwrite.files.as_deref())
}

fn evaluate_overwrite(
    phases: &[PhaseObservation],
    readback: &[OnImageReadback],
    interruption: Option<&(StorageWriteStop, String)>,
) -> StoragePersistVerdict {
    if phases.iter().any(|phase| phase.run_error.is_some()) {
        return blocked("boot_phase_failed");
    }
    let [created, original, ..] = phases else {
        return blocked("boot_phase_missing");
    };
    if !original_save_matches(created, original) {
        return blocked("original_save_receipt_does_not_match_snapshot");
    }
    let [_, _, overwrite, ..] = phases else {
        return blocked("boot_phase_missing");
    };
    if !overwrite_matches(original, overwrite, interruption) {
        return blocked("overwrite_stop_or_commit_invalid");
    }
    let [_, _, _, read] = phases else {
        return blocked("boot_phase_missing");
    };
    let (Some(overwrite_guest), Some(read_guest)) = (&overwrite.guest, &read.guest) else {
        return blocked("guest_save_readback_evidence_absent");
    };
    if !overwrite_guest.reboot_matches(read_guest) {
        return blocked("guest_reboot_binding_invalid");
    }
    if read.image_sha256 != overwrite.image_sha256 {
        return blocked("overwrite_image_changed_after_reboot");
    }
    let saved = if interruption.is_some() {
        original
    } else {
        overwrite
    };
    let (Some(saved_guest), Some([saved_file])) = (saved.guest.as_ref(), saved.files.as_deref())
    else {
        return blocked("guest_save_readback_evidence_absent");
    };
    // The read boot must differ from both save boots, including the original
    // save when the replacement is the selected version.
    if !original
        .guest
        .as_ref()
        .is_some_and(|guest| guest.reboot_matches(read_guest))
    {
        return blocked("guest_reboot_binding_invalid");
    }
    verify_saved_readback(saved_guest, saved_file, overwrite, read, readback)
}

fn full_lane_fixture(files: Option<&[StorageFileRecordView]>) -> bool {
    matches!(files, Some([file])
        if file.record.data_lba == FILE_DATA_START_LBA
            && u64::from(file.record.block_count) == FILE_DATA_BLOCKS)
}

fn capacity_save_rejection_matches(initial: &PhaseObservation, save: &PhaseObservation) -> bool {
    full_lane_fixture(initial.files.as_deref())
        && save.image_before_sha256.as_ref() == Some(&initial.image_sha256)
        && save.image_sha256 == initial.image_sha256
        && save.snapshot_error.is_none()
        && save.files == initial.files
        && save
            .guest
            .as_ref()
            .and_then(PhaseGuest::rejection)
            .is_some_and(|receipt| receipt.reason == StorageFileRejectionV1::CapacityExhausted)
}

fn evaluate_capacity(
    phases: &[PhaseObservation],
    readback: &[OnImageReadback],
) -> StoragePersistVerdict {
    if phases.iter().any(|phase| phase.run_error.is_some()) {
        return blocked("boot_phase_failed");
    }
    let [initial, save, ..] = phases else {
        return blocked("boot_phase_missing");
    };
    if !capacity_save_rejection_matches(initial, save) {
        return blocked("capacity_rejection_or_unchanged_image_missing");
    }
    let [_, _, read] = phases else {
        return blocked("boot_phase_missing");
    };
    if let Err(reason) = verify_rejected_readback(save, read) {
        return blocked(reason);
    }
    if read.image_sha256 != initial.image_sha256
        || read.snapshot_error.is_some()
        || read.files != initial.files
        || !matches!(readback, [entry] if entry.payload_digest_matches)
    {
        return blocked("capacity_fixture_changed_after_reboot");
    }
    pass()
}

fn interrupted_save_matches(
    initial: &PhaseObservation,
    save: &PhaseObservation,
    point: StorageWriteStop,
    expected_image_sha256: &str,
) -> bool {
    save.image_before_sha256.as_ref() == Some(&initial.image_sha256)
        && save.image_sha256 == expected_image_sha256
        && save.snapshot_error.is_none()
        && save.files == initial.files
        && save.guest.as_ref().is_some_and(|guest| {
            guest.event.is_none()
                && guest
                    .write_stop
                    .as_ref()
                    .is_some_and(|witness| witness.point == point)
        })
}

fn evaluate_interruption(
    phases: &[PhaseObservation],
    point: StorageWriteStop,
    expected_image_sha256: &str,
) -> StoragePersistVerdict {
    if phases.iter().any(|phase| phase.run_error.is_some()) {
        return blocked("boot_phase_failed");
    }
    let [initial, save, ..] = phases else {
        return blocked("boot_phase_missing");
    };
    if initial.files.is_some()
        || !interrupted_save_matches(initial, save, point, expected_image_sha256)
    {
        return blocked("storage_write_stop_or_disk_effect_invalid");
    }
    let [_, _, read] = phases else {
        return blocked("boot_phase_missing");
    };
    if let Err(reason) = verify_rejected_readback(save, read) {
        return blocked(reason);
    }
    if read.image_sha256 != save.image_sha256
        || read.snapshot_error.is_some()
        || read.files.is_some()
    {
        return blocked("interrupted_file_image_changed_after_reboot");
    }
    pass()
}

fn verify_rejected_readback(
    save: &PhaseObservation,
    read: &PhaseObservation,
) -> Result<(), &'static str> {
    let (Some(save_guest), Some(read_guest)) = (&save.guest, &read.guest) else {
        return Err("guest_save_readback_evidence_absent");
    };
    if !save_guest.reboot_matches(read_guest)
        || read.image_before_sha256.as_ref() != Some(&save.image_sha256)
    {
        return Err("guest_reboot_binding_invalid");
    }
    let Some(receipt) = read_guest.rejection() else {
        return Err("rejected_file_readable_after_reboot");
    };
    if receipt.reason != StorageFileRejectionV1::FileNotFound
        || receipt.name_digest != save_guest.name_digest
    {
        return Err("rejected_file_readback_observation_invalid");
    }
    Ok(())
}

fn save_matches_snapshot(
    guest: Option<&PhaseGuest>,
    files: Option<&[StorageFileRecordView]>,
) -> bool {
    save_matches_snapshot_opcode(
        guest,
        files,
        abi::storage_channel::STORAGE_CHANNEL_OP_FILE_SAVE_V1,
    )
}
fn save_matches_snapshot_opcode(
    guest: Option<&PhaseGuest>,
    files: Option<&[StorageFileRecordView]>,
    opcode: u32,
) -> bool {
    let (Some(guest), Some([saved])) = (guest, files) else {
        return false;
    };
    let Some(event) = &guest.event else {
        return false;
    };
    event.event_id == KlogEventId::StorageFileCompleted as u32
        && decode_storage_file_completed_payload_v1(&event.payload).is_some_and(|receipt| {
            receipt.opcode == opcode
                && receipt.name_digest == guest.name_digest
                && receipt.name_digest == saved.record.name_digest
                && receipt.payload_digest == saved.record.payload_digest
                && receipt.byte_len == saved.record.byte_len
                && receipt.save_receipt_digest == saved.save_receipt_digest
        })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn report_value(
    run_id: &str,
    arch: TargetArch,
    disk: &Path,
    phases: &[PhaseObservation],
    readback: &[OnImageReadback],
    verdict: &StoragePersistVerdict,
) -> Value {
    let phases: Vec<Value> = phases
        .iter()
        .map(|phase| {
            json!({
                "label": phase.label,
                "run_ok": phase.run_error.is_none(),
                "run_error": phase.run_error,
                "image_before_sha256": phase.image_before_sha256,
                "image_sha256": phase.image_sha256,
                "snapshot_error": phase.snapshot_error,
                "snapshot_present": phase.files.is_some(),
                "guest_capture": phase.guest.as_ref().map(|guest| json!({
                    "report": format!("{}/initial-export-capture.json", phase.label),
                    "event_id": guest.event.as_ref().map(|event| event.event_id),
                    "event_seq": guest.event.as_ref().map(|event| event.timestamp_delta),
                    "chunk_seq": guest.event.as_ref().map(|event| event.chunk_seq),
                    "boot_identity": guest.boot_identity,
                    "action_id": guest.action_id,
                    "source_generation": guest.source_generation,
                    "artifact_snapshot_digest": guest.artifact_snapshot_digest,
                    "write_stop": guest.write_stop.as_ref().map(|witness| witness.report()),
                    "rejection": guest.rejection().map(|receipt| json!({
                        "reason": format!("{:?}", receipt.reason),
                        "code": receipt.reason as u32,
                        "request_seq": receipt.request_seq,
                        "channel_generation": receipt.channel_generation,
                        "attach_receipt_digest": hex(&receipt.attach_receipt_digest),
                        "name_digest": hex(&receipt.name_digest),
                        "payload_digest": hex(&receipt.payload_digest),
                    })),
                })),
                "file_records": phase.files.as_ref().map(|files| files.iter().map(|view| {
                    let record = &view.record;
                    json!({
                        "namespace_id": record.namespace_id,
                        "revision": record.revision,
                        "data_lba": record.data_lba,
                        "byte_len": record.byte_len,
                        "name_digest": hex(&record.name_digest),
                        "payload_digest": hex(&record.payload_digest),
                        "save_receipt_digest_from_disk": hex(&view.save_receipt_digest),
                    })
                }).collect::<Vec<_>>()),
            })
        })
        .collect();
    json!({
        "schema": STORAGE_PERSIST_REPORT_SCHEMA,
        "run_id": run_id,
        "arch": arch.kernel_target(),
        "git_commit": git_head(),
        "disk_image": {
            "path": disk.display().to_string(),
            "bytes": STORAGE_PERSIST_DISK_BYTES,
            "run_owned": true,
        },
        "phases": phases,
        "on_image_readback": readback.iter().map(|entry| json!({
            "name_digest": entry.name_digest,
            "byte_len": entry.byte_len,
            "payload_digest_matches": entry.payload_digest_matches,
            "role": "diagnostic_fallback",
        })).collect::<Vec<_>>(),
        "verdict": {
            "status": verdict.status,
            "blocking_reason": verdict.blocking_reason,
            "upstream_blockers": verdict.upstream_blockers,
        },
        "serial_logs": "diagnostic_fallback",
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    })
}

fn git_head() -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::storage::file_record::{
        FILE_DATA_START_LBA, STORAGE_FILE_RECORD_VERSION_V1, StorageFileRecordV1,
    };

    #[tokio::test]
    async fn storage_capture_requires_prebuilt_image_before_creating_artifacts() {
        let parent = tempfile::tempdir().unwrap();
        let artifact_dir = parent.path().join("run");
        let error = run_storage_persist(StoragePersistArgs {
            arch: TargetArch::Aarch64,
            qemu_binary: None,
            release: false,
            no_build: false,
            scenario: StoragePersistScenario::Readback,
            artifact_dir: artifact_dir.clone(),
            timeout_secs: 100,
        })
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("STORAGE_CAPTURE_REQUIRES_PREBUILT_IMAGE:")
        );
        assert!(!artifact_dir.exists());
    }

    fn phase(label: &'static str, files: Option<Vec<StorageFileRecordView>>) -> PhaseObservation {
        PhaseObservation {
            label,
            run_error: None,
            image_before_sha256: Some("sha256:00".to_string()),
            image_sha256: "sha256:00".to_string(),
            snapshot_error: None,
            files,
            guest: None,
        }
    }

    fn record(content: &[u8]) -> StorageFileRecordView {
        let record = StorageFileRecordV1 {
            version: STORAGE_FILE_RECORD_VERSION_V1,
            namespace_id: 0,
            data_lba: FILE_DATA_START_LBA,
            block_count: content.len().div_ceil(FILE_BLOCK_BYTES) as u32,
            byte_len: content.len() as u32,
            revision: 1,
            name_digest: [1; 32],
            payload_digest: file_payload_digest(content),
        };
        StorageFileRecordView {
            record,
            save_receipt_digest: record.save_receipt_digest(&[2; 32]),
        }
    }

    #[test]
    fn verdict_never_passes_without_structured_guest_evidence() {
        let empty = [
            phase("created", None),
            phase("boot1", None),
            phase("boot2", None),
        ];
        assert_eq!(
            evaluate(&empty, &[]).blocking_reason,
            "storage_snapshot_absent"
        );
        let no_file = [
            phase("created", None),
            phase("boot1", Some(vec![])),
            phase("boot2", Some(vec![])),
        ];
        assert_eq!(evaluate(&no_file, &[]).blocking_reason, "no_committed_file");
        let saved = [
            phase("created", None),
            phase("boot1", Some(vec![record(b"x")])),
            phase("boot2", Some(vec![record(b"x")])),
        ];
        let good = [OnImageReadback {
            name_digest: "01".into(),
            payload_digest_matches: true,
            byte_len: 1,
        }];
        let verdict = evaluate(&saved, &good);
        assert_eq!(verdict.status, "blocked");
        assert_eq!(
            verdict.blocking_reason,
            "guest_save_readback_evidence_absent"
        );
    }

    #[test]
    fn current_target_must_match_each_storage_boot_and_its_loaded_kernel() {
        let source = format!("sha256:{}", "1".repeat(64));
        let snapshot = format!("sha256:{}", "2".repeat(64));
        let kernel = "3".repeat(64);
        let image = InitialExportTargetImage {
            source_generation: &source,
            artifact_snapshot_digest: &snapshot,
            kernel_sha256: &kernel,
        };
        let expected = json!({"source_generation":source,"artifact_snapshot_digest":snapshot,"kernel_sha256":kernel});
        let binding = json!({"kernel_sha256":kernel});
        verify_loaded_storage_image(&image, &expected, &binding).unwrap();
        assert!(
            verify_loaded_storage_image(&image, &expected, &json!({"kernel_sha256":"foreign"}))
                .is_err()
        );
        assert!(verify_loaded_storage_image(&image, &expected, &Value::Null).is_err());
    }

    fn completion(record: &StorageFileRecordView, save: bool) -> PhaseGuest {
        use abi::klog2::{ActorId, EventClass, KLOG2_EVENT_HEADER_VERSION_V2};
        use abi::storage_channel::{
            STORAGE_CHANNEL_OP_FILE_LOAD_V1, STORAGE_CHANNEL_OP_FILE_SAVE_V1,
        };
        let opcode = if save {
            STORAGE_CHANNEL_OP_FILE_SAVE_V1
        } else {
            STORAGE_CHANNEL_OP_FILE_LOAD_V1
        };
        let mut payload = vec![0; 152];
        payload[..8].copy_from_slice(&1u64.to_le_bytes());
        payload[8..16].copy_from_slice(&1u64.to_le_bytes());
        payload[16..20].copy_from_slice(&opcode.to_le_bytes());
        payload[20..24].copy_from_slice(&record.record.byte_len.to_le_bytes());
        payload[24..56].fill(1);
        payload[56..88].copy_from_slice(&record.record.name_digest);
        payload[88..120].copy_from_slice(&record.record.payload_digest);
        if save {
            payload[120..].copy_from_slice(&record.save_receipt_digest);
        }
        PhaseGuest {
            event: Some(RuntimeEvent {
                offset: 64,
                producer_id: ActorId::DisplayOS as u32,
                chunk_seq: 1,
                event_id: KlogEventId::StorageFileCompleted as u32,
                actor_id: ActorId::DisplayOS as u32,
                entity_id: 0,
                header_version: KLOG2_EVENT_HEADER_VERSION_V2,
                correlation_id: 1,
                correlation_id_hi: 0,
                correlation_id_lo: 1,
                timestamp_delta: 1,
                monotonic_counter_delta: 1,
                event_class: EventClass::Proof as u8,
                aux: 1,
                payload_len: payload.len() as u16,
                payload_version: 1,
                payload,
            }),
            write_stop: None,
            name_digest: record.record.name_digest,
            boot_identity: if save { "boot1" } else { "boot2" }.into(),
            action_id: "action".into(),
            source_generation: "source".into(),
            artifact_snapshot_digest: "snapshot".into(),
        }
    }

    fn rejection(
        target: &StorageFileRecordView,
        save: bool,
        reason: StorageFileRejectionV1,
    ) -> PhaseGuest {
        use abi::storage_channel::{
            STORAGE_CHANNEL_OP_FILE_LOAD_V1, STORAGE_CHANNEL_OP_FILE_SAVE_V1,
        };
        let mut guest = completion(target, save);
        let receipt = KlogStorageFileRejectedV1 {
            request_seq: 1,
            channel_generation: 1,
            opcode: if save {
                STORAGE_CHANNEL_OP_FILE_SAVE_V1
            } else {
                STORAGE_CHANNEL_OP_FILE_LOAD_V1
            },
            reason,
            attach_receipt_digest: [2; 32],
            name_digest: target.record.name_digest,
            payload_digest: if save {
                target.record.payload_digest
            } else {
                [0; 32]
            },
        };
        let event = guest.event.as_mut().unwrap();
        event.event_id = KlogEventId::StorageFileRejected as u32;
        event.payload = receipt.encode().to_vec();
        event.payload_len = event.payload.len() as u16;
        guest
    }

    #[test]
    fn capacity_fixture_exhausts_the_data_lane_and_has_a_valid_payload_digest() {
        let dir = tempfile::tempdir().unwrap();
        let mut disk = create_run_owned_image(&dir.path().join("capacity.raw")).unwrap();
        seed_full_storage_file_lane(&mut disk.file).unwrap();
        let files = storage_file_records_from_disk_image(&disk.path).unwrap();
        assert!(full_lane_fixture(files.as_deref()));
        let readback = on_image_readback(&disk.path, files.as_deref()).unwrap();
        assert!(matches!(readback.as_slice(), [entry] if entry.payload_digest_matches));
    }

    #[test]
    fn capacity_requires_the_exact_guest_rejection_unchanged_disk_and_reboot() {
        let mut fixture = record(b"fixture");
        fixture.record.block_count = FILE_DATA_BLOCKS as u32;
        fixture.record.byte_len = (FILE_DATA_BLOCKS * SECTOR_BYTES) as u32;
        let mut target = record(b"test");
        target.record.name_digest = [9; 32];
        let files = Some(vec![fixture]);
        let mut phases = [
            phase("created", files.clone()),
            phase("boot1", files.clone()),
            phase("boot2", files),
        ];
        phases[1].guest = Some(rejection(
            &target,
            true,
            StorageFileRejectionV1::CapacityExhausted,
        ));
        phases[2].guest = Some(rejection(
            &target,
            false,
            StorageFileRejectionV1::FileNotFound,
        ));
        let readback = [OnImageReadback {
            name_digest: hex(&phases[0].files.as_ref().unwrap()[0].record.name_digest),
            byte_len: (FILE_DATA_BLOCKS * SECTOR_BYTES) as u32,
            payload_digest_matches: true,
        }];
        assert_eq!(evaluate_capacity(&phases, &readback).status, "pass");
        assert_eq!(
            evaluate_capacity(&phases[..2], &readback).blocking_reason,
            "boot_phase_missing"
        );
        let mut changed = phases.clone();
        changed[1].guest = Some(completion(&target, true));
        assert_eq!(
            evaluate_capacity(&changed, &readback).blocking_reason,
            "capacity_rejection_or_unchanged_image_missing"
        );
        let mut changed = phases.clone();
        changed[1].image_sha256 = "sha256:01".into();
        assert_eq!(
            evaluate_capacity(&changed, &readback).blocking_reason,
            "capacity_rejection_or_unchanged_image_missing"
        );
        let mut changed = phases.clone();
        changed[2].guest.as_mut().unwrap().boot_identity = "boot1".into();
        assert_eq!(
            evaluate_capacity(&changed, &readback).blocking_reason,
            "guest_reboot_binding_invalid"
        );
        let mut changed = phases;
        changed[2].guest = Some(rejection(
            &target,
            false,
            StorageFileRejectionV1::DeviceUnavailable,
        ));
        assert_eq!(
            evaluate_capacity(&changed, &readback).blocking_reason,
            "rejected_file_readback_observation_invalid"
        );
    }

    #[test]
    fn verified_reboot_requires_two_distinct_guest_runs_and_the_same_disk_receipt() {
        let file = record(b"x");
        let mut saved = [
            phase("created", None),
            phase("boot1", Some(vec![file.clone()])),
            phase("boot2", Some(vec![file.clone()])),
        ];
        saved[1].guest = Some(completion(&file, true));
        saved[2].guest = Some(completion(&file, false));
        let good = [OnImageReadback {
            name_digest: "01".into(),
            payload_digest_matches: true,
            byte_len: 1,
        }];
        assert_eq!(evaluate(&saved, &good).status, "pass");
        let bad = [OnImageReadback {
            name_digest: "01".into(),
            payload_digest_matches: false,
            byte_len: 1,
        }];
        assert_eq!(
            evaluate(&saved, &bad).blocking_reason,
            "on_image_readback_digest_mismatch"
        );
        let mut changed = saved.clone();
        changed[2].files.as_mut().unwrap()[0].record.revision += 1;
        assert_eq!(
            evaluate(&changed, &good).blocking_reason,
            "committed_file_record_changed_after_reboot"
        );
        let mut reused = saved.clone();
        reused[2].guest.as_mut().unwrap().boot_identity = "boot1".into();
        assert_eq!(
            evaluate(&reused, &good).blocking_reason,
            "guest_reboot_binding_invalid"
        );
        reused = saved.clone();
        reused[2].image_before_sha256 = Some("sha256:11".into());
        assert_eq!(
            evaluate(&reused, &good).blocking_reason,
            "guest_reboot_binding_invalid"
        );
        let mut wrong_payload = saved.clone();
        wrong_payload[2]
            .guest
            .as_mut()
            .unwrap()
            .event
            .as_mut()
            .unwrap()
            .payload[88] ^= 1;
        assert_eq!(
            evaluate(&wrong_payload, &good).blocking_reason,
            "guest_save_readback_receipt_mismatch"
        );
        let mut failed = saved.clone();
        failed[1].run_error = Some("qemu".into());
        assert_eq!(
            evaluate(&failed, &good).blocking_reason,
            "boot_phase_failed"
        );
    }

    #[test]
    fn regular_probe_allows_shell_history_alongside_the_retained_file() {
        let file = record(b"probe");
        let mut history = record(b"history");
        history.record.name_digest = shell_history_digest();
        let mut later_history = history.clone();
        later_history.record.revision += 1;
        let mut phases = [
            phase("created", None),
            phase("boot1", Some(vec![history, file.clone()])),
            phase("boot2", Some(vec![later_history, file.clone()])),
        ];
        phases[1].guest = Some(completion(&file, true));
        phases[2].guest = Some(completion(&file, false));
        let readback = [
            OnImageReadback {
                name_digest: hex(&shell_history_digest()),
                payload_digest_matches: true,
                byte_len: 7,
            },
            OnImageReadback {
                name_digest: hex(&file.record.name_digest),
                payload_digest_matches: true,
                byte_len: 5,
            },
        ];
        assert_eq!(evaluate(&phases, &readback).status, "pass");
        assert_eq!(
            evaluate(&phases, &readback[1..]).blocking_reason,
            "on_image_readback_digest_mismatch"
        );
        phases[2].files.as_mut().unwrap()[0].record.name_digest[0] ^= 1;
        assert_eq!(
            evaluate(&phases, &readback).blocking_reason,
            "committed_file_record_changed_after_reboot"
        );
        phases[1].files.as_mut().unwrap()[0].record.name_digest[0] ^= 1;
        assert_eq!(
            evaluate(&phases, &readback).blocking_reason,
            "guest_save_receipt_does_not_match_snapshot"
        );
    }

    #[test]
    fn only_independent_shell_history_is_excluded_from_the_regular_probe() {
        let file = record(b"probe");
        let mut history = record(b"history");
        history.record.name_digest = shell_history_digest();
        history.save_receipt_digest = history.record.save_receipt_digest(&[2; 32]);
        for save in [true, false] {
            let mut observed = phase(if save { "boot1" } else { "boot2" }, None);
            observed.guest = Some(completion(&file, save));
            observed.files = Some(vec![file.clone()]);
            assert_eq!(regular_probe_file(&observed, true), Some(&file));
            observed.files = Some(vec![file.clone(), history.clone()]);
            assert_eq!(regular_probe_file(&observed, false), Some(&file));
            assert!(regular_probe_file(&observed, true).is_none());
            observed.files = Some(vec![file.clone(), file.clone()]);
            assert!(regular_probe_file(&observed, false).is_none());
            observed.files = Some(vec![history.clone()]);
            assert!(regular_probe_file(&observed, false).is_none());
            observed.guest = Some(completion(&history, save));
            assert_eq!(regular_probe_file(&observed, false), Some(&history));
            let mut changed = history.clone();
            changed.record.revision += 1;
            observed.files.as_mut().unwrap().push(changed);
            assert!(regular_probe_file(&observed, false).is_none());
        }
    }

    #[test]
    fn interrupted_write_requires_a_stop_at_the_selected_point_and_reboot_rejection() {
        let target = record(b"partial");
        let mut stopped = completion(&target, true);
        stopped.event = None;
        stopped.write_stop = Some(StorageWriteStopWitness::fixture(StorageWriteStop::MidWrite));
        let mut phases = [
            phase("created", None),
            phase("boot1", None),
            phase("boot2", None),
        ];
        phases[1].guest = Some(stopped);
        phases[1].image_sha256 = "sha256:partial".into();
        phases[2].image_before_sha256 = Some("sha256:partial".into());
        phases[2].image_sha256 = "sha256:partial".into();
        phases[2].guest = Some(rejection(
            &target,
            false,
            StorageFileRejectionV1::FileNotFound,
        ));

        let verdict = |phases: &[PhaseObservation]| {
            evaluate_interruption(phases, StorageWriteStop::MidWrite, "sha256:partial")
        };
        assert_eq!(verdict(&phases).status, "pass");
        assert_eq!(
            evaluate_interruption(&phases, StorageWriteStop::BeforeFlush, "sha256:partial")
                .blocking_reason,
            "storage_write_stop_or_disk_effect_invalid"
        );
        let mut bad = phases.clone();
        bad[1].image_sha256 = "sha256:00".into();
        assert_eq!(
            verdict(&bad).blocking_reason,
            "storage_write_stop_or_disk_effect_invalid"
        );
        let mut bad = phases.clone();
        bad[1].guest = Some(completion(&target, true));
        assert_eq!(
            verdict(&bad).blocking_reason,
            "storage_write_stop_or_disk_effect_invalid"
        );
        let mut bad = phases.clone();
        bad[2].guest = Some(completion(&target, false));
        assert_eq!(
            verdict(&bad).blocking_reason,
            "rejected_file_readable_after_reboot"
        );
        phases[2].image_sha256 = "sha256:changed".into();
        assert_eq!(
            verdict(&phases).blocking_reason,
            "interrupted_file_image_changed_after_reboot"
        );
    }

    #[test]
    fn interrupted_overwrite_requires_the_confirmed_version_on_a_third_boot() {
        let file = record(b"old");
        let mut phases = overwrite_phases(&file, &file);
        let mut stopped = completion(&file, true);
        stopped.event = None;
        stopped.boot_identity = "boot2".into();
        let after = "sha256:after-overwrite-stop";
        phases[2].image_sha256 = after.into();
        phases[3].image_before_sha256 = Some(after.into());
        phases[3].image_sha256 = after.into();
        for point in [
            StorageWriteStop::OverwriteBeforeFlush,
            StorageWriteStop::OverwriteMidWrite,
        ] {
            stopped.write_stop = Some(StorageWriteStopWitness::fixture(point));
            phases[2].guest = Some(stopped.clone());
            let interruption = (point, after.to_owned());
            let verify = |phases: &[PhaseObservation]| {
                evaluate_overwrite(phases, &matched_on_image(&file), Some(&interruption))
            };
            assert_eq!(verify(&phases).status, "pass");

            let mut changed = phases.clone();
            changed[2].files.as_mut().unwrap()[0].record.revision = 2;
            assert_eq!(
                verify(&changed).blocking_reason,
                "overwrite_stop_or_commit_invalid"
            );

            let mut changed = phases.clone();
            changed[3].guest.as_mut().unwrap().boot_identity = "boot1".into();
            assert_eq!(
                verify(&changed).blocking_reason,
                "guest_reboot_binding_invalid"
            );

            let mut changed = phases.clone();
            changed[3].image_before_sha256 = Some("sha256:other-disk".into());
            assert_eq!(
                verify(&changed).blocking_reason,
                "guest_reboot_binding_invalid"
            );

            let mut changed = phases.clone();
            changed[3].guest.as_mut().unwrap().source_generation = "foreign".into();
            assert_eq!(
                verify(&changed).blocking_reason,
                "guest_reboot_binding_invalid"
            );

            let mut changed = phases.clone();
            let mut wrong = completion(&record(b"new"), false);
            wrong.boot_identity = "boot3".into();
            changed[3].guest = Some(wrong);
            assert_eq!(
                verify(&changed).blocking_reason,
                "guest_save_readback_receipt_mismatch"
            );
        }
    }

    #[test]
    fn completed_overwrite_binds_readback_to_the_replacement_receipt() {
        let file = record(b"old");
        let mut replacement = record(b"new");
        replacement.record.revision = 2;
        replacement.record.data_lba += 1;
        replacement.save_receipt_digest = replacement.record.save_receipt_digest(&[3; 32]);
        let mut phases = overwrite_phases(&file, &replacement);
        assert_eq!(
            evaluate_overwrite(&phases, &matched_on_image(&replacement), None).status,
            "pass"
        );

        phases[2]
            .guest
            .as_mut()
            .unwrap()
            .event
            .as_mut()
            .unwrap()
            .payload[120] ^= 1;
        assert_eq!(
            evaluate_overwrite(&phases, &matched_on_image(&replacement), None).blocking_reason,
            "overwrite_stop_or_commit_invalid"
        );
    }

    fn overwrite_phases(
        original: &StorageFileRecordView,
        selected: &StorageFileRecordView,
    ) -> [PhaseObservation; 4] {
        let created = phase("created", None);
        let mut save = phase("boot1", Some(vec![original.clone()]));
        save.image_sha256 = "sha256:original".into();
        save.guest = Some(completion(original, true));

        let mut overwrite = phase("boot2", Some(vec![selected.clone()]));
        overwrite.image_before_sha256 = Some(save.image_sha256.clone());
        overwrite.image_sha256 = "sha256:overwrite".into();
        let mut overwrite_guest = completion(selected, true);
        overwrite_guest.boot_identity = "boot2".into();
        overwrite.guest = Some(overwrite_guest);

        let mut read = phase("boot3", Some(vec![selected.clone()]));
        read.image_before_sha256 = Some(overwrite.image_sha256.clone());
        read.image_sha256 = overwrite.image_sha256.clone();
        let mut read_guest = completion(selected, false);
        read_guest.boot_identity = "boot3".into();
        read.guest = Some(read_guest);
        [created, save, overwrite, read]
    }

    fn matched_on_image(file: &StorageFileRecordView) -> [OnImageReadback; 1] {
        [OnImageReadback {
            name_digest: hex(&file.record.name_digest),
            payload_digest_matches: true,
            byte_len: file.record.byte_len,
        }]
    }

    #[test]
    fn run_owned_image_is_created_fresh_and_never_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STORAGE_PERSIST_DISK_FILE);
        let disk = create_run_owned_image(&path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            STORAGE_PERSIST_DISK_BYTES
        );
        assert!(create_run_owned_image(&path).is_err());
        disk.verify_path().unwrap();

        // A different inode must be refused even with the same image digest.
        let original = dir.path().join("original.img");
        fs::rename(&path, &original).unwrap();
        fs::copy(&original, &path).unwrap();
        assert_eq!(sha256_file(&original).unwrap(), sha256_file(&path).unwrap());
        #[cfg(unix)]
        assert_eq!(
            disk.verify_path().unwrap_err().to_string(),
            "STORAGE_CAPTURE_DISK_IDENTITY_INVALID"
        );
    }

    #[test]
    fn on_image_readback_recomputes_the_storageos_payload_digest() {
        let dir =
            std::env::temp_dir().join(format!("kagiroi-storage-readback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let disk = dir.join(STORAGE_PERSIST_DISK_FILE);
        create_run_owned_image(&disk).unwrap();
        let content = b"persisted text";
        let rec = record(content);
        {
            use std::io::Write;
            let mut file = fs::OpenOptions::new().write(true).open(&disk).unwrap();
            file.seek(SeekFrom::Start(rec.record.data_lba * SECTOR_BYTES))
                .unwrap();
            file.write_all(content).unwrap();
        }
        let readback = on_image_readback(&disk, Some(&[rec.clone()])).unwrap();
        assert!(readback[0].payload_digest_matches);
        let mut wrong = rec;
        wrong.record.payload_digest[0] ^= 1;
        let readback = on_image_readback(&disk, Some(&[wrong])).unwrap();
        assert!(!readback[0].payload_digest_matches);
        fs::remove_dir_all(&dir).unwrap();
    }
}
