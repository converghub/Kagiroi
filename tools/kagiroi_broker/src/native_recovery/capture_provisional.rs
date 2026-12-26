//! Preserve original signed publication inodes before undecided capture rollback.
//! Reservation-only bytes are opaque diagnostics. Public slots require the full
//! original contracts; a parser error never changes the recovery route.
use super::{capture_inputs::Inputs, observed_result, publication::Fixed};
use crate::{
    evidence, fsio, protected_data as data,
    reserved_publication::{
        self as reserved,
        archive::{Archive, Retained},
    },
    scheduler::Active,
};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{io, path::PathBuf};

pub(super) struct Provisional {
    root: Directory,
    control_stage: PathBuf,
    records: Vec<Archive>,
    inputs: Vec<Blob>,
}
impl Provisional {
    pub(super) fn load(
        active: &Active,
        inputs: &Inputs,
        original: &Value,
        saved: Option<&Value>,
    ) -> io::Result<Self> {
        let root = Directory::private(&active.owner_evidence_root)?;
        let resources = &inputs.binding.launch.resources;
        let owners = resources
            .owner_publications
            .as_ref()
            .ok_or_else(|| data::invalid("native_capture_publication_bindings_missing"))?;
        owners.validate(&root.path)?;
        let control = resources
            .capture_control
            .as_ref()
            .ok_or_else(|| data::invalid("native_capture_control_binding_missing"))?;
        let control_stage = inputs.paths.control_stage.clone();
        let mut bindings = reserved::OWNER_STEMS
            .iter()
            .map(|stem| (*stem, &owners.files[*stem]))
            .collect::<Vec<_>>();
        bindings.push((reserved::CONTROL, control));
        let records: Vec<Archive> = if let Some(saved) = saved {
            let records: Vec<Archive> = serde_json::from_value(saved.clone())
                .map_err(|_| data::invalid("native_capture_provisional_plan_invalid"))?;
            if serde_json::to_value(&records).map_err(io::Error::other)? != *saved {
                return Err(data::invalid(
                    "native_capture_provisional_plan_encoding_invalid",
                ));
            }
            records
        } else {
            bindings
                .iter()
                .map(|(stem, file)| Archive::capture(&root.path, stem, file, Some(&control_stage)))
                .collect::<io::Result<Vec<_>>>()?
        };
        if records.len() != bindings.len() {
            return Err(data::invalid("native_capture_provisional_count_invalid"));
        }
        for (record, (stem, file)) in records.iter().zip(bindings) {
            if record.stem != stem {
                return Err(data::invalid("native_capture_provisional_order_invalid"));
            }
            record.validate(&root.path, file, Some(&control_stage))?;
        }
        let result = &records[0];
        let publication = &records[1];
        let control = &records[4];
        let touched = |record: &Archive| -> io::Result<bool> {
            Ok(record.original_mask != 1 || !record.bytes()?.is_empty())
        };
        if (records
            .iter()
            .map(&touched)
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .any(|v| v)
            && original["state"] != "published")
            || (touched(publication)? && result.original_mask != 8)
            || (touched(control)? && (result.original_mask != 8 || publication.original_mask != 8))
            || touched(&records[2])?
            || touched(&records[3])?
        {
            return Err(data::invalid("native_capture_provisional_order_invalid"));
        }
        let mut verified = Vec::new();
        if result.original_mask != 1 {
            let result_bytes = result.bytes()?;
            let observed = observed_result::validate(
                active,
                &result_bytes,
                Some(inputs),
                crate::native_supervision::PolicyRule::recorded_for(active)?,
            )?;
            let result_digest = fsio::sha256_label(&result_bytes);
            if publication.original_mask != 1 {
                let expected = evidence::publication(&evidence::Publication {
                    snapshot: None,
                    action_id: &active.action,
                    source_generation: observed.value["source_generation"]["after"]
                        .as_str()
                        .unwrap(),
                    epoch: active.epoch,
                    nonce: &active.nonce,
                    result_path: &active.result_path.to_string_lossy(),
                    result_digest_hex: result_digest.strip_prefix("sha256:").unwrap(),
                    terminal_path: &active.terminal_path.to_string_lossy(),
                    transition: &observed.value["authorized_source_transition"],
                });
                if data::unique_json(&publication.bytes()?)? != data::unique_json(&expected)? {
                    return Err(data::invalid(
                        "native_capture_provisional_publication_invalid",
                    ));
                }
            }
            if control.original_mask != 1 {
                let transaction = &observed.value["captured_stdout_transaction_v2"];
                let expected = json!({"schema":"kagiroi.build_flight_broker.captured_stdout_terminal_commit.v2","contract":"BuildFlightBrokerV1.CapturedStdoutTerminalCommitV2","state":"committed",
                    "transaction_identity":original["transaction_identity"],"transaction_digest":fsio::sha256_label(fsio::canonical_json(transaction).as_bytes()),
                    "result_path":active.result_path,"result_digest":result_digest,"publication_path":active.publication_path,"publication_digest":fsio::sha256_label(&publication.bytes()?),
                    "immutable_payload_path":inputs.paths.payload,"immutable_payload_digest":inputs.captured.old_state()["digest"],"immutable_payload_byte_len":inputs.captured.old_state()["byte_len"],"journal_path":inputs.paths.journal,
                    "complete":true,"acceptance_eligible":false,"release_proof":false});
                if data::unique_json(&control.bytes()?)? != expected {
                    return Err(data::invalid("native_capture_provisional_control_invalid"));
                }
            }
            verified.extend([observed.custody, observed.child]);
        }
        Ok(Self {
            root,
            control_stage,
            records,
            inputs: verified,
        })
    }
    pub(super) fn value(&self) -> Value {
        serde_json::to_value(&self.records).unwrap()
    }
    pub(super) fn unchanged(&self) -> bool {
        self.root.unchanged() && self.inputs.iter().all(Blob::unchanged)
    }
    pub(super) fn retained(&self) -> io::Result<Vec<Retained>> {
        self.check(true)?;
        self.records
            .iter()
            .map(|r| r.retained(&self.root.path, Some(&self.control_stage)))
            .collect()
    }
    pub(super) fn components(&self) -> Vec<Vec<u8>> {
        self.inputs.iter().map(|b| b.bytes.clone()).collect()
    }
    pub(super) fn check(&self, closed: bool) -> io::Result<()> {
        if !self.unchanged() {
            return Err(data::invalid("native_capture_provisional_inputs_changed"));
        }
        if closed && fsio::lexists(&self.control_stage) {
            return Err(data::invalid(
                "native_capture_provisional_control_reappeared",
            ));
        }
        for record in &self.records {
            record.check(&self.root.path, Some(&self.control_stage), closed)?;
        }
        if Fixed::new(&self.root.path, "recovery-forward-plan.json")?
            .candidate()?
            .is_some()
        {
            return Err(data::invalid(
                "native_capture_provisional_forward_plan_present",
            ));
        }
        Ok(())
    }
    pub(super) fn preserve(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        self.check(false)?;
        for record in &self.records {
            record.preserve(&self.root.path, Some(&self.control_stage), fence)?;
        }
        self.check(true)
    }
}
