//! Bind the Root's headless PCI GPU GET_DISPLAY_INFO to the same image
//! as the target. A keyboard or MMIO display receipt cannot satisfy it.
use super::super::target_artifact_stream_receipt::{ReceiptFailure, is_lower_hex_64};
use super::*;
use crate::cmd::run::{RunContext, run_initial_export_target_keyboard_capture};
use kagiroi_artifact_stream_host::{rooted_io::RootedDir, shell_keyboard_input as keyboard};

pub(super) fn with_root_graphics(
    args: &DevLoopArgs,
    target: &Value,
    source: &str,
    after: impl FnOnce() -> LiveOutcome,
) -> LiveOutcome {
    let image = match super::verified_storage_image(target, source) {
        Ok(image) => image,
        Err(failure) => return failed(failure, Value::Null),
    };
    let dir = args.artifact_dir.join("orchestrator-root-graphics");
    let report = dir.join("initial-export-capture.json");
    let captured = (|| -> Result<Value> {
        let _profile = super::super::target_runtime::scoped_storage_image_environment()?;
        let ctx = RunContext {
            arch: crate::env::arch::TargetArch::Aarch64,
            qemu_binary: None,
            qemu_gdb_capture: None,
        };
        let capture = futures::executor::block_on(run_initial_export_target_keyboard_capture(
            ctx,
            dir.clone(),
            &image,
            true,
        ))?;
        let root = fs::canonicalize(&dir)?;
        let receipt = file_digest_evidence(&report);
        let digest = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(serde_json::to_vec_pretty(capture.record())?))
        );
        anyhow::ensure!(
            receipt["digest"].as_str() == Some(&digest),
            "ORCHESTRATOR_ROOT_GRAPHICS_REPORT_CHANGED"
        );
        let chunk = verify_capture(&root, capture.record(), capture.expected())?;
        Ok(
            json!({"initial_export_capture": receipt, "raw_chunk":chunk, "expected_context":capture.expected(),
            "binding": capture.record()["capture"]["binding"], "root_graphics":capture.record()["capture"]["root_graphics"],
            "cleanup":capture.record()["cleanup"], "acceptance_eligible":false, "release_proof":false}),
        )
    })();
    match captured {
        Err(error) => failed(
            ReceiptFailure::detail("ORCHESTRATOR_ROOT_GRAPHICS_FAILED", format!("{error:#}")),
            json!({"initial_export_capture": file_digest_evidence(&report)}),
        ),
        Ok(evidence) => {
            let mut outcome = after();
            outcome.evidence["root_graphics"] = evidence;
            outcome
        }
    }
}

fn verify_capture(root: &Path, record: &Value, expected: &Value) -> Result<Value> {
    let capture = &record["capture"];
    anyhow::ensure!(
        record["expected_context"] == *expected
            && record["capture_mode"] == keyboard::ROOT_GRAPHICS_CAPTURE_MODE
            && expected["operation"] == keyboard::root_graphics_operation()?
            && capture["expected_operation"] == expected["operation"]
            && capture["binding"]["kernel_sha256"] == expected["kernel_sha256"]
            && capture["schema"] == keyboard::ROOT_GRAPHICS_SCHEMA
            && capture["window"] == "descriptor_to_root_display_info_ack"
            && capture["acceptance_eligible"] == false
            && capture["release_proof"] == false
            && capture["direct_merge"] == false
            && capture["verdict"] == "pass",
        "ORCHESTRATOR_ROOT_GRAPHICS_CONTEXT_INVALID"
    );
    super::orchestrator_storage::verify_capture_cleanup(record)?;
    let seq = capture["root_graphics"]["chunk_seq"]
        .as_u64()
        .context("ORCHESTRATOR_ROOT_GRAPHICS_CHUNK_MISSING")?;
    let index = usize::try_from(seq)?;
    let ack = &capture["chunks"][index];
    let hash = capture["raw_chunk_sha256"][index]
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .filter(|value| is_lower_hex_64(value))
        .context("ORCHESTRATOR_ROOT_GRAPHICS_CHUNK_HASH_INVALID")?;
    let identity = capture["binding"]["export_identity_digest"]
        .as_str()
        .filter(|value| is_lower_hex_64(value))
        .context("ORCHESTRATOR_ROOT_GRAPHICS_EXPORT_IDENTITY_INVALID")?;
    anyhow::ensure!(
        ack["chunk_seq"].as_u64() == Some(seq)
            && ack["host_commit_seq"]
                .as_u64()
                .is_some_and(|commit| Some(commit) == seq.checked_add(1))
            && ack["guest_ack_consumer_cursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > 0),
        "ORCHESTRATOR_ROOT_GRAPHICS_ACK_MISMATCH"
    );
    let len = ack["payload_len"]
        .as_u64()
        .context("ORCHESTRATOR_ROOT_GRAPHICS_CHUNK_LENGTH_MISSING")?;
    let path = root
        .join("klog2/initial-export")
        .join(identity)
        .join(format!("chunk-{seq:020}-{hash}.klog"));
    let bytes = RootedDir::open(root)?.read_bound_parts(
        &path,
        len,
        hash,
        abi::klog2::KLOG2_DEFAULT_CHUNK_SIZE as u64,
    )?;
    keyboard::verify_root_graphics_chunk(capture, &bytes)?;
    Ok(json!({"path":path, "chunk_seq":seq, "sha256":hash, "bytes":len, "ack":ack}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_receipts_cannot_satisfy_a_root_pci_operation() {
        let expected = json!({"operation":keyboard::expected_operation().unwrap()});
        let record = json!({"expected_context":expected,"capture_mode":keyboard::CAPTURE_MODE,"capture":{
            "schema":keyboard::SCHEMA,"verdict":"pass"
        }});
        let error = verify_capture(Path::new("/"), &record, &expected).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("ORCHESTRATOR_ROOT_GRAPHICS_CONTEXT_INVALID")
        );
    }
}
