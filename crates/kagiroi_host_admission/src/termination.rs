//! Exact existing Task supervisor termination predicate, shared without an
//! I/O/process dependency. A true predicate is only a structural termination
//! observation: callers must separately bind the original immutable bytes,
//! expected argv, owner/nonce/source, supervisor exit and same-run capability.
use serde_json::Value;

pub const SUPERVISOR_SCHEMA: &str = "kagiroi.task.supervisor.v1";
pub const TREE_SUPERVISOR_SCHEMA: &str = "kagiroi.task.supervisor_tree.v1";

pub fn supervisor_termination_confirmed(receipt: &Value, schema: &str, argv: &Value) -> bool {
    let positive = |key: &str| {
        receipt[key]
            .as_u64()
            .is_some_and(|n| n > 0 && n <= i32::MAX as u64)
    };
    let outcome = receipt["outcome"].as_str();
    if let Some(cpu) = receipt.get("cpu_watch") {
        let Some(limit) = receipt["limits"]["cpu_seconds"]
            .as_u64()
            .filter(|n| *n > 0)
            .and_then(|n| n.checked_mul(1_000_000_000))
        else {
            return false;
        };
        let Some(peak) = cpu["peak_observed_ns"].as_u64() else {
            return false;
        };
        if schema != TREE_SUPERVISOR_SCHEMA
            || cpu["mode"] != "sampled_per_process"
            || cpu["hard_cpu_limit_claim"] != false
            || cpu["threshold_seconds"] != receipt["limits"]["cpu_seconds"]
            || cpu["unobserved_descendants"].as_u64().is_none()
            || (outcome == Some("cpu_budget_exceeded") && peak < limit)
        {
            return false;
        }
    } else if outcome == Some("cpu_budget_exceeded") {
        return false;
    }
    let exit = receipt.get("exit_code");
    let signal = receipt.get("signal");
    let exit_valid = exit.is_some_and(|v| v.is_null() || v.as_u64().is_some_and(|n| n <= 255));
    let signal_valid =
        signal.is_some_and(|v| v.is_null() || v.as_u64().is_some_and(|n| n > 0 && n < 32));
    if receipt["schema"] != schema
        || &receipt["argv"] != argv
        || !argv
            .as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_string))
        || receipt["child_reaped"] != true
        || !positive("pid")
        || !exit_valid
        || !signal_valid
        || (exit.is_some_and(Value::is_null) == signal.is_some_and(Value::is_null))
        || !matches!(
            outcome,
            Some(
                "exited"
                    | "timed_out"
                    | "cancelled"
                    | "parent_disconnected"
                    | "cpu_budget_exceeded"
                    | "memory_budget_exceeded"
                    | "memory_observation_failed"
            )
        )
        || receipt["acceptance_eligible"] != false
        || receipt["release_proof"] != false
        || receipt["hard_memory_limit_claim"] != false
    {
        return false;
    }
    if schema == SUPERVISOR_SCHEMA {
        return receipt["resident_memory_stop_threshold_bytes"]
            .as_u64()
            .is_some()
            && receipt["peak_observed_resident_bytes"].as_u64().is_some()
            && positive("memory_observation_interval_ms");
    }
    if schema != TREE_SUPERVISOR_SCHEMA {
        return false;
    }
    receipt["pgid"] == receipt["pid"]
        && receipt["containment"] == "process_group_plus_sampled_descendants"
        && receipt["host_descendant_containment_claim"] == false
        && receipt["observation_complete"] == true
        && receipt["observation_errors"]
            .as_array()
            .is_some_and(Vec::is_empty)
        && receipt["survivors_after_stop"]
            .as_array()
            .is_some_and(Vec::is_empty)
        && receipt["survivors_after_stop_count"].as_u64() == Some(0)
        && receipt["unknown_after_stop"]
            .as_array()
            .is_some_and(Vec::is_empty)
        && receipt["unknown_after_stop_count"].as_u64() == Some(0)
        && receipt["descendants_observed"].as_u64().is_some()
        && receipt["resident_memory_stop_threshold_bytes"]
            .as_u64()
            .is_some()
        && receipt["peak_observed_tree_resident_bytes"]
            .as_u64()
            .is_some()
        && positive("sampling_interval_ms")
        && ["cpu_seconds", "fsize_bytes", "core_bytes", "nofile"]
            .iter()
            .all(|key| receipt["limits"][*key].as_u64().is_some())
        && (outcome == Some("exited")
            || receipt["descendants_alive_after_exit_count"].as_u64() == Some(0))
        && listed_identities_valid(
            receipt,
            "stopped_descendants",
            "stopped_descendants_count",
            false,
        )
        && listed_identities_valid(
            receipt,
            "descendants_alive_after_exit",
            "descendants_alive_after_exit_count",
            true,
        )
        && receipt["escaped_descendants_killed"]
            .as_u64()
            .zip(receipt["stopped_descendants_count"].as_u64())
            .is_some_and(|(escaped, stopped)| escaped <= stopped)
}

fn listed_identities_valid(receipt: &Value, list: &str, count: &str, unsignalled: bool) -> bool {
    let (Some(entries), Some(count)) = (receipt[list].as_array(), receipt[count].as_u64()) else {
        return false;
    };
    entries.len() as u64 == count.min(64)
        && entries.iter().all(|entry| {
            entry["pid"]
                .as_u64()
                .is_some_and(|pid| pid > 0 && pid <= i32::MAX as u64)
                && entry["start_us"].as_u64().is_some_and(|start| start > 0)
                && matches!(
                    entry["found_by"].as_str(),
                    Some("tree" | "session_scan" | "cwd_scan" | "marker_scan")
                )
                && if unsignalled {
                    entry.get("last_signal").is_some_and(Value::is_null)
                } else {
                    matches!(entry["last_signal"].as_str(), Some("SIGTERM" | "SIGKILL"))
                }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    pub(crate) fn valid_tree_receipt() -> Value {
        json!({
            "schema":TREE_SUPERVISOR_SCHEMA, "argv":["/usr/bin/true"],
            "pid":100, "pgid":100, "child_reaped":true, "outcome":"exited",
            "exit_code":0, "signal":null, "acceptance_eligible":false, "release_proof":false,
            "hard_memory_limit_claim":false, "host_descendant_containment_claim":false,
            "containment":"process_group_plus_sampled_descendants",
            "observation_complete":true, "observation_errors":[],
            "survivors_after_stop":[], "survivors_after_stop_count":0,
            "unknown_after_stop":[], "unknown_after_stop_count":0,
            "descendants_observed":0, "resident_memory_stop_threshold_bytes":1024,
            "peak_observed_tree_resident_bytes":0, "sampling_interval_ms":20,
            "stopped_descendants":[], "stopped_descendants_count":0,
            "descendants_alive_after_exit":[], "descendants_alive_after_exit_count":0,
            "escaped_descendants_killed":0,
            "limits":{"cpu_seconds":1,"fsize_bytes":1024,"core_bytes":0,"nofile":128}
        })
    }

    #[test]
    fn cpu_stop_needs_a_tree_sample_at_the_declared_limit_and_clean_termination() {
        let mut receipt = valid_tree_receipt();
        receipt["outcome"] = json!("cpu_budget_exceeded");
        receipt["signal"] = json!(15);
        receipt["exit_code"] = Value::Null;
        let accepted =
            |r: &Value| supervisor_termination_confirmed(r, TREE_SUPERVISOR_SCHEMA, &r["argv"]);
        assert!(!accepted(&receipt));
        receipt["cpu_watch"] = json!({"mode":"sampled_per_process", "hard_cpu_limit_claim":false,
            "threshold_seconds":1,"peak_observed_ns":1_000_000_000,"unobserved_descendants":0});
        assert!(accepted(&receipt));
        for (key, value) in [
            ("threshold_seconds", json!(2)),
            ("mode", json!("unknown")),
            ("hard_cpu_limit_claim", json!(true)),
            ("peak_observed_ns", json!(999_999_999)),
            ("unobserved_descendants", Value::Null),
        ] {
            let mut bad = receipt.clone();
            bad["cpu_watch"][key] = value;
            assert!(!accepted(&bad));
        }
        receipt["survivors_after_stop_count"] = json!(1);
        assert!(!accepted(&receipt));
    }

    #[test]
    fn supervisor_decoder_rejects_unknown_and_contradictory_evidence() {
        let valid = valid_tree_receipt();
        let accepted = |value: &Value| {
            supervisor_termination_confirmed(value, TREE_SUPERVISOR_SCHEMA, &valid["argv"])
        };
        assert!(accepted(&valid));
        for (key, value) in [
            ("exit_code", json!(4_294_967_296_u64)),
            ("exit_code", json!(-1)),
            ("exit_code", json!("0")),
            ("signal", json!(9)),
            ("child_reaped", json!("true")),
            ("child_reaped", Value::Null),
            ("outcome", json!("new_unknown_outcome")),
            ("observation_complete", json!(false)),
            ("observation_complete", Value::Null),
            ("observation_errors", json!(["failed"])),
            ("survivors_after_stop", json!([{"pid":101,"start_us":5}])),
            ("survivors_after_stop_count", json!(1)),
            ("unknown_after_stop_count", json!(1)),
            ("unknown_after_stop", json!([{"pid":101,"start_us":5}])),
            ("stopped_descendants_count", json!(1)),
            ("pgid", json!(101)),
            ("host_descendant_containment_claim", json!(true)),
            ("descendants_alive_after_exit_count", Value::Null),
        ] {
            let mut bad = valid.clone();
            bad[key] = value;
            assert!(!accepted(&bad), "accepted {key}: {bad}");
        }
        let mut legacy = valid.clone();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("observation_complete");
        assert!(!accepted(&legacy));
        let mut stopped = valid.clone();
        stopped["outcome"] = json!("cancelled");
        stopped["exit_code"] = Value::Null;
        stopped["signal"] = json!(9);
        assert!(accepted(&stopped), "stopped is not necessarily successful");
    }
}
