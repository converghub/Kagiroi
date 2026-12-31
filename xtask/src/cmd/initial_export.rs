//! One bounded capture of the guest's exported trace: the file that backs the
//! guest's memory, its owner and cleanup, and the reader of the exported ring.
use crate::qemu::run::Aarch64VmRam;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

mod ram_backend;
#[cfg(unix)]
mod reader;
mod stream;
#[cfg(all(test, unix))]
mod tests;

use ram_backend::RamBackendLease;
#[cfg(unix)]
pub(crate) use reader::InitialExportRamReaderCustodyV1;
#[cfg(unix)]
pub(crate) use stream::{
    HomePersistObservation, HomeRecordSeen, InitialExportHelloMode, archive_exec_observation,
    capture_initial_export_dawn_ready_once, capture_initial_export_diagnostic_window,
    capture_initial_export_gpu_probe_once, capture_initial_export_hello_hotload_once,
    capture_initial_export_hello_probe_once, capture_initial_export_keyboard_probe_once,
    capture_initial_export_mmio_probe_once, capture_initial_export_once,
    capture_initial_export_presentable_surface_probe_once,
    capture_initial_export_storage_file_once, capture_initial_export_window_with_publication,
    dawn_boot_timing_window, initial_export_gpu_expected_operation,
    initial_export_hello_expected_operation, initial_export_mmio_expected_operation,
    initial_export_presentable_surface_expected_operation_for,
};
#[cfg(all(test, unix))]
pub(crate) use tests::exercise_initial_export_capture_fixture;

const RAM_BACKEND_ID: &str = "kagiroi_artifact_stream_ram";

/// Where the memory file is read and checked. A producer uses
/// `admitted_ram_backend_path`.
fn ram_backend_path(artifact_dir: &Path) -> PathBuf {
    artifact_dir.join("klog2").join(
        crate::paths::target_resource_paths::TargetResourceFile::ArtifactStreamPrimaryRam
            .file_name_for_observation(),
    )
}

/// The memory file a producer may create or name in a QEMU
/// `memory-backend-file`; rejects a tool-owned `out/` subtree.
pub(crate) fn admitted_ram_backend_path(artifact_dir: &Path) -> Result<PathBuf> {
    crate::paths::target_resource_paths::TargetResourceFile::ArtifactStreamPrimaryRam
        .admit_for_creation(&artifact_dir.join("klog2"))
}

fn json_digest(value: &Value) -> Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(value)?)))
}

/// The checkout's commit, read without the caller's git configuration or hooks.
pub(crate) fn workspace_head() -> Result<String> {
    let output = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(["rev-parse", "--verify", "HEAD"])
        .stdin(std::process::Stdio::null())
        .output()
        .context("read the checkout's commit")?;
    let head = String::from_utf8(output.stdout)?;
    let head = head.trim_end_matches('\n');
    if !output.status.success() || head.len() != 40 || !head.bytes().all(|b| b.is_ascii_hexdigit())
    {
        bail!("INITIAL_EXPORT_CAPTURE_WORKSPACE_HEAD_INVALID");
    }
    Ok(head.to_owned())
}

/// Creates the memory file in a capture's own new directory, and returns it with
/// the QEMU arguments that use it and the lease that alone may empty it.
pub(crate) fn prepare_initial_export_capture(
    artifact_dir: &Path,
    profile: Aarch64VmRam,
) -> Result<(PathBuf, Vec<String>, CaptureRamLease)> {
    admitted_ram_backend_path(artifact_dir)?;
    let klog2 = artifact_dir.join("klog2");
    fs::create_dir_all(&klog2).with_context(|| format!("create {}", klog2.display()))?;
    let (backend, inner) = ram_backend::prepare(artifact_dir, profile.bytes())?;
    let qemu_extra = vec![
        "-object".to_string(),
        format!(
            "memory-backend-file,id={RAM_BACKEND_ID},mem-path={},size={}M,share=on",
            backend.display(),
            profile.mib()
        ),
        "-numa".to_string(),
        format!("node,memdev={RAM_BACKEND_ID}"),
    ];
    let lease = CaptureRamLease::from_inner(artifact_dir, inner);
    Ok((backend, qemu_extra, lease))
}

const RAM_CLEANUP_RECORD_PREFIX: &str = "artifact-stream-primary-ram-cleanup";

fn cleanup_receipt_digest(value: &Value) -> String {
    let encoded = value.to_string();
    hex::encode(Sha256::digest(encoded.as_bytes()))
}

#[derive(Clone, Debug)]
pub(crate) struct CaptureRamReceipt {
    #[cfg(test)]
    path: PathBuf,
    value: Value,
}

impl CaptureRamReceipt {
    pub(crate) fn blocked(&self) -> bool {
        self.value.get("blocked").and_then(Value::as_bool) != Some(false)
    }

    pub(crate) fn blocking_reason(&self) -> Option<&str> {
        self.value.get("blocking_reason").and_then(Value::as_str)
    }

    pub(crate) fn binding_json(&self) -> Value {
        json!({
            "schema": "kagiroi.initial_export.ram_cleanup_binding.v1",
            "embedded_receipt": self.value.clone(),
            "receipt_digest": self.value.get("receipt_digest"),
            "generation_id": self.value.get("generation_id"),
            "receipt_locator": {
                "role": "diagnostic_only",
                "leaf": self.value.get("receipt_leaf"),
                "retained_directory_identity": self.value.get("receipt_directory_identity"),
                "ambient_path_authoritative": false,
            },
            "status": self.value.get("status"),
            "blocked": self.value.get("blocked"),
            "blocking_reason": self.value.get("blocking_reason"),
            "payload_retained": self.value.get("payload_retained"),
            "acceptance_eligible": false,
            "release_proof": false,
        })
    }
}

pub(crate) struct CaptureRamLease {
    artifact_dir: PathBuf,
    inner: Option<RamBackendLease>,
    closeout_attempted: bool,
    pre_runtime_cleanup_on_drop: bool,
}

impl CaptureRamLease {
    #[cfg(unix)]
    pub(crate) fn initial_export_reader_custody(&self) -> Result<InitialExportRamReaderCustodyV1> {
        self.inner
            .as_ref()
            .context("initial-export RAM cleanup owner missing")?
            .initial_export_reader_custody()
    }

    fn from_inner(artifact_dir: &Path, inner: RamBackendLease) -> Self {
        Self {
            artifact_dir: artifact_dir.to_path_buf(),
            inner: Some(inner),
            closeout_attempted: false,
            pre_runtime_cleanup_on_drop: true,
        }
    }

    fn transfer_to_runtime_custody(&mut self) {
        self.pre_runtime_cleanup_on_drop = false;
    }

    pub(crate) fn closeout(
        &mut self,
        terminal_kind: &str,
        qemu_run_attempted: bool,
        qemu_child_spawned: Option<bool>,
        qemu_child_terminal_observed: Option<bool>,
        capture_worker_joined: bool,
        strict_backend_snapshot_released: bool,
    ) -> Result<CaptureRamReceipt> {
        if self.closeout_attempted {
            bail!("ArtifactStream primary RAM backend closeout already attempted");
        }
        self.closeout_attempted = true;
        let inner = self
            .inner
            .as_mut()
            .context("ArtifactStream primary RAM backend cleanup lease missing")?;
        let cleanup_result = inner.cleanup();
        let payload_retained = inner.payload_retained();
        let blocked = cleanup_result.is_err();
        let blocking_reason = if blocked {
            "primary_ram_backend_cleanup_failed"
        } else {
            "not_applicable"
        };
        let (cleanup, cleanup_error) = match cleanup_result {
            Ok(cleanup) => (Some(cleanup), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        };
        Ok(self.publish_receipt(
            terminal_kind,
            qemu_run_attempted,
            qemu_child_spawned,
            qemu_child_terminal_observed,
            capture_worker_joined,
            strict_backend_snapshot_released,
            true,
            cleanup,
            cleanup_error,
            payload_retained,
            blocked,
            blocking_reason,
        ))
    }

    fn retain_without_cleanup(
        &mut self,
        terminal_kind: &str,
        qemu_run_attempted: bool,
        qemu_child_spawned: Option<bool>,
        qemu_child_terminal_observed: Option<bool>,
        capture_worker_joined: bool,
        strict_backend_snapshot_released: bool,
    ) -> Result<CaptureRamReceipt> {
        if self.closeout_attempted {
            bail!("ArtifactStream primary RAM backend closeout already attempted");
        }
        self.closeout_attempted = true;
        let payload_retained = self
            .inner
            .as_ref()
            .context("ArtifactStream primary RAM backend cleanup lease missing")?
            .payload_retained();
        Ok(self.publish_receipt(
            terminal_kind,
            qemu_run_attempted,
            qemu_child_spawned,
            qemu_child_terminal_observed,
            capture_worker_joined,
            strict_backend_snapshot_released,
            false,
            None,
            None,
            payload_retained,
            true,
            "primary_ram_backend_lifecycle_not_terminal",
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_receipt(
        &mut self,
        terminal_kind: &str,
        qemu_run_attempted: bool,
        qemu_child_spawned: Option<bool>,
        qemu_child_terminal_observed: Option<bool>,
        capture_worker_joined: bool,
        strict_backend_snapshot_released: bool,
        cleanup_attempted: bool,
        cleanup: Option<Value>,
        cleanup_error: Option<String>,
        payload_retained: bool,
        blocked: bool,
        blocking_reason: &str,
    ) -> CaptureRamReceipt {
        let inner = self
            .inner
            .as_mut()
            .expect("primary RAM backend receipt ownership checked before closeout");
        let generation_id = inner.generation_id_hex();
        let closeout_stage = match (
            qemu_child_terminal_observed == Some(true),
            capture_worker_joined,
        ) {
            (true, true) => "after_qemu_return_and_capture_scope_closeout",
            (false, true) => "after_capture_scope_closeout_before_qemu",
            _ => "owner_scope_exit_fallback",
        };
        let tombstone_leaf = format!("{RAM_CLEANUP_RECORD_PREFIX}-{generation_id}.json");
        let receipt_directory_identity = inner.retained_parent_identity_json();
        let mut tombstone = json!({
            "schema": "kagiroi.initial_export.ram_cleanup.v1",
            "contract": "klog2.artifact_stream.v1",
            "role": "host_ram_backend_cleanup_tombstone",
            "complete": true,
            "status": if blocked { "blocked" } else { "done" },
            "blocked": blocked,
            "blocking_reason": blocking_reason,
            "generation_id": generation_id.clone(),
            "receipt_leaf": tombstone_leaf.clone(),
            "receipt_directory_identity": receipt_directory_identity,
            "receipt_locator_contract": "retained_directory_identity_plus_leaf",
            "ambient_receipt_path_authoritative": false,
            "terminal_kind": terminal_kind,
            "closeout_stage": closeout_stage,
            "qemu_run_attempted": qemu_run_attempted,
            "qemu_child_spawned": qemu_child_spawned,
            "qemu_child_terminal_observed": qemu_child_terminal_observed,
            "capture_scope_closed": capture_worker_joined,
            "capture_worker_joined": capture_worker_joined,
            "strict_backend_snapshot_released": strict_backend_snapshot_released,
            "payload_retained": payload_retained,
            "extracted_artifacts_retained": capture_worker_joined,
            "cleanup_attempted": cleanup_attempted,
            "acceptance_eligible": false,
            "release_proof": false,
            "cleanup": cleanup,
            "cleanup_error": cleanup_error,
        });
        let tombstone_path = self.artifact_dir.join("klog2").join(&tombstone_leaf);
        let receipt_digest = cleanup_receipt_digest(&tombstone);
        tombstone["receipt_digest"] = json!(receipt_digest);
        let persistence = serde_json::to_vec_pretty(&tombstone)
            .context("serialize primary RAM backend cleanup receipt")
            .and_then(|bytes| inner.publish_sibling_create_new(&tombstone_leaf, &bytes));
        if let Err(error) = persistence.as_ref() {
            tombstone["status"] = json!("blocked");
            tombstone["blocked"] = json!(true);
            tombstone["blocking_reason"] =
                json!("primary_ram_backend_cleanup_receipt_persistence_failed");
            tombstone["receipt_persistence_error"] = json!(format!("{error:#}"));
            tombstone
                .as_object_mut()
                .expect("primary RAM backend cleanup receipt is constructed as an object")
                .remove("receipt_digest");
            tombstone["receipt_digest"] = json!(cleanup_receipt_digest(&tombstone));
        }
        self.inner = None;
        if persistence.is_ok() {
            println!(
                "🧹 initial-export RAM backend closeout -> {}",
                tombstone_path.display()
            );
        } else {
            eprintln!(
                "⚠️ initial-export RAM backend closeout receipt retained in the returned binding only; diagnostic path unavailable: {}",
                tombstone_path.display()
            );
        }
        CaptureRamReceipt {
            #[cfg(test)]
            path: tombstone_path,
            value: tombstone,
        }
    }
}

impl Drop for CaptureRamLease {
    fn drop(&mut self) {
        if !self.pre_runtime_cleanup_on_drop {
            return;
        }
        let Some(inner) = self.inner.as_mut() else {
            return;
        };
        if let Err(error) = inner.cleanup() {
            eprintln!(
                "⚠️ initial-export RAM backend pre-runtime rollback failed closed: {error:#}"
            );
        }
    }
}

/// Holds the memory file for one run. The file is emptied only when the reader
/// has joined and the guest's process is known to have ended; otherwise its
/// contents stay, and the receipt says why.
pub(crate) struct CaptureRamCustody {
    lease: Option<CaptureRamLease>,
    receipt: Option<CaptureRamReceipt>,
    run_started: bool,
    reader_joined: bool,
    /// Whether the guest's process was started, and whether its end was seen.
    child: Option<(bool, bool)>,
    snapshot_held: bool,
}

impl CaptureRamCustody {
    pub(crate) fn new(mut lease: CaptureRamLease) -> Self {
        lease.transfer_to_runtime_custody();
        Self {
            lease: Some(lease),
            receipt: None,
            run_started: false,
            reader_joined: false,
            child: None,
            snapshot_held: false,
        }
    }

    pub(crate) fn run_started(&mut self) {
        self.run_started = true;
    }

    pub(crate) fn reader_joined(&mut self) {
        self.reader_joined = true;
    }

    pub(crate) fn child_state(&mut self, spawned: bool, terminal_observed: bool) {
        self.child = Some((spawned, terminal_observed));
    }

    pub(crate) fn snapshot_held(&mut self, held: bool) {
        self.snapshot_held = held;
    }

    pub(crate) fn receipt(&self) -> Option<&CaptureRamReceipt> {
        self.receipt.as_ref()
    }

    pub(crate) fn close(&mut self, terminal_kind: &str) -> Result<()> {
        let Some(mut lease) = self.lease.take() else {
            return Ok(());
        };
        let ended = self.child.is_some_and(|(spawned, terminal)| {
            crate::qemu::run::qemu_child_lifecycle_cleanup_safe(spawned, terminal)
        });
        let may_empty = !self.run_started || (self.reader_joined && ended);
        let close = if may_empty {
            CaptureRamLease::closeout
        } else {
            CaptureRamLease::retain_without_cleanup
        };
        let receipt = close(
            &mut lease,
            terminal_kind,
            self.run_started,
            self.child.map(|child| child.0),
            self.child.map(|child| child.1),
            self.reader_joined,
            !self.snapshot_held,
        )?;
        let blocked = receipt.blocked();
        let reason = receipt.blocking_reason().map(str::to_owned);
        self.receipt = Some(receipt);
        if blocked {
            bail!(
                "initial-export RAM backend cleanup receipt is blocked: {}",
                reason.as_deref().unwrap_or("unknown")
            );
        }
        Ok(())
    }
}

impl Drop for CaptureRamCustody {
    fn drop(&mut self) {
        if let Err(error) = self.close("scope_exit_fallback") {
            eprintln!("⚠️ initial-export RAM backend fallback closeout failed closed: {error:#}");
        }
    }
}
