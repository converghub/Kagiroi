//! A decided capture resumes only its original successful publication. The
//! journal and signed launch identify all resources; cleanup is not success.
use super::{Cleanup, capture_inputs::Inputs, capture_resources};
use crate::{
    capture::{commit, journal},
    fsio, protected_data as data,
    scheduler::Active,
};
use data::Blob;
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicI32, Ordering},
};

pub fn route(active: &Active) -> io::Result<bool> {
    let paths = capture_resources::paths(active)?;
    let value = journal::frontier(&paths.journal)?;
    Ok(matches!(
        value["state"].as_str(),
        Some("commit_ready" | "terminal")
    ))
}

pub struct Capture {
    inputs: Inputs,
    decision: Value,
    result: Blob,
    publication: Blob,
}
impl Capture {
    pub fn load(
        active_path: &Path,
        active: &Active,
        cleanup: &Cleanup,
        interrupt: &AtomicI32,
        deadline: u64,
    ) -> io::Result<Self> {
        check_progress(interrupt, deadline)?;
        let paths = capture_resources::paths(active)?;
        let decision = commit::decision(&journal::frontier(&paths.journal)?)?;
        let inputs = Inputs::load(active, &decision)?;
        let result = Blob::read(&active.result_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        let publication = Blob::read(
            &active.publication_path,
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        if decision["result_digest"] != result.digest
            || decision["publication_digest"] != publication.digest
        {
            return Err(data::invalid("native_capture_commit_owner_binding_changed"));
        }
        for stem in ["result", "publication"] {
            for suffix in ["stage", "write"] {
                if fsio::lexists(&paths.owner.join(format!(".{stem}.{suffix}.json"))) {
                    return Err(data::invalid("native_capture_commit_owner_not_settled"));
                }
            }
        }
        let value = Self {
            inputs,
            decision,
            result,
            publication,
        };
        value.validate_result(&value.result.json()?)?;
        let mut fence = || {
            value
                .inputs
                .binding
                .fence(active_path, active, interrupt, deadline)?;
            if !value.unchanged() || !cleanup.unchanged() || cleanup.active_digest != active.digest
            {
                return Err(data::invalid("native_capture_commit_inputs_changed"));
            }
            cleanup.require_empty_session()
        };
        value.check(false, &mut fence, &mut || {
            check_progress(interrupt, deadline)
        })?;
        if !value.unchanged() {
            return Err(data::invalid("native_capture_commit_inputs_changed"));
        }
        Ok(value)
    }
    pub fn validate_result(&self, result: &Value) -> io::Result<()> {
        self.inputs.validate_result(result)?;
        if *result != self.result.json()?
            || self.decision["transaction_digest"]
                != fsio::sha256_label(
                    fsio::canonical_json(&result["captured_stdout_transaction_v2"]).as_bytes(),
                )
        {
            return Err(data::invalid("native_capture_commit_result_invalid"));
        }
        Ok(())
    }
    pub(super) fn inputs(&self) -> &Inputs {
        &self.inputs
    }
    pub fn references(&self) -> (Value, Value) {
        (
            json!({"required":true,"path":self.inputs.paths.control,"digest":self.decision["terminal_commit_digest"],"transaction_identity":self.decision["transaction_identity"]}),
            json!({"required":true,"terminal_path":self.inputs.capsule.path,"terminal_digest":self.inputs.capsule.digest}),
        )
    }
    pub fn plan_binding(&self) -> Value {
        json!({"contract":"NativeCaptureCommitRecoveryV1","decision":self.decision,
            "launch_digest":self.inputs.binding.launch.blob.digest,
            "normal_custody":{"path":self.inputs.custody.path,"digest":self.inputs.custody.digest},
            "normal_capsule":{"path":self.inputs.capsule.path,"digest":self.inputs.capsule.digest},
            "result":{"path":self.result.path,"digest":self.result.digest},
            "publication":{"path":self.publication.path,"digest":self.publication.digest},
            "acceptance_eligible":false,"release_proof":false})
    }
    pub fn unchanged(&self) -> bool {
        self.inputs.unchanged() && self.result.unchanged() && self.publication.unchanged()
    }
    fn check(
        &self,
        closed: bool,
        fence: &mut impl FnMut() -> io::Result<()>,
        progress: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let resources = &self.inputs.binding.launch.resources;
        commit::validate_frontier(
            &self.inputs.paths,
            &self.decision,
            &self.inputs.captured,
            resources
                .stdout_stage
                .as_ref()
                .ok_or_else(|| data::invalid("native_capture_commit_stage_missing"))?,
            resources
                .immutable_payload
                .as_ref()
                .ok_or_else(|| data::invalid("native_capture_commit_payload_missing"))?,
            fence,
            progress,
            closed,
        )
    }
    pub fn finish(
        &self,
        fence: &mut impl FnMut() -> io::Result<()>,
        interrupt: &AtomicI32,
        deadline: u64,
    ) -> io::Result<()> {
        let mut progress = || check_progress(interrupt, deadline);
        self.check(false, fence, &mut progress)?;
        let resources = &self.inputs.binding.launch.resources;
        commit::finish(
            &self.inputs.paths,
            &self.decision,
            &self.inputs.captured,
            resources.stdout_stage.as_ref().unwrap(),
            resources.immutable_payload.as_ref().unwrap(),
            fence,
            &mut progress,
        )?;
        self.check(true, fence, &mut progress)
    }
    pub fn require_current_closed(&self, interrupt: &AtomicI32, deadline: u64) -> io::Result<()> {
        if !self.unchanged() {
            return Err(data::invalid("native_capture_commit_inputs_changed"));
        }
        self.check(
            true,
            &mut || check_progress(interrupt, deadline),
            &mut || check_progress(interrupt, deadline),
        )
    }
}

fn check_progress(interrupt: &AtomicI32, deadline: u64) -> io::Result<()> {
    if interrupt.load(Ordering::SeqCst) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "native_capture_commit_interrupted",
        ));
    }
    if crate::hostproc::monotonic_ms() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "native_capture_commit_deadline",
        ));
    }
    Ok(())
}
