//! Protocol checks for the exact initial-export reader. These copied records
//! carry no RAM authority. The retained reader owns all live memory operations.

#[cfg(test)]
use abi::klog2::{
    ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED, ArtifactChunkFrameV1, KLOG2_DEFAULT_CHUNK_SIZE,
};
use abi::klog2::{
    ActorId, ArtifactAckV1, ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1, KlogEventId,
};
use abi::proof::Digest256;
use anyhow::{Context, Result, bail};
#[cfg(test)]
use libos_common::artifact_stream::{ArtifactStreamRecordKind, ArtifactStreamRecordV1};
#[cfg(test)]
use libos_common::trace::klog2::artifact_chunk_payload_digest;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

pub(crate) use kagiroi_artifact_stream_host::initial_export_stream::{
    INITIAL_EXPORT_DIAGNOSTIC_WINDOW_END, InitialExportDiagnosticWindowV1,
    InitialExportOperationWindow, InitialExportPreparedRecordV1,
    InitialExportPresentableSurfaceWindowV1, InitialExportStreamCollectorV1,
    check_capture_deadline, initial_export_presentable_surface_expected_operation_for,
    initial_export_shell_command_hash, wait_capture_tick,
};
#[cfg(unix)]
mod dawn_ready_window;
#[cfg(unix)]
pub(crate) use dawn_ready_window::dawn_boot_timing_window;
#[cfg(unix)]
mod gpu_window;
mod hello_window;
mod mmio_window;
#[cfg(unix)]
pub(crate) use gpu_window::initial_export_gpu_expected_operation;
pub(crate) use hello_window::{
    HomePersistObservation, HomeRecordSeen, InitialExportHelloMode, archive_exec_observation,
    initial_export_hello_expected_operation,
};
pub(crate) use mmio_window::initial_export_mmio_expected_operation;
pub(super) trait NativePersist {
    fn persist(
        &self,
        prepared: &InitialExportPreparedRecordV1,
        payload: Option<&[u8]>,
        artifact_dir: &Path,
        export_identity: Digest256,
    ) -> Result<Option<ArtifactAckV1>>;
}
impl NativePersist for InitialExportStreamCollectorV1 {
    fn persist(
        &self,
        prepared: &InitialExportPreparedRecordV1,
        payload: Option<&[u8]>,
        artifact_dir: &Path,
        export_identity: Digest256,
    ) -> Result<Option<ArtifactAckV1>> {
        self.persist_with(
            prepared,
            payload,
            artifact_dir,
            export_identity,
            &RECORD_SINK,
        )
    }
}
/// A stream record's three files are one durability batch; the ACK follows it.
const RECORD_SINK: kagiroi_artifact_stream_host::rooted_io::RootedEvidenceSink =
    kagiroi_artifact_stream_host::rooted_io::RootedEvidenceSink::new(
        "initial-export-durable-record",
    );
fn persist_immutable(root: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    kagiroi_artifact_stream_host::rooted_io::RootedDir::open(root)?.persist_immutable_bytes(
        path,
        bytes,
        "initial-export-durable-record",
    )?;
    Ok(())
}

/// Bounded two-chunk local diagnostic. Its owner joins this synchronous worker
/// before releasing the retained RAM snapshot and performing backend cleanup.
#[cfg(unix)]
pub(crate) fn capture_initial_export_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
) -> Result<serde_json::Value> {
    capture_initial_export_diagnostic_window(artifact_dir, stop, timeout, runtime.as_ref(), custody)
}

/// The same bounded two-chunk window for any runtime owner that supplies the
/// shared execution adapter (the exact serial runner or the persistent target).
/// The owner keeps process lifetime, RAM custody and cleanup.
#[cfg(unix)]
pub(crate) fn capture_initial_export_diagnostic_window<
    R: kagiroi_artifact_stream_host::InitialExportRuntime,
>(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: &R,
    custody: super::reader::InitialExportRamReaderCustodyV1,
) -> Result<serde_json::Value> {
    capture_initial_export_window_with_publication(
        artifact_dir,
        stop,
        timeout,
        runtime,
        custody,
        &mut serde_json::Value::Null,
    )
}

/// Preserve the reader's last publication state only when that wait fails.
/// A later failure (such as an unacknowledged chunk) is a different stage.
#[cfg(unix)]
fn wait_for_publication(
    mut observe: impl FnMut() -> Result<super::reader::InitialExportAuthorityObservationV1>,
    deadline: std::time::Instant,
    stop: &std::sync::atomic::AtomicBool,
    publication_failure: &mut serde_json::Value,
) -> Result<()> {
    use super::reader::InitialExportAuthorityObservationV1 as Observation;
    loop {
        let observation = observe()?;
        if matches!(observation, Observation::Observed(_)) {
            return Ok(());
        }
        wait_capture_tick(deadline, stop, "export_publication").inspect_err(|_| {
            *publication_failure = observation.diagnostic()["state"].clone();
        })?;
    }
}

#[cfg(unix)]
pub(crate) fn capture_initial_export_window_with_publication<
    R: kagiroi_artifact_stream_host::InitialExportRuntime,
>(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: &R,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    publication_failure: &mut serde_json::Value,
) -> Result<serde_json::Value> {
    use kagiroi_artifact_stream_host::InitialExportExecution as _;
    use std::time::Instant;

    let startup_deadline = Instant::now()
        .checked_add(timeout)
        .context("INITIAL_EXPORT_STARTUP_DEADLINE_OVERFLOW")?;
    let started = runtime
        .wait_started(startup_deadline, &stop)
        .map_err(|error| anyhow::anyhow!("INITIAL_EXPORT_EXECUTION_NOT_STARTED: {error}"))?;
    let deadline = started
        .execution_epoch()
        .checked_add(timeout)
        .context("INITIAL_EXPORT_EXECUTION_DEADLINE_OVERFLOW")?;
    let mut reader = custody
        .bind(started)?
        .context("INITIAL_EXPORT_KERNEL_CONTRACT_MISSING")?;
    wait_for_publication(|| reader.observe(), deadline, &stop, publication_failure)?;
    let mut capture = reader.into_capture()?;
    let export_identity = capture.export().export_identity_digest;
    let mut collector = InitialExportStreamCollectorV1::new();
    let mut window = InitialExportDiagnosticWindowV1::new();
    let result: Result<serde_json::Value> = (|| {
        loop {
            check_capture_deadline(deadline, &stop, "record")?;
            let Some((record, next)) = capture.peek_record()? else {
                wait_capture_tick(deadline, &stop, "record")?;
                continue;
            };
            // Acquire record first. The producer publishes the corresponding KACP
            // slots before releasing a frame, so this later status read is causal.
            let Some(status) = capture.status()? else {
                wait_capture_tick(deadline, &stop, "status")?;
                continue;
            };
            let prepared = collector.prepare(&record, &status)?;
            if let InitialExportPreparedRecordV1::Descriptor(descriptor) = &prepared {
                if descriptor.chunk_seq_start != 0 {
                    bail!("INITIAL_EXPORT_DIAGNOSTIC_WINDOW_START_INVALID");
                }
            }
            let payload = match &prepared {
                InitialExportPreparedRecordV1::Descriptor(_) => None,
                InitialExportPreparedRecordV1::Chunk { frame, slot_index } => {
                    Some(capture.frozen_payload(*slot_index, frame.total_len)?)
                }
            };
            let ack = collector.persist(
                &prepared,
                payload.as_deref(),
                &artifact_dir,
                export_identity,
            )?;
            check_capture_deadline(deadline, &stop, "durable_record")?;
            let published = capture.commit_record(&record, next, ack.as_ref())?;
            collector.consumed(prepared);
            let Some((ack, published)) = ack.zip(published) else {
                continue;
            };
            loop {
                check_capture_deadline(deadline, &stop, "guest_ack_consumption")?;
                if capture.ack_consumed(published)? {
                    if let Some(final_status) = capture.status()? {
                        if final_status.dynamic_body.last_host_commit_seq > ack.host_commit_seq {
                            bail!("INITIAL_EXPORT_UNEXPECTED_HOST_COMMIT");
                        }
                        // The presentable-surface consumer may clear accepted_ack_progress at
                        // any tick. The accepted commit and ACK cursor are sticky.
                        if final_status.dynamic_body.last_host_commit_seq == ack.host_commit_seq
                            && final_status.dynamic_body.last_host_commit_seq
                                > status.dynamic_body.last_host_commit_seq
                        {
                            let complete = window.observe_consumed_ack(
                                &ack,
                                record.record_seq,
                                next,
                                published,
                                &final_status,
                            )?;
                            if complete {
                                if collector.host_commit_seq()
                                    != INITIAL_EXPORT_DIAGNOSTIC_WINDOW_END
                                {
                                    bail!("INITIAL_EXPORT_DIAGNOSTIC_WINDOW_COMMIT_COUNT_INVALID");
                                }
                                let report = json!({
                                    "schema": "kagiroi.initial_export.chunk_roundtrip.v2",
                                    "role": "diagnostic_fallback", "acceptance_eligible": false,
                                    "release_proof": false, "direct_merge": false,
                                    "binding": capture.diagnostic_binding(),
                                    "expected_chunk_seq_start": 0,
                                    "expected_chunk_seq_end_exclusive": INITIAL_EXPORT_DIAGNOSTIC_WINDOW_END,
                                    "chunks": window.chunks(),
                                    "durable_chunk_count": collector.host_commit_seq(),
                                    "window": "first_two_chunks_only",
                                });
                                let path = artifact_dir
                                    .join("klog2/initial-export")
                                    .join(hex::encode(export_identity.0))
                                    .join("chunk-roundtrip.json");
                                persist_immutable(
                                    &artifact_dir,
                                    &path,
                                    &serde_json::to_vec(&report)?,
                                )?;
                                return Ok(report);
                            }
                            break;
                        }
                    }
                }
                wait_capture_tick(deadline, &stop, "guest_ack_consumption")?;
            }
        }
    })();
    if let Err(error) = &result {
        let report = json!({
            "schema": "kagiroi.initial_export.capture_failure.v1",
            "role": "diagnostic_fallback", "acceptance_eligible": false,
            "release_proof": false, "direct_merge": false,
            "error": error.to_string(),
            "last_observed": capture.diagnostic_progress(),
        });
        persist_immutable(
            &artifact_dir,
            &artifact_dir.join("initial-export-capture-failure.json"),
            &serde_json::to_vec(&report)?,
        )?;
    }
    result
}

/// Wait for the first acknowledged framebuffer present after initial ShellReady.
#[cfg(unix)]
pub(crate) fn capture_initial_export_dawn_ready_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    motion_ready: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    display: libos_common::display_size::DisplaySize,
) -> Result<serde_json::Value> {
    anyhow::ensure!(
        timeout == std::time::Duration::from_secs(175),
        "DAWN_READY_CAPTURE_BUDGET_INVALID"
    );
    capture_initial_export_operation_once(
        artifact_dir,
        stop,
        timeout,
        runtime,
        custody,
        dawn_ready_window::DawnReadyWindow::measuring(motion_ready, display),
    )
}

/// Exact same-run presentable-surface diagnostic. The fixed shell command is sent only after
/// a durable DisplayOS KLog2 ShellReady chunk has been ACKed by the guest.
#[cfg(unix)]
pub(crate) fn capture_initial_export_presentable_surface_probe_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    probe: kagiroi_artifact_stream_host::initial_export_stream::InitialExportPresentableSurfaceProbeV1,
) -> Result<serde_json::Value> {
    capture_initial_export_operation_once(
        artifact_dir,
        stop,
        timeout,
        runtime,
        custody,
        InitialExportPresentableSurfaceWindowV1::for_probe(probe),
    )
}

#[cfg(unix)]
pub(crate) fn capture_initial_export_hello_probe_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    image_digest: Digest256,
    mode: InitialExportHelloMode,
) -> Result<serde_json::Value> {
    let mut window = hello_window::HelloWindow::new(image_digest, mode)?;
    window.output_dir = Some(artifact_dir.clone());
    capture_initial_export_operation_once(artifact_dir, stop, timeout, runtime, custody, window)
}

#[cfg(unix)]
fn capture_initial_export_operation_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    window: impl InitialExportOperationWindow,
) -> Result<serde_json::Value> {
    kagiroi_artifact_stream_host::initial_export_stream::capture_initial_export_operation_with_sink_once(
        artifact_dir,
        stop,
        timeout,
        runtime.as_ref(),
        custody,
        window,
        RECORD_SINK,
    )
}

#[cfg(unix)]
pub(crate) fn capture_initial_export_storage_file_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    probe: &crate::storage::persist_window::StorageFileProbe,
    finish_on_dispatch: bool,
) -> Result<(
    serde_json::Value,
    Option<kagiroi_proof::runtime_chunk::RuntimeEvent>,
)> {
    let mut window =
        crate::storage::persist_window::StorageFileWindow::new(probe, finish_on_dispatch);
    let report = capture_initial_export_operation_once(
        artifact_dir,
        stop,
        timeout,
        runtime,
        custody,
        &mut window,
    )?;
    Ok((report, window.finish()?))
}

/// Fixed shell keyboard program. Keys come only from the run loop's exact QMP
/// port, released by the verifier after each confirming ACK.
#[cfg(unix)]
pub(crate) fn capture_initial_export_keyboard_probe_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    port: std::sync::Arc<crate::qemu::run::fixed_key_input::FixedKeyInputPortV1>,
    root_graphics: bool,
) -> Result<serde_json::Value> {
    if root_graphics {
        return capture_initial_export_operation_once(
            artifact_dir,
            stop,
            timeout,
            runtime,
            custody,
            kagiroi_artifact_stream_host::shell_keyboard_input::RootGraphicsWindow::default(),
        );
    }
    let runtime = crate::qemu::run::fixed_key_input::KeyboardInputRuntimeV1 { runtime, port };
    kagiroi_artifact_stream_host::initial_export_stream::capture_initial_export_operation_with_sink_once(
        artifact_dir,
        stop,
        timeout,
        &runtime,
        custody,
        kagiroi_artifact_stream_host::shell_keyboard_input::ShellKeyboardInputWindowV1::new(),
        RECORD_SINK,
    )
}

#[cfg(unix)]
pub(crate) fn capture_initial_export_mmio_probe_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    image: Digest256,
) -> Result<serde_json::Value> {
    capture_initial_export_operation_once(
        artifact_dir,
        stop,
        timeout,
        runtime,
        custody,
        mmio_window::MmioWindow::new(image)?,
    )
}

#[cfg(unix)]
pub(crate) fn capture_initial_export_gpu_probe_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    gpu: std::sync::Arc<crate::qemu::run::gpu_probe_dispatch::GpuProbeRun>,
) -> Result<serde_json::Value> {
    let image = gpu.image_digest();
    let mode = gpu.mode();
    let runtime = crate::qemu::run::gpu_probe_dispatch::GpuProbeRuntime::new(runtime, gpu, timeout);
    kagiroi_artifact_stream_host::initial_export_stream::capture_initial_export_operation_with_sink_once(
        artifact_dir,
        stop,
        timeout,
        &runtime,
        custody,
        gpu_window::GpuWindow::new(image, mode)?,
        RECORD_SINK,
    )
}

#[cfg(unix)]
pub(crate) fn capture_initial_export_hello_hotload_once(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: std::sync::Arc<crate::qemu::run::ExactPrimarySerialRuntimeV1>,
    custody: super::reader::InitialExportRamReaderCustodyV1,
    inputs: kagiroi_artifact_stream_host::hello_hotload::Inputs,
) -> Result<serde_json::Value> {
    capture_initial_export_operation_once(
        artifact_dir,
        stop,
        timeout,
        runtime,
        custody,
        kagiroi_artifact_stream_host::hello_hotload::Window::new(inputs)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::klog2::{
        ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1, ArtifactStreamControlPageDynamicV1,
        ArtifactStreamControlPageHeaderV1, ArtifactStreamControlPageSlotV1,
        ArtifactStreamControlPageStaticV1, KLOG2_ARTIFACT_STREAM_RING_MAGIC,
        KLOG2_ARTIFACT_STREAM_RING_VERSION_V1, KlogProducerKind,
    };
    use abi::proof::TraceId128;
    use libos_common::artifact_stream::artifact_stream_descriptor_digest;
    use libos_common::trace::klog2::KlogPod;
    use libos_common::xchan2::XChan2LaneId;

    #[cfg(unix)]
    #[test]
    fn initial_export_timeout_keeps_last_observation_without_changing_error() {
        use super::super::reader::InitialExportAuthorityObservationV1 as Observation;
        let stop = std::sync::atomic::AtomicBool::new(false);
        for (observation, expected) in [
            (Observation::Unpublished, "unpublished"),
            (Observation::ClosedOrChanging, "closed_or_changing"),
        ] {
            let mut state = serde_json::Value::Null;
            let mut once = Some(observation);
            let error = wait_for_publication(
                || Ok(once.take().expect("only one observation")),
                std::time::Instant::now(),
                &stop,
                &mut state,
            )
            .unwrap_err();
            assert_eq!(state, expected);
            assert_eq!(
                error.to_string(),
                "INITIAL_EXPORT_CAPTURE_INCOMPLETE: export_publication"
            );
        }
    }

    fn fixture() -> (
        ArtifactStreamDescriptorV1,
        ArtifactStreamControlPageV1,
        ArtifactChunkFrameV1,
    ) {
        let mut descriptor = ArtifactStreamDescriptorV1 {
            schema_version: 1,
            flags: ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
            stream_id: TraceId128::from_bytes([3; 16]),
            producer_id: 2,
            producer_kind: KlogProducerKind::DisplayOS as u16,
            chunk_size: KLOG2_DEFAULT_CHUNK_SIZE,
            ring_base_res_id: 0x8000_1000,
            ring_len: 8 * KLOG2_DEFAULT_CHUNK_SIZE,
            doorbell_res_id: 0xd000_1000,
            ack_doorbell_res_id: 0xd000_1001,
            chunk_seq_start: 4,
            max_inflight_chunks: 8,
            max_fragment_bytes: 4096,
            xchan2_lane: XChan2LaneId::ArtifactStream.as_raw(),
            xchan2_ring_magic: KLOG2_ARTIFACT_STREAM_RING_MAGIC,
            xchan2_ring_version: KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
            ..Default::default()
        };
        descriptor.descriptor_digest =
            Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
        let frame = ArtifactChunkFrameV1 {
            stream_id: descriptor.stream_id,
            producer_id: descriptor.producer_id,
            chunk_seq: 4,
            len: 4,
            total_len: 4,
            payload_digest: Digest256::from_bytes(artifact_chunk_payload_digest(b"data")),
            ..Default::default()
        };
        let mut page = ArtifactStreamControlPageV1 {
            header: ArtifactStreamControlPageHeaderV1::default(),
            static_body: ArtifactStreamControlPageStaticV1 {
                producer_id: descriptor.producer_id,
                stream_id: descriptor.stream_id,
                chunk_seq_start: descriptor.chunk_seq_start,
                descriptor_digest: descriptor.descriptor_digest,
                ..Default::default()
            },
            dynamic_body: ArtifactStreamControlPageDynamicV1::default(),
            slots: [ArtifactStreamControlPageSlotV1::ZERO; 8],
            reserved: [0; 3008],
        };
        page.slots[7] = ArtifactStreamControlPageSlotV1 {
            flags: ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED,
            chunk_seq: 4,
            committed_offset: 4,
            payload_digest: frame.payload_digest,
            ..Default::default()
        };
        (descriptor, page, frame)
    }

    fn record<T: KlogPod>(
        kind: ArtifactStreamRecordKind,
        seq: u64,
        value: &T,
    ) -> ArtifactStreamRecordV1 {
        let mut record = ArtifactStreamRecordV1 {
            kind,
            record_seq: seq,
            payload_len: T::BYTE_LEN as u32,
            ..Default::default()
        };
        value.encode_le(&mut record.payload[..T::BYTE_LEN]);
        record
    }

    #[test]
    fn initial_export_ack_requires_durable_exact_payload_and_preserves_conflicting_artifact() {
        let (descriptor, page, frame) = fixture();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let result = (|| -> Result<()> {
            let identity = Digest256::from_bytes([5; 32]);
            let mut collector = InitialExportStreamCollectorV1::new();
            let prepared = collector.prepare(
                &record(ArtifactStreamRecordKind::Descriptor, 1, &descriptor),
                &page,
            )?;
            assert!(
                collector
                    .persist(&prepared, None, &root, identity)?
                    .is_none()
            );
            collector.consumed(prepared);
            let prepared = collector.prepare(
                &record(ArtifactStreamRecordKind::ChunkFrame, 2, &frame),
                &page,
            )?;
            assert!(
                collector
                    .persist(&prepared, Some(b"fake"), &root, identity)
                    .is_err()
            );
            assert!(
                collector
                    .persist(&prepared, Some(b"data"), &root.join("missing"), identity)
                    .is_err()
            );
            let ack = collector
                .persist(&prepared, Some(b"data"), &root, identity)?
                .unwrap();
            assert_eq!(ack.payload_digest, frame.payload_digest);
            assert_eq!(ack.host_commit_seq, 1);
            assert_eq!(collector.host_commit_seq(), 0);
            let record_path = root
                .join("klog2/initial-export")
                .join(hex::encode(identity.0))
                .join("record-00000000000000000002.bin");
            // Simulated conflicting prior publication is never replaced or ACKed.
            std::fs::write(&record_path, b"conflict")?;
            assert!(
                collector
                    .persist(&prepared, Some(b"data"), &root, identity)
                    .is_err()
            );
            assert_eq!(std::fs::read(&record_path)?, b"conflict");
            assert_eq!(
                (collector.counters().0, collector.host_commit_seq()),
                (2, 0)
            );
            Ok(())
        })();
        result.unwrap();
    }
}
