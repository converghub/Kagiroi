//! Persistent target owner adapter for the shared initial-export reader (#131).
//!
//! The target-start process owns the QEMU child, its exact host RAM backend and
//! the paused Kernel load check. It lends those observations to the shared
//! retained-RAM reader for one bounded two-chunk DisplayOS window, then derives
//! the target's ArtifactStream guest receipt only from that reader's same-run
//! report. Serial text, QMP status and the session's own booleans never decide
//! the receipt. Everything here keeps `acceptance_eligible=false` and
//! `release_proof=false`; the receipt only admits the fast path.
use super::*;
use crate::qemu::qmp::QmpConnection;
use crate::qemu::run::persistent_target_kernel::{
    PersistentTargetExactKernelV1, persistent_target_exact_kernel_v1,
};
use anyhow::{anyhow, ensure};
use kagiroi_artifact_stream_host::backend::{HostRamBackendGeneration, read_generation_bytes_at};
use kagiroi_artifact_stream_host::initial_export_authority::InitialExportAuthorityElfV1;
use kagiroi_artifact_stream_host::reader::InitialExportRamReaderCustodyV1;
use kagiroi_artifact_stream_host::{
    InitialExportExecution, InitialExportRuntime, LoadedInitialExport,
};
use std::fs::File;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// The persistent target's baseline snapshot point: the strict-checked Kernel
/// is loaded in guest RAM and verified, and no guest instruction has run yet.
pub(super) const PERSISTENT_TARGET_BASELINE_POINT: &str = "kernel_loaded_pre_boot";

pub(super) const PERSISTENT_TARGET_GUEST_RECEIPT_SCHEMA: &str =
    "kagiroi.autogenesis.persistent_target_artifact_stream_guest_receipt.v1";
const HOST_RAM_GENERATION_SCHEMA: &str =
    "kagiroi.autogenesis.persistent_target_host_ram_generation.v1";
pub(super) const HOST_RAM_GENERATION_LEAF: &str = "target-host-ram-generation.json";
const ARTIFACT_STREAM_DIR: &str = "artifact-stream";
const CHUNK_ROUNDTRIP_SCHEMA: &str = "kagiroi.initial_export.chunk_roundtrip.v2";
const CHUNK_ROUNDTRIP_WINDOW: &str = "first_two_chunks_only";
const WINDOW_CHUNKS: u64 = 2;
/// One bounded window from `cont`: boot, DisplayOS export and two ACKed chunks.
pub(super) const PERSISTENT_TARGET_ARTIFACT_STREAM_WINDOW: Duration = Duration::from_secs(120);

/// (dev, ino, len, uid, mode, nlink) of the exact host RAM backend.
pub(super) type RamIdentity = (u64, u64, u64, u32, u32, u64);

/// Typed start failure before or at `cont`. The start path reads `reason`
/// through a downcast, never by matching the rendered message.
#[derive(Debug)]
pub(super) struct PersistentTargetExactLoadError {
    pub(super) reason: &'static str,
    detail: String,
}

impl std::fmt::Display for PersistentTargetExactLoadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.reason, self.detail)
    }
}

impl std::error::Error for PersistentTargetExactLoadError {}

fn exact_load<T>(reason: &'static str, result: Result<T>) -> Result<T> {
    result.map_err(|error| {
        anyhow::Error::new(PersistentTargetExactLoadError {
            reason,
            detail: format!("{error:#}"),
        })
    })
}

pub(super) fn persistent_target_exact_load_failure_reason(
    error: &anyhow::Error,
) -> Option<&'static str> {
    error
        .downcast_ref::<PersistentTargetExactLoadError>()
        .map(|error| error.reason)
}

/// Read and strict-check the Kernel artifacts before the target QEMU starts.
pub(super) fn prepare_persistent_target_exact_kernel(
    kernel_path: &Path,
    projection: &Value,
) -> Result<PersistentTargetExactKernelV1> {
    let kernel = exact_load(
        "PERSISTENT_TARGET_EXACT_KERNEL_INPUT_INVALID",
        persistent_target_exact_kernel_v1(),
    )?;
    exact_load(
        "PERSISTENT_TARGET_KERNEL_IMAGE_NOT_EXACT_RAW_PROJECTION",
        (|| {
            ensure!(
                fs::canonicalize(kernel_path)? == fs::canonicalize(kernel.raw_kernel_image())?,
                "-kernel {} is not the strict-checked raw projection {}",
                kernel_path.display(),
                kernel.raw_kernel_image().display()
            );
            Ok(())
        })(),
    )?;
    exact_load(
        "PERSISTENT_TARGET_KERNEL_PRODUCER_MISMATCH",
        verify_kernel_projection_binding(
            projection,
            kernel.kernel_elf_sha256(),
            kernel.raw_kernel_sha256(),
        ),
    )?;
    Ok(kernel)
}

/// The strict reader checked the current files. Bind its open handles to the
/// image this target's build actually projected before any QEMU resource exists.
fn verify_kernel_projection_binding(
    projection: &Value,
    elf: [u8; 32],
    raw: [u8; 32],
) -> Result<()> {
    ensure!(
        projection["schema"] == crate::cmd::build::AARCH64_RAW_KERNEL_IMAGE_STEP_SCHEMA
            && projection["status"] == "succeeded"
            && projection["kernel_elf_sha256"] == hex::encode(elf)
            && projection["raw_kernel_sha256"] == hex::encode(raw),
        "persistent target Kernel differs from its verified build projection"
    );
    Ok(())
}

pub(super) fn persistent_target_process_start_identity_digest(identity: &str) -> String {
    hex::encode(
        Sha256::new()
            .chain_update(b"kagiroi.qemu.process_start_identity.v1\0")
            .chain_update((identity.len() as u64).to_le_bytes())
            .chain_update(identity.as_bytes())
            .finalize(),
    )
}

pub(super) fn persistent_target_endpoint_binding_digest(
    run_id: &str,
    qmp_endpoint: &str,
    serial_log: &str,
) -> String {
    let mut digest =
        Sha256::new().chain_update(b"kagiroi.autogenesis.persistent_target_endpoint.v1\0");
    for part in [run_id, qmp_endpoint, serial_log] {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part.as_bytes());
    }
    hex::encode(digest.finalize())
}

fn ram_identity_matches(expected: RamIdentity, actual: RamIdentity) -> Result<()> {
    if actual != expected {
        bail!("PERSISTENT_TARGET_INITIAL_EXPORT_RAM_IDENTITY_MISMATCH");
    }
    Ok(())
}

pub(super) struct PersistentTargetLoadedExportV1 {
    pub(super) authority: InitialExportAuthorityElfV1,
    pub(super) ram_identity: RamIdentity,
}

impl LoadedInitialExport for PersistentTargetLoadedExportV1 {
    fn kernel_sha256(&self) -> [u8; 32] {
        self.authority.kernel_sha256()
    }
    fn validate_retained_ram_identity(&self, actual: RamIdentity) -> Result<()> {
        ram_identity_matches(self.ram_identity, actual)
    }
    fn initial_export_anchor_physical_address(&self) -> u64 {
        self.authority.anchor_physical_address()
    }
    fn validate_initial_export_page_owners(
        &self,
        page: &abi::initial_image_export::InitialImageExportAuthorityPageV1,
    ) -> Result<()> {
        self.authority.validate_initial_export_page_owners(page)
    }
}

#[derive(Clone)]
pub(super) struct PersistentTargetExecutionV1 {
    pub(super) run_id: String,
    pub(super) pid: u32,
    pub(super) process_start_identity: String,
    pub(super) process_start_identity_digest: [u8; 32],
    pub(super) endpoint_binding_digest: [u8; 32],
    pub(super) execution_epoch: Instant,
    pub(super) loaded: Arc<dyn LoadedInitialExport>,
}

impl InitialExportExecution for PersistentTargetExecutionV1 {
    fn initial_export_observation_is_live(&self) -> bool {
        super::target_runtime::process_is_live(self.pid)
            && super::target_runtime::process_start_identity(self.pid)
                .ok()
                .as_deref()
                == Some(self.process_start_identity.as_str())
    }
    fn initial_export_authority(&self) -> Option<&dyn LoadedInitialExport> {
        Some(self.loaded.as_ref())
    }
    fn process_id(&self) -> u32 {
        self.pid
    }
    fn process_start_identity_digest(&self) -> [u8; 32] {
        self.process_start_identity_digest
    }
    fn endpoint_binding_digest(&self) -> [u8; 32] {
        self.endpoint_binding_digest
    }
    fn execution_epoch(&self) -> Instant {
        self.execution_epoch
    }
    fn write_serial_bounded(&self, payload: &[u8], timeout: Duration) -> Result<()> {
        // Only the run that spawned this exact process holds its serial endpoint.
        // The operation windows decide which predefined command bytes to send.
        super::target_owned_process::owned_target_serial_write(
            &self.run_id,
            self.pid,
            &self.process_start_identity,
            payload,
            timeout,
        )
    }
}

pub(super) struct PersistentTargetRuntimeV1 {
    pub(super) started: PersistentTargetExecutionV1,
}

impl InitialExportRuntime for PersistentTargetRuntimeV1 {
    type Started = PersistentTargetExecutionV1;
    fn wait_started(&self, _deadline: Instant, _stop: &AtomicBool) -> Result<Self::Started> {
        if !self.started.initial_export_observation_is_live() {
            bail!("PERSISTENT_TARGET_PROCESS_NOT_LIVE_AT_WINDOW_START");
        }
        Ok(self.started.clone())
    }
}

pub(super) struct PersistentTargetWindowInput<'a> {
    pub(super) run_id: &'a str,
    pub(super) pid: u32,
    pub(super) process_start_identity: &'a str,
    pub(super) qmp_endpoint: &'a str,
    pub(super) serial_log: &'a Path,
    pub(super) artifact_dir: &'a Path,
    pub(super) backend_path: &'a Path,
    pub(super) backend_len: u64,
}

pub(super) fn require_qmp_status(
    conn: &mut QmpConnection,
    running: bool,
    allowed: &[&str],
    contract: &str,
) -> Result<Value> {
    let response = conn
        .query_status()
        .with_context(|| format!("{contract}_QUERY_STATUS_FAILED"))?;
    let observed_running = response.pointer("/return/running").and_then(Value::as_bool);
    let status = response.pointer("/return/status").and_then(Value::as_str);
    if observed_running != Some(running) || !status.is_some_and(|status| allowed.contains(&status))
    {
        bail!("{contract}_STATE_INVALID: running={observed_running:?} status={status:?}");
    }
    Ok(response)
}

pub(super) fn open_exact_host_ram_backend(
    path: &Path,
    expected_len: u64,
) -> Result<(File, RamIdentity)> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .with_context(|| format!("PERSISTENT_TARGET_HOST_RAM_OPEN_FAILED:{}", path.display()))?;
    let metadata = file.metadata()?;
    let identity = (
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.uid(),
        metadata.mode(),
        metadata.nlink(),
    );
    if !metadata.is_file()
        || metadata.len() != expected_len
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.dev() == 0
        || metadata.ino() == 0
    {
        bail!(
            "PERSISTENT_TARGET_HOST_RAM_IDENTITY_INVALID:{}",
            path.display()
        );
    }
    Ok((file, identity))
}

/// Publish the immutable host RAM incarnation that the reader custody rechecks.
fn write_host_ram_generation(
    artifact_dir: &Path,
    run_id: &str,
    backend_path: &Path,
    identity: RamIdentity,
) -> Result<(File, PathBuf, HostRamBackendGeneration, Vec<u8>)> {
    let created_unix_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let generation_id: [u8; 32] = Sha256::new()
        .chain_update(HOST_RAM_GENERATION_SCHEMA.as_bytes())
        .chain_update(b"\0")
        .chain_update(
            format!(
                "{run_id}\0{}\0{}\0{}\0{created_unix_nanos}",
                identity.0, identity.1, identity.2
            )
            .as_bytes(),
        )
        .finalize()
        .into();
    let generation = json!({
        "schema": HOST_RAM_GENERATION_SCHEMA,
        "role": "host_ram_backend_incarnation",
        "run_id": run_id,
        "generation_id": hex::encode(generation_id),
        "created_unix_nanos": created_unix_nanos.to_string(),
        "creator_pid": std::process::id(),
        "backend_path": path_str(backend_path),
        "backend_dev": identity.0,
        "backend_ino": identity.1,
        "backend_len": identity.2,
        "acceptance_eligible": false,
        "release_proof": false,
    });
    let mut bytes = serde_json::to_vec_pretty(&generation)?;
    bytes.push(b'\n');
    let path = artifact_dir.join(HOST_RAM_GENERATION_LEAF);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .with_context(|| {
            format!(
                "PERSISTENT_TARGET_HOST_RAM_GENERATION_CREATE:{}",
                path.display()
            )
        })?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    let parent = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(artifact_dir)?;
    parent.sync_all()?;
    let leaf = PathBuf::from(HOST_RAM_GENERATION_LEAF);
    let observed = read_generation_bytes_at(&parent, &leaf)
        .map_err(|error| anyhow!("PERSISTENT_TARGET_HOST_RAM_GENERATION_READ:{error}"))?;
    if observed != bytes {
        bail!("PERSISTENT_TARGET_HOST_RAM_GENERATION_CHANGED");
    }
    let backend_generation = HostRamBackendGeneration {
        generation_id,
        generation_digest: Sha256::digest(&bytes).into(),
        backend_dev: identity.0,
        backend_ino: identity.1,
        backend_len: identity.2,
    };
    Ok((parent, leaf, backend_generation, bytes))
}

/// Verify the paused load, lend the RAM to the shared reader, `cont`, and run
/// the bounded two-chunk window. Errors returned here happen before or at
/// `cont` and are target start failures. A failure inside the window returns
/// an unverified `artifact_stream` with the typed reason instead.
pub(super) fn run_persistent_target_artifact_stream_window(
    conn: &mut QmpConnection,
    kernel: &mut PersistentTargetExactKernelV1,
    take_pre_boot_baseline: &mut dyn FnMut(&mut QmpConnection) -> Value,
    input: &PersistentTargetWindowInput<'_>,
    publication_failure: &mut Value,
) -> Result<(Value, Value)> {
    exact_load(
        "PERSISTENT_TARGET_PAUSED_LOAD_STATE_INVALID",
        require_qmp_status(
            conn,
            false,
            &["prelaunch", "paused"],
            "PERSISTENT_TARGET_PRE_LOAD_VERIFY",
        ),
    )?;
    let (backend, ram_identity) = exact_load(
        "PERSISTENT_TARGET_HOST_RAM_IDENTITY_INVALID",
        open_exact_host_ram_backend(input.backend_path, input.backend_len),
    )?;
    let verified_bytes = exact_load(
        "PERSISTENT_TARGET_KERNEL_RAM_LOAD_MISMATCH",
        kernel.verify_paused_ram_load(&backend),
    )?;
    let paused_load = json!({
        "schema": "kagiroi.autogenesis.persistent_target_paused_kernel_load.v1",
        "raw_kernel_image": path_str(kernel.raw_kernel_image()),
        "raw_kernel_sha256": hex::encode(kernel.raw_kernel_sha256()),
        "kernel_elf_sha256": hex::encode(kernel.kernel_elf_sha256()),
        "artifact_binding_digest": kernel.artifact_binding_digest(),
        "load_address": format!(
            "0x{:x}",
            crate::qemu::run::persistent_target_kernel::PERSISTENT_TARGET_RAW_KERNEL_LOAD_ADDRESS
        ),
        "verified_bytes": verified_bytes,
        "qmp_status_before_cont": "paused_or_prelaunch",
    });
    let authority = kernel.take_initial_export_authority();
    let generation = exact_load(
        "PERSISTENT_TARGET_HOST_RAM_GENERATION_INVALID",
        authority
            .is_some()
            .then(|| {
                write_host_ram_generation(
                    input.artifact_dir,
                    input.run_id,
                    input.backend_path,
                    ram_identity,
                )
            })
            .transpose(),
    )?;
    // Baseline = verified Kernel load, before `cont`. Every later attempt
    // restores this point and boots the same image from its first instruction.
    let baseline_receipt = take_pre_boot_baseline(conn);
    exact_load(
        "PERSISTENT_TARGET_PAUSED_LOAD_STATE_INVALID",
        require_qmp_status(
            conn,
            false,
            &["prelaunch", "paused"],
            "PERSISTENT_TARGET_POST_BASELINE",
        ),
    )?;
    exact_load(
        "PERSISTENT_TARGET_QMP_CONT_FAILED",
        conn.send_execute_with_response("cont", None, "cont", Duration::from_secs(5))
            .and_then(|_| {
                require_qmp_status(conn, true, &["running"], "PERSISTENT_TARGET_POST_CONT")
            }),
    )?;
    let execution_epoch = Instant::now();
    let process_start_identity_digest =
        persistent_target_process_start_identity_digest(input.process_start_identity);
    let endpoint_binding_digest = persistent_target_endpoint_binding_digest(
        input.run_id,
        input.qmp_endpoint,
        &path_str(input.serial_log),
    );
    let expectation = PersistentTargetReceiptExpectation {
        run_id: input.run_id.to_string(),
        qemu_process_id: input.pid,
        process_start_identity_digest: process_start_identity_digest.clone(),
        endpoint_binding_digest: endpoint_binding_digest.clone(),
        attempt_id: None,
    };
    let (Some(authority), Some((parent, leaf, backend_generation, generation_bytes))) =
        (authority, generation)
    else {
        return Ok((
            persistent_target_artifact_stream_value(
                input,
                &paused_load,
                None,
                Err(ReceiptFailure::code(
                    "PERSISTENT_TARGET_INITIAL_EXPORT_AUTHORITY_MISSING",
                )),
                &expectation,
            ),
            baseline_receipt,
        ));
    };
    let generation_id = hex::encode(backend_generation.generation_id);
    let custody = exact_load(
        "PERSISTENT_TARGET_ARTIFACT_STREAM_CUSTODY_INVALID",
        InitialExportRamReaderCustodyV1::from_retained(
            backend,
            parent,
            leaf,
            backend_generation,
            generation_bytes,
            ram_identity.3,
            ram_identity.4,
        ),
    )?;
    let runtime = PersistentTargetRuntimeV1 {
        started: PersistentTargetExecutionV1 {
            run_id: input.run_id.to_string(),
            pid: input.pid,
            process_start_identity: input.process_start_identity.to_string(),
            process_start_identity_digest: exact_load(
                "PERSISTENT_TARGET_ARTIFACT_STREAM_CUSTODY_INVALID",
                hex_digest(&process_start_identity_digest),
            )?,
            endpoint_binding_digest: exact_load(
                "PERSISTENT_TARGET_ARTIFACT_STREAM_CUSTODY_INVALID",
                hex_digest(&endpoint_binding_digest),
            )?,
            execution_epoch,
            loaded: Arc::new(PersistentTargetLoadedExportV1 {
                authority,
                ram_identity,
            }),
        },
    };
    let window_dir = exact_load(
        "PERSISTENT_TARGET_ARTIFACT_STREAM_CUSTODY_INVALID",
        (|| {
            let window_dir = input.artifact_dir.join(ARTIFACT_STREAM_DIR);
            fs::DirBuilder::new().mode(0o700).create(&window_dir)?;
            Ok(fs::canonicalize(window_dir)?)
        })(),
    )?;
    let report = crate::cmd::initial_export::capture_initial_export_window_with_publication(
        window_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        PERSISTENT_TARGET_ARTIFACT_STREAM_WINDOW,
        &runtime,
        custody,
        publication_failure,
    )
    .map_err(|error| {
        ReceiptFailure::detail(
            "PERSISTENT_TARGET_ARTIFACT_STREAM_WINDOW_FAILED",
            format!("{error:#}"),
        )
    })
    .and_then(|report| {
        let path = chunk_roundtrip_path(&window_dir, &report).map_err(ReceiptFailure::code)?;
        let file_sha256 = sha256_file(&path).map_err(|error| {
            ReceiptFailure::detail(
                "PERSISTENT_TARGET_CHUNK_ROUNDTRIP_DIGEST_FAILED",
                error.to_string(),
            )
        })?;
        Ok((report, path, file_sha256))
    });
    let receipt = report.map(|(report, path, file_sha256)| {
        two_chunk_guest_receipt_value(TwoChunkReceiptInput {
            run_id: input.run_id,
            attempt_id: None,
            generation_path: &input.artifact_dir.join(HOST_RAM_GENERATION_LEAF),
            generation_id: &generation_id,
            paused_load: &paused_load,
            path: &path,
            file_sha256: &file_sha256,
            report,
        })
    });
    let receipt_value = receipt.as_ref().ok().cloned();
    Ok((
        persistent_target_artifact_stream_value(
            input,
            &paused_load,
            receipt_value,
            receipt.and_then(|receipt| {
                verify_persistent_target_guest_receipt(&receipt, &expectation)
                    .map_err(ReceiptFailure::code_owned)
            }),
            &expectation,
        ),
        baseline_receipt,
    ))
}

pub(super) struct TwoChunkReceiptInput<'a> {
    pub(super) run_id: &'a str,
    pub(super) attempt_id: Option<&'a str>,
    pub(super) generation_path: &'a Path,
    pub(super) generation_id: &'a str,
    pub(super) paused_load: &'a Value,
    pub(super) path: &'a Path,
    pub(super) file_sha256: &'a str,
    pub(super) report: Value,
}

/// One receipt shape for the start window and for every restored attempt.
pub(super) fn two_chunk_guest_receipt_value(input: TwoChunkReceiptInput<'_>) -> Value {
    json!({
        "schema": PERSISTENT_TARGET_GUEST_RECEIPT_SCHEMA,
        "run_id": input.run_id,
        "attempt_id": input.attempt_id,
        "same_run_binding": true,
        "host_ram_generation": {
            "path": path_str(input.generation_path),
            "generation_id": input.generation_id,
        },
        "paused_kernel_load": input.paused_load,
        "chunk_roundtrip": {
            "path": path_str(input.path),
            "sha256": format!("sha256:{}", input.file_sha256),
            "report": input.report,
        },
        "window": CHUNK_ROUNDTRIP_WINDOW,
        "transport_actor": "DisplayOS",
        "role": "fast_path_structured_receipt",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    })
}

/// A fixed typed code plus a separate free-text detail; only the code ever
/// becomes a `blocking_reason`.
#[derive(Debug)]
pub(super) struct ReceiptFailure {
    pub(super) code: String,
    pub(super) detail: Option<String>,
}

impl ReceiptFailure {
    pub(super) fn code(code: &str) -> Self {
        Self {
            code: code.to_string(),
            detail: None,
        }
    }
    pub(super) fn code_owned(code: String) -> Self {
        Self { code, detail: None }
    }
    pub(super) fn detail(code: &str, detail: String) -> Self {
        Self {
            code: code.to_string(),
            detail: Some(detail),
        }
    }
}

pub(super) fn hex_digest(text: &str) -> Result<[u8; 32]> {
    hex::decode(text)?
        .try_into()
        .map_err(|_| anyhow!("PERSISTENT_TARGET_DIGEST_SIZE_INVALID"))
}

pub(super) fn chunk_roundtrip_path(
    window_dir: &Path,
    report: &Value,
) -> std::result::Result<PathBuf, &'static str> {
    let export = report
        .pointer("/binding/export_identity_digest")
        .and_then(Value::as_str)
        .filter(|value| is_lower_hex_64(value))
        .ok_or("PERSISTENT_TARGET_CHUNK_ROUNDTRIP_EXPORT_IDENTITY_MISSING")?;
    Ok(window_dir
        .join("klog2/initial-export")
        .join(export)
        .join("chunk-roundtrip.json"))
}

fn persistent_target_artifact_stream_value(
    input: &PersistentTargetWindowInput<'_>,
    paused_load: &Value,
    receipt: Option<Value>,
    verification: std::result::Result<(), ReceiptFailure>,
    expectation: &PersistentTargetReceiptExpectation,
) -> Value {
    let verified = verification.is_ok() && receipt.is_some();
    let (blocking_reason, failure_detail) = match &verification {
        Ok(()) if verified => ("not_applicable".to_string(), None),
        Ok(()) => (
            "PERSISTENT_TARGET_ARTIFACT_STREAM_GUEST_RECEIPT_MISSING".to_string(),
            None,
        ),
        Err(failure) => (failure.code.clone(), failure.detail.clone()),
    };
    json!({
        "schema": "kagiroi.xchan2.artifact_stream.endpoint.v2",
        "control_schema": "kagiroi.xchan2.artifact_stream.control.v1",
        "transport": "xchan2_host_mappable_ram",
        "backend_path": path_str(input.backend_path),
        "reader": "kagiroi_artifact_stream_host.initial_export_retained_ram_reader",
        "paused_kernel_load": paused_load,
        "process_start_identity_digest": expectation.process_start_identity_digest,
        "endpoint_binding_digest": expectation.endpoint_binding_digest,
        "guest_receipt": receipt.unwrap_or(Value::Null),
        "guest_receipt_verified": verified,
        "same_run_binding": verified,
        "release_proof": false,
        "acceptance_eligible": false,
        "fast_path_acceptance_eligible": verified,
        "role": if verified { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": blocking_reason,
        "failure_detail": failure_detail,
    })
}

pub(super) struct PersistentTargetReceiptExpectation {
    pub(super) run_id: String,
    pub(super) qemu_process_id: u32,
    pub(super) process_start_identity_digest: String,
    pub(super) endpoint_binding_digest: String,
    /// The attempt a receipt must name; `None` only for the start window.
    pub(super) attempt_id: Option<String>,
}

impl PersistentTargetReceiptExpectation {
    /// Re-derive the expected binding from the target session's own identity.
    pub(super) fn from_session(session: &Value) -> Option<Self> {
        let run_id = session.get("run_id")?.as_str()?.to_string();
        let qemu_process_id = u32::try_from(session.get("pid")?.as_u64()?).ok()?;
        let identity = session.get("process_start_identity")?.as_str()?;
        let qmp = session.get("qmp_endpoint")?.as_str()?;
        let serial = session.get("serial_log")?.as_str()?;
        Some(Self {
            endpoint_binding_digest: persistent_target_endpoint_binding_digest(
                &run_id, qmp, serial,
            ),
            process_start_identity_digest: persistent_target_process_start_identity_digest(
                identity,
            ),
            run_id,
            qemu_process_id,
            attempt_id: None,
        })
    }
}

pub(super) fn is_lower_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && value.bytes().any(|byte| byte != b'0')
}

/// Pure check of a receipt against the target's own run and process identity.
/// It re-reads the reader report rather than trusting any summary flag.
pub(super) fn verify_persistent_target_guest_receipt(
    receipt: &Value,
    expected: &PersistentTargetReceiptExpectation,
) -> std::result::Result<(), String> {
    let fail = |reason: &str| Err(format!("PERSISTENT_TARGET_GUEST_RECEIPT_{reason}"));
    if receipt.get("schema").and_then(Value::as_str) != Some(PERSISTENT_TARGET_GUEST_RECEIPT_SCHEMA)
    {
        return fail("SCHEMA_INVALID");
    }
    if receipt.get("run_id").and_then(Value::as_str) != Some(expected.run_id.as_str())
        || receipt.get("same_run_binding").and_then(Value::as_bool) != Some(true)
    {
        return fail("RUN_BINDING_MISMATCH");
    }
    if receipt.get("acceptance_eligible").and_then(Value::as_bool) != Some(false)
        || receipt.get("release_proof").and_then(Value::as_bool) != Some(false)
        || receipt.get("direct_merge").and_then(Value::as_bool) != Some(false)
    {
        return fail("PROOF_BOUNDARY_OVERCLAIM");
    }
    if receipt.get("attempt_id").and_then(Value::as_str) != expected.attempt_id.as_deref() {
        return fail("ATTEMPT_BINDING_MISMATCH");
    }
    let Some(report) = receipt.pointer("/chunk_roundtrip/report") else {
        return fail("REPORT_MISSING");
    };
    let recorded_sha = receipt
        .pointer("/chunk_roundtrip/sha256")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let recomputed = serde_json::to_vec(report)
        .map(|bytes| format!("sha256:{}", hex::encode(Sha256::digest(bytes))))
        .unwrap_or_default();
    if recorded_sha != recomputed {
        return fail("REPORT_DIGEST_MISMATCH");
    }
    if report.get("schema").and_then(Value::as_str) != Some(CHUNK_ROUNDTRIP_SCHEMA)
        || report.get("window").and_then(Value::as_str) != Some(CHUNK_ROUNDTRIP_WINDOW)
        || report
            .get("expected_chunk_seq_start")
            .and_then(Value::as_u64)
            != Some(0)
        || report
            .get("expected_chunk_seq_end_exclusive")
            .and_then(Value::as_u64)
            != Some(WINDOW_CHUNKS)
        || report.get("durable_chunk_count").and_then(Value::as_u64) != Some(WINDOW_CHUNKS)
    {
        return fail("WINDOW_INVALID");
    }
    if report.get("acceptance_eligible").and_then(Value::as_bool) != Some(false)
        || report.get("release_proof").and_then(Value::as_bool) != Some(false)
    {
        return fail("REPORT_PROOF_BOUNDARY_OVERCLAIM");
    }
    let binding = report.get("binding").unwrap_or(&Value::Null);
    let text = |key: &str| binding.get(key).and_then(Value::as_str).unwrap_or_default();
    if binding.get("qemu_process_id").and_then(Value::as_u64)
        != Some(u64::from(expected.qemu_process_id))
        || text("qemu_process_start_identity_digest") != expected.process_start_identity_digest
        || text("endpoint_binding_digest") != expected.endpoint_binding_digest
    {
        return fail("PROCESS_BINDING_MISMATCH");
    }
    if !is_lower_hex_64(text("kernel_sha256"))
        || receipt
            .pointer("/paused_kernel_load/kernel_elf_sha256")
            .and_then(Value::as_str)
            != Some(text("kernel_sha256"))
    {
        return fail("KERNEL_BINDING_MISMATCH");
    }
    if receipt
        .pointer("/host_ram_generation/generation_id")
        .and_then(Value::as_str)
        != Some(text("host_ram_backend_generation_id"))
        || !is_lower_hex_64(text("host_ram_backend_generation_id"))
        || !is_lower_hex_64(text("export_identity_digest"))
    {
        return fail("HOST_RAM_OR_EXPORT_BINDING_MISMATCH");
    }
    let chunks = report
        .get("chunks")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if chunks.len() as u64 != WINDOW_CHUNKS {
        return fail("CHUNK_COUNT_INVALID");
    }
    let mut last_cursor = 0;
    let mut last_record = None;
    for (index, chunk) in chunks.iter().enumerate() {
        let number = |key: &str| chunk.get(key).and_then(Value::as_u64);
        let cursor = number("guest_ack_consumer_cursor").unwrap_or(0);
        let record = number("record_seq");
        if number("chunk_seq") != Some(index as u64)
            || number("host_commit_seq") != Some(index as u64 + 1)
            || number("ack_producer_cursor") != Some(cursor)
            || cursor <= last_cursor
            || record.is_none()
            || last_record.is_some_and(|last| record <= Some(last))
            || !chunk
                .get("payload_digest")
                .and_then(Value::as_str)
                .is_some_and(is_lower_hex_64)
        {
            return fail("CHUNK_ACK_OR_CURSOR_INVALID");
        }
        last_cursor = cursor;
        last_record = record;
    }
    Ok(())
}

/// Fast-path gate for a stored target session: the session's boolean is not
/// enough, the receipt must re-verify against the session's own identity.
pub(super) fn target_session_guest_receipt_verified(session: &Value) -> bool {
    let Some(expected) = PersistentTargetReceiptExpectation::from_session(session) else {
        return false;
    };
    session
        .pointer("/artifact_stream/guest_receipt_verified")
        .and_then(Value::as_bool)
        == Some(true)
        && session
            .pointer("/artifact_stream/guest_receipt")
            .is_some_and(|receipt| {
                verify_persistent_target_guest_receipt(receipt, &expected).is_ok()
                    && durable_chunk_roundtrip_matches(receipt)
            })
}

/// The embedded report must be the exact durable file the reader persisted.
pub(super) fn durable_chunk_roundtrip_matches(receipt: &Value) -> bool {
    let Some(path) = receipt
        .pointer("/chunk_roundtrip/path")
        .and_then(Value::as_str)
    else {
        return false;
    };
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let file_sha = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
    receipt
        .pointer("/chunk_roundtrip/sha256")
        .and_then(Value::as_str)
        == Some(file_sha.as_str())
        && serde_json::from_slice::<Value>(&bytes).ok().as_ref()
            == receipt.pointer("/chunk_roundtrip/report")
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn target_start_requires_both_digests_from_its_completed_raw_projection() {
        let elf = [1; 32];
        let raw = [2; 32];
        let producer = json!({
            "schema": crate::cmd::build::AARCH64_RAW_KERNEL_IMAGE_STEP_SCHEMA,
            "status": "succeeded",
            "kernel_elf_sha256": hex::encode(elf),
            "raw_kernel_sha256": hex::encode(raw),
        });
        assert!(verify_kernel_projection_binding(&producer, elf, raw).is_ok());
        assert!(verify_kernel_projection_binding(&producer, [3; 32], raw).is_err());
        assert!(verify_kernel_projection_binding(&producer, elf, [3; 32]).is_err());
        for key in ["schema", "status", "kernel_elf_sha256", "raw_kernel_sha256"] {
            let mut incomplete = producer.clone();
            incomplete.as_object_mut().unwrap().remove(key);
            assert!(
                verify_kernel_projection_binding(&incomplete, elf, raw).is_err(),
                "{key}"
            );
        }
    }

    const PROCESS_IDENTITY: &str = "apple:4242:start-1";

    /// Adapter checks below never consult the ELF projection.
    struct NoAnchor;
    impl LoadedInitialExport for NoAnchor {
        fn kernel_sha256(&self) -> [u8; 32] {
            [0; 32]
        }
        fn validate_retained_ram_identity(&self, actual: RamIdentity) -> Result<()> {
            ram_identity_matches((1, 2, 3, 4, 5, 1), actual)
        }
        fn initial_export_anchor_physical_address(&self) -> u64 {
            0
        }
        fn validate_initial_export_page_owners(
            &self,
            _page: &abi::initial_image_export::InitialImageExportAuthorityPageV1,
        ) -> Result<()> {
            bail!("NO_ANCHOR")
        }
    }

    pub(in crate::cmd::autogenesis) fn ready_session_fixture() -> Value {
        let run_id = "autogenesis-target-fixture";
        let qmp = "/private/qmp.sock";
        let serial = "out/test/target/target-serial.log";
        let kernel = "1".repeat(64);
        let generation = "2".repeat(64);
        let report = json!({
            "schema": CHUNK_ROUNDTRIP_SCHEMA,
            "role": "diagnostic_fallback", "acceptance_eligible": false,
            "release_proof": false, "direct_merge": false,
            "binding": {
                "qemu_process_id": 4242,
                "qemu_process_start_identity_digest":
                    persistent_target_process_start_identity_digest(PROCESS_IDENTITY),
                "endpoint_binding_digest": persistent_target_endpoint_binding_digest(run_id, qmp, serial),
                "kernel_sha256": kernel,
                "host_ram_backend_generation_id": generation,
                "export_identity_digest": "3".repeat(64),
            },
            "expected_chunk_seq_start": 0,
            "expected_chunk_seq_end_exclusive": 2,
            "chunks": [
                {"record_seq": 1, "chunk_seq": 0, "payload_digest": "4".repeat(64),
                 "host_commit_seq": 1, "ack_producer_cursor": 96, "guest_ack_consumer_cursor": 96},
                {"record_seq": 2, "chunk_seq": 1, "payload_digest": "5".repeat(64),
                 "host_commit_seq": 2, "ack_producer_cursor": 192, "guest_ack_consumer_cursor": 192},
            ],
            "durable_chunk_count": 2,
            "window": CHUNK_ROUNDTRIP_WINDOW,
        });
        let (path, sha) = durable_report(&report);
        json!({
            "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
            "run_id": run_id,
            "pid": 4242,
            "process_start_identity": PROCESS_IDENTITY,
            "qmp_endpoint": qmp,
            "serial_log": serial,
            "persistent_process_live": true,
            "qmp_connected": true,
            "artifact_stream": {
                "guest_receipt_verified": true,
                "guest_receipt": {
                    "schema": PERSISTENT_TARGET_GUEST_RECEIPT_SCHEMA,
                    "run_id": run_id,
                    "same_run_binding": true,
                    "host_ram_generation": {"generation_id": generation},
                    "paused_kernel_load": {"kernel_elf_sha256": kernel},
                    "chunk_roundtrip": {"path": path, "sha256": sha, "report": report},
                    "role": "fast_path_structured_receipt",
                    "acceptance_eligible": false,
                    "release_proof": false,
                    "direct_merge": false,
                },
                "release_proof": false,
                "acceptance_eligible": false,
                "fast_path_acceptance_eligible": true,
            },
            "fast_path_acceptance_eligible": true,
            "acceptance_eligible": false,
            "release_proof": false,
            "role": "fast_path_structured_receipt",
            "blocking_reason": "not_applicable",
        })
    }

    /// Persist report bytes the way the reader does and return (path, digest).
    pub(in crate::cmd::autogenesis) fn durable_report(report: &Value) -> (String, String) {
        let dir = tempfile::tempdir().unwrap().keep();
        let path = dir.join("chunk-roundtrip.json");
        let bytes = serde_json::to_vec(report).unwrap();
        fs::write(&path, &bytes).unwrap();
        (
            path_str(&path),
            format!("sha256:{}", hex::encode(Sha256::digest(&bytes))),
        )
    }

    /// Re-persist a mutated report so only the field under test differs.
    fn rehash(session: &mut Value) {
        let report = session
            .pointer("/artifact_stream/guest_receipt/chunk_roundtrip/report")
            .unwrap()
            .clone();
        let (path, sha) = durable_report(&report);
        session["artifact_stream"]["guest_receipt"]["chunk_roundtrip"]["path"] = json!(path);
        session["artifact_stream"]["guest_receipt"]["chunk_roundtrip"]["sha256"] = json!(sha);
    }

    #[test]
    fn guest_receipt_verifies_only_against_the_same_run_process_and_window() {
        let ready = ready_session_fixture();
        assert!(target_session_guest_receipt_verified(&ready));

        // The embedded report must still be the durable file the reader wrote.
        let path = ready
            .pointer("/artifact_stream/guest_receipt/chunk_roundtrip/path")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();
        let original = fs::read(&path).unwrap();
        let mut edited: Value = serde_json::from_slice(&original).unwrap();
        edited["durable_chunk_count"] = json!(9);
        fs::write(&path, serde_json::to_vec(&edited).unwrap()).unwrap();
        assert!(!target_session_guest_receipt_verified(&ready));
        fs::remove_file(&path).unwrap();
        assert!(!target_session_guest_receipt_verified(&ready));
        fs::write(&path, &original).unwrap();
        assert!(target_session_guest_receipt_verified(&ready));
        // A receipt from another attempt never satisfies the start window.
        let mut other_attempt = ready.clone();
        other_attempt["artifact_stream"]["guest_receipt"]["attempt_id"] =
            json!(format!("sha256:{}", "8".repeat(64)));
        assert!(!target_session_guest_receipt_verified(&other_attempt));

        type Mutation = fn(&mut Value);
        let report = "/artifact_stream/guest_receipt/chunk_roundtrip/report";
        let cases: Vec<(&str, Mutation, bool)> = vec![
            (
                "session_flag_false",
                |s| s["artifact_stream"]["guest_receipt_verified"] = json!(false),
                false,
            ),
            (
                "receipt_missing",
                |s| s["artifact_stream"]["guest_receipt"] = Value::Null,
                false,
            ),
            (
                "other_run",
                |s| s["run_id"] = json!("autogenesis-target-other"),
                false,
            ),
            ("other_process", |s| s["pid"] = json!(4243), false),
            (
                "restarted_process",
                |s| s["process_start_identity"] = json!("apple:4242:start-2"),
                false,
            ),
            (
                "other_serial_endpoint",
                |s| s["serial_log"] = json!("other.log"),
                false,
            ),
            (
                "receipt_overclaims",
                |s| s["artifact_stream"]["guest_receipt"]["acceptance_eligible"] = json!(true),
                false,
            ),
            (
                "same_run_flag_false",
                |s| s["artifact_stream"]["guest_receipt"]["same_run_binding"] = json!(false),
                false,
            ),
            (
                "kernel_rebound",
                |s| {
                    s["artifact_stream"]["guest_receipt"]["paused_kernel_load"]["kernel_elf_sha256"] =
                        json!("6".repeat(64))
                },
                false,
            ),
            (
                "generation_rebound",
                |s| {
                    s["artifact_stream"]["guest_receipt"]["host_ram_generation"]["generation_id"] =
                        json!("6".repeat(64))
                },
                false,
            ),
        ];
        for (name, mutate, expected) in cases {
            let mut session = ready.clone();
            mutate(&mut session);
            assert_eq!(
                target_session_guest_receipt_verified(&session),
                expected,
                "{name}"
            );
        }

        // Report edits are rejected even when the stored digest is recomputed.
        let report_cases: Vec<(&str, Mutation)> = vec![
            ("one_chunk", |r| {
                r["chunks"].as_array_mut().unwrap().pop();
            }),
            ("cursor_not_advanced", |r| {
                r["chunks"][1]["guest_ack_consumer_cursor"] = json!(96)
            }),
            ("ack_cursor_split", |r| {
                r["chunks"][1]["ack_producer_cursor"] = json!(193)
            }),
            ("commit_gap", |r| {
                r["chunks"][1]["host_commit_seq"] = json!(3)
            }),
            ("chunk_reordered", |r| {
                r["chunks"][0]["chunk_seq"] = json!(1)
            }),
            ("record_regressed", |r| {
                r["chunks"][1]["record_seq"] = json!(1)
            }),
            ("payload_digest_zero", |r| {
                r["chunks"][0]["payload_digest"] = json!("0".repeat(64))
            }),
            ("window_widened", |r| r["window"] = json!("full_window")),
            ("durable_count", |r| r["durable_chunk_count"] = json!(1)),
            ("report_overclaims", |r| {
                r["acceptance_eligible"] = json!(true)
            }),
            ("other_endpoint", |r| {
                r["binding"]["endpoint_binding_digest"] = json!("7".repeat(64))
            }),
            ("export_missing", |r| {
                r["binding"]["export_identity_digest"] = json!("")
            }),
        ];
        for (name, mutate) in report_cases {
            let mut session = ready.clone();
            mutate(session.pointer_mut(report).unwrap());
            rehash(&mut session);
            assert!(!target_session_guest_receipt_verified(&session), "{name}");
        }

        // A changed report without a rehash is a digest mismatch.
        let mut session = ready.clone();
        session.pointer_mut(report).unwrap()["chunks"][0]["record_seq"] = json!(0);
        assert!(!target_session_guest_receipt_verified(&session));
    }

    #[test]
    fn serial_input_requires_a_target_owned_by_this_run() {
        // A PID this process did not spawn for this run has no serial endpoint.
        let execution = PersistentTargetExecutionV1 {
            run_id: "serial-owner-test".into(),
            pid: u32::MAX,
            process_start_identity: "missing".into(),
            process_start_identity_digest: [0; 32],
            endpoint_binding_digest: [0; 32],
            execution_epoch: Instant::now(),
            loaded: Arc::new(NoAnchor),
        };
        assert!(
            execution
                .write_serial_bounded(b"route 0\n", Duration::from_secs(1))
                .is_err()
        );
        // A dead or reused PID is never a live observation.
        assert!(!execution.initial_export_observation_is_live());
        let runtime = PersistentTargetRuntimeV1 {
            started: execution.clone(),
        };
        assert!(
            runtime
                .wait_started(Instant::now(), &AtomicBool::new(false))
                .is_err()
        );
        // The loaded export accepts only the exact backend incarnation.
        assert!(ram_identity_matches((1, 2, 3, 4, 5, 1), (1, 2, 3, 4, 5, 1)).is_ok());
        for changed in [
            (9, 2, 3, 4, 5, 1),
            (1, 9, 3, 4, 5, 1),
            (1, 2, 9, 4, 5, 1),
            (1, 2, 3, 9, 5, 1),
            (1, 2, 3, 4, 9, 1),
            (1, 2, 3, 4, 5, 2),
        ] {
            assert!(ram_identity_matches((1, 2, 3, 4, 5, 1), changed).is_err());
        }
    }

    #[test]
    fn host_ram_generation_is_create_new_and_read_back_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let backend = dir.path().join("host-mappable-ram.mem");
        fs::write(&backend, vec![0u8; 4096]).unwrap();
        let (_file, identity) = open_exact_host_ram_backend(&backend, 4096).unwrap();
        assert!(open_exact_host_ram_backend(&backend, 8192).is_err());
        let (_parent, leaf, generation, bytes) =
            write_host_ram_generation(dir.path(), "run-1", &backend, identity).unwrap();
        assert_eq!(leaf, PathBuf::from(HOST_RAM_GENERATION_LEAF));
        assert_eq!(generation.backend_ino, identity.1);
        assert_eq!(
            fs::read(dir.path().join(HOST_RAM_GENERATION_LEAF)).unwrap(),
            bytes
        );
        // Never replace a previous incarnation record.
        assert!(write_host_ram_generation(dir.path(), "run-1", &backend, identity).is_err());
        // A second link to the RAM backend is not an exact owner identity.
        fs::hard_link(&backend, dir.path().join("alias")).unwrap();
        assert!(open_exact_host_ram_backend(&backend, 4096).is_err());
    }
}
