//! Read-only binding of a broker decision to its original guest custody and
//! real singleflight receipt. Guest completion and the broker verdict are
//! distinct facts: unsupported mixed verdicts stay preserved and blocked.
use super::{
    failure::Failed, launch::Launch, prebound::Frozen, qemu_profile::Selection,
    terminal::Successful, workload::Workload,
};
use crate::{docgen, evidence, fsio, hostproc, protected_data as data, scheduler::Active};
use serde_json::{Value, json};
use std::{cell::Cell, io, path::Path};

#[derive(Clone, Copy)]
pub(super) enum Custody<'a> {
    Successful(&'a Successful),
    Failed(&'a Failed),
}
struct Facts {
    status: &'static str,
    blocked: bool,
    reason: &'static str,
    verdict_exit: i32,
    controller: Value,
    runtime: Value,
    failure: Value,
}
impl Custody<'_> {
    fn facts(self, frozen: &Frozen, launch: &Launch, deadline: u64) -> io::Result<Facts> {
        Ok(match self {
            Self::Successful(closed) => {
                closed.check(frozen, launch, deadline)?;
                Facts {
                    status: "done",
                    blocked: false,
                    reason: "not_applicable",
                    verdict_exit: 0,
                    controller: closed.blob().json()?["controller"].clone(),
                    runtime: closed.runtime().value().clone(),
                    failure: json!({"required":false,"contract":"not_applicable"}),
                }
            }
            Self::Failed(closed) => {
                closed.check(frozen, launch, deadline)?;
                Facts {
                    status: "awaiting_review",
                    blocked: true,
                    reason: closed.reason(),
                    verdict_exit: closed.exit_code(),
                    controller: closed.blob().json()?["controller"].clone(),
                    runtime: launch.inputs().projection().json()?,
                    failure: closed.binding(),
                }
            }
        })
    }
}
fn invalid() -> io::Error {
    data::invalid("native_guest_original_result_invalid_or_changed")
}

/// The dedicated result amendments of each backend. QEMU keeps its existing
/// field names; Containerization never borrows them.
pub(crate) struct IdentityKeys {
    pub digest: &'static str,
    pub in_identity: &'static str,
    pub local_actual: &'static str,
    pub failure: &'static str,
}
pub(crate) fn identity_keys(workload: Workload) -> IdentityKeys {
    match workload {
        Workload::QemuHvf(_) => IdentityKeys {
            digest: "qemu_guest_projection_digest",
            in_identity: "qemu_guest_projection_in_identity",
            local_actual: "qemu_guest_contained_local_actual",
            failure: "qemu_guest_consumer_failure",
        },
        Workload::Containerization(_) => IdentityKeys {
            digest: "containerization_projection_digest",
            in_identity: "containerization_projection_in_identity",
            local_actual: "containerization_native_local_actual",
            failure: "containerization_native_failure",
        },
    }
}
/// The live owner adds `execution.phase_timing_v1` (plan §12.29). It is a
/// diagnostic only: its fixed non-proof flags are checked and it is removed
/// before the seed key comparison. No verdict reads its timings.
fn without_phase_timing(execution: &Value) -> io::Result<Value> {
    let mut execution = execution.clone();
    let Some(object) = execution.as_object_mut() else {
        return Err(invalid());
    };
    if let Some(phase) = object.remove("phase_timing_v1")
        && (phase["role"] != "diagnostic_fallback"
            || phase["acceptance_eligible"] != false
            || phase["release_proof"] != false
            || phase["clock"] != "monotonic_ms")
    {
        return Err(invalid());
    }
    Ok(execution)
}
fn keys_match(value: &Value, seed: &Value) -> bool {
    seed.as_object()
        .is_some_and(|s| data::keys(value, &s.keys().map(String::as_str).collect::<Vec<_>>()))
}

/// The result bytes belong to the caller's held signed publication. This
/// object additionally retains the original child receipt and never adopts a
/// replacement baseline on a later check.
pub(super) struct Observed {
    pub value: Value,
    child: Option<data::HeldBlob>,
    deadline: u64,
    invalidated: Cell<bool>,
}
impl Observed {
    pub(super) fn open(
        active: &Active,
        frozen: &Frozen,
        launch: &Launch,
        bytes: &[u8],
        custody: Custody<'_>,
        deadline: u64,
    ) -> io::Result<Self> {
        let value = data::unique_json(bytes)?;
        let facts = custody.facts(frozen, launch, deadline)?;
        common(active, frozen, launch, &value, &facts)?;
        let child = if facts.reason == "broker_interrupted" {
            // Flight::singleflight returns before writing a child receipt on
            // a captured managed signal. interrupted_owner leaves both the
            // wrapper and child reference absent. No other missing-child
            // shape can borrow this exception.
            if facts.controller["interrupted_by"].as_i64().is_none()
                || !value["execution"]["wrapper_exit_code"].is_null()
                || value["child_receipt"] != json!({"path":"","digest":"","verified":false})
            {
                return Err(invalid());
            }
            None
        } else {
            let raw = value["child_receipt"]["path"]
                .as_str()
                .ok_or_else(invalid)?;
            let path = Path::new(raw);
            let workspace = Path::new(
                active.value["owner_repo_root"]
                    .as_str()
                    .ok_or_else(invalid)?,
            );
            let scope = format!("broker-{}", active.action.get(..16).ok_or_else(invalid)?);
            if !workspace.is_absolute()
                || data::normalized(workspace)?.as_os_str() != workspace.as_os_str()
                || !path.is_absolute()
                || data::normalized(path)?.as_os_str() != path.as_os_str()
                || path.parent().map(Path::as_os_str)
                    != Some(workspace.join("out/run/build-singleflight").as_os_str())
                || !path
                    .file_name()
                    .and_then(|p| p.to_str())
                    .is_some_and(|p| p.ends_with(&format!("-{scope}-{}.json", active.pid)))
            {
                return Err(invalid());
            }
            Some(data::Blob::read(path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?.hold()?)
        };
        let observed = Self {
            value,
            child,
            deadline,
            invalidated: Cell::new(false),
        };
        observed.check(active, frozen, launch, custody, deadline)?;
        Ok(observed)
    }

    pub(super) fn check(
        &self,
        active: &Active,
        frozen: &Frozen,
        launch: &Launch,
        custody: Custody<'_>,
        deadline: u64,
    ) -> io::Result<()> {
        if self.invalidated.get() {
            return Err(invalid());
        }
        let result = (|| {
            let deadline = deadline.min(self.deadline);
            if hostproc::monotonic_ms() >= deadline {
                return Err(invalid());
            }
            let facts = custody.facts(frozen, launch, deadline)?;
            common(active, frozen, launch, &self.value, &facts)?;
            if let Some(child) = &self.child {
                if !child.unchanged() {
                    return Err(invalid());
                }
                let scope = format!("broker-{}", active.action.get(..16).ok_or_else(invalid)?);
                let observed = crate::flight::validate_child_receipt(
                    &child.blob,
                    facts.verdict_exit,
                    &scope,
                    &evidence::CaptureJson::default(),
                    active.pid,
                )
                .ok_or_else(invalid)?;
                let raw = child.blob.json()?;
                if self.value["child_receipt"]
                    != json!({
                        "path":child.blob.path,"digest":child.blob.digest.strip_prefix("sha256:").ok_or_else(invalid)?,"verified":true
                    })
                    || self.value["execution"]["wrapper_exit_code"] != facts.verdict_exit
                    || raw["execution_v1"]["wrapper_exit_code"] != facts.verdict_exit
                    || raw["execution_v1"]["wrapped_command_exit_code"]
                        != facts.controller["exit_code"]
                    || raw["command"] != self.value["command"]
                    || raw["timed_out"] != facts.controller["timed_out"]
                    || raw["timing_v1"]["clock_discontinuous"] != false
                    || raw["timing_v1"]["host_suspended"] == true
                    || observed.0 != facts.status
                    || observed.1 != facts.blocked
                    || observed.2 != facts.reason
                    || !child.unchanged()
                {
                    return Err(invalid());
                }
            } else if facts.reason != "broker_interrupted"
                || facts.controller["interrupted_by"].as_i64().is_none()
                || !self.value["execution"]["wrapper_exit_code"].is_null()
                || self.value["child_receipt"] != json!({"path":"","digest":"","verified":false})
            {
                return Err(invalid());
            }
            custody.facts(frozen, launch, deadline)?;
            if hostproc::monotonic_ms() >= deadline
                || self.child.as_ref().is_some_and(|c| !c.metadata_unchanged())
            {
                return Err(invalid());
            }
            Ok(())
        })();
        if result.is_err() {
            self.invalidated.set(true);
        }
        result
    }

    pub(super) fn child(&self) -> Option<&data::Blob> {
        self.child.as_ref().map(|held| &held.blob)
    }
}

fn common(
    active: &Active,
    frozen: &Frozen,
    launch: &Launch,
    value: &Value,
    facts: &Facts,
) -> io::Result<()> {
    let seed = &active.value["result_seed"];
    let pre = frozen.blob().json()?;
    let projection = launch.inputs().projection().json()?;
    let keys = identity_keys(frozen.workload());
    let command = match frozen.workload() {
        Workload::QemuHvf(workload) => {
            let selected = Selection::new(workload);
            let text = |key: &str| projection[key].as_str().ok_or_else(invalid);
            json!([
                text("xtask_path")?,
                "--arch",
                "aarch64",
                selected.selector(),
                "capture",
                "--workload-root",
                text("workload_root")?,
                "--manifest-sha256",
                text("manifest_sha256")?
                    .strip_prefix("sha256:")
                    .ok_or_else(invalid)?,
                "--evidence-root",
                text("evidence_root")?
            ])
        }
        Workload::Containerization(_) => {
            crate::containerization_projection::session::validate_projection(
                &projection,
                &active.generation,
            )?;
            projection["command"].clone()
        }
    };
    if !keys_match(value, seed)
        || value["schema"] != "kagiroi.build_flight_broker.v1"
        || value["contract"] != "BuildFlightBrokerV1"
        || value.get("role").is_some()
        || value["status"] != facts.status
        || value["blocked"] != facts.blocked
        || value["blocking_reason"] != facts.reason
        || !keys_match(
            &without_phase_timing(&value["execution"])?,
            &seed["execution"],
        )
        || value["execution"]["role"] != "owner"
        || value["execution"]["pid"] != active.pid
        || value["execution"]["exit_code"] != facts.verdict_exit
        || value["execution"]["preflight_ms"] != seed["execution"]["preflight_ms"]
        || value["execution"]["queue_wait_ms"].as_u64().is_none()
        || value["execution"]["request_elapsed_ms"].as_u64().is_none()
        || !value["execution"]["join_wait_ms"].is_null()
        || value["generatedAt"].as_str().is_none_or(str::is_empty)
        || value["action_identity"] != seed["action_identity"]
        || value["action_identity"]["digest"] != active.action
        || value["action_identity"]["invocation_digest"] != pre["invocation_digest"]
        || value["action_identity"]["semantic_env_digest"] != pre["semantic_env_digest"]
        || value["action_identity"]["execution_class"] != active.execution_class
        || value["action_identity"]["execution_class_in_identity"] != true
        || value["action_identity"][keys.digest] != projection["projection_digest"]
        || value["action_identity"][keys.in_identity] != true
        || value["action_identity"]["secret_authority_in_identity"] != false
        || value["request_metadata"]["execution_class"] != active.execution_class
        || value["command"] != command
        || seed["command"] != command
        || value["lease"]
            != json!({"epoch":active.epoch,"owner_pid":active.pid,"owner_nonce":active.nonce,"fenced":true})
        || value["source_generation"]
            != json!({"algorithm":"sha256","before":active.generation,"after":active.generation,"unchanged":true,"stable":true,"continuity_accepted":true})
        || value["authorized_source_transition"] != docgen::Evidence::default().transition
        || value["secret_authority"]
            != data::unique_json(evidence::SECRET_AUTHORITY_ABSENT.as_bytes())?
        || value["publication_complete"] != false
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
        || value["stale_owner_recovered"]
            != seed["request_metadata"]["scheduler_wait_v1"]["recovery_complete"]
    {
        return Err(invalid());
    }
    let mut metadata = seed["request_metadata"].clone();
    metadata[keys.local_actual] = facts.runtime.clone();
    metadata[keys.failure] = facts.failure.clone();
    if facts.reason != "broker_interrupted" {
        // publish_owner advances only this fixed transition pair after the
        // Active seed. interrupted_owner bypasses that transition and keeps
        // the original wait record. Neither path adopts arbitrary metadata.
        metadata["scheduler_wait_v1"]["wait_phase"] = json!("owner_terminal_publication_lock");
        metadata["scheduler_wait_v1"]["deadline_kind"] =
            json!("bounded_terminal_publication_transition");
    }
    if value["request_metadata"] != metadata {
        return Err(invalid());
    }
    let capture = evidence::CaptureJson::default();
    for (key, expected) in [
        ("captured_stdout_v1", capture.stdout),
        ("captured_stdout_producer_v1", capture.producer),
        ("captured_stdout_transaction_v2", capture.transaction),
    ] {
        if value[key] != data::unique_json(expected.as_bytes())? {
            return Err(invalid());
        }
    }
    // Preserve every renderer field not explicitly permitted to change after
    // the original Active. In particular no auth, capture, feedback or docgen
    // claim can be introduced by a result with otherwise matching identity.
    // Flight binds the exact docgen stage-publish receipt name once the owner
    // lane is set up (bash `docgen_stage_publish_receipt`); the seed was
    // rendered before that. Only that one empty not_applicable path is added.
    let stage = &value["docgen_stage_publish"];
    let stage_path = Path::new(stage["path"].as_str().ok_or_else(invalid)?);
    if seed["docgen_stage_publish"] != json!({"digest":"","path":"","status":"not_applicable"})
        || !data::keys(stage, &["digest", "path", "status"])
        || stage["digest"] != ""
        || stage["status"] != "not_applicable"
        || !stage_path.is_absolute()
        || data::normalized(stage_path)?.as_os_str() != stage_path.as_os_str()
        || !stage_path.ends_with(
            Path::new("kagiroi/build-broker/flights")
                .join(&active.action)
                .join("docgen-stage-publish.json"),
        )
    {
        return Err(invalid());
    }
    for (key, original) in seed.as_object().ok_or_else(invalid)? {
        if !matches!(
            key.as_str(),
            "generatedAt"
                | "status"
                | "blocked"
                | "blocking_reason"
                | "request_metadata"
                | "source_generation"
                | "execution"
                | "child_receipt"
                | "stale_owner_recovered"
                | "docgen_stage_publish"
        ) && value[key] != *original
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
