//! Same-source development verification for the PCI VirGL and normal target profiles.
use super::super::target_artifact_stream_receipt::{ReceiptFailure, is_lower_hex_64};
use super::*;
use anyhow::{Context, Result, ensure};
use kagiroi_artifact_stream_host::dawn_backdrop::{DawnBackdropWindow, SharedChunkAck};
use kagiroi_artifact_stream_host::initial_export_stream::InitialExportOperationWindow;
use kagiroi_artifact_stream_host::rooted_io::RootedDir;
use sha2::{Digest, Sha256};

const PROBE: &str = "apps/wayland_probe_xdg_toplevel/src/main.rs";
const CONTRACT: &str = "DawnVirglSharedPagesV1";
const AREA: &str = "out/review/dawn-shared-live";
const JSON_LIMIT: u64 = 8 * 1024 * 1024;

pub(super) fn requested(items: &[LiveItem]) -> bool {
    items
        .iter()
        .any(|i| i.rule == "abi" && i.path == "abi/src/iommu_control.rs")
        && items
            .iter()
            .any(|i| i.rule == "apps-broad" && i.path == PROBE)
}

fn covered(i: &LiveItem) -> bool {
    match i.rule.as_str() {
        "abi" => matches!(
            i.path.as_str(),
            "abi/src/iommu_control.rs"
                | "abi/src/syscall.rs"
                | "abi/src/klog2.rs"
                | "abi/src/klog2/dawn_animation.rs"
        ),
        "apps-broad" => i.path == PROBE,
        "kernel-source" => matches!(
            i.path.as_str(),
            "kernel/src/arch/aarch64/syscall/stats_cap_iommu.rs"
                | "kernel/src/arch/aarch64/syscall/trap_entry.rs"
                | "kernel/src/cap/table.rs"
                | "kernel/src/proc/resident_task.rs"
                | "kernel/src/memory/shared_mapping_owner.rs"
                | "kernel/src/proc/resident_call.rs"
                // Preserve exact paths on the deleted side of the migration.
                | "kernel/src/compat/linux/prelude_state.rs"
                | "kernel/src/compat/linux/shared_mapping_owner.rs"
                | "kernel/src/compat/linux_bridge.rs"
                | "kernel/src/exo/arch/aarch64.rs"
                | "kernel/src/iommu/authority.rs"
                | "kernel/src/iommu/authority/normal_device.rs"
                | "kernel/src/iommu/dma.rs"
                | "kernel/src/iommu/state.rs"
        ),
        "libos-common" => matches!(
            i.path.as_str(),
            "libraryOS/common/src/dma.rs"
                | "libraryOS/common/src/dma/owned_ram.rs"
                | "libraryOS/common/src/trace/klog2.rs"
                | "libraryOS/common/src/trace/klog2/dawn_animation.rs"
        ),
        rule => TARGET_LIFECYCLE_RULES.contains(&rule),
    }
}

pub(super) fn select(items: &[LiveItem], gates: Option<&Value>) -> LiveSelection {
    let base = gates
        .and_then(|g| g["base"].as_str())
        .filter(|s| !s.is_empty());
    let supported = items.iter().all(covered) && base.is_some();
    LiveSelection {
        rules: items.iter().map(|i| i.rule.clone()).collect(),
        path: if supported {
            DevLoopLivePath::DawnShared
        } else {
            DevLoopLivePath::Missing
        },
        blocking: (!supported).then_some("DAWN_SHARED_IMPACT_UNVERIFIED"),
        blocking_detail: items.iter().find(|i| !covered(i)).map(|i| i.path.clone()),
        guest_linkage: json!({"base":base,"program":PROBE}),
    }
}

fn hash(value: &Value) -> Result<&str> {
    value
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| is_lower_hex_64(s))
        .context("DAWN_SHARED_SHA256_REQUIRED")
}

fn bound_json(root: &RootedDir, path: &Path, digest: &Value) -> Result<Value> {
    let bytes = root.read_limited(path, JSON_LIMIT)?;
    ensure!(
        hex::encode(Sha256::digest(&bytes)) == hash(digest)?,
        "DAWN_SHARED_RECEIPT_DIGEST: {}",
        path.display()
    );
    Ok(serde_json::from_slice(&bytes)?)
}

fn at(value: &Value, path: &Path) -> bool {
    value.as_str().map(Path::new) == Some(path)
}

fn replay(root: &RootedDir, run: &Path, scan: &Value) -> Result<Value> {
    let stream = &scan["stream"];
    let binding = &stream["binding"];
    let export = binding["export_identity_digest"]
        .as_str()
        .filter(|v| is_lower_hex_64(v))
        .context("DAWN_SHARED_EXPORT_ID")?;
    let archived = run.join("klog2/initial-export").join(export);
    let verified = tempfile::tempdir()?;
    let mut window = DawnBackdropWindow::default();
    let mut stream_id = [0; 16];
    hex::decode_to_slice(
        stream["stream_id"]
            .as_str()
            .context("DAWN_SHARED_STREAM_ID")?,
        &mut stream_id,
    )?;
    window.set_stream(abi::proof::TraceId128(stream_id));
    let acks: Vec<SharedChunkAck> = serde_json::from_value(stream["shared_chunk_acks"].clone())?;
    ensure!(
        (1..=1024).contains(&acks.len()) && stream["consumed_chunks"] == acks.len(),
        "DAWN_SHARED_CHUNK_COUNT"
    );
    for (index, ack) in acks.iter().enumerate() {
        ensure!(
            ack.chunk_seq == index as u64 && is_lower_hex_64(&ack.sha256),
            "DAWN_SHARED_CHUNK_SEQUENCE"
        );
        let leaf = format!("chunk-{index:020}-{}.klog", ack.sha256);
        let bytes = root.read_bound_parts(
            &archived.join(&leaf),
            ack.length.into(),
            &ack.sha256,
            abi::klog2::KLOG2_DEFAULT_CHUNK_SIZE as u64,
        )?;
        ensure!(
            window.replay_shared_chunk(&bytes, ack)? == (index + 1 == acks.len()),
            "DAWN_SHARED_WINDOW_INCOMPLETE"
        );
        fs::write(verified.path().join(leaf), bytes)?;
    }
    let rows = window.diagnostic();
    for key in [
        "shared_pages",
        "window_comparisons",
        "wayland_ready",
        "surface_scanouts",
    ] {
        ensure!(
            rows[key] == stream[key],
            "DAWN_SHARED_REPLAY_MISMATCH: {key}"
        );
    }
    let audit = crate::cmd::klog2::audit_gate_value(
        verified.path(),
        crate::cmd::klog2::Klog2AuditGate::PresentableSurface,
    )?;
    ensure!(
        audit["gate"] == "wayland.presentable_surface.v1" && audit["verdict"] == "pass",
        "DAWN_SHARED_PRESENTABLE_SURFACE: {}",
        audit["primary_blocker"]
    );
    Ok(
        json!({"binding":binding,"stream_id":stream["stream_id"],"chunks":acks.len(),"raw_chunks":archived,
        "shared_pages":rows["shared_pages"],"surface_scanouts":rows["surface_scanouts"],"wayland_verdict":audit["verdict"]}),
    )
}

fn fixed_witness(source: &str, base: &str) -> Result<Value> {
    let checkout = std::env::current_dir()?.canonicalize()?;
    let root = RootedDir::open(&checkout)?;
    let generation = source.strip_prefix("sha256:").unwrap_or(source);
    ensure!(is_lower_hex_64(generation), "DAWN_SHARED_SOURCE_REQUIRED");
    let current = format!("sha256:{generation}");
    let pending = checkout.join(AREA).join(format!("{generation}.json"));
    let locator: Value = serde_json::from_slice(&root.read_limited(&pending, 4096)?)?;
    ensure!(
        locator["base"] == base && locator["source_generation"] == current,
        "DAWN_SHARED_CYCLE_BASE"
    );
    let action = hash(&locator["action"])?;
    let nonce = hash(&locator["owner_nonce"])?;
    let epoch = locator["lease_epoch"]
        .as_u64()
        .context("DAWN_SHARED_LEASE_EPOCH")?;
    let owner = checkout
        .join("out/run/build-broker/owner-artifacts-v2")
        .join(action)
        .join(format!("{epoch}.{nonce}"));
    let terminal = bound_json(
        &root,
        &owner.join("terminal.json"),
        &locator["terminal_sha256"],
    )?;
    ensure!(
        terminal["contract"] == "BuildFlightBrokerTerminalV2"
            && terminal["complete"] == true
            && terminal["role"] == "owner"
            && terminal["action_id"] == action
            && terminal["source_generation"] == generation
            && terminal["lease_epoch"] == epoch
            && terminal["owner_nonce"] == nonce
            && terminal["verdict"]["status"] == "done"
            && terminal["verdict"]["exit_code"] == 0
            && terminal["verdict"]["blocked"] == false,
        "DAWN_SHARED_BROKER_TERMINAL"
    );
    let supervision_path = owner.join("native-guest-supervision-v1/terminal.json");
    let custody = &terminal["process_custody"];
    let output = &terminal["owner_artifacts"];
    ensure!(
        custody["required"] == true
            && at(&custody["terminal_path"], &supervision_path)
            && output["required"] == true
            && at(&output["result_path"], &owner.join("result.json")),
        "DAWN_SHARED_OWNER_PATH"
    );
    let supervision = bound_json(&root, &supervision_path, &custody["terminal_digest"])?;
    let result = bound_json(&root, &owner.join("result.json"), &output["result_digest"])?;
    let runtime = &supervision["runtime_binding"];
    ensure!(
        supervision["contract"] == "NativeGuestProcessSupervisionV1"
            && supervision["status"] == "terminal_clean"
            && supervision["execution_class"] == "qemu-guest-contained"
            && supervision["workload"]["workload"] == "dawn_virgl_shared"
            && [
                "action_id",
                "lease_epoch",
                "owner_nonce",
                "source_generation"
            ]
            .iter()
            .all(|k| supervision[*k] == terminal[*k])
            && supervision["cleanup_complete"] == true
            && runtime["contract"] == CONTRACT
            && runtime["source_generation"] == current
            && runtime["complete"] == true
            && runtime["valid"] == true
            && runtime["runtime_receipt_joined"] == true
            && runtime["runtime_action_id"] == locator["action"]
            && runtime["cleanup_complete"] == true
            && result["request_metadata"]["qemu_guest_contained_local_actual"] == *runtime,
        "DAWN_SHARED_SUPERVISION"
    );
    let run = Path::new(
        runtime["evidence_root"]
            .as_str()
            .context("DAWN_SHARED_RUN_PATH")?,
    );
    let attempt = run.parent().context("DAWN_SHARED_RUN_PARENT")?;
    ensure!(
        attempt.parent() == Some(checkout.join(AREA).as_path()) && run == attempt.join("run"),
        "DAWN_SHARED_RUN_SCOPE"
    );
    let manifest_path = attempt.join("workload/workload-manifest.json");
    ensure!(
        at(&runtime["manifest_binding"]["path"], &manifest_path),
        "DAWN_SHARED_MANIFEST_PATH"
    );
    let manifest = bound_json(&root, &manifest_path, &runtime["manifest_sha256"])?;
    let producer_path = attempt.join("build/build-producer.json");
    ensure!(
        at(&manifest["build_producer"]["path"], &producer_path)
            && manifest["contract"] == CONTRACT
            && manifest["source_generation"] == current,
        "DAWN_SHARED_MANIFEST"
    );
    let producer = bound_json(&root, &producer_path, &manifest["build_producer"]["sha256"])?;
    let probe = &producer["shared_probe"];
    let kernel = hash(&manifest["files"]["kernel_elf"]["sha256"])?;
    ensure!(
        producer["source_generation"] == current
            && producer["producer_action_id"] == runtime["build_producer_action_id"]
            && probe["program"] == "wayland_probe_xdg_toplevel"
            && probe["kernel_sha256"] == kernel
            && producer["kernel"] == manifest["files"]["kernel_elf"]
            && probe["source_sha256"]
                == hex::encode(Sha256::digest(
                    root.read_limited(&checkout.join(PROBE), 1024 * 1024)?
                ))
            && ["probe_offset_in_display", "display_offset_in_kernel"]
                .iter()
                .all(|k| probe[*k].as_u64().is_some())
            && [
                "elf_sha256",
                "probe_kex_sha256",
                "display_elf_sha256",
                "display_kex_sha256"
            ]
            .iter()
            .all(|k| probe[*k].as_str().is_some_and(is_lower_hex_64)),
        "DAWN_SHARED_PROBE_IMAGE"
    );
    let guest = bound_json(
        &root,
        &run.join("guest-terminal.json"),
        &runtime["runtime_terminal_digest"],
    )?;
    let scan = &guest["capture"];
    let binding = &scan["stream"]["binding"];
    let fixture = include_bytes!("../../../../fixtures/dawn/shared-pages.json");
    ensure!(guest["actual_guest_started"] == true && guest["child_custody_finished"] == true && guest["contract"] == CONTRACT
        && guest["action_id"] == locator["action"] && guest["source_generation"] == current && guest["manifest_sha256"] == runtime["manifest_sha256"]
        && ["action_id","source_generation","manifest_sha256","process_id","process_start_identity"].iter().all(|k| guest[*k] == scan[*k])
        && binding["kernel_sha256"] == kernel && binding["qemu_process_id"] == guest["process_id"]
        && scan["shared_program"]["script_sha256"] == hex::encode(Sha256::digest(fixture))
        && binding["qemu_process_start_identity_digest"] == super::super::target_artifact_stream_receipt::persistent_target_process_start_identity_digest(guest["process_start_identity"].as_str().context("DAWN_SHARED_QEMU_ID")?),
        "DAWN_SHARED_GUEST_IDENTITY");
    let raw = replay(&root, run, scan)?;
    let cycle = std::env::var("KAGIROI_DEVELOPMENT_CYCLE_ID")?;
    ensure!(!cycle.is_empty(), "DAWN_SHARED_CYCLE_ID");
    // A fixed flight can close at most one live cycle, even at identical source.
    let claim = attempt.join("claimed-cycle");
    use std::io::Write;
    fs::File::create_new(&claim)
        .context("DAWN_SHARED_FLIGHT_ALREADY_CLAIMED")?
        .write_all(cycle.as_bytes())?;
    Ok(
        json!({"terminal":owner.join("terminal.json"),"terminal_sha256":locator["terminal_sha256"],"action_id":locator["action"],
        "source_generation":current,"fixed_kernel_sha256":kernel,"probe_placement":probe,"cycle":cycle,"raw":raw,
        "release_proof":false,"acceptance_eligible":false}),
    )
}

pub(super) fn verify(
    target_path: &Path,
    target: &Value,
    source: &str,
    selection: &Value,
) -> LiveOutcome {
    let base = selection["guest_linkage"]["base"].as_str().unwrap_or("");
    let witness = match fixed_witness(source, base) {
        Ok(value) => value,
        Err(e) => {
            return failed(
                ReceiptFailure::detail("DAWN_SHARED_WITNESS_INVALID", format!("{e:#}")),
                Value::Null,
            );
        }
    };
    let mut outcome = dawn_timing::verify(target_path, target);
    outcome.evidence["fixed_virgl"] = witness;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unrelated_live_item_keeps_the_shared_operation_blocked() {
        let make = |rule: &str, path: &str| LiveItem {
            rule: rule.into(),
            path: path.into(),
            class: String::new(),
        };
        let mut items = vec![
            make("abi", "abi/src/iommu_control.rs"),
            make("apps-broad", PROBE),
        ];
        assert!(requested(&items));
        let mut impact = json!({"classifications": items.iter().map(|item| json!({
            "path": item.path, "manifest_rule_id": item.rule,
            "scenario": SHARED_LIBOS_RUNTIME_SCENARIO, "requires_live": true
        })).collect::<Vec<_>>()});
        assert_eq!(guest_preparations(&impact), json!(["dawn-shared"]));
        impact["classifications"][1]["scenario"] = json!("hotload-displayos-dawn");
        assert_eq!(guest_preparations(&impact), json!([]));
        let gates = json!({"base":"base"});
        assert_eq!(
            select(&items, Some(&gates)).path,
            DevLoopLivePath::DawnShared
        );
        assert_eq!(select(&items, None).path, DevLoopLivePath::Missing);
        for path in [
            "kernel/src/compat/linux/prelude_state.rs",
            "kernel/src/compat/linux_bridge.rs",
            "kernel/src/proc/resident_task.rs",
            "kernel/src/proc/resident_call.rs",
            "kernel/src/memory/shared_mapping_owner.rs",
        ] {
            items.push(make("kernel-source", path));
            assert_eq!(
                select(&items, Some(&gates)).path,
                DevLoopLivePath::DawnShared
            );
        }
        items.push(make("apps-broad", "apps/other/src/main.rs"));
        assert_eq!(select(&items, Some(&gates)).path, DevLoopLivePath::Missing);
    }

    #[test]
    fn a_capture_summary_without_raw_acknowledged_chunks_cannot_close() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().canonicalize().unwrap();
        let root = RootedDir::open(&path).unwrap();
        let scan = json!({"stream":{"binding":{"export_identity_digest":"1".repeat(64)},
            "stream_id":"11".repeat(16),"consumed_chunks":0,"shared_chunk_acks":[],
            "shared_pages":[{"kind":1},{"kind":2}]}});
        assert!(
            replay(&root, &path, &scan)
                .unwrap_err()
                .to_string()
                .contains("DAWN_SHARED_CHUNK_COUNT")
        );
        let receipt = path.join("terminal.json");
        fs::write(&receipt, b"{}").unwrap();
        assert!(
            bound_json(
                &root,
                &receipt,
                &json!(format!("sha256:{}", "0".repeat(64)))
            )
            .is_err()
        );
    }
}
