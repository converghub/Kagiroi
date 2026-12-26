//! Retain observed execution facts in a failed interruption. No parent-cycle
//! success, generated-source authorization, history or replay is inferred.
use crate::{
    evidence, fsio, native_supervision, protected_data as data,
    scheduler::{self, Active},
};
use data::Blob;
use serde_json::{Value, json};
use std::{io, path::Path};

pub(super) struct Observed {
    custody: Blob,
    candidate: Option<Blob>,
    child: Option<Blob>,
    wrapper_exit: u64,
}
fn record(blob: &Blob) -> Value {
    json!({"path":blob.path,"digest":blob.digest,"identity":blob.identity})
}
/// Read the original child only from its exact singleflight owner and verify
/// the command, capture contract, observed exit and published bytes.
pub(super) fn bound_child(
    active: &Active,
    value: &Value,
    workspace: &Path,
    wrapper_exit: i32,
) -> io::Result<Blob> {
    let seed = &active.value["result_seed"];
    let child_path = Path::new(
        value["child_receipt"]["path"]
            .as_str()
            .ok_or_else(|| data::invalid("interrupted_development_child_path_missing"))?,
    );
    let scope = format!("broker-{}", &active.action[..16]);
    if child_path.parent() != Some(workspace.join("out/run/build-singleflight").as_path())
        || !child_path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.ends_with(&format!("-{scope}-{}.json", active.pid)))
    {
        return Err(data::invalid("interrupted_development_child_path_invalid"));
    }
    let child = Blob::read(child_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let capture = evidence::CaptureJson {
        stdout: fsio::canonical_json(&seed["captured_stdout_v1"]),
        producer: fsio::canonical_json(&seed["captured_stdout_producer_v1"]),
        transaction: fsio::canonical_json(&seed["captured_stdout_transaction_v2"]),
    };
    if crate::flight::validate_child_receipt(&child, wrapper_exit, &scope, &capture, active.pid)
        .is_none()
        || value["child_receipt"]["digest"] != child.digest.strip_prefix("sha256:").unwrap()
        || child.json()?["command"] != seed["command"]
    {
        return Err(data::invalid(
            "interrupted_development_child_binding_invalid",
        ));
    }
    Ok(child)
}

impl Observed {
    pub(super) fn load(active: &Active, candidate: Option<Blob>) -> io::Result<Option<Self>> {
        let path = scheduler::supervision_paths(&active.owner_evidence_root).terminal;
        if !fsio::lexists(&path) {
            if candidate.is_some() {
                return Err(data::invalid(
                    "interrupted_development_preparation_wait_missing",
                ));
            }
            return Ok(None);
        }
        let custody = Blob::read(&path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        let workspace = Path::new(
            active.value["owner_repo_root"]
                .as_str()
                .ok_or_else(|| data::invalid("interrupted_development_workspace_missing"))?,
        );
        let prebound = active.value["process_custody"]["prebound_digest"]
            .as_str()
            .ok_or_else(|| data::invalid("interrupted_development_prebound_missing"))?;
        native_supervision::validate_historical(
            workspace,
            &active.owner_evidence_root,
            &custody.digest,
            &active.action,
            active.epoch,
            &active.nonce,
            prebound,
        )
        .map_err(|e| data::invalid(&e))?;
        let supervision = custody.json()?;
        let wrapper_exit = supervision["lanes"][0]["exit_code"]
            .as_u64()
            .filter(|code| *code <= 255)
            .ok_or_else(|| data::invalid("interrupted_development_wait_invalid"))?;
        let child = if let Some(candidate) = &candidate {
            let value = candidate.json()?;
            let seed = &active.value["result_seed"];
            let keys = seed
                .as_object()
                .ok_or_else(|| data::invalid("interrupted_development_seed_missing"))?
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>();
            if !data::keys(&value, &keys)
                || [
                    "schema",
                    "contract",
                    "action_identity",
                    "command",
                    "lease",
                    "captured_stdout_v1",
                    "captured_stdout_producer_v1",
                    "captured_stdout_transaction_v2",
                ]
                .iter()
                .any(|key| value[*key] != seed[*key])
                || value["execution"]["role"] != "owner"
                || value["execution"]["pid"] != active.pid
                || value["execution"]["wrapper_exit_code"] != wrapper_exit
                || value["source_generation"]["before"] != active.generation
                || value["acceptance_eligible"] != false
                || value["release_proof"] != false
                || value["publication_complete"] != false
                || value["child_receipt"]["verified"] != true
            {
                return Err(data::invalid(
                    "interrupted_development_candidate_execution_invalid",
                ));
            }
            Some(bound_child(active, &value, workspace, wrapper_exit as i32)?)
        } else {
            None
        };
        let result = Self {
            custody,
            candidate,
            child,
            wrapper_exit,
        };
        if !result.unchanged() {
            return Err(data::invalid("interrupted_development_execution_changed"));
        }
        Ok(Some(result))
    }
    pub(super) fn saved(&self) -> Value {
        json!({"contract":"NativeInterruptedExecutionObservationV1","custody":record(&self.custody),
            "candidate":self.candidate.as_ref().map(record),"child":self.child.as_ref().map(record),
            "wrapper_exit_code":self.wrapper_exit,"scope":"failure_execution_facts_only",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }
    pub(super) fn unchanged(&self) -> bool {
        self.custody.unchanged()
            && self.candidate.as_ref().is_none_or(Blob::unchanged)
            && self.child.as_ref().is_none_or(Blob::unchanged)
    }
    pub(super) fn components(&self) -> Vec<Vec<u8>> {
        std::iter::once(self.custody.bytes.clone())
            .chain(self.candidate.iter().map(|blob| blob.bytes.clone()))
            .chain(self.child.iter().map(|blob| blob.bytes.clone()))
            .collect()
    }
    pub(super) fn retain_in_failure(&self, result: &mut Value) {
        result["execution"]["wrapper_exit_code"] = json!(self.wrapper_exit);
        if let Some(child) = &self.child {
            result["child_receipt"] = json!({"path":child.path,"digest":child.digest.strip_prefix("sha256:").unwrap(),"verified":true});
        }
    }
}
