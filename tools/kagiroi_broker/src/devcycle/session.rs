//! One owner episode: writer custody, pre/post source state, parent observation
//! and snapshot publication. No alternate executor or deferred-lane fallback.
use super::{Context, Evidence, data, history, parent, snapshot, source, writer};
use crate::{fsio, gitio::Git, sourcegen};
use data::Blob;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

pub struct Session {
    pub context: Context,
    pub evidence: Evidence,
    pub snapshot: Option<snapshot::Snapshot>,
    pub observation: Option<parent::Observation>,
    writer: Option<writer::Writer>,
    snapshot_root: Option<crate::native_resources::DirectoryBinding>,
    copy_signer: Option<snapshot::preparation::authentication::CopySigner>,
    before: Option<Blob>,
    after: Option<Blob>,
    preparation: Option<Blob>,
    pub recovery_required: bool,
}
impl Session {
    pub fn new(context: Context) -> Self {
        let mut evidence = Evidence::default();
        evidence.parent["required"] = json!(true);
        evidence.writer["required"] = json!(true);
        evidence.writer["path_digest"] = json!(writer::path_digest(&context.artifact));
        Self {
            context,
            evidence,
            snapshot: None,
            observation: None,
            writer: None,
            snapshot_root: None,
            copy_signer: None,
            before: None,
            after: None,
            preparation: None,
            recovery_required: false,
        }
    }
    fn publish_state(&self, name: &str, value: &Value) -> io::Result<Blob> {
        let path = self.context.owner_root.join(name);
        fsio::publish_fixed(
            &path,
            &path.with_extension("stage.json"),
            &path.with_extension("write.json"),
            &data::encode(value),
        )?;
        Blob::read(&path, data::INPUT_MAX_BYTES, Some(0o600))
    }
    pub fn prepare(
        &mut self,
        git: &Git,
        writers: &Path,
        worktree: &str,
        identity: &str,
    ) -> Result<(), (&'static str, i32, io::Error)> {
        self.copy_signer = Some(
            snapshot::preparation::authentication::CopySigner::new()
                .map_err(|e| ("development_copy_signer_preparation_failed", 74, e))?,
        );
        let writer = writer::Writer::acquire(writers, &self.context, worktree, identity)
            .map_err(|e| ("artifact_writer_fence_unavailable", 78, e))?;
        self.evidence.writer = writer.reference();
        self.writer = Some(writer);
        self.snapshot_root = Some(
            snapshot::tree::reserve(&self.context.owner_root)
                .map_err(|e| ("development_snapshot_reservation_failed", 74, e))?,
        );
        self.before = Some(
            source::capture(git, &self.context.workspace)
                .and_then(|value| self.publish_state("source-state-before.json", &value))
                .map_err(|e| ("source_state_capture_failed", 74, e))?,
        );
        Ok(())
    }
    pub fn finish_source(&mut self, git: &Git, generation: &str) -> io::Result<bool> {
        let before = self
            .before
            .as_ref()
            .ok_or_else(|| data::invalid("development_source_before_missing"))?;
        if !before.unchanged() || !self.writer.as_ref().is_some_and(writer::Writer::unchanged) {
            return Err(data::invalid(
                "development_source_prestate_or_writer_changed",
            ));
        }
        if generation == self.context.admission_generation {
            return Ok(true);
        }
        let after = self.publish_state(
            "source-state-after.json",
            &source::capture(git, &self.context.workspace)?,
        )?;
        let preparation = Blob::read(
            &self.context.artifact.join("generation-preparation.json"),
            data::INPUT_MAX_BYTES,
            None,
        )?;
        source::generated_transition(
            &self.context.workspace,
            &preparation.json()?,
            &before.json()?,
            &after.json()?,
            &self.context.admission_generation,
            generation,
        )?;
        if !before.unchanged() || !preparation.unchanged() || !after.unchanged() {
            return Err(data::invalid(
                "development_source_transition_changed_during_validation",
            ));
        }
        self.evidence.transition = json!({"accepted":true,"contract":"kagiroi.autogenesis.generation_preparation.v1","receipt_path":preparation.path,"receipt_digest":preparation.digest.strip_prefix("sha256:").unwrap()});
        self.preparation = Some(preparation);
        self.after = Some(after);
        Ok(true)
    }
    pub fn observe(
        &mut self,
        generation: &str,
        wrapper_exit: i32,
        exit_ms: u64,
        command: &[Vec<u8>],
        flights: &Path,
    ) -> io::Result<()> {
        if !self.writer.as_ref().is_some_and(writer::Writer::unchanged) {
            return Err(data::invalid(
                "development_writer_changed_before_observation",
            ));
        }
        let history = history::collect(&self.context.workspace, flights, &self.context.artifact);
        let observation = parent::reconcile(
            &self.context,
            generation,
            wrapper_exit,
            exit_ms,
            command,
            &history,
        )?;
        self.evidence.parent = observation.reference();
        self.observation = Some(observation);
        Ok(())
    }
    pub fn observation_complete(&self) -> bool {
        self.observation.as_ref().is_some_and(|v| v.complete)
    }
    pub(crate) fn writer_claim(&self) -> io::Result<writer::Claim> {
        let claim = self
            .writer
            .as_ref()
            .ok_or_else(|| data::invalid("development_writer_missing_before_claim"))?
            .claim()?;
        claim.validate_context(&self.context)?;
        Ok(claim)
    }
    pub(crate) fn snapshot_root(&self) -> io::Result<crate::native_resources::DirectoryBinding> {
        self.snapshot_root
            .clone()
            .ok_or_else(|| data::invalid("development_snapshot_reservation_missing"))
    }
    pub fn blocking_reason(&self) -> &str {
        self.observation
            .as_ref()
            .filter(|v| !v.complete)
            .and_then(|v| v.value["blocking_reason"].as_str())
            .unwrap_or("DEVELOPMENT_CYCLE_PARENT_OBSERVATION_PUBLICATION_FAILED")
    }
    pub(crate) fn copy_verification_key(&self) -> io::Result<String> {
        self.copy_signer
            .as_ref()
            .map(|signer| signer.verification_key().to_owned())
            .ok_or_else(|| data::invalid("development_copy_signer_missing"))
    }
    pub fn recheck(&self, git: &Git, generation: &str) -> bool {
        sourcegen::source_generation(git, &self.context.workspace)
            .is_ok_and(|value| value == generation)
            && self.writer.as_ref().is_some_and(writer::Writer::unchanged)
            && self.before.as_ref().is_some_and(Blob::unchanged)
            && self.after.as_ref().is_none_or(Blob::unchanged)
            && self.preparation.as_ref().is_none_or(Blob::unchanged)
            && self.observation.as_ref().is_some_and(|v| {
                Blob::read(&v.path, data::INPUT_MAX_BYTES, None)
                    .is_ok_and(|blob| blob.digest == format!("sha256:{}", v.digest))
            })
    }
    pub fn publish_snapshot(
        &mut self,
        generation: &str,
        candidate: &Path,
        active: &Path,
        active_digest: &str,
    ) -> io::Result<()> {
        // Move the signer out of the Session so every return from this call
        // destroys the remaining private key, including publication errors.
        let signer = self
            .copy_signer
            .take()
            .ok_or_else(|| data::invalid("development_copy_signer_missing"))?;
        let id = self
            .observation
            .as_ref()
            .and_then(|v| v.value["cycle_id"].as_str())
            .ok_or_else(|| data::invalid("development_snapshot_cycle_missing"))?;
        let cycles = snapshot::cycles_root(&self.context.artifact);
        let temp = cycles.join(format!(".{id}.{}.tmp", std::process::id()));
        let canonical = cycles.join(id);
        let temp_existed = fsio::lexists(&temp);
        let canonical_existed = fsio::lexists(&canonical);
        let result = snapshot::publish(
            &self.context,
            generation,
            candidate,
            active,
            active_digest,
            &self.writer_claim()?,
            &self.snapshot_root()?,
            &signer,
        );
        drop(signer);
        self.recovery_required = [
            "snapshot-preparation.json",
            ".snapshot-preparation.json.stage",
            ".snapshot-preparation.json.write",
            "snapshot-publication-intent.json",
            ".snapshot-publication-intent.stage.json",
            ".snapshot-publication-intent.write.json",
        ]
        .iter()
        .any(|name| fsio::lexists(&self.context.owner_root.join(name)))
            || (!temp_existed && fsio::lexists(&temp))
            || (!canonical_existed && fsio::lexists(&canonical));
        self.snapshot = Some(result?);
        Ok(())
    }
    pub fn finalize(
        &self,
        flights: &Path,
        terminal: &Path,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Option<history::Publication>> {
        // The live owner closes its own flight under the current policy.
        history::finalize(
            &self.context.workspace,
            flights,
            terminal,
            history::PolicyBinding::Current,
            fence,
        )
    }
    pub fn release_writer(&mut self) -> io::Result<()> {
        if let Some(writer) = self.writer.take() {
            writer.release()?;
        }
        Ok(())
    }
    pub(crate) fn writer_retired(
        &mut self,
        retired: &writer::retirement::Retired,
    ) -> io::Result<()> {
        retired.validate_context(&self.context)?;
        self.writer = None;
        Ok(())
    }
    pub fn report_failure(&self, phase: &str, error: &io::Error) -> io::Result<PathBuf> {
        let path = self
            .context
            .owner_root
            .join(format!("development-cycle-{phase}-rejection.json"));
        // `binding_rejection` names the rejected bundle and its differing signed
        // fields (diagnostic only; null outside a history binding rejection).
        let value = json!({"schema":"kagiroi.build_broker.development_cycle_rejection.v2","action_id":self.context.action,"lease_epoch":self.context.epoch,"owner_nonce":self.context.nonce,"phase":phase,"detail":error.to_string(),"binding_rejection":history::rejection_detail(error),"recovery_required":self.recovery_required,"role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
        fsio::publish_fixed(
            &path,
            &path.with_extension("stage.json"),
            &path.with_extension("write.json"),
            &data::encode(&value),
        )?;
        Ok(path)
    }
}

pub fn evidence_from_result(root: &Path, result: &Value) -> io::Result<Evidence> {
    let command = result["command"]
        .as_array()
        .ok_or_else(|| data::invalid("development_result_command_missing"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(|s| s.as_bytes().to_vec())
                .ok_or_else(|| data::invalid("development_result_command_invalid"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let artifact = super::artifact_root(root, &command)?
        .ok_or_else(|| data::invalid("development_result_command_not_selected"))?;
    let parent = &result["development_cycle_parent_observation"];
    let writer = &result["artifact_writer"];
    if !data::keys(parent, &["required", "accepted", "path", "digest"])
        || parent["required"] != true
        || parent["accepted"] != false
        || !data::keys(writer, &["required", "path_digest", "lease_bound"])
        || writer["required"] != true
        || writer["path_digest"] != writer::path_digest(&artifact)
        || writer["lease_bound"].as_bool().is_none()
    {
        return Err(data::invalid(
            "development_result_observation_or_writer_invalid",
        ));
    }
    let transition = &result["authorized_source_transition"];
    if transition != &crate::docgen::Evidence::default().transition {
        let path = artifact.join("generation-preparation.json");
        if !data::keys(
            transition,
            &["accepted", "contract", "receipt_path", "receipt_digest"],
        ) || transition["accepted"] != true
            || transition["contract"] != "kagiroi.autogenesis.generation_preparation.v1"
            || transition["receipt_path"] != json!(path)
            || !transition["receipt_digest"]
                .as_str()
                .is_some_and(data::hex64)
        {
            return Err(data::invalid(
                "development_result_source_transition_invalid",
            ));
        }
    }
    Ok(Evidence {
        parent: parent.clone(),
        writer: writer.clone(),
        transition: transition.clone(),
    })
}
