//! A stopped fixed guest is independent of a successful capture. This reader
//! retains the original structured cleanup receipt; it grants no run, signal,
//! recovery or acceptance authority and never interprets human error text.
use super::qemu_profile::{self, Selection};
use crate::{
    hostproc,
    protected_assets::{Asset, Reader},
    protected_data as data,
};
use serde_json::{Value, json};
use std::{cell::Cell, io, path::Path};

fn invalid() -> io::Error {
    data::invalid("native_qemu_stopped_record_invalid_or_changed")
}
fn exact_bool(value: &Value, key: &str) -> io::Result<bool> {
    value.get(key).and_then(Value::as_bool).ok_or_else(invalid)
}
fn required_null(value: &Value, key: &str) -> bool {
    value.get(key).is_some_and(Value::is_null)
}

fn receipt(selection: Selection, value: &Value, prejoin: &Value, action: &str) -> io::Result<()> {
    if value["schema"] != "kagiroi.mac_graphics.guest_terminal.v1"
        || value["contract"] != selection.contract()
        || value["source_generation"] != prejoin["source_generation"]
        || value["action_id"] != action
        || value["manifest_sha256"] != prejoin["manifest_sha256"]
        || value["process_id"]
            .as_i64()
            .is_none_or(|pid| pid <= 1 || pid > i64::from(i32::MAX))
        || value["process_start_identity"]
            .as_str()
            .is_none_or(str::is_empty)
        || !value
            .get("capture")
            .is_some_and(|v| v.is_object() || v.is_null())
        || !value
            .get("capture_error")
            .is_some_and(|v| v.is_string() || v.is_null())
        || !required_null(value, "termination_error")
        || !required_null(value, "ram_cleanup_error")
        || !required_null(value, "qemu_executable_final_fence_error")
    {
        return Err(invalid());
    }
    // qemu_child_spawned is true in the terminal writer. A missing
    // terminal or a spawn-free prefix must not be inferred into this type.
    for key in [
        "qemu_child_spawned",
        "qemu_executable_final_fence",
        "child_terminal_observed",
        "child_custody_finished",
        "serial_reader_joined",
    ] {
        if !exact_bool(value, key)? {
            return Err(invalid());
        }
    }
    exact_bool(value, "actual_guest_started")?;
    for key in [
        "reader_worker_joined",
        "qemu_terminal_observed",
        "retained_ram_unlinked",
    ] {
        if !exact_bool(&value["ram_cleanup"], key)? {
            return Err(invalid());
        }
    }
    for key in [
        "acceptance_eligible",
        "release_proof",
        "direct_merge",
        "gtk_actual_surface_proven",
        "gpu_acceleration_proven",
    ] {
        if exact_bool(value, key)? {
            return Err(invalid());
        }
    }
    Ok(())
}

/// The process-start identity is the original consumer's opaque structured
/// field. It is not converted into a hostproc identity or used for signalling.
pub struct Stopped {
    record: Asset,
    value: Value,
    invalidated: Cell<bool>,
    deadline: u64,
}
impl Stopped {
    pub fn open(
        selection: Selection,
        prejoin: &Value,
        source: &str,
        action: &str,
        reader: &mut Reader,
        deadline: u64,
    ) -> io::Result<Self> {
        qemu_profile::validate_prejoin(selection, prejoin, source)?;
        if !action.strip_prefix("sha256:").is_some_and(data::hex64) {
            return Err(invalid());
        }
        let root = Path::new(prejoin["evidence_root"].as_str().ok_or_else(invalid)?);
        let record = reader.read(&root.join("guest-terminal.json"), 16 << 20, true, deadline)?;
        let raw = record.json()?;
        receipt(selection, &raw, prejoin, action)?;
        let value = json!({"schema":"kagiroi.build_broker.native_qemu_stopped.v1","contract":"NativeQemuGuestStoppedV1",
            "workload":selection.workload(),"source_generation":prejoin["source_generation"],"action_id":action,"projection_digest":prejoin["projection_digest"],
            "manifest_sha256":prejoin["manifest_sha256"],"runtime_record":{"path":record.path(),"digest":record.digest()},
            "qemu_process_id":raw["process_id"],"qemu_process_start_identity":raw["process_start_identity"],"qemu_child_spawned":true,"guest_resumed":raw["actual_guest_started"],
            "guest_cleanup_complete":true,"capture_error_present":!raw["capture_error"].is_null(),
            "capture_complete_claimed":null,"epoch_budget_met":null,
            "capture_success_proven":false,"host_descendant_containment_claim":false,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let stopped = Self {
            record,
            value,
            invalidated: Cell::new(false),
            deadline,
        };
        stopped.check(deadline)?;
        Ok(stopped)
    }
    pub fn value(&self) -> &Value {
        &self.value
    }
    pub fn bindings(&self) -> Vec<Value> {
        vec![self.record.binding()]
    }
    pub(crate) fn deadline(&self) -> u64 {
        self.deadline
    }
    pub fn check(&self, deadline: u64) -> io::Result<()> {
        let deadline = deadline.min(self.deadline);
        if self.invalidated.get() {
            return Err(invalid());
        }
        let result = self
            .record
            .unchanged(deadline)
            .and_then(|_| self.metadata_check(deadline));
        if result.is_err() {
            self.invalidated.set(true);
        }
        result
    }
    pub fn metadata_check(&self, deadline: u64) -> io::Result<()> {
        let deadline = deadline.min(self.deadline);
        if self.invalidated.get()
            || hostproc::monotonic_ms() >= deadline
            || !self.record.metadata_unchanged()
        {
            self.invalidated.set(true);
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
