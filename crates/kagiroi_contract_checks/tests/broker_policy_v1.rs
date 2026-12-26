//! The execution classes of `xtask/support/broker-policy.v1.json`. The broker
//! itself checks the file against its schema and for internal consistency
//! every time it loads the policy (`tools/kagiroi_broker/src/policy.rs`).

use serde_json::{Value, json};
use std::collections::BTreeSet;

#[test]
fn policy_is_internally_consistent() {
    let policy: Value =
        serde_json::from_str(include_str!("../../../xtask/support/broker-policy.v1.json")).unwrap();
    let classes = &policy["execution_classes"];
    let definitions = classes["definitions"].as_object().unwrap();
    let ids: BTreeSet<&str> = classes["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .collect();
    assert_eq!(ids, definitions.keys().map(String::as_str).collect());
    for (id, definition) in definitions {
        assert_eq!(
            definition["generic_native_command"],
            json!(id == "authority-free-local-diagnostic"),
            "{id}: only one class may run generic native commands"
        );
        for claim in ["acceptance_eligible", "release_proof", "direct_merge"] {
            assert_eq!(definition[claim], json!(false), "{id}: {claim}");
        }
    }
    for id in policy["runbook_instruction_scan"]["admitted_execution_classes"]
        .as_array()
        .unwrap()
    {
        assert!(
            ids.contains(id.as_str().unwrap()),
            "scanner admits a class the broker does not know: {id}"
        );
    }
}
