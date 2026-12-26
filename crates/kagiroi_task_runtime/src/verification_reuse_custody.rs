//! Recheck the existing isolated Cargo supervisor contract for a retained gate.
//!
//! The caller first authenticates these bytes as part of the original broker
//! snapshot. This module neither authenticates an arbitrary JSON producer nor
//! grants containment, acceptance, or release authority. The removed sandbox
//! copy is not reopened; its original command receipt is checked with the very
//! same termination decoder used before `domain::execute` returned.

use crate::verification_reuse::{POWER_COMMAND, Refusal, ReuseResult};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Component, Path};

/// The identity of the one successfully supervised run. No Deserialize: a
/// string saying a run passed cannot construct this result.
#[derive(Debug, PartialEq, Eq)]
pub struct VerifiedIsolatedRun {
    pub run: u64,
    pub argv: Vec<String>,
}

/// `candidate_tree` is the original Task's independently retained index tree,
/// not its HEAD tree or an untrusted candidate claim. Paths retain their old
/// logical identity even after the isolated copy/target has been reclaimed.
pub fn validate_power_isolated_run(
    lane: &Value,
    original_workspace: &Path,
    candidate_tree: &str,
    object_format: &str,
    output_bytes: u64,
) -> ReuseResult<VerifiedIsolatedRun> {
    let refuse = || Refusal::OriginalValidatorRejected;
    let tree_len = match object_format {
        "sha1" => 40,
        "sha256" => 64,
        _ => return Err(refuse()),
    };
    if candidate_tree.len() != tree_len
        || !candidate_tree
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || lane["schema"] != "kagiroi.isolated_candidate_lane.v1"
        || lane["tree"] != candidate_tree
        || lane["object_format"] != object_format
        || lane["candidate_execution"] != crate::isolated::SEATBELT_RUST_CARGO
        || lane["execution_domain"] != crate::isolated::EXECUTION_DOMAIN
        || lane["copy_has_git"] != false
        || lane["network"] != "not_used"
        || lane["acceptance_eligible"] != false
        || lane["release_proof"] != false
    {
        return Err(refuse());
    }
    let expected = crate::isolated::cargo_gate_args(POWER_COMMAND).ok_or_else(refuse)?;
    let runs = lane["runs"].as_array().ok_or_else(refuse)?;
    let mut ids = BTreeSet::new();
    let mut selected = None;
    for run in runs {
        let id = run["run"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or_else(refuse)?;
        if !ids.insert(id) {
            return Err(refuse());
        }
        if run["cargo_args"] == serde_json::json!(expected) {
            if selected.replace((id, run)).is_some() {
                return Err(refuse());
            }
        }
    }
    let (id, run) = selected.ok_or_else(refuse)?;
    let receipt = &run["command_receipt"];
    let argv: Vec<String> =
        serde_json::from_value(receipt["argv"].clone()).map_err(|_| refuse())?;
    let toolchain = Path::new(lane["toolchain"]["path"].as_str().ok_or_else(refuse)?);
    let expected_cargo = toolchain.join("bin/cargo");
    if !absolute_normal(original_workspace)
        || !absolute_normal(toolchain)
        || argv.len() != 4 + expected.len()
        || argv[0] != "/usr/bin/sandbox-exec"
        || argv[1] != "-f"
        || Path::new(&argv[3]) != expected_cargo
        || argv[4..] != expected
    {
        return Err(refuse());
    }
    let profile = Path::new(&argv[2]);
    let relative = profile
        .strip_prefix(original_workspace.join("out/isolated-candidate"))
        .map_err(|_| refuse())?;
    if !absolute_normal(profile)
        || relative.components().count() != 2
        || profile.file_name().and_then(|s| s.to_str()) != Some(&format!("gate-{id}.sb"))
    {
        return Err(refuse());
    }
    let supervisor = &receipt["supervisor"];
    if run.get("refused_before_start").is_some()
        || run["outcome"] != "exited"
        || run["tree_kept"] != true
        || run["descendants_survived_exit"] != false
        || receipt["outcome"] != "exited"
        || receipt["exit_code"] != 0
        || receipt["child_started"] != true
        || receipt["child_reaped"] != true
        || receipt["execution_domain"] != crate::isolated::EXECUTION_DOMAIN
        || receipt["acceptance_eligible"] != false
        || receipt["release_proof"] != false
        || receipt["guest_actual"] != false
        || receipt["elapsed_ms"].as_u64().is_none()
        || receipt["output_bytes_observed"].as_u64() != Some(output_bytes)
        || !receipt["output_failure"].is_null()
        || !receipt["file_stdout_bytes_observed"].is_null()
        || supervisor["outcome"] != "exited"
        || supervisor["exit_code"] != 0
        || supervisor["descendants_alive_after_exit_count"] != 0
        || !crate::domain::supervisor_termination_confirmed(
            supervisor,
            crate::cargo_domain::TREE_SUPERVISOR_SCHEMA,
            &receipt["argv"],
        )
    {
        return Err(refuse());
    }
    Ok(VerifiedIsolatedRun { run: id, argv })
}

fn absolute_normal(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Value {
        let args = crate::isolated::cargo_gate_args(POWER_COMMAND).unwrap();
        let mut argv = vec![
            "/usr/bin/sandbox-exec".to_string(),
            "-f".into(),
            "/original/out/isolated-candidate/123-456/gate-1.sb".into(),
            "/toolchain/bin/cargo".into(),
        ];
        argv.extend(args.clone());
        let mut supervisor = crate::domain::valid_tree_receipt();
        supervisor["argv"] = json!(argv);
        json!({"schema":"kagiroi.isolated_candidate_lane.v1", "tree":"a".repeat(40),
            "object_format":"sha1", "candidate_execution":crate::isolated::SEATBELT_RUST_CARGO,
            "execution_domain":crate::isolated::EXECUTION_DOMAIN, "copy_has_git":false,
            "network":"not_used", "toolchain":{"path":"/toolchain"},
            "acceptance_eligible":false,"release_proof":false,
            "runs":[{"run":1,"cargo_args":args,"outcome":"exited","tree_kept":true,
            "descendants_survived_exit":false,"command_receipt":{"argv":argv,"exit_code":0,
            "outcome":"exited","elapsed_ms":10,"child_reaped":true,"child_started":true,
            "output_bytes_observed":42,"execution_domain":crate::isolated::EXECUTION_DOMAIN,
            "acceptance_eligible":false,"release_proof":false,"guest_actual":false,
            "supervisor":supervisor}}]})
    }

    fn check(lane: &Value) -> ReuseResult<VerifiedIsolatedRun> {
        validate_power_isolated_run(lane, Path::new("/original"), &"a".repeat(40), "sha1", 42)
    }

    #[test]
    fn missing_old_format_unknown_termination_and_forged_candidate_refuse() {
        assert_eq!(check(&fixture()).unwrap().run, 1);
        for (pointer, value) in [
            ("/runs/0/command_receipt", Value::Null),
            ("/runs/0/command_receipt/child_reaped", json!(false)),
            (
                "/runs/0/command_receipt/supervisor/observation_complete",
                json!(false),
            ),
            (
                "/runs/0/command_receipt/supervisor/unknown_after_stop_count",
                json!(1),
            ),
            (
                "/runs/0/command_receipt/supervisor/descendants_alive_after_exit_count",
                json!(1),
            ),
            (
                "/runs/0/command_receipt/supervisor/argv/0",
                json!("/usr/bin/true"),
            ),
            ("/runs/0/command_receipt/outcome", json!("outcome_unknown")),
            ("/runs/0/command_receipt/exit_code", json!(1)),
            ("/runs/0/command_receipt/output_bytes_observed", json!(41)),
            ("/runs/0/descendants_survived_exit", json!(true)),
            ("/runs/0/tree_kept", json!(false)),
            ("/tree", json!("b".repeat(40))),
            ("/candidate_execution", json!("host")),
            ("/acceptance_eligible", json!(true)),
        ] {
            let mut lane = fixture();
            *lane.pointer_mut(pointer).unwrap() = value;
            assert!(check(&lane).is_err(), "{pointer}");
        }
    }

    #[test]
    fn duplicate_run_other_tool_profile_and_filtered_command_refuse() {
        let lane = fixture();
        let mut duplicate = lane.clone();
        duplicate["runs"]
            .as_array_mut()
            .unwrap()
            .push(lane["runs"][0].clone());
        assert!(check(&duplicate).is_err());
        for value in [
            "/another/out/isolated-candidate/x/gate-1.sb",
            "/original/out/isolated-candidate/x/../gate-1.sb",
            "/original/out/isolated-candidate/x/gate-2.sb",
        ] {
            let mut changed = lane.clone();
            changed["runs"][0]["command_receipt"]["argv"][2] = json!(value);
            assert!(check(&changed).is_err());
        }
        let mut changed = lane.clone();
        changed["runs"][0]["command_receipt"]["argv"][3] = json!("/other/bin/cargo");
        assert!(check(&changed).is_err());
        let mut changed = lane;
        changed["runs"][0]["cargo_args"]
            .as_array_mut()
            .unwrap()
            .push(json!("filter"));
        assert!(check(&changed).is_err());
    }
}
