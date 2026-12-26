//! Shared authenticated inputs for precommit rollback and committed forward.
use super::{Binding, capture_resources};
use crate::{
    capture::{self, Snapshot, journal},
    cargo_capsule, fsio, native_supervision, protected_data as data,
    scheduler::Active,
};
use data::Blob;
use serde_json::{Value, json};
use std::io;

pub(super) struct Inputs {
    pub(super) binding: Binding,
    pub(super) paths: capture::Paths,
    pub(super) core: Value,
    pub(super) custody: Blob,
    pub(super) capsule: Blob,
    pub(super) old: Option<Snapshot>,
    pub(super) captured: Snapshot,
}
impl Inputs {
    pub(super) fn load(active: &Active, journal_value: &Value) -> io::Result<Self> {
        let binding = Binding::load(active)?;
        let paths = capture_resources::paths(active)?;
        let common = journal::common_root(&paths.root)?;
        let worktree = crate::identity::worktree_identity(&paths.root);
        let common_id = crate::identity::git_common_identity(&common);
        if active.value["worktree_identity_digest"] != worktree
            || active.value["git_common_identity_digest"] != common_id
        {
            return Err(data::invalid("native_capture_input_repository_changed"));
        }
        let core = journal::Context {
            paths: &paths,
            action: &active.action,
            epoch: active.epoch,
            nonce: &active.nonce,
            pid: active.pid,
            birth: &active.identity,
            common: &common,
            worktree_identity: &worktree,
            common_identity: &common_id,
        }
        .validate(journal_value)?;
        let custody = Blob::read(
            &paths
                .owner
                .join("native-process-supervision-v1/supervision-terminal.json"),
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        // Only stale recovery loads these inputs: the stopped owner's records
        // are checked under the policy its ActiveV2-frozen prebound recorded.
        let rule = native_supervision::PolicyRule::Recorded {
            prebound_digest: &binding.prebound.digest,
        };
        native_supervision::validate_under(
            &paths.root,
            &paths.owner,
            &custody.digest,
            &active.action,
            active.epoch,
            &active.nonce,
            rule,
        )
        .map_err(|e| data::invalid(&e))?;
        let supervision = custody.json()?;
        if supervision["prebound_digest"] != binding.prebound.digest
            || supervision["lanes"][0]["exit_code"] != 0
            || supervision["timed_out"] != false
            || supervision["interrupted"] != false
        {
            return Err(data::invalid("native_capture_input_normal_custody_invalid"));
        }
        let capsule = Blob::read(
            &paths.capsule_terminal,
            fsio::MAX_RECEIPT_BYTES,
            Some(0o600),
        )?;
        let reference =
            json!({"required":true,"terminal_path":capsule.path,"terminal_digest":capsule.digest});
        let (bytes, value) = cargo_capsule::validate(
            &paths.root,
            &paths.owner,
            &paths.flight,
            &active.action,
            active.epoch,
            &active.nonce,
            &active.generation,
            &reference,
            rule,
        )?;
        let resource = binding
            .launch
            .resources
            .cargo_capsule
            .as_ref()
            .ok_or_else(|| data::invalid("native_capture_input_capsule_missing"))?;
        if bytes != capsule.bytes
            || value["capsule_device"] != resource.identity.device
            || value["capsule_inode"] != resource.identity.inode
            || value["capsule_sha256"] != resource.digest
            || value["capsule_byte_len"] != resource.byte_len
        {
            return Err(data::invalid(
                "native_capture_input_capsule_binding_changed",
            ));
        }
        let stage = binding
            .launch
            .resources
            .stdout_stage
            .as_ref()
            .ok_or_else(|| data::invalid("native_capture_input_stdout_missing"))?;
        let captured = Snapshot::from_bound(
            stage,
            core["staged_byte_len"].as_u64().unwrap(),
            core["staged_digest"].as_str().unwrap(),
        )?;
        let old = Snapshot::from_old(&core["old_state"])?;
        if matches!(
            journal_value["state"].as_str(),
            Some("commit_ready" | "terminal")
        ) {
            let original = binding
                .launch
                .resources
                .capture_control
                .as_ref()
                .ok_or_else(|| data::invalid("native_capture_input_control_missing"))?;
            let committed = journal::commit_file(journal_value)?;
            if committed.identity != original.identity
                || committed.created_unix_ns != original.created_unix_ns
                || committed.path != paths.control_stage
                || fsio::lexists(&original.path)
            {
                return Err(data::invalid("native_capture_input_control_not_signed"));
            }
        }
        Ok(Self {
            binding,
            paths,
            core,
            custody,
            capsule,
            old,
            captured,
        })
    }
    pub(super) fn validate_result(&self, result: &Value) -> io::Result<()> {
        let p = &self.paths;
        let core = &self.core;
        let capsule = self.capsule.json()?;
        let expected_output = json!({"schema":"kagiroi.build_singleflight.captured_stdout.v1","contract":"BuildSingleflightCapturedStdoutV1","required":true,"path":p.payload,"digest":core["staged_digest"],"byte_len":core["staged_byte_len"],"complete":true,"release_proof":false});
        let producer = json!({"schema":"kagiroi.build_broker.native_captured_stdout_producer.v1","contract":"KagiroiBrokerCapturedStdoutProducerV1","required":true,"cargo_tool_identity":capsule["tool_identity"],"cargo_tool_identity_digest":capsule["tool_identity_digest"],"capsule_terminal_path":p.capsule_terminal,"capsule_terminal_digest":self.capsule.digest,"absolute_exec":true,"pre_execution_verified":true,"post_execution_verified":true,"complete":true,"acceptance_eligible":false,"release_proof":false});
        let identity = json!(fsio::sha256_label(fsio::canonical_json(core).as_bytes()));
        let transaction = capture::transaction_contract(p, core, &identity);
        if result["captured_stdout_v1"] != expected_output
            || result["captured_stdout_producer_v1"] != producer
            || result["captured_stdout_transaction_v2"] != transaction
            || result["status"] != "done"
            || result["blocked"] != false
            || result["execution"]["exit_code"] != 0
            || result["execution"]["wrapper_exit_code"] != 0
        {
            return Err(data::invalid("native_capture_result_invalid"));
        }
        Ok(())
    }
    pub(super) fn child_output(&self, result: &Value) -> Value {
        let mut value = result["captured_stdout_v1"].clone();
        value["path"] = json!(self.paths.stage_rel);
        value
    }
    pub(super) fn unchanged(&self) -> bool {
        self.binding.unchanged() && self.custody.unchanged() && self.capsule.unchanged()
    }
}
