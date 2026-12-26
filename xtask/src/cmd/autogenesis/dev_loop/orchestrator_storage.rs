//! Exercise native OrchestratorOS bootstrap through its standard guest consumers.
//! A fresh fixed keyboard program proves the input path up to parent retirement.
//! Two additional boots prove the block-device path before restoring the target.
use super::super::target_artifact_stream_receipt::ReceiptFailure;
use super::*;
use crate::cmd::run::{RunContext, run_initial_export_keyboard_capture_owned};
use kagiroi_artifact_stream_host::shell_keyboard_input as keyboard;

// This reviewed change replaces direct references to the same signed KEX
// slices with loads from their retained linker slots. Boot/keyboard/storage
// coverage alone does not establish that the other immutable slots survived.
const BOOT_SLOT_SOURCES: [&str; 7] = [
    "libraryOS/orchestratoros/src/spawn_server/bootstrap_ring_transport.rs",
    "libraryOS/orchestratoros/src/spawn_server/endpoint_mmio_probe.rs",
    "libraryOS/orchestratoros/src/spawn_server/gpu_endpoint.rs",
    "libraryOS/orchestratoros/src/spawn_server/prelude_bootstrap.rs",
    "libraryOS/orchestratoros/src/spawn_server/proc_ipc_parent.rs",
    "libraryOS/orchestratoros/src/spawn_server/request_v1.rs",
    "libraryOS/orchestratoros/src/spawn_server/request_v2_inner.rs",
];
const BOOT_SLOT_BASE: &str = "676096153985c8583f2b6d5e8dc75b09b20998960551f25ce6492da0b47fe758";
const BOOT_SLOT_LINKED: &str = "88d182aa9b75127518b6602b8f80f06ed79ba97b8e7b286b042e6de6a02fdc3a";

pub(super) fn linked_boot_slots(base: &str, items: &[LiveItem]) -> bool {
    if items.len() != BOOT_SLOT_SOURCES.len()
        || !BOOT_SLOT_SOURCES.iter().all(|path| {
            items
                .iter()
                .any(|item| item.rule == "orchestratoros" && item.path == *path)
        })
    {
        return false;
    }
    source_pair_identity(base, &BOOT_SLOT_SOURCES)
        .is_ok_and(|(before, after)| before == BOOT_SLOT_BASE && after == BOOT_SLOT_LINKED)
}

pub(super) fn source_pair_identity(base: &str, paths: &[&str]) -> Result<(String, String)> {
    let rev = format!("{base}^{{commit}}");
    let resolved = Command::new("git")
        .args(["rev-parse", "--verify", "--end-of-options", &rev])
        .output()?;
    anyhow::ensure!(
        resolved.status.success(),
        "ORCHESTRATOR_SOURCE_BASE_UNRESOLVED"
    );
    let oid = std::str::from_utf8(&resolved.stdout)?.trim();
    let mut prior = Sha256::new();
    let mut current = Sha256::new();
    for path in paths {
        let blob = format!("{oid}:{path}");
        let original = Command::new("git")
            .args(["cat-file", "blob", &blob])
            .output()?;
        anyhow::ensure!(
            original.status.success(),
            "ORCHESTRATOR_BASE_SOURCE_MISSING"
        );
        for (state, bytes) in [
            (&mut prior, original.stdout),
            (&mut current, fs::read(path)?),
        ] {
            state.update(path.as_bytes());
            state.update([0]);
            state.update(Sha256::digest(bytes));
        }
    }
    Ok((
        hex::encode(prior.finalize()),
        hex::encode(current.finalize()),
    ))
}

pub(super) fn verify_linked_boot_slots(
    args: &DevLoopArgs,
    target_path: &Path,
    target: &Value,
    source: &str,
    base: &str,
) -> LiveOutcome {
    let image = match super::verified_storage_image(target, source) {
        Ok(image) => image,
        Err(failure) => return failed(failure, Value::Null),
    };
    let placement = (|| -> Result<Value> {
        let (before, after) = source_pair_identity(base, &BOOT_SLOT_SOURCES)?;
        anyhow::ensure!(
            before == BOOT_SLOT_BASE && after == BOOT_SLOT_LINKED,
            "ORCHESTRATOR_BOOT_SLOT_SOURCES_CHANGED"
        );
        let step = &target["raw_kernel_image_step"];
        let loaded = &target["artifact_stream"]["paused_kernel_load"];
        anyhow::ensure!(
            loaded["raw_kernel_sha256"].as_str().is_some()
                && step["raw_kernel_sha256"] == loaded["raw_kernel_sha256"],
            "ORCHESTRATOR_BOOT_SLOT_RAW_MISMATCH"
        );
        let _profile = super::super::target_runtime::scoped_storage_image_environment()?;
        let consumers = crate::cmd::build::storage_placements::verify(
            step,
            image.kernel_sha256,
            source,
            "orchestratoros",
        )?;
        anyhow::ensure!(
            consumers.iter().any(|name| name == "orchestratoros"),
            "ORCHESTRATOR_BOOT_SLOT_PRODUCER_MISSING"
        );
        Ok(json!({
            "schema":"kagiroi.autogenesis.orchestrator_boot_slots.v1",
            "source_generation": source,
            "run_id": target["run_id"],
            "kernel_elf_sha256": image.kernel_sha256,
            "raw_kernel_sha256": loaded["raw_kernel_sha256"],
            "source_base": before, "source_linked": after,
            "placement": step["guest_image_placements"],
        }))
    })();
    match placement {
        Ok(witness) => {
            let mut outcome = verify(args, target_path, target, source);
            outcome.evidence["linked_boot_slots"] = witness;
            outcome
        }
        Err(error) => failed(
            ReceiptFailure::detail("ORCHESTRATOR_BOOT_SLOTS_UNVERIFIED", format!("{error:#}")),
            Value::Null,
        ),
    }
}

/// A standard native bootstrap operation, scoped to the endpoint/resource
/// delivery modules shared by shell input and persisted-file readback.
pub(super) fn standard_profile_operation(path: &str) -> bool {
    let Some(path) = path.strip_prefix("libraryOS/orchestratoros/src/") else {
        return false;
    };
    match path {
        // Boot resource delivery and the native child creation / grant path.
        "bootinfo_lite.rs"
        | "bootinfo_lite/capability_delivery.rs"
        | "bootinfo_lite/native_resources.rs"
        | "spawn_server/create_diagnostic.rs"
        | "spawn_server/initial_image_cleanup.rs"
        | "spawn_server/manifest_policy_grants.rs"
        | "spawn_server/native_bootstrap.rs"
        | "spawn_server/prelude_bootstrap.rs" => true,
        "iommu_bootstrap.rs" | "virtio_pci_transport.rs" => true,
        _ => {
            let Some(module) = path
                .strip_prefix("iommu_bootstrap/")
                .and_then(|p| p.strip_suffix(".rs"))
            else {
                return false;
            };
            // Generic endpoint contracts and their former input_* module names.
            // Keep unrelated or newly introduced device operations out of scope.
            if let Some(operation) = module
                .strip_prefix("endpoint_")
                .or_else(|| module.strip_prefix("input_"))
            {
                matches!(
                    operation,
                    "activation"
                        | "class"
                        | "controller"
                        | "cpu_mapping"
                        | "device"
                        | "mmio_view"
                        | "queue"
                        | "ram"
                        | "receiver_queue"
                        | "receiver_refusal"
                        | "rejections"
                        | "witness"
                        | "lifecycle"
                        | "projection"
                        | "projection_reader_tests"
                        | "target"
                )
            } else {
                matches!(
                    module,
                    "ordinary_dma" | "storage_probe" | "graphics_controller"
                )
            }
        }
    }
}

/// A browser launch contract can also change the shared OrchestratorOS crate.
/// The independent browser scenario exercises the new receiver. Rebuild and
/// exercise the native bootstrap as well, including its real parent exit.
pub(super) fn shared_browser_launch(impact: &Value, items: &[LiveItem]) -> bool {
    let browser = live_items(impact, "browser-proc-ipc");
    let driver = "libraryOS/orchestratoros/src/browser/apps.rs";
    browser.iter().any(|item| item.path == driver)
        && items.iter().any(|item| {
            matches!(
                item.path.as_str(),
                "libraryOS/orchestratoros/src/app_launch.rs"
                    | "libraryOS/orchestratoros/src/proc_ipc_receiver.rs"
            )
        })
        && items.iter().all(|item| {
            item.rule == "orchestratoros"
                && (standard_profile_operation(&item.path)
                    || matches!(
                        item.path.strip_prefix("libraryOS/orchestratoros/src/"),
                        Some(
                            "lib.rs"
                                | "app_launch.rs"
                                | "proc_ipc_receiver.rs"
                                | "capability_grant.rs"
                                | "capability_manifest.rs"
                                | "capability_resolver.rs"
                                | "service_graph.rs"
                        )
                    ))
                && !root_graphics_path(&item.path)
        })
}

pub(super) fn root_graphics_path(path: &str) -> bool {
    matches!(
        path,
        "libraryOS/orchestratoros/src/iommu_bootstrap/graphics_probe.rs"
            | "libraryOS/orchestratoros/src/iommu_bootstrap/endpoint_controller.rs"
            | "libraryOS/orchestratoros/src/iommu_bootstrap/endpoint_witness.rs"
    )
}

pub(super) fn verify(
    args: &DevLoopArgs,
    target_path: &Path,
    target: &Value,
    source: &str,
) -> LiveOutcome {
    let image = match super::verified_storage_image(target, source) {
        Ok(image) => image,
        Err(failure) => return failed(failure, Value::Null),
    };
    let dir = args.artifact_dir.join("orchestrator-keyboard");
    let report = dir.join("initial-export-capture.json");
    let keyboard = (|| -> Result<Value> {
        let _profile = super::super::target_runtime::scoped_storage_image_environment()?;
        let ctx = RunContext {
            qemu_gdb_capture: None,
            arch: crate::env::arch::TargetArch::Aarch64,
            qemu_binary: None,
        };
        let fresh = futures::executor::block_on(run_initial_export_keyboard_capture_owned(
            ctx, dir, &image,
        ))?;
        let receipt = file_digest_evidence(&report);
        let digest = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(serde_json::to_vec_pretty(fresh.record())?))
        );
        anyhow::ensure!(
            receipt["digest"].as_str() == Some(&digest),
            "ORCHESTRATOR_KEYBOARD_REPORT_CHANGED"
        );
        verify_keyboard_record(fresh.record(), fresh.expected())?;
        Ok(json!({
            "initial_export_capture": receipt, "source_generation": source,
            "kernel_elf_sha256": image.kernel_sha256, "artifact_snapshot_digest": image.artifact_snapshot_digest,
            "expected_context": fresh.expected(), "stream_descriptor": fresh.record()["capture"]["stream_descriptor"],
            "milestones": fresh.record()["capture"]["milestones"], "cleanup": fresh.record()["cleanup"],
            "acceptance_eligible": false, "release_proof": false,
        }))
    })();
    match keyboard {
        Err(error) => failed(
            ReceiptFailure::detail("ORCHESTRATOR_GUEST_KEYBOARD_FAILED", format!("{error:#}")),
            json!({"initial_export_capture": file_digest_evidence(&report)}),
        ),
        Ok(evidence) => {
            let mut outcome = super::storage_readback(args, target_path, target, source, false);
            outcome.evidence["orchestrator_keyboard"] = evidence;
            outcome
        }
    }
}

fn verify_keyboard_record(record: &Value, expected: &Value) -> Result<()> {
    let capture = &record["capture"];
    let milestones = &capture["milestones"];
    let chunks = milestones["observed_chunk_count"]
        .as_u64()
        .unwrap_or_default();
    anyhow::ensure!(
        record["expected_context"] == *expected
            && record["capture_mode"] == keyboard::CAPTURE_MODE
            && expected["operation"] == keyboard::expected_operation()?
            && capture["expected_operation"] == expected["operation"]
            && capture["binding"]["kernel_sha256"] == expected["kernel_sha256"]
            && capture["schema"] == keyboard::SCHEMA
            && capture["verdict"] == "pass"
            && milestones["shell_ready"] == true
            && milestones["input_ready"] == true
            && milestones["completed_steps"].as_u64() == Some(keyboard::PROGRAM_V2.len() as u64)
            && milestones["released_steps"] == milestones["completed_steps"]
            && milestones["stop_report"]["parent_pid"]
                == libos_common::spawn_policy::ORCHESTRATOROS_PID
            && milestones["failure"].is_null()
            && chunks > 0
            && milestones["acknowledged_chunk_count"].as_u64() == Some(chunks)
            && keyboard::PROGRAM_V2
                .iter()
                .all(|step| capture["criteria"][step.criterion]["verdict"] == "pass"),
        "ORCHESTRATOR_GUEST_INPUT_WINDOW_INCOMPLETE"
    );
    verify_capture_cleanup(record)
}

pub(super) fn verify_capture_cleanup(record: &Value) -> Result<()> {
    anyhow::ensure!(
        record["cleanup"]["status"] == "done"
            && record["cleanup"]["blocked"] == false
            && record.pointer("/cleanup/embedded_receipt/capture_scope_closed")
                == Some(&Value::Bool(true))
            && record.pointer("/cleanup/embedded_receipt/capture_worker_joined")
                == Some(&Value::Bool(true)),
        "ORCHESTRATOR_GUEST_INPUT_CLEANUP_INCOMPLETE"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_browser_launch_requires_its_live_consumer_and_only_known_native_modules() {
        let native = |leaf: &str| LiveItem {
            rule: "orchestratoros".into(),
            class: "libos-runtime".into(),
            path: format!("libraryOS/orchestratoros/src/{leaf}"),
        };
        let mut impact = json!({"classifications": [{
            "path": "libraryOS/orchestratoros/src/browser/apps.rs",
            "scenario": "browser-proc-ipc", "requires_live": true
        }]});
        let mut items = vec![native("lib.rs"), native("app_launch.rs")];
        assert!(shared_browser_launch(&impact, &items));
        assert!(!shared_browser_launch(&impact, &items[..1]));
        items.push(native("spawn_server/remote_ops.rs"));
        assert!(!shared_browser_launch(&impact, &items));
        items.pop();
        impact["classifications"][0]["requires_live"] = json!(false);
        assert!(!shared_browser_launch(&impact, &items));
    }

    #[test]
    fn only_standard_native_boot_operations_select_the_storage_profile() {
        let module = |path: &str| format!("libraryOS/orchestratoros/src/{path}");
        for operation in [
            "bootinfo_lite/native_resources.rs",
            "iommu_bootstrap/storage_probe.rs",
            "iommu_bootstrap/endpoint_queue.rs",
            "iommu_bootstrap/input_lifecycle.rs",
            "spawn_server/native_bootstrap.rs",
        ] {
            assert!(standard_profile_operation(&module(operation)));
        }
        for other in [
            "spawn_server/remote_ops.rs",
            "iommu_bootstrap/input_unrelated.rs",
            "iommu_bootstrap/graphics_probe.rs",
            "iommu_bootstrap/network_probe.rs",
            "client.rs",
        ] {
            assert!(!standard_profile_operation(&module(other)));
        }
    }

    #[test]
    fn standard_keyboard_report_rejects_foreign_missing_or_uncollected_observations() {
        let op = keyboard::expected_operation().unwrap();
        let expected = json!({"operation": op, "kernel_sha256": "a".repeat(64)});
        let mut criteria = json!({});
        for step in keyboard::PROGRAM_V2 {
            criteria[step.criterion] = json!({"verdict": "pass"});
        }
        let record = json!({
            "expected_context": expected, "capture_mode": keyboard::CAPTURE_MODE,
            "capture": {
                "schema": keyboard::SCHEMA, "verdict": "pass", "criteria": criteria,
                "expected_operation": op, "binding": {"kernel_sha256": expected["kernel_sha256"]},
                "milestones": {"shell_ready": true, "input_ready": true, "released_steps": keyboard::PROGRAM_V2.len(),
                    "completed_steps": keyboard::PROGRAM_V2.len(), "stop_report": {"parent_pid": libos_common::spawn_policy::ORCHESTRATOROS_PID},
                    "observed_chunk_count": 2, "acknowledged_chunk_count": 2, "failure": null},
            },
            "cleanup": {"status": "done", "blocked": false, "embedded_receipt": {"capture_scope_closed": true, "capture_worker_joined": true}},
        });
        verify_keyboard_record(&record, &expected).unwrap();
        for (path, replacement) in [
            ("/capture/binding/kernel_sha256", json!("b".repeat(64))),
            ("/capture/verdict", json!("fail")),
            ("/capture/milestones/stop_report", Value::Null),
            ("/capture/milestones/acknowledged_chunk_count", json!(1)),
            ("/capture/criteria", json!({})),
            (
                "/cleanup/embedded_receipt/capture_worker_joined",
                json!(false),
            ),
        ] {
            let mut missing = record.clone();
            *missing.pointer_mut(path).unwrap() = replacement;
            assert!(
                verify_keyboard_record(&missing, &expected).is_err(),
                "{path}"
            );
        }
    }
}
