//! The finished tree is the last signed statement of the original copy chain.
//! The intent's presence never selects an unsigned replacement tree contract.
use super::{PLAN, authentication, data, fsio, node_name, node_value, record};
use crate::{
    native_recovery::publication::Fixed,
    native_resources::{DeviceRule, Resources},
};
use data::Blob;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

fn final_record(owner: &Path, name: &str) -> io::Result<Blob> {
    let slot = Fixed::new(owner, name)?;
    if slot.topology()?.0 != 4 {
        return Err(data::invalid("snapshot_intent_copy_record_not_final"));
    }
    Blob::read(&slot.path, fsio::MAX_RECEIPT_BYTES, Some(0o600))
}

pub(crate) fn authenticate_intent(
    owner: &Path,
    resources: &Resources,
    intent: &Value,
    devices: DeviceRule,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<Vec<Blob>> {
    fence()?;
    if !data::keys(
        intent,
        &[
            "schema",
            "contract",
            "intent",
            "action_id",
            "lease_epoch",
            "owner_nonce",
            "active",
            "snapshot",
            "writer_claim",
            "candidate_result",
            "blocked_result",
            "blocked_publication",
            "terminal_path",
            "complete",
            "acceptance_eligible",
            "release_proof",
            "authentication",
        ],
    ) || intent["schema"] != "kagiroi.build_flight_broker.snapshot_publication_intent.v1"
        || intent["contract"] != "BuildFlightBrokerV1.SnapshotPublicationIntentV1"
        || intent["intent"] != "abort_unless_publication_decision"
        || intent["complete"] != true
        || intent["acceptance_eligible"] != false
        || intent["release_proof"] != false
    {
        return Err(data::invalid("snapshot_signed_intent_contract_invalid"));
    }
    let plan = final_record(owner, PLAN)?;
    let description = record::Record::parse(&plan.json()?)?;
    let validated = description.validate_for_intent(owner, resources, intent, devices)?;
    let mut key = validated.next_verification_key;
    let sequence = description.ordered_nodes();
    let expected_nodes = sequence.len();
    let mut inputs = Vec::with_capacity(expected_nodes + 1);
    for (index, relative) in sequence.into_iter().enumerate() {
        fence()?;
        let blob = final_record(owner, &node_name(&relative)?)?;
        let value = blob.json()?;
        key = authentication::verify(&value, &key, index as u64 + 1)?;
        let maximum = validated.nodes[&relative];
        let kind = if maximum.is_some() {
            "file"
        } else {
            "directory"
        };
        let mut payload = value.clone();
        payload
            .as_object_mut()
            .ok_or_else(|| data::invalid("snapshot_intent_allocation_invalid"))?
            .remove("authentication");
        if payload
            != node_value(
                &plan.path,
                &plan.digest,
                &relative,
                kind,
                &value["binding"],
                maximum.unwrap_or(0),
            )
            || value["binding"]["path"] != json!(description.temporary.join(&relative))
        {
            return Err(data::invalid("snapshot_intent_allocation_binding_invalid"));
        }
        let tree_node = &intent["snapshot"]["original_tree"]["nodes"][relative.to_str().unwrap()];
        if tree_node["kind"] != kind
            || tree_node["identity"] != value["binding"]["identity"]
            || tree_node["created_unix_ns"] != value["binding"]["created_unix_ns"]
            || maximum.is_some_and(|maximum| {
                tree_node["byte_len"].as_u64().is_none_or(|length| {
                    if relative == PathBuf::from("cycle-manifest.json") {
                        length > maximum
                    } else {
                        length != maximum
                    }
                })
            })
        {
            return Err(data::invalid("snapshot_intent_tree_allocation_mismatch"));
        }
        inputs.push(blob);
    }
    if intent["snapshot"]["original_tree"]["nodes"]
        .as_object()
        .is_none_or(|nodes| nodes.len() != expected_nodes + 1)
    {
        return Err(data::invalid("snapshot_intent_tree_roster_mismatch"));
    }
    authentication::verify(intent, &key, expected_nodes as u64 + 1)?;
    inputs.push(plan);
    for blob in &inputs {
        fence()?;
        if !blob.unchanged() {
            return Err(data::invalid("snapshot_intent_chain_changed"));
        }
    }
    fence()?;
    Ok(inputs)
}
