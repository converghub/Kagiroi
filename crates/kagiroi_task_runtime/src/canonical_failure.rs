//! Auxiliary records of a refused cycle. Nothing here can turn it into a
//! pass. Only the structured chain can distinguish an unavailable target
//! from a check that actually rejected the candidate.
use super::{MAX_RECORD_BYTES, c, regular};
use kagiroi_broker::protected_data::unique_json;
use serde_json::{Value, json};
use std::path::Path;

const START_REFUSED: &str = "LIVE_TARGET_START_NOT_ACCEPTED";
const LIVE_FILE: &str = "live/development-cycle-live-requirements.json";
const CLOSEOUT: &str = "kagiroi.autogenesis.dev_loop_closeout.v1";

fn bound(reference: &Value, path: &str, bytes: &[u8]) -> bool {
    reference["exists"] == true
        && reference["path"] == path
        && reference["digest"] == format!("sha256:{}", crate::sha256(bytes))
}

/// Only a live-only block after successful, fresh host checks. Require
/// agreement through the cycle -> live list -> rejected closeout and the
/// exact target of that cycle. An absent link cannot reclassify a failure.
pub(super) fn start_refused(
    lane: &Path,
    cycle: &Value,
    live_bytes: &[u8],
    gates: &[(String, Vec<u8>)],
) -> Option<Value> {
    let generation = cycle["source_generation"].as_str()?;
    let cycle_id = cycle["cycle_id"].as_str()?;
    let phases = cycle["phases"].as_array()?;
    let live_phase = phases.iter().find(|p| p["phase"] == "live")?;
    let root = c::Gates::Host.cycle_dir();
    if cycle["blocking_reason"] != "LIVE_REQUIRED_BUT_NOT_ACCEPTED"
        || cycle["verdict"] != "blocked"
        || cycle["status"] != "blocked"
        || cycle["final_source_generation"] != generation
        || generation.is_empty()
        || cycle_id.is_empty()
        || live_phase["status"] != "typed_blocked"
        || live_phase["blocking_reason"] != "LIVE_CLOSEOUT_NOT_ACCEPTED"
        || !bound(
            &live_phase["artifact"],
            &format!("{root}/{LIVE_FILE}"),
            live_bytes,
        )
        || !phases
            .iter()
            .any(|p| p["phase"] == "gate_plan" && p["status"] == "passed")
        || !phases
            .iter()
            .any(|p| p["phase"] == "cleanup" && p["status"] == "passed")
        || phases.iter().any(|p| {
            !matches!(p["phase"].as_str(), Some("live" | "review_decision"))
                && !matches!(p["status"].as_str(), Some("passed" | "not_required"))
        })
        || gates.is_empty()
        || cycle["gate_reuse"]["summary"]["executed_count"].as_u64()? != gates.len() as u64
        || cycle["gate_reuse"]["summary"]["reused_count"] != 0
    {
        return None;
    }
    for (id, bytes) in gates {
        let gate = unique_json(bytes).ok()?;
        if gate["schema"] != "kagiroi.autogenesis.child_execution_verdict.v1"
            || gate["gate_id"] != id.as_str()
            || gate["source_generation"] != generation
            || gate["acceptance_eligible"] != true
            || gate["process_exit_success"] != true
            || gate["process_exit_code"] != 0
            || gate.get("execution_kind").is_some()
            || gate
                .get("candidate_execution")
                .is_some_and(|kind| kind != "host")
        {
            return None;
        }
    }
    let live = unique_json(live_bytes).ok()?;
    if live["schema"] != "kagiroi.autogenesis.development_cycle_live_requirements.v1"
        || live["cycle_id"] != cycle_id
        || live["source_generation"] != generation
        || live["blocking_reason"] != "LIVE_CLOSEOUT_NOT_ACCEPTED"
        || live["acceptance_eligible"] != false
    {
        return None;
    }
    let (index, result) = live["results"]
        .as_array()?
        .iter()
        .enumerate()
        .find(|(_, result)| result["acceptance_eligible"] != true)?;
    let scenario = result["scenario"].as_str()?;
    if scenario.is_empty()
        || scenario.len() > 128
        || !scenario
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        || result["requirement_index"].as_u64()? != index as u64
        || result["evidence_contract"] != CLOSEOUT
        || result["blocking_reason"] != "LIVE_CLOSEOUT_NOT_ACCEPTED"
        || result["acceptance_eligible"] != false
    {
        return None;
    }
    // Construct the paths here. No file names are taken from a receipt.
    let dir = format!("{root}/live/{:02}-{scenario}", index + 1);
    let path = format!("{dir}/dev-loop-closeout.json");
    let bytes = regular(&lane.join(&path), MAX_RECORD_BYTES).ok()?;
    if !bound(&result["artifact"], &path, &bytes) {
        return None;
    }
    let closeout = unique_json(&bytes).ok()?;
    let verdict = &closeout["evidence_verdict"];
    let target = format!("{dir}/target/target-session.json");
    if closeout["schema"] != CLOSEOUT
        || closeout["scenario"] != scenario
        || closeout["target"] != target
        || closeout["blocking_reason"] != START_REFUSED
        || verdict["blocking_reason"] != START_REFUSED
        || verdict["blocked"] != true
        || verdict["source_generation"] != generation
        || verdict["acceptance_eligible"] != false
        || verdict["producer_run_id"].as_str()? != closeout["run_id"].as_str()?
        || verdict["execution_nonce"].as_str()?
            != result["validation"]["execution_nonce"].as_str()?
    {
        return None;
    }
    let session = unique_json(&regular(&lane.join(target), MAX_RECORD_BYTES).ok()?).ok()?;
    let cleanup = &session["start_failure_cleanup"];
    let run_id = session["run_id"].as_str()?;
    if session["schema"] != "kagiroi.autogenesis.persistent_reactor_target.v1"
        || session["parent_cycle_id"] != cycle_id
        || session["build_source_generation"] != generation
        || session["persistent_process_live"] != false
        // An image build failure before QEMU was spawned remains a failed check.
        || session["pid"].as_u64()? == 0
        || session["process_start_identity"].as_str()?.is_empty()
        || session["blocking_reason"].as_str()?.is_empty()
        || run_id.is_empty()
        || session["acceptance_eligible"] != false
        || cleanup["schema"] != "kagiroi.autogenesis.target_start_failure_cleanup.v1"
        || cleanup["run_id"] != run_id
        || cleanup["parent_cycle_id"] != cycle_id
        || cleanup["pid"] != session["pid"]
        || cleanup["process_start_identity"] != session["process_start_identity"]
        || cleanup["blocking_reason"] != session["blocking_reason"]
        || cleanup["process_stopped"] != true
        || cleanup["acceptance_eligible"] != true
    {
        return None;
    }
    let diagnostic = &session["start_failure_diagnostic"];
    let own_diagnostic = (diagnostic["run_id"] == run_id
        && diagnostic["role"] == "diagnostic_fallback"
        && diagnostic["acceptance_eligible"] == false
        && diagnostic["release_proof"] == false)
        .then_some(diagnostic);
    Some(
        json!({"closeout":closeout,"target_run_id":session["run_id"],
        "blocking_reason":session["blocking_reason"],
        "failure_detail":session["artifact_stream"]["failure_detail"],
        "diagnostic":own_diagnostic}),
    )
}

/// Read the producer's bounded JSON, not surrounding (possibly unrelated)
/// tool output. Neither arbitrary console text nor host paths go to residents.
fn test_names(stderr: &[u8], gate: &Value) -> Vec<String> {
    let mut names = Vec::new();
    for line in stderr.split(|b| *b == b'\n').rev() {
        let Some(bytes) = line.strip_prefix(b"failed_gate_output=") else {
            continue;
        };
        if bytes.len() > 128 * 1024 {
            continue;
        }
        let Ok(d) = unique_json(bytes) else { continue };
        if d["role"] != "diagnostic_fallback"
            || d["acceptance_eligible"] != false
            || d["release_proof"] != false
            || d["gate_id"] != gate["gate_id"]
            || !gate["producer_run_id"].is_string()
            || d["producer_run_id"] != gate["producer_run_id"]
            || d["blocking_reason"] != gate["blocking_reason"]
        {
            continue;
        }
        for name in d["failed_tests"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !name.is_empty()
                && name.len() <= 256
                && name
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | ':'))
                && !names.iter().any(|s| s == name)
            {
                names.push(name.to_owned());
                if names.len() == 32 {
                    return names;
                }
            }
        }
        break;
    }
    names
}

fn code(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
    })
}

/// A shared, finite explanation. The failed gate comes from the verdict;
/// console output is an optional hint for identifying individual test cases.
pub(super) fn report(
    cycle: &Value,
    gates: &[(String, Vec<u8>)],
    stderr: &[u8],
    target: Option<&Value>,
) -> Value {
    let failed: Vec<_> = gates
        .iter()
        .filter_map(|(id, bytes)| {
            let v = unique_json(bytes).ok()?;
            if v["gate_id"] != id.as_str()
                || v["blocked"] != true
                || v["acceptance_eligible"] != false
                || v["blocking_reason"]
                    == autogenesis_core::schema::CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON
            {
                return None;
            }
            Some(json!({
                "gate_id": id,
                "reason": code(&v["blocking_reason"]),
                "failed_tests": test_names(stderr, &v),
            }))
        })
        .collect();
    json!({
        "schema": "kagiroi.task.cycle_failure.v1", "role": "diagnostic_fallback",
        "acceptance_eligible": false, "release_proof": false,
        "reason": code(&cycle["blocking_reason"]), "failed_gates": failed,
        "target_reason": target.and_then(|t| code(&t["blocking_reason"])),
    })
}

/// Host-only output is registered only for an owner run. It is not an
/// operation result, so the resident's artifact reader cannot request it.
pub(super) fn owner_output(stderr: &[u8], target: Option<&Value>) -> Value {
    let offset = stderr.len().saturating_sub(16 * 1024);
    json!({"schema":"kagiroi.task.owner_cycle_output.v1","role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"target":target,
        "stderr":{"observed_bytes":stderr.len(),"omitted_prefix_bytes":offset,"tail":String::from_utf8_lossy(&stderr[offset..])}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn diagnostic_is_bounded_and_only_reports_the_failed_gates_own_tests() {
        let gate = json!({"gate_id":"cargo-test-a","producer_run_id":"flight-1","blocked":true,
            "acceptance_eligible":false,"blocking_reason":"CHILD_EXECUTION_FAILED"});
        let gates = vec![("cargo-test-a".into(), serde_json::to_vec(&gate).unwrap())];
        let output = json!({"role":"diagnostic_fallback","release_proof":false,"acceptance_eligible":false,
            "gate_id":"cargo-test-a","producer_run_id":"flight-1","blocking_reason":"CHILD_EXECUTION_FAILED",
            "failed_tests":["workspace::check","workspace::check","/host/private::key"],
            "stdout":{"tail":"    app::unrelated_helper\ntest workspace::check ... FAILED\n    workspace::check\n    /host/private::key\n"},
            "stderr":{"tail":"private"}});
        let stderr = format!("private\nfailed_gate_output={output}\n");
        let summary = report(&json!({}), &gates, stderr.as_bytes(), None);
        assert_eq!(
            summary["failed_gates"][0]["failed_tests"],
            json!(["workspace::check"])
        );
        assert!(!summary.to_string().contains("private"));
        assert_eq!(summary["acceptance_eligible"], false);
        let other = stderr.replace("flight-1", "flight-2");
        assert!(test_names(other.as_bytes(), &gate).is_empty());
        let owner = owner_output(&[b'x'; 20000], None);
        assert_eq!(owner["stderr"]["tail"].as_str().unwrap().len(), 16384);
        assert_eq!(owner["release_proof"], false);
    }

    #[test]
    fn only_the_bound_start_failure_after_all_host_checks_is_inconclusive() {
        let temp = tempfile::tempdir().unwrap();
        let lane = temp.path();
        let root = c::Gates::Host.cycle_dir();
        let dir = format!("{root}/live/01-hotload-displayos-dawn");
        let target = format!("{dir}/target/target-session.json");
        let path = format!("{dir}/dev-loop-closeout.json");
        fs::create_dir_all(lane.join(&dir).join("target")).unwrap();
        let session = json!({"schema":"kagiroi.autogenesis.persistent_reactor_target.v1",
            "parent_cycle_id":"cycle","build_source_generation":"gen","persistent_process_live":false,
            "run_id":"target","acceptance_eligible":false,"pid":42,"process_start_identity":"born",
            "start_failure_cleanup":{"schema":"kagiroi.autogenesis.target_start_failure_cleanup.v1",
                "acceptance_eligible":true,"parent_cycle_id":"cycle","run_id":"target","pid":42,
                "process_stopped":true,"process_start_identity":"born",
                "blocking_reason":"PERSISTENT_TARGET_ARTIFACT_STREAM_WINDOW_FAILED"},
            "start_failure_diagnostic":{"serial_bytes":0,"run_id":"target","role":"diagnostic_fallback",
                "acceptance_eligible":false,"release_proof":false},
            "blocking_reason":"PERSISTENT_TARGET_ARTIFACT_STREAM_WINDOW_FAILED"});
        fs::write(lane.join(&target), session.to_string()).unwrap();
        let close = json!({"schema":CLOSEOUT,"scenario":"hotload-displayos-dawn","target":target,"run_id":"loop",
            "blocking_reason":START_REFUSED,"evidence_verdict":{"producer_run_id":"loop","source_generation":"gen",
            "blocking_reason":START_REFUSED,"execution_nonce":"nonce","blocked":true,"acceptance_eligible":false}});
        fs::write(lane.join(&path), close.to_string()).unwrap();
        let reference = |path: &str, v: &Value| {
            json!({"path":path,"exists":true,
            "digest":format!("sha256:{}",crate::sha256(v.to_string().as_bytes()))})
        };
        let live = json!({"schema":"kagiroi.autogenesis.development_cycle_live_requirements.v1",
            "cycle_id":"cycle","source_generation":"gen","acceptance_eligible":false,
            "blocking_reason":"LIVE_CLOSEOUT_NOT_ACCEPTED","results":[{"scenario":"hotload-displayos-dawn",
            "requirement_index":0,"evidence_contract":CLOSEOUT,"blocking_reason":"LIVE_CLOSEOUT_NOT_ACCEPTED",
            "acceptance_eligible":false,"validation":{"execution_nonce":"nonce"},"artifact":reference(&path,&close)}]});
        let cycle = json!({"cycle_id":"cycle","source_generation":"gen","final_source_generation":"gen",
            "blocking_reason":"LIVE_REQUIRED_BUT_NOT_ACCEPTED","status":"blocked","verdict":"blocked",
            "gate_reuse":{"summary":{"executed_count":1,"reused_count":0}},
            "phases":[{"phase":"gate_plan","status":"passed"},{"phase":"cleanup","status":"passed"},
            {"phase":"live","status":"typed_blocked","blocking_reason":"LIVE_CLOSEOUT_NOT_ACCEPTED",
            "artifact":reference(&format!("{root}/{LIVE_FILE}"),&live)}]});
        let gates = vec![(
            "gate".to_string(),
            json!({"schema":"kagiroi.autogenesis.child_execution_verdict.v1",
            "gate_id":"gate","source_generation":"gen","acceptance_eligible":true,
            "process_exit_success":true,"process_exit_code":0})
            .to_string()
            .into_bytes(),
        )];
        let read = |cycle: &Value, gates: &[(String, Vec<u8>)]| {
            start_refused(lane, cycle, live.to_string().as_bytes(), gates)
        };
        assert_eq!(
            read(&cycle, &gates).unwrap()["diagnostic"]["serial_bytes"],
            0
        );
        assert!(read(&cycle, &[]).is_none());
        let mut changed = cycle.clone();
        changed["phases"][2]["artifact"]["digest"] = json!("other");
        assert!(read(&changed, &gates).is_none());
        let mut bad = session.clone();
        bad["start_failure_diagnostic"]["run_id"] = json!("different");
        fs::write(lane.join(&target), bad.to_string()).unwrap();
        assert!(read(&cycle, &gates).unwrap()["diagnostic"].is_null());
        bad["pid"] = Value::Null;
        bad["start_failure_cleanup"]["pid"] = Value::Null;
        fs::write(lane.join(&target), bad.to_string()).unwrap();
        assert!(read(&cycle, &gates).is_none());
        for (field, value) in [
            ("run_id", json!("other")),
            ("parent_cycle_id", json!("other")),
            ("pid", json!(43)),
            ("process_start_identity", json!("other")),
            ("process_stopped", json!(false)),
            ("acceptance_eligible", json!(false)),
        ] {
            let mut other = session.clone();
            other["start_failure_cleanup"][field] = value;
            fs::write(lane.join(&target), other.to_string()).unwrap();
            assert!(read(&cycle, &gates).is_none(), "{field}");
        }
        let mut other = session.clone();
        other["parent_cycle_id"] = json!("other");
        fs::write(lane.join(&target), other.to_string()).unwrap();
        assert!(read(&cycle, &gates).is_none());
        fs::write(lane.join(&target), session.to_string()).unwrap();
        fs::write(
            lane.join(&path),
            close
                .to_string()
                .replace(START_REFUSED, "LIVE_EXECUTION_FAILED"),
        )
        .unwrap();
        assert!(read(&cycle, &gates).is_none());
    }
}
