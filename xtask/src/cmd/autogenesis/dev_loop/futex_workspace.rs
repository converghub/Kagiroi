//! Join the current cycle to the acknowledged M0b process and fenced disk readback.
use super::*;
use anyhow::{Result, ensure};

pub(super) fn requested(items: &[LiveItem]) -> bool {
    let kernel = |i: &LiveItem| {
        i.rule == "kernel-source"
            && matches!(
                i.path.as_str(),
                "kernel/src/memory/io_copy.rs"
                    | "kernel/src/sched/futex_queue.rs"
                    | "kernel/src/proc/resident_task.rs"
                    // The old side of the deletion still contributes to impact.
                    | "kernel/src/compat/linux/prelude_state.rs"
            )
    };
    let workspace = |i: &LiveItem| {
        matches!(
            i.rule.as_str(),
            "private-workspace-file" | "libraryos-broad"
        ) && i.path == "libraryOS/linux_compat/src/server/private_workspace/file.rs"
    };
    items.iter().any(kernel)
        && items.iter().any(workspace)
        && items
            .iter()
            .all(|i| kernel(i) || workspace(i) || TARGET_LIFECYCLE_RULES.contains(&i.rule.as_str()))
}

fn witness(source: &str, base: &Value) -> Result<Value> {
    let capture =
        super::fixed_hello_capture::FixedHelloCapture::open("futex-workspace", source, base)?;
    let record = &capture.record;
    let exp = &record["expected_context"];
    let cap = &record["capture"];
    let milestones = &cap["milestones"];
    let obs = &milestones["self_host_m0b_result"];
    let disk = &record["workspace_disk_readback"]["futex_workspace"];
    ensure!(
        exp["private_workspace_disk_bytes"] == abi::storage::workspace_pages::DISK_BYTES
            && cap["schema"] == "kagiroi.initial_export.self_host_m0b_window_diagnostic.v1"
            && obs["exit_status"] == 0
            && obs["spawned_pid"].as_u64().is_some_and(|pid| pid > 0)
            && disk["pid"] == obs["spawned_pid"]
            && disk["child"].as_i64().is_some_and(|child| child > 0)
            && disk["child"] != disk["pid"]
            && disk["requeued"] == 1
            && disk["source_wake"] == 0
            && disk["destination_wake"] == 1
            && disk["waited"] == disk["child"]
            && disk["wait_status"] == 0,
        "guest identity, futex or workspace mismatch"
    );
    let value = capture.observed()?;
    ensure!(
        obs["spawned_pid"] == value.pid
            && value.output_len == 144
            && obs["output_hex"] == hex::encode(&value.output[..144]),
        "different observed M0b process"
    );
    let mut proof = capture.claim()?;
    proof["disk"] = record["workspace_disk_readback"].clone();
    Ok(proof)
}

pub(super) fn verify(
    target_path: &Path,
    target: &Value,
    source: &str,
    base: &Value,
) -> LiveOutcome {
    match witness(source, base) {
        Ok(evidence) => {
            let mut outcome = target_lifecycle(target_path, target);
            outcome.evidence["futex_workspace"] = evidence;
            outcome
        }
        Err(e) => failed(
            super::super::target_artifact_stream_receipt::ReceiptFailure::detail(
                "FUTEX_WORKSPACE_WITNESS_INVALID",
                format!("{e:#}"),
            ),
            Value::Null,
        ),
    }
}

#[cfg(test)]
#[test]
fn combined_path_requires_both_subjects_and_rejects_uncovered_kernel_changes() {
    let item = |rule: &str, path: &str| LiveItem {
        rule: rule.into(),
        class: String::new(),
        path: path.into(),
    };
    let kernel = item("kernel-source", "kernel/src/memory/io_copy.rs");
    let file = item(
        "libraryos-broad",
        "libraryOS/linux_compat/src/server/private_workspace/file.rs",
    );
    assert!(!requested(std::slice::from_ref(&kernel)));
    assert!(!requested(std::slice::from_ref(&file)));
    for path in [
        "kernel/src/proc/resident_task.rs",
        "kernel/src/compat/linux/prelude_state.rs",
    ] {
        let pair = [
            item("kernel-source", path),
            item("private-workspace-file", &file.path),
        ];
        assert!(requested(&pair));
        assert!(!requested(&pair[..1]));
        assert!(!requested(&pair[1..]));
        assert!(!requested(&[
            item("kernel", path),
            item("private-workspace-file", &file.path)
        ]));
    }
    let mut items = vec![kernel, file];
    assert!(requested(&items));
    items.push(item("kernel-source", "kernel/src/memory.rs"));
    assert!(!requested(&items));
}
