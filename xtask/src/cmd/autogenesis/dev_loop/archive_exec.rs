//! Independent AArch64 observation of the ordinary archive and ELF path.
use super::fixed_hello_capture::FixedHelloCapture;
use super::*;
use anyhow::{Context, Result, ensure};

const ORCHESTRATOR_PROBE_SOURCES: &[&str] = &[
    "libraryOS/orchestratoros/build.rs",
    "libraryOS/orchestratoros/src/spawn_server/hello_sink_admission.rs",
    "libraryOS/orchestratoros/src/spawn_server/request_v2_inner.rs",
];
// This receipt covers the build-gated pinned stdout sink added for the probe.
const ORCHESTRATOR_PROBE_BASE: &str =
    "ebc872e589649050060e863cbbe088d7cedbc5215dd89825983e24aacc20cae1";
const ORCHESTRATOR_PROBE_EXACT: &str =
    "eb9e1f622cac755ddc4e7c69840065114033254eaecc2a82955be241410aae1a";

pub(super) fn orchestrator_probe(base: &str, items: &[LiveItem]) -> bool {
    items.len() == ORCHESTRATOR_PROBE_SOURCES.len()
        && ORCHESTRATOR_PROBE_SOURCES.iter().all(|path| {
            items
                .iter()
                .any(|item| item.rule == "orchestratoros" && item.path == *path)
        })
        && orchestrator_storage::source_pair_identity(base, ORCHESTRATOR_PROBE_SOURCES).is_ok_and(
            |(before, after)| {
                before == ORCHESTRATOR_PROBE_BASE && after == ORCHESTRATOR_PROBE_EXACT
            },
        )
}

pub(super) fn consumer(item: &LiveItem) -> Option<&'static str> {
    if item.rule != "libraryos-broad" {
        return None;
    }
    match item.path.as_str() {
        "libraryOS/ioos/src/process_image_replacement/public_image.rs" => Some("ioos"),
        "libraryOS/linux_libos/src/image/bootfs.rs"
        | "libraryOS/linux_libos/src/image/exec.rs"
        | "libraryOS/linux_libos/src/image/clone.rs"
        | "libraryOS/linux_libos/src/image/descriptor.rs"
        | "libraryOS/linux_libos/src/image/mod.rs"
        // The same child changes IDs, creates a user domain, and reads and
        // writes its map descriptors before and after installing a filter.
        | "libraryOS/linux_libos/src/image/ids.rs"
        | "libraryOS/linux_libos/src/image/procself.rs"
        | "libraryOS/linux_libos/src/image/refusal.rs"
        | "libraryOS/linux_libos/src/image/sandbox.rs" => Some("linux_libos"),
        _ => None,
    }
}

pub(super) fn requested(items: &[LiveItem]) -> bool {
    items.iter().any(|item| {
        consumer(item).is_some()
            || matches!(
                item.path.as_str(),
                // A deletion against a pre-migration base still names the old path.
                "kernel/src/storage/boot_view_runtime.rs"
                    | "kernel/src/storage/boot_open.rs"
                    | "kernel/src/compat/linux/boot_view.rs"
                    | "kernel/src/compat/linux/public_rootfs.rs"
            )
    })
}

fn verified_observation(witness: &FixedHelloCapture) -> Result<Value> {
    use crate::cmd::initial_export::{
        InitialExportHelloMode, archive_exec_observation, initial_export_hello_expected_operation,
    };

    let capture = &witness.record["capture"];
    let observation = witness.observed()?;
    let observed = archive_exec_observation(&observation)
        .context("archive refusal, loader read or consumed child outcome differs")?;
    let expected = initial_export_hello_expected_operation(
        observation.image_digest,
        InitialExportHelloMode::ArchiveExec,
    );
    let milestones = &capture["milestones"];
    ensure!(
        capture["schema"] == "kagiroi.initial_export.archive_exec_window.v1"
            && capture["expected_operation"] == expected
            && capture["window"] == "descriptor_to_hello_observation_ack"
            && milestones["shell_ready"] == true
            && milestones["command_sent"] == true
            && milestones["command_parsed"] == true
            && milestones["archive_exec_result"]["decoded"] == observed
            && witness.record["cleanup"]["embedded_receipt"]["qemu_child_terminal_observed"]
                == true,
        "archive exec window differs"
    );
    Ok(json!({"observed": observed, "image_digest": expected["image_digest"]}))
}

pub(super) fn verify(source: &str, base: &Value) -> Result<Value> {
    verify_for(source, base, "kernel-archive-exec")
}

fn verify_for(source: &str, base: &Value, scope: &'static str) -> Result<Value> {
    let witness = FixedHelloCapture::open("archive-exec", source, base)?;
    let observation = verified_observation(&witness)?;
    let mut proof = witness.claim_shared(scope)?;
    proof["observation"] = observation;
    proof["guest_cleanup"] = witness.record["cleanup"]["embedded_receipt"].clone();
    Ok(proof)
}

/// The capture is an independent fixed guest. Its acknowledged, scoped
/// result and terminal receipt are verified together before granting credit.
pub(super) fn verify_orchestrator(source: &str, selection: &Value) -> LiveOutcome {
    let base = &selection["guest_linkage"]["archive_exec_base"];
    match verify_for(source, base, "orchestrator-archive-exec") {
        Ok(proof) => {
            let restore_anchor = json!({
                "run": proof["run"],
                "target_run_id": proof["target_run_id"],
                "terminal": proof["terminal"],
                "terminal_sha256": proof["terminal_sha256"],
                "guest_cleanup_digest": proof["guest_cleanup"]["receipt_digest"],
            });
            LiveOutcome {
                accepted: true,
                blocking_reason: "none".to_string(),
                failure_detail: None,
                evidence: json!({ "archive_exec": proof }),
                restore_anchor,
            }
        }
        Err(error) => failed(
            super::super::target_artifact_stream_receipt::ReceiptFailure::detail(
                "ORCHESTRATOR_ARCHIVE_EXEC_WITNESS_INVALID",
                format!("{error:#}"),
            ),
            Value::Null,
        ),
    }
}

#[cfg(test)]
#[test]
fn archive_observation_follows_catalog_and_open_on_either_side_of_the_move() {
    for path in [
        "kernel/src/compat/linux/boot_view.rs",
        "kernel/src/storage/boot_view_runtime.rs",
        "kernel/src/compat/linux/public_rootfs.rs",
        "kernel/src/storage/boot_open.rs",
    ] {
        let item = LiveItem {
            rule: "kernel-source".into(),
            path: path.into(),
            class: String::new(),
        };
        assert!(requested(&[item]), "{path}");
    }
}
