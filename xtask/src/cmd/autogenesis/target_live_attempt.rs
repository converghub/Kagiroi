//! Persistent-target attempts (#131 phase 2).
//!
//! An attempt restores the target's `kernel_loaded_pre_boot` baseline with the
//! VM left stopped, re-verifies that the restored guest RAM holds the same
//! strict-checked Kernel the target started with, issues `cont` once, and runs
//! one structured XChan2 window through the shared retained-RAM reader. Each
//! attempt has its own identity, directory and fresh reader custody; nothing a
//! previous attempt read, ACKed or received is accepted for a later one.
//!
//! Raw records keep their own flags (`acceptance_eligible=false`). The local
//! development verdict built from them lives in the dev-loop, separately.
use super::target_artifact_stream_receipt::{
    HOST_RAM_GENERATION_LEAF, PERSISTENT_TARGET_ARTIFACT_STREAM_WINDOW,
    PERSISTENT_TARGET_BASELINE_POINT, PersistentTargetExecutionV1, PersistentTargetLoadedExportV1,
    PersistentTargetReceiptExpectation, PersistentTargetRuntimeV1, ReceiptFailure,
    TwoChunkReceiptInput, chunk_roundtrip_path, durable_chunk_roundtrip_matches,
    open_exact_host_ram_backend, persistent_target_endpoint_binding_digest,
    persistent_target_process_start_identity_digest, require_qmp_status,
    two_chunk_guest_receipt_value, verify_persistent_target_guest_receipt,
};
use super::*;
use kagiroi_artifact_stream_host::backend::{HostRamBackendGeneration, read_generation_bytes_at};
use kagiroi_artifact_stream_host::initial_export_stream::{
    InitialExportOperationWindow, capture_initial_export_operation_with_sink_once,
};
use kagiroi_artifact_stream_host::reader::InitialExportRamReaderCustodyV1;
use std::fs::File;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

pub(super) const PERSISTENT_TARGET_ATTEMPT_SCHEMA: &str =
    "kagiroi.autogenesis.persistent_target_attempt.v1";
const ATTEMPTS_DIR: &str = "attempts";

type AttemptResult<T> = std::result::Result<T, ReceiptFailure>;

fn fail<E: std::fmt::Display>(code: &'static str) -> impl FnOnce(E) -> ReceiptFailure {
    move |error| ReceiptFailure::detail(code, error.to_string())
}

pub(super) struct TargetAttemptV1 {
    pub(super) attempt_id: String,
    pub(super) dir: PathBuf,
    pub(super) record: Value,
    runtime: PersistentTargetRuntimeV1,
    custody: Option<InitialExportRamReaderCustodyV1>,
    generation_path: PathBuf,
    generation_id: String,
    paused_load: Value,
}

/// Result of one operation window inside an attempt.
pub(super) struct AttemptOperationV1 {
    pub(super) report: Value,
    pub(super) report_path: PathBuf,
    pub(super) report_sha256: String,
    pub(super) chunk_dir: PathBuf,
}

fn session_text<'a>(target: &'a Value, key: &str) -> AttemptResult<&'a str> {
    target
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ReceiptFailure::detail("TARGET_ATTEMPT_SESSION_FIELD_MISSING", key.into()))
}

fn generation_from_file(
    target_root: &Path,
    ram_identity: super::target_artifact_stream_receipt::RamIdentity,
) -> AttemptResult<(File, PathBuf, HostRamBackendGeneration, Vec<u8>, String)> {
    let parent = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(target_root)
        .map_err(fail("TARGET_ATTEMPT_HOST_RAM_GENERATION_INVALID"))?;
    let leaf = PathBuf::from(HOST_RAM_GENERATION_LEAF);
    let bytes = read_generation_bytes_at(&parent, &leaf)
        .map_err(fail("TARGET_ATTEMPT_HOST_RAM_GENERATION_INVALID"))?;
    let record: Value = serde_json::from_slice(&bytes)
        .map_err(fail("TARGET_ATTEMPT_HOST_RAM_GENERATION_INVALID"))?;
    let number = |key: &str| record.get(key).and_then(Value::as_u64);
    if (
        number("backend_dev"),
        number("backend_ino"),
        number("backend_len"),
    ) != (
        Some(ram_identity.0),
        Some(ram_identity.1),
        Some(ram_identity.2),
    ) {
        return Err(ReceiptFailure::code(
            "TARGET_ATTEMPT_HOST_RAM_GENERATION_MISMATCH",
        ));
    }
    let generation_id = record
        .get("generation_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let generation_id_bytes = super::target_artifact_stream_receipt::hex_digest(&generation_id)
        .map_err(fail("TARGET_ATTEMPT_HOST_RAM_GENERATION_INVALID"))?;
    let generation = HostRamBackendGeneration {
        generation_id: generation_id_bytes,
        generation_digest: Sha256::digest(&bytes).into(),
        backend_dev: ram_identity.0,
        backend_ino: ram_identity.1,
        backend_len: ram_identity.2,
    };
    Ok((parent, leaf, generation, bytes, generation_id))
}

/// Restore the pre-boot baseline, re-verify it, and boot it once.
pub(super) fn begin_target_attempt(
    target_path: &Path,
    target: &Value,
    seq: u64,
    previous_attempt_id: Option<&str>,
) -> AttemptResult<TargetAttemptV1> {
    let run_id = session_text(target, "run_id")?;
    let process_start_identity = session_text(target, "process_start_identity")?;
    let qmp_endpoint = session_text(target, "qmp_endpoint")?;
    let serial_log = session_text(target, "serial_log")?;
    let tag = session_text(target, "baseline_tag")?;
    let pid = target
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or_else(|| ReceiptFailure::code("TARGET_ATTEMPT_SESSION_FIELD_MISSING"))?;
    if target.get("baseline_point").and_then(Value::as_str)
        != Some(PERSISTENT_TARGET_BASELINE_POINT)
        || target
            .get("baseline_snapshot_accepted")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(ReceiptFailure::code(
            "TARGET_ATTEMPT_BASELINE_POINT_INVALID",
        ));
    }
    if !super::target_runtime::process_is_live(pid)
        || super::target_runtime::process_start_identity(pid)
            .ok()
            .as_deref()
            != Some(process_start_identity)
    {
        return Err(ReceiptFailure::code("TARGET_ATTEMPT_PROCESS_NOT_LIVE"));
    }
    let target_root = target_root_from_session_path(target_path);
    let mut conn = connect_target_qmp(target).map_err(fail("TARGET_ATTEMPT_QMP_CONNECT_FAILED"))?;
    let restore =
        super::target_runtime::execute_target_restore_with_resume(&mut conn, target, tag, false)
            .map_err(fail("TARGET_ATTEMPT_RESTORE_FAILED"))?;
    if restore.get("acceptance_eligible").and_then(Value::as_bool) != Some(true) {
        return Err(ReceiptFailure::detail(
            "TARGET_ATTEMPT_RESTORE_FAILED",
            restore
                .get("blocking_reason")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
        ));
    }
    require_qmp_status(
        &mut conn,
        false,
        &["paused", "prelaunch", "restore-vm"],
        "TARGET_ATTEMPT_POST_RESTORE",
    )
    .map_err(fail("TARGET_ATTEMPT_RESTORED_STATE_INVALID"))?;

    // VM snapshot restore check: the restored RAM is the target's own Kernel.
    let recorded = target
        .pointer("/artifact_stream/paused_kernel_load")
        .cloned()
        .unwrap_or(Value::Null);
    let mut kernel =
        crate::qemu::run::persistent_target_kernel::persistent_target_exact_kernel_v1()
            .map_err(fail("TARGET_ATTEMPT_KERNEL_INPUT_INVALID"))?;
    if recorded.get("raw_kernel_sha256").and_then(Value::as_str)
        != Some(hex::encode(kernel.raw_kernel_sha256()).as_str())
        || recorded.get("kernel_elf_sha256").and_then(Value::as_str)
            != Some(hex::encode(kernel.kernel_elf_sha256()).as_str())
    {
        return Err(ReceiptFailure::code(
            "TARGET_ATTEMPT_KERNEL_CHANGED_SINCE_TARGET_START",
        ));
    }
    let backend_path = target
        .pointer("/host_mappable_ram/backend_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ReceiptFailure::code("TARGET_ATTEMPT_SESSION_FIELD_MISSING"))?;
    let (backend, ram_identity) = open_exact_host_ram_backend(
        Path::new(backend_path),
        autogenesis_host_ram_backend_size_bytes(),
    )
    .map_err(fail("TARGET_ATTEMPT_HOST_RAM_IDENTITY_INVALID"))?;
    let verified_bytes = kernel
        .verify_paused_ram_load(&backend)
        .map_err(fail("TARGET_ATTEMPT_RESTORED_KERNEL_RAM_MISMATCH"))?;
    let authority = kernel
        .take_initial_export_authority()
        .ok_or_else(|| ReceiptFailure::code("TARGET_ATTEMPT_INITIAL_EXPORT_AUTHORITY_MISSING"))?;
    let (parent, leaf, generation, generation_bytes, generation_id) =
        generation_from_file(&target_root, ram_identity)?;
    let custody = InitialExportRamReaderCustodyV1::from_retained(
        backend,
        parent,
        leaf,
        generation,
        generation_bytes,
        ram_identity.3,
        ram_identity.4,
    )
    .map_err(fail("TARGET_ATTEMPT_CUSTODY_INVALID"))?;

    let restore_digest = sha256_json(&restore);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let attempt_id = format!(
        "sha256:{}",
        hex::encode(
            Sha256::new()
                .chain_update(PERSISTENT_TARGET_ATTEMPT_SCHEMA.as_bytes())
                .chain_update(format!("\0{run_id}\0{seq}\0{restore_digest}\0{nanos}").as_bytes())
                .finalize()
        )
    );
    let attempts = target_root.join(ATTEMPTS_DIR);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&attempts)
        .map_err(fail("TARGET_ATTEMPT_DIRECTORY_INVALID"))?;
    let dir = attempts.join(format!("{seq:03}-{}", &attempt_id[7..19]));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(fail("TARGET_ATTEMPT_DIRECTORY_INVALID"))?;
    let dir = fs::canonicalize(dir).map_err(fail("TARGET_ATTEMPT_DIRECTORY_INVALID"))?;

    conn.send_execute_with_response("cont", None, "cont", Duration::from_secs(5))
        .map_err(fail("TARGET_ATTEMPT_QMP_CONT_FAILED"))?;
    require_qmp_status(&mut conn, true, &["running"], "TARGET_ATTEMPT_POST_CONT")
        .map_err(fail("TARGET_ATTEMPT_QMP_CONT_FAILED"))?;
    let execution_epoch = Instant::now();
    let start_digest = persistent_target_process_start_identity_digest(process_start_identity);
    let endpoint_digest =
        persistent_target_endpoint_binding_digest(run_id, qmp_endpoint, serial_log);
    let runtime = PersistentTargetRuntimeV1 {
        started: PersistentTargetExecutionV1 {
            run_id: run_id.to_string(),
            pid,
            process_start_identity: process_start_identity.to_string(),
            process_start_identity_digest: super::target_artifact_stream_receipt::hex_digest(
                &start_digest,
            )
            .map_err(fail("TARGET_ATTEMPT_CUSTODY_INVALID"))?,
            endpoint_binding_digest: super::target_artifact_stream_receipt::hex_digest(
                &endpoint_digest,
            )
            .map_err(fail("TARGET_ATTEMPT_CUSTODY_INVALID"))?,
            execution_epoch,
            loaded: Arc::new(PersistentTargetLoadedExportV1 {
                authority,
                ram_identity,
            }),
        },
    };
    let paused_load = json!({
        "schema": "kagiroi.autogenesis.persistent_target_paused_kernel_load.v1",
        "raw_kernel_sha256": hex::encode(kernel.raw_kernel_sha256()),
        "kernel_elf_sha256": hex::encode(kernel.kernel_elf_sha256()),
        "artifact_binding_digest": kernel.artifact_binding_digest(),
        "verified_bytes": verified_bytes,
        "verified_after": "snapshot_restore_before_cont",
    });
    let record = json!({
        "schema": PERSISTENT_TARGET_ATTEMPT_SCHEMA,
        "run_id": run_id,
        "attempt_id": attempt_id,
        "seq": seq,
        "previous_attempt_id": previous_attempt_id,
        "invalidates_previous_attempt": previous_attempt_id.is_some(),
        "invalidation_scope": "reader_custody_ack_cursor_and_receipts_of_previous_attempts",
        "baseline_point": PERSISTENT_TARGET_BASELINE_POINT,
        "baseline_tag": tag,
        "restore_receipt_digest": restore_digest,
        "restore": {
            "backend": restore.get("backend"),
            "command": restore.get("command"),
            "resume_deferred_to_owner": true,
            "acceptance_eligible": restore.get("acceptance_eligible"),
        },
        "vm_snapshot_restore_verification": {
            "kernel_ram_matches_target_start": true,
            "paused_kernel_load": paused_load,
        },
        "qmp_status_before_cont": "stopped",
        "role": "attempt_identity_record",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    });
    write_json(&dir.join("attempt.json"), &record)
        .map_err(fail("TARGET_ATTEMPT_RECORD_WRITE_FAILED"))?;
    Ok(TargetAttemptV1 {
        attempt_id,
        dir,
        record,
        runtime,
        custody: Some(custody),
        generation_path: target_root.join(HOST_RAM_GENERATION_LEAF),
        generation_id,
        paused_load,
    })
}

impl TargetAttemptV1 {
    fn take_custody(&mut self) -> AttemptResult<InitialExportRamReaderCustodyV1> {
        // One reader per attempt: a consumed custody is never handed out twice.
        self.custody
            .take()
            .ok_or_else(|| ReceiptFailure::code("TARGET_ATTEMPT_READER_ALREADY_CONSUMED"))
    }

    pub(super) fn expectation(&self) -> PersistentTargetReceiptExpectation {
        PersistentTargetReceiptExpectation {
            run_id: self.runtime.started.run_id.clone(),
            qemu_process_id: self.runtime.started.pid,
            process_start_identity_digest: hex::encode(
                self.runtime.started.process_start_identity_digest,
            ),
            endpoint_binding_digest: hex::encode(self.runtime.started.endpoint_binding_digest),
            attempt_id: Some(self.attempt_id.clone()),
        }
    }

    /// The fresh boot of this attempt streams and ACKs its first two chunks.
    pub(super) fn run_two_chunk_window(&mut self) -> AttemptResult<Value> {
        let custody = self.take_custody()?;
        let window_dir = self.dir.join("two-chunk");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&window_dir)
            .map_err(fail("TARGET_ATTEMPT_DIRECTORY_INVALID"))?;
        let report = crate::cmd::initial_export::capture_initial_export_diagnostic_window(
            window_dir.clone(),
            Arc::new(AtomicBool::new(false)),
            PERSISTENT_TARGET_ARTIFACT_STREAM_WINDOW,
            &self.runtime,
            custody,
        )
        .map_err(fail("TARGET_ATTEMPT_TWO_CHUNK_WINDOW_FAILED"))?;
        let path = chunk_roundtrip_path(&window_dir, &report).map_err(ReceiptFailure::code)?;
        let file_sha256 =
            sha256_file(&path).map_err(fail("TARGET_ATTEMPT_RECORD_DIGEST_FAILED"))?;
        let receipt = two_chunk_guest_receipt_value(TwoChunkReceiptInput {
            run_id: &self.runtime.started.run_id,
            attempt_id: Some(&self.attempt_id),
            generation_path: &self.generation_path,
            generation_id: &self.generation_id,
            paused_load: &self.paused_load,
            path: &path,
            file_sha256: &file_sha256,
            report,
        });
        verify_persistent_target_guest_receipt(&receipt, &self.expectation())
            .map_err(ReceiptFailure::code_owned)?;
        if !durable_chunk_roundtrip_matches(&receipt) {
            return Err(ReceiptFailure::code("TARGET_ATTEMPT_RECORD_NOT_DURABLE"));
        }
        Ok(receipt)
    }

    /// Run one existing operation window (presentable surface, hello hotload)
    /// over this attempt's fresh stream. Serial input goes only through the
    /// window's own predefined commands to the target this run owns.
    pub(super) fn run_operation_window<W: InitialExportOperationWindow>(
        &mut self,
        window: W,
        timeout: Duration,
    ) -> AttemptResult<AttemptOperationV1> {
        let custody = self.take_custody()?;
        let name = window.name();
        let window_dir = self.dir.join(name);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&window_dir)
            .map_err(fail("TARGET_ATTEMPT_DIRECTORY_INVALID"))?;
        // The chunk and its record metadata must be durable together before ACK.
        let sink = kagiroi_artifact_stream_host::rooted_io::RootedEvidenceSink::new(
            "persistent-target-attempt-record",
        );
        let report = capture_initial_export_operation_with_sink_once(
            window_dir.clone(),
            Arc::new(AtomicBool::new(false)),
            timeout,
            &self.runtime,
            custody,
            window,
            sink,
        )
        .map_err(fail("TARGET_ATTEMPT_OPERATION_WINDOW_FAILED"))?;
        let export = report
            .pointer("/binding/export_identity_digest")
            .and_then(Value::as_str)
            .filter(|value| super::target_artifact_stream_receipt::is_lower_hex_64(value))
            .ok_or_else(|| ReceiptFailure::code("TARGET_ATTEMPT_EXPORT_IDENTITY_MISSING"))?
            .to_string();
        let chunk_dir = window_dir.join("klog2/initial-export").join(export);
        let report_path = chunk_dir.join(format!("{name}-window-diagnostic.json"));
        let bytes = fs::read(&report_path).map_err(fail("TARGET_ATTEMPT_RECORD_NOT_DURABLE"))?;
        if serde_json::from_slice::<Value>(&bytes).ok().as_ref() != Some(&report) {
            return Err(ReceiptFailure::code("TARGET_ATTEMPT_RECORD_NOT_DURABLE"));
        }
        Ok(AttemptOperationV1 {
            report,
            report_sha256: format!("sha256:{}", hex::encode(Sha256::digest(&bytes))),
            report_path,
            chunk_dir,
        })
    }

    pub(super) fn bound_run_id(&self) -> &str {
        &self.runtime.started.run_id
    }
}

/// `wayland.presentable_surface.v1` over this attempt's durable chunks only.
pub(super) fn presentable_surface_audit(chunk_dir: &Path) -> AttemptResult<Value> {
    let audit = crate::cmd::klog2::audit_gate_value(
        chunk_dir,
        crate::cmd::klog2::Klog2AuditGate::PresentableSurface,
    )
    .map_err(fail("TARGET_ATTEMPT_PRESENTABLE_SURFACE_AUDIT_FAILED"))?;
    if audit.get("verdict").and_then(Value::as_str) != Some("pass") {
        return Err(ReceiptFailure::detail(
            "TARGET_ATTEMPT_PRESENTABLE_SURFACE_AUDIT_NOT_PASS",
            audit
                .get("primary_blocker")
                .map(Value::to_string)
                .unwrap_or_default(),
        ));
    }
    Ok(audit)
}
