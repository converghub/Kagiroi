use anyhow::{Context, Result, ensure};
use kagiroi_task_runtime::guest_build::{
    CREATE_SCHEMA, GuestBuildAttempt, GuestBuildInputV1, GuestBuildOutcomeV1, GuestBuildWorkload,
};
use kagiroi_task_runtime::{
    CreateTaskRequestV1, FileTaskStore, SourceIdentityV1, TaskBudgetV1, TaskState, TaskWorkV1,
};
use serde_json::Value;
use std::path::Path;

pub(super) fn timeout(workload: GuestBuildWorkload) -> u64 {
    match workload {
        GuestBuildWorkload::BuildHelpers | GuestBuildWorkload::GenerationProbe => 750,
        GuestBuildWorkload::HelloApplication | GuestBuildWorkload::DiagnosticsServiceBuild => 3480,
        GuestBuildWorkload::KernelImage => 7080,
    }
}

pub(super) fn volume_timeout(workload: GuestBuildWorkload) -> u64 {
    if workload == GuestBuildWorkload::KernelImage {
        super::COLD_IMAGE_CAPTURE_SECS
    } else {
        timeout(workload)
    }
}

pub(super) fn begin(
    expected: &Value,
    dir: &Path,
    workload: GuestBuildWorkload,
    capture_seconds: u64,
) -> Result<GuestBuildAttempt> {
    ensure!(
        capture_seconds == timeout(workload) || capture_seconds == volume_timeout(workload),
        "GUEST_BUILD_TASK_FIXED_TIMEOUT_REQUIRED"
    );
    let field = |value: &Value| -> Result<String> {
        Ok(value
            .as_str()
            .context("GUEST_BUILD_TASK_INPUT_MISSING")?
            .into())
    };
    let input = GuestBuildInputV1 {
        workload,
        owner_episode_digest: field(&expected["owner_episode_digest"])?,
        source_generation: field(&expected["source_generation"])?,
        boot_artifacts_digest: field(&expected["artifact_snapshot_digest"])?,
        kernel_sha256: field(&expected["kernel_sha256"])?,
        qemu_sha256: field(&expected["qemu_snapshot_sha256"])?,
        workload_image_digest: field(&expected["operation"]["image_digest"])?,
    };
    ensure!(
        super::canonical_broker_source_generation()? == input.source_generation,
        "GUEST_BUILD_TASK_SOURCE_GENERATION_CHANGED"
    );
    let request = CreateTaskRequestV1 {
        schema: CREATE_SCHEMA.into(),
        request_id: input.request_id(),
        intent: format!(
            "Build and run the fixed offline {} workload",
            workload.service()
        ),
        service: workload.service().into(),
        source: SourceIdentityV1 {
            repository: std::env::current_dir()?
                .canonicalize()?
                .to_str()
                .context("GUEST_BUILD_TASK_REPOSITORY_INVALID")?
                .into(),
            commit: field(&expected["git_commit"])?,
        },
        work: TaskWorkV1::GuestBuild { input },
        budget: TaskBudgetV1 {
            max_wall_time_ms: (capture_seconds + 30) * 1000,
            // The full application has room for 1024 acknowledged chunk
            // descriptors and their digest list in the same immutable capture.
            max_output_bytes: match workload {
                GuestBuildWorkload::BuildHelpers | GuestBuildWorkload::GenerationProbe => {
                    256 * 1024
                }
                GuestBuildWorkload::HelloApplication => 1024 * 1024,
                GuestBuildWorkload::DiagnosticsServiceBuild => 2 * 1024 * 1024,
                GuestBuildWorkload::KernelImage => 8 * 1024 * 1024,
            },
            max_steps: 1,
            max_attempts: 1,
        },
    };
    let parent = dir
        .parent()
        .context("GUEST_BUILD_TASK_CAPTURE_DIR_INVALID")?;
    let store = FileTaskStore::open(parent.join(format!("{}-tasks", workload.service())))?;
    Ok(GuestBuildAttempt::start(store, request, dir)?)
}

fn outcome(
    record: &Value,
    source_matches: bool,
    workload: GuestBuildWorkload,
) -> GuestBuildOutcomeV1 {
    let cleanup = &record["cleanup"]["embedded_receipt"];
    if cleanup["complete"] != true
        || cleanup["blocked"] != false
        || cleanup["capture_worker_joined"] != true
        || cleanup["strict_backend_snapshot_released"] != true
        || cleanup["cleanup"]["payload_reclaimed"] != true
        || !(cleanup["qemu_child_terminal_observed"] == true
            || cleanup["qemu_child_spawned"] == false)
    {
        return GuestBuildOutcomeV1::TerminationUnknown;
    }
    if !source_matches {
        return GuestBuildOutcomeV1::SourceDrift;
    }
    let capture = &record["capture"];
    let binding = &capture["binding"];
    let expected = &record["expected_context"];
    if record["capture_error"] != Value::Null
        || record["qemu_error"] != Value::Null
        || record["cleanup_error"] != Value::Null
        || cleanup["qemu_child_terminal_observed"] != true
        || cleanup["qemu_child_spawned"] != true
        || expected["kernel_sha256"].as_str().is_none()
        || binding["kernel_sha256"] != expected["kernel_sha256"]
        || cleanup["generation_id"].as_str().is_none()
        || binding["host_ram_backend_generation_id"] != cleanup["generation_id"]
        || cleanup["cleanup"]["generation_digest"].as_str().is_none()
        || binding["host_ram_backend_generation_digest"] != cleanup["cleanup"]["generation_digest"]
        || binding["qemu_process_start_identity_digest"]
            .as_str()
            .is_none()
        || capture["durable_chunk_count"].as_u64().unwrap_or(0) == 0
        || capture["milestones"]["observation_received"] != true
    {
        return GuestBuildOutcomeV1::Rejected;
    }
    // This Value is the return of the live KLog2 reader, after the same
    // guest acknowledges the observation. This module never reads a
    // pre-existing capture from disk to close a Task.
    let (key, required_field, required_value) = match workload {
        GuestBuildWorkload::GenerationProbe => {
            let observed = &capture["milestones"]["self_host_s3_result"];
            let probe = &observed["decoded"];
            let disk = &record["workspace_disk_readback"];
            let owner = &record["expected_context"]["owner_episode_digest"];
            use sha2::{Digest, Sha256};
            let name = owner
                .as_str()
                .map(|id| hex::encode(&Sha256::digest(id.as_bytes())[..16]));
            if probe["minimal_compile"] == true
                && observed["exit_status"] == 0
                && probe["retained_scope_subjects"] == 1
                && name.is_some()
                && probe["build_name"].as_str() == name.as_deref()
                && record["expected_context"]["generation_probe"] == true
                && record["expected_context"]["parent_guest_build"]["kernel_elf_sha256"]
                    == probe["parent_kernel_sha256"]
                && record["expected_context"]["kernel_sha256"] == probe["parent_kernel_sha256"]
                && disk["sha256"] == probe["elf_sha256"]
                && disk["bytes"] == probe["elf_bytes"]
                && disk["root_pid"] == observed["spawned_pid"]
                && disk["boot"].is_null()
                && record["workspace_disk_error"].is_null()
                && let Some(digest) = disk["sha256"].as_str()
            {
                return GuestBuildOutcomeV1::Verified {
                    elf_sha256: digest.into(),
                };
            }
            return GuestBuildOutcomeV1::Rejected;
        }
        GuestBuildWorkload::KernelImage => {
            let observed = &capture["milestones"]["self_host_s3_result"];
            let built = &observed["decoded"];
            let disk = &record["workspace_disk_readback"];
            if expected["guest_build_source"] == "edit_service"
                || built.get("service_only").is_some()
            {
                let service = &disk["service"];
                if expected["guest_build_source"] == "edit_service"
                    && expected["parent_guest_build"].is_null()
                    && built["service_only"] == true
                    && built["image_built"] == false
                    && built["parent_kernel_sha256"] == expected["kernel_sha256"]
                    && built["retained_scope_subjects"] == 1
                    && observed["exit_status"] == 0
                    && observed["spawned_pid"].is_u64()
                    && disk["root_pid"] == observed["spawned_pid"]
                    && disk["boot"].is_null()
                    && record["workspace_disk_error"].is_null()
                    && disk["bytes"].is_u64()
                    && disk["bytes"] == built["bundle_bytes"]
                    && disk["sha256"].is_string()
                    && disk["sha256"] == built["bundle_sha256"]
                    && service["build_steps"] == 24
                    && service["build_steps"] == built["build_steps"]
                    && service["journal_sha256"].is_string()
                    && service["journal_sha256"] == built["journal_sha256"]
                    && service["signed_digest"].is_string()
                    && service["elf_sha256"] == built["elf_sha256"]
                    && service["kex_sha256"] == built["kex_sha256"]
                    && let (Some(elf), Some(kex)) = (
                        service["elf_sha256"].as_str(),
                        service["kex_sha256"].as_str(),
                    )
                {
                    return GuestBuildOutcomeV1::VerifiedServiceEdit {
                        elf_sha256: elf.into(),
                        kex_sha256: kex.into(),
                    };
                }
                return GuestBuildOutcomeV1::Rejected;
            }
            if built["needs_read_only_dependency"] == true
                && built["image_built"] == false
                && observed["exit_status"] == 0
                && built["retained_scope_subjects"] == 1
                && built["package"] == "serde_derive@1.0.228"
                && disk["bytes"] == built["dependency_bytes"]
                && disk["root_pid"] == observed["spawned_pid"]
                && disk["sha256"] == built["dependency_sha256"]
                && record["workspace_disk_error"].is_null()
                && let Some(digest) = disk["sha256"].as_str()
            {
                return GuestBuildOutcomeV1::NeedsReadOnlySerdeDerive {
                    sha256: digest.into(),
                };
            }
            return match built["image_sha256"].as_str() {
                Some(hash)
                    if observed["exit_status"] == 0
                        && built["retained_scope_subjects"] == 1
                        && built["image_built"] == true
                        && (built["service_edit"] == true)
                            == (expected["guest_build_source"] == "edit_one_process")
                        && disk["boot"]["sha256"].as_str() == Some(hash)
                        && disk["sha256"] == built["capsule_sha256"]
                        && disk["boot"]["bytes"] == built["image_bytes"]
                        && disk["root_pid"] == observed["spawned_pid"]
                        && record["workspace_disk_error"].is_null() =>
                {
                    GuestBuildOutcomeV1::VerifiedImage {
                        image_sha256: hash.to_owned(),
                    }
                }
                _ => GuestBuildOutcomeV1::Rejected,
            };
        }
        GuestBuildWorkload::BuildHelpers => (
            "self_host_s1b_result",
            "elf_exit_code",
            serde_json::json!(23),
        ),
        GuestBuildWorkload::HelloApplication => (
            "self_host_s2a_result",
            "elf_exit_code",
            serde_json::json!(0),
        ),
        GuestBuildWorkload::DiagnosticsServiceBuild => (
            "self_host_s2b_build_result",
            "service_compiled",
            serde_json::json!(true),
        ),
    };
    let result = &capture["milestones"][key];
    if let Some(digest) = result["decoded"]["elf_sha256"].as_str()
        && result["exit_status"] == 0
        && result["decoded"]["retained_scope_subjects"] == 1
        && result["decoded"][required_field] == required_value
        && (workload != GuestBuildWorkload::DiagnosticsServiceBuild
            || crate::cmd::build::service_trial::service_readback_matches(record))
    {
        GuestBuildOutcomeV1::Verified {
            elf_sha256: digest.into(),
        }
    } else {
        GuestBuildOutcomeV1::Rejected
    }
}

pub(super) fn finish(
    task: GuestBuildAttempt,
    record: &Value,
    capture: &[u8],
    workload: GuestBuildWorkload,
) -> Result<()> {
    let source_matches = super::canonical_broker_source_generation()
        .is_ok_and(|source| record["expected_context"]["source_generation"] == source);
    let result = outcome(record, source_matches, workload);
    #[cfg(unix)]
    let bundle = if matches!(result, GuestBuildOutcomeV1::VerifiedServiceEdit { .. }) {
        match crate::storage::guest_service_edit::retained_bundle(
            task.evidence_root(),
            &record["workspace_disk_readback"],
        ) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                eprintln!("GUEST_EDIT_RETENTION_FAILED: {error}");
                None
            }
        }
    } else {
        None
    };
    #[cfg(not(unix))]
    let bundle: Option<Vec<u8>> = None;
    let terminal = task.finish_with_bundle(result, capture, bundle.as_deref())?;
    eprintln!(
        "{} task={} terminal={:?}",
        workload.service(),
        terminal.task_id,
        terminal.state
    );
    ensure!(
        terminal.state == TaskState::Completed,
        "GUEST_BUILD_TASK_NOT_COMPLETED: {}",
        terminal.terminal_reason.unwrap_or_default()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn completed_capture() -> Value {
        json!({
            "expected_context": { "kernel_sha256": "kernel-image" },
            "capture": {
                "binding": {
                    "kernel_sha256": "kernel-image", "host_ram_backend_generation_id": "live-owner",
                    "host_ram_backend_generation_digest": "live-ram",
                    "qemu_process_start_identity_digest": "current-process"
                },
                "durable_chunk_count": 9,
                "milestones": {
                    "observation_received": true,
                    "self_host_s1b_result": {"exit_status": 0, "decoded": {
                        "retained_scope_subjects": 1, "elf_exit_code": 23, "elf_sha256": "d".repeat(64)
                    }}
                }
            },
            "cleanup": {"embedded_receipt": {
                "complete": true, "blocked": false, "capture_worker_joined": true,
                "strict_backend_snapshot_released": true, "qemu_child_terminal_observed": true,
                "qemu_child_spawned": true, "generation_id": "live-owner",
                "cleanup": { "payload_reclaimed": true, "generation_digest": "live-ram" }
            }},
            "capture_error": null, "qemu_error": null, "cleanup_error": null
        })
    }

    #[test]
    fn service_edit_task_never_credits_a_boot_or_an_unrequested_edit() {
        let mut record = completed_capture();
        record["expected_context"]["guest_build_source"] = json!("edit_service");
        let (elf, kex) = ("c".repeat(64), "d".repeat(64));
        record["capture"]["milestones"]["self_host_s3_result"] = json!({
            "exit_status":0, "spawned_pid":4102, "decoded":{
                "retained_scope_subjects":1,"service_only":true,"image_built":false,
                "parent_kernel_sha256":"kernel-image","bundle_bytes":1234,"build_steps":24,
                "bundle_sha256":"a".repeat(64),"journal_sha256":"b".repeat(64),
                "elf_sha256":elf,"kex_sha256":kex
            }
        });
        record["workspace_disk_readback"] = json!({
            "bytes":1234,"root_pid":4102,"sha256":"a".repeat(64),
            "service":{"build_steps":24,"signed_digest":"e".repeat(64),"journal_sha256":"b".repeat(64),
                       "elf_sha256":elf,"kex_sha256":kex}
        });
        let result = |r: &Value| outcome(r, true, GuestBuildWorkload::KernelImage);
        assert_eq!(
            result(&record),
            GuestBuildOutcomeV1::VerifiedServiceEdit {
                elf_sha256: elf,
                kex_sha256: kex
            }
        );
        for (path, bad) in [
            (
                "/expected_context/guest_build_source",
                json!("edit_one_process"),
            ),
            ("/workspace_disk_readback/sha256", Value::Null),
            (
                "/workspace_disk_readback/service/kex_sha256",
                json!("a".repeat(64)),
            ),
            (
                "/capture/milestones/self_host_s3_result/decoded/service_only",
                json!(false),
            ),
            (
                "/capture/milestones/self_host_s3_result/decoded/image_built",
                json!(true),
            ),
        ] {
            let mut changed = record.clone();
            *changed.pointer_mut(path).unwrap() = bad;
            assert_eq!(result(&changed), GuestBuildOutcomeV1::Rejected, "{path}");
        }
    }

    #[test]
    fn service_task_requires_the_requested_disk_even_after_stream_delivery() {
        let mut record = completed_capture();
        let milestones = &mut record["capture"]["milestones"];
        milestones
            .as_object_mut()
            .unwrap()
            .remove("self_host_s1b_result");
        milestones["self_host_s2b_build_result"] = json!({
            "exit_status":0, "spawned_pid":4102, "verified_service_files":["diagnosticsos.elf"],
            "decoded":{"service_compiled":true, "retained_scope_subjects":1, "elf_sha256":"d".repeat(64)}
        });
        let finish = |r: &Value| outcome(r, true, GuestBuildWorkload::DiagnosticsServiceBuild);
        let verified = GuestBuildOutcomeV1::Verified {
            elf_sha256: "d".repeat(64),
        };
        assert_eq!(finish(&record), verified);
        record["expected_context"]["private_workspace_disk_bytes"] =
            json!(abi::storage::workspace_image::DISK_BYTES);
        record["workspace_disk_error"] = json!("No space left on device (os error 28)");
        assert_eq!(finish(&record), GuestBuildOutcomeV1::Rejected);
        record["workspace_disk_error"] = Value::Null;
        assert_eq!(finish(&record), GuestBuildOutcomeV1::Rejected);
        record["workspace_disk_readback"] = json!({
            "file":"diagnosticsos.elf", "service_reused":true, "sha256":"d".repeat(64),
            "map_sha256":"a".repeat(64), "input_sha256":"b".repeat(64), "input_bytes":2048,
            "bytes":512, "root_pid":4102, "workspace_generation":7
        });
        assert_eq!(finish(&record), verified);
        for (field, value) in [
            ("sha256", json!("e".repeat(64))),
            ("map_sha256", Value::Null),
            ("input_sha256", json!("invalid")),
            ("input_bytes", json!(0)),
            ("root_pid", json!(4103)),
            ("bytes", json!(0)),
            ("bytes", json!(2_097_153)),
            ("workspace_generation", Value::Null),
            ("service_reused", Value::Null),
            ("file", json!("guest-build.capsule")),
        ] {
            let mut wrong = record.clone();
            wrong["workspace_disk_readback"][field] = value;
            assert_eq!(finish(&wrong), GuestBuildOutcomeV1::Rejected, "{field}");
        }
        record["workspace_disk_readback"]["service_reused"] = json!(false);
        assert_eq!(finish(&record), verified);
        let mut legacy = record.clone();
        legacy["workspace_disk_readback"]["file"] = json!("guest-built.bin");
        legacy["workspace_disk_readback"]
            .as_object_mut()
            .unwrap()
            .remove("service_reused");
        assert_eq!(finish(&legacy), verified);
        record["workspace_disk_error"] = json!("sync failed");
        assert_eq!(finish(&record), GuestBuildOutcomeV1::Rejected);
        record["cleanup"]["embedded_receipt"]["qemu_child_terminal_observed"] = json!(false);
        assert_eq!(finish(&record), GuestBuildOutcomeV1::TerminationUnknown);
    }

    #[test]
    fn successful_build_requires_source_match_and_terminal_custody() {
        let mut record = completed_capture();
        assert!(matches!(
            outcome(&record, true, GuestBuildWorkload::BuildHelpers),
            GuestBuildOutcomeV1::Verified { .. }
        ));
        assert_eq!(
            outcome(&record, false, GuestBuildWorkload::BuildHelpers),
            GuestBuildOutcomeV1::SourceDrift
        );
        record["capture"]["binding"]["host_ram_backend_generation_id"] = json!("previous-owner");
        assert_eq!(
            outcome(&record, true, GuestBuildWorkload::BuildHelpers),
            GuestBuildOutcomeV1::Rejected
        );
        record["cleanup"]["embedded_receipt"]["qemu_child_terminal_observed"] = json!(false);
        assert_eq!(
            outcome(&record, true, GuestBuildWorkload::BuildHelpers),
            GuestBuildOutcomeV1::TerminationUnknown
        );
    }
}
