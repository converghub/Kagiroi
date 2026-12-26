//! Check the AArch64 spawn reservation at its consumer, in a fresh guest.
use super::super::target_artifact_stream_receipt::ReceiptFailure;
use super::*;
use crate::cmd::run::{RunContext, run_initial_export_proc_ipc_capture_owned};

pub(super) fn requested(impact: &Value, items: &[LiveItem]) -> bool {
    fn leaf(item: &LiveItem) -> Option<&str> {
        item.path.strip_prefix("libraryOS/orchestratoros/src/")
    }
    let owns_ipc = items.iter().any(|item| {
        matches!(
            leaf(item),
            Some("spawn_server/proc_ipc_parent.rs" | "proc_ipc_observation.rs")
        )
    });
    let browser_handover = live_items(impact, "browser-proc-ipc")
        .iter()
        .any(|item| item.path == "libraryOS/orchestratoros/src/browser/handover.rs");
    owns_ipc
        && items.iter().all(|item| {
            item.rule == "orchestratoros"
                && match leaf(item) {
                    Some(
                        "app_launch.rs"
                        | "client.rs"
                        | "lib.rs"
                        | "proc_ipc_observation.rs"
                        | "spawn_server.rs"
                        | "spawn_server/execution_lifecycle_production.rs"
                        | "spawn_server/hello_sink_admission.rs"
                        | "spawn_server/prelude_bootstrap.rs"
                        | "spawn_server/proc_ipc_parent.rs"
                        | "spawn_server/request_v1.rs"
                        | "spawn_server/request_v2_inner.rs",
                    ) => true,
                    Some("boot_handover.rs") => browser_handover,
                    _ => false,
                }
        })
}

fn verify_record(record: &Value, expected: &Value) -> Result<()> {
    let capture = &record["capture"];
    let op = &expected["operation"];
    let milestones = &capture["milestones"];
    let children = capture["proc_ipc_launches"]
        .as_array()
        .context("missing observed children")?;
    let [first, next] = children.as_slice() else {
        anyhow::bail!("expected two completed IPC children")
    };
    let denied = &milestones["overlap_rejected_request"];
    let sequence = |row: &Value| row["spawn_req_seq"].as_u64().filter(|n| *n != 0);
    let pids = [first, next].map(|row| row["pid"].as_u64().filter(|pid| *pid != 0));
    let traces =
        [first, denied, next].map(|row| row["spawn_trace_id"].as_u64().filter(|trace| *trace != 0));
    let chunks = capture["chunks"]
        .as_array()
        .context("missing acknowledged stream")?
        .len();
    anyhow::ensure!(
        record["expected_context"] == *expected
            && record["capture_mode"] == "fixed_hello_probe"
            && capture["expected_operation"] == *op
            && op["command"] == "spawn ipc"
            && op["proc_ipc"]["launches"] == 2
            && op["overlap"]["expected_initial_policy_denials"] == 1
            && op["overlap"]["expected_successful_exits"] == 2
            && expected["kernel_sha256"].as_str().is_some()
            && capture["binding"]["kernel_sha256"] == expected["kernel_sha256"]
            && capture["schema"] == "kagiroi.initial_export.proc_ipc_window_diagnostic.v1"
            && milestones["observation_received"] == true
            && milestones.get("invalidated") == Some(&Value::Null)
            && milestones["overlap_commands_parsed"] == 3
            && milestones["proc_ipc_launches_passed"] == 2
            && denied["pid"] == 0
            && denied["invalidated"] == true
            && denied["spawn_status"] == abi::spawn::SPAWN_RESP_STATUS_DENIED
            && denied["spawn_reason"] == abi::spawn::SPAWN_REASON_POLICY_DENY
            && matches!((sequence(first),sequence(denied),sequence(next)), (Some(a),Some(b),Some(c)) if a < b && b < c)
            && pids.iter().all(Option::is_some)
            && pids[0] != pids[1]
            && matches!(traces, [Some(a), Some(b), Some(c)] if a != b && b != c && a != c)
            && [first, next].iter().all(|row| row["exit_status"] == 0
                && row["child"]["notification_recorded"] == true
                && row["parent"]["same_launch"] == true
                && row["parent"]["replies_adopted"] == 1
                && row["parent"]["notifications_counted_by_kernel"] == 1
                && row["parent"]["reply_head_hex"] == "706f6e67"
                && row["parent"]["exit_status_taken_twice"] == json!([0, -abi::errno::ENOENT]))
            && chunks > 0
            && capture["durable_chunk_count"].as_u64() == Some(chunks as u64)
            && milestones["acknowledged_chunk_count"].as_u64() == Some(chunks as u64),
        "native IPC reservation or retirement was not observed"
    );
    orchestrator_storage::verify_capture_cleanup(record)
}

pub(super) fn verify(
    args: &DevLoopArgs,
    target_path: &Path,
    target: &Value,
    source: &str,
) -> LiveOutcome {
    let image = match verified_storage_image(target, source) {
        Ok(image) => image,
        Err(failure) => return failed(failure, Value::Null),
    };
    let dir = args.artifact_dir.join("native-proc-ipc");
    let report = dir.join("initial-export-capture.json");
    let capture = (|| -> Result<Value> {
        let _profile = super::super::target_runtime::scoped_storage_image_environment()?;
        let ctx = RunContext {
            qemu_gdb_capture: None,
            arch: crate::env::arch::TargetArch::Aarch64,
            qemu_binary: None,
        };
        let fresh = futures::executor::block_on(run_initial_export_proc_ipc_capture_owned(
            ctx, dir, &image,
        ))?;
        image.verify_prepared(fresh.expected())?;
        verify_record(fresh.record(), fresh.expected())?;
        let receipt = file_digest_evidence(&report);
        let digest = format!(
            "sha256:{:x}",
            Sha256::digest(serde_json::to_vec_pretty(fresh.record())?)
        );
        anyhow::ensure!(
            receipt["digest"].as_str() == Some(&digest),
            "native IPC capture changed"
        );
        Ok(
            json!({"initial_export_capture":receipt, "source_generation":source,
            "kernel_elf_sha256":image.kernel_sha256,"artifact_snapshot_digest":image.artifact_snapshot_digest,
            "milestones":fresh.record()["capture"]["milestones"], "children":fresh.record()["capture"]["proc_ipc_launches"],
            "cleanup":fresh.record()["cleanup"], "acceptance_eligible":false,"release_proof":false}),
        )
    })();
    match capture {
        Ok(evidence) => {
            let mut outcome = target_lifecycle(target_path, target);
            outcome.evidence["native_proc_ipc"] = evidence;
            outcome
        }
        Err(error) => failed(
            ReceiptFailure::detail("NATIVE_PROC_IPC_CAPTURE_FAILED", format!("{error:#}")),
            json!({"initial_export_capture":file_digest_evidence(&report)}),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_proc_ipc_selection_requires_a_native_ipc_owner_and_the_browser_handover_if_changed() {
        let native = |path: &str| LiveItem {
            rule: "orchestratoros".into(),
            class: "orchestratoros".into(),
            path: format!("libraryOS/orchestratoros/src/{path}"),
        };
        let ipc = native("spawn_server/proc_ipc_parent.rs");
        assert!(requested(&json!({}), std::slice::from_ref(&ipc)));
        assert!(!requested(&json!({}), &[native("lib.rs")]));
        assert!(!requested(
            &json!({}),
            &[ipc.clone(), native("spawn_server/remote_ops.rs")]
        ));
        let handover = [ipc, native("boot_handover.rs")];
        assert!(!requested(&json!({}), &handover));
        let browser = json!({"classifications": [{"requires_live":true,"scenario":"browser-proc-ipc",
            "path":"libraryOS/orchestratoros/src/browser/handover.rs"}]});
        assert!(requested(&browser, &handover));
    }

    #[test]
    fn native_proc_ipc_closeout_checks_generation_overlap_retirement_and_cleanup() {
        let operation = json!({"command":"spawn ipc","proc_ipc":{"launches":2},
            "overlap":{"expected_initial_policy_denials":1,"expected_successful_exits":2}});
        let expected = json!({"operation":operation,"kernel_sha256":"a".repeat(64)});
        let child = |pid: u32, seq: u32| {
            json!({"pid":pid,"spawn_req_seq":seq,"spawn_trace_id":10+seq,
            "exit_status":0,"child":{"notification_recorded":true},"parent":{"same_launch":true,
            "replies_adopted":1,"notifications_counted_by_kernel":1,"reply_head_hex":"706f6e67","exit_status_taken_twice":[0,-2]}})
        };
        let record = json!({"expected_context":expected,"capture_mode":"fixed_hello_probe",
            "capture":{"schema":"kagiroi.initial_export.proc_ipc_window_diagnostic.v1","binding":{"kernel_sha256":"a".repeat(64)},
            "expected_operation":operation,"proc_ipc_launches":[child(4103,11),child(8199,56)],"chunks":[{}],"durable_chunk_count":1,
            "milestones":{"observation_received":true,"invalidated":null,"overlap_commands_parsed":3,"proc_ipc_launches_passed":2,
            "overlap_rejected_request":{"pid":0,"invalidated":true,"spawn_status":1,"spawn_reason":4,"spawn_req_seq":13,"spawn_trace_id":23},
            "acknowledged_chunk_count":1}},"cleanup":{"status":"done","blocked":false,
            "embedded_receipt":{"capture_scope_closed":true,"capture_worker_joined":true}}});
        verify_record(&record, &expected).unwrap();
        for (path, replacement) in [
            ("/expected_context/kernel_sha256", json!("b".repeat(64))),
            (
                "/capture/milestones/overlap_rejected_request/spawn_req_seq",
                json!(57),
            ),
            (
                "/capture/milestones/overlap_rejected_request/pid",
                json!(8199),
            ),
            ("/capture/proc_ipc_launches/1/pid", json!(4103)),
            ("/capture/proc_ipc_launches/1/spawn_trace_id", json!(23)),
            (
                "/capture/proc_ipc_launches/0/parent/exit_status_taken_twice",
                json!([0, 0]),
            ),
            ("/capture/milestones/acknowledged_chunk_count", json!(0)),
            (
                "/cleanup/embedded_receipt/capture_worker_joined",
                json!(false),
            ),
        ] {
            let mut invalid = record.clone();
            *invalid.pointer_mut(path).unwrap() = replacement;
            assert!(verify_record(&invalid, &expected).is_err(), "{path}");
        }
    }
}
