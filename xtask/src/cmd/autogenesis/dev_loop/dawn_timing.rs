//! Local verification of the Dawn animation event registration and its wire codec.
use super::super::target_artifact_stream_receipt::{ReceiptFailure, is_lower_hex_64};
use super::*;
use kagiroi_artifact_stream_host::rooted_io::RootedDir;

const ABI: &str = "abi/src/klog2.rs";
const CODEC: &str = "libraryOS/common/src/trace/klog2.rs";
const INCLUDE: &str = "include!(\"klog2/dawn_animation.rs\");\n\n";
const ABI_HOOKS: &[&str] = &[
    "    DawnAnimationTiming = 0x0004_0012,\n",
    INCLUDE,
    "        x if x == KlogEventId::DawnAnimationTiming as u32 => EventClass::Perf,\n",
    "        x if x == KlogEventId::DawnAnimationTiming as u32 => \"DawnAnimationTiming\",\n",
];

pub(super) fn requested(items: &[LiveItem]) -> bool {
    items
        .iter()
        .any(|i| i.rule == "abi" && i.path == "abi/src/klog2/dawn_animation.rs")
}

/// Only the four registrations and the corresponding encoder include may be
/// added to the shared registries. All other bytes must match the cycle base.
fn registry_matches(base: &str, current: &str, hooks: &[&str]) -> bool {
    let mut original = current.to_owned();
    for hook in hooks {
        if original.matches(hook).count() != 1 {
            return false;
        }
        if !base.contains(hook) {
            original = original.replacen(hook, "", 1);
        }
    }
    original == base
}

fn check_registries(base: &str) -> Result<()> {
    let revision = Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ])
        .output()?;
    let oid = std::str::from_utf8(&revision.stdout)?.trim();
    anyhow::ensure!(
        revision.status.success()
            && matches!(oid.len(), 40 | 64)
            && oid.bytes().all(|b| b.is_ascii_hexdigit()),
        "DAWN_TIMING_BASE_UNAVAILABLE"
    );
    for (path, hooks) in [(ABI, ABI_HOOKS), (CODEC, &[INCLUDE][..])] {
        let old = Command::new("git")
            .args(["cat-file", "blob", &format!("{oid}:{path}")])
            .output()?;
        anyhow::ensure!(
            old.status.success()
                && registry_matches(
                    std::str::from_utf8(&old.stdout)?,
                    &fs::read_to_string(path)?,
                    hooks
                ),
            "DAWN_TIMING_OTHER_REGISTRY_CHANGE: {path}"
        );
    }
    Ok(())
}

pub(super) fn select(items: &[LiveItem], gates: Option<&Value>) -> LiveSelection {
    let covered = items.iter().all(|i| match i.rule.as_str() {
        "abi" => matches!(i.path.as_str(), ABI | "abi/src/klog2/dawn_animation.rs"),
        "libos-common" => matches!(
            i.path.as_str(),
            CODEC | "libraryOS/common/src/trace/klog2/dawn_animation.rs"
        ),
        r => TARGET_LIFECYCLE_RULES.contains(&r),
    });
    let result = (|| {
        anyhow::ensure!(covered, "DAWN_TIMING_UNCOVERED_LIVE_ITEM");
        check_registries(
            gates
                .and_then(|g| g["base"].as_str())
                .context("DAWN_TIMING_CYCLE_BASE_MISSING")?,
        )
    })();
    LiveSelection {
        rules: items.iter().map(|i| i.rule.clone()).collect(),
        path: if result.is_ok() {
            DevLoopLivePath::DawnTiming
        } else {
            DevLoopLivePath::Missing
        },
        blocking: result.is_err().then_some("DAWN_TIMING_IMPACT_UNVERIFIED"),
        blocking_detail: result.err().map(|e| format!("{e:#}")),
        guest_linkage: Value::Null,
    }
}

pub(super) fn verify(target_path: &Path, target: &Value) -> LiveOutcome {
    let mut attempt =
        match super::super::target_live_attempt::begin_target_attempt(target_path, target, 1, None)
        {
            Ok(a) => a,
            Err(e) => return failed(e, Value::Null),
        };
    let window = crate::cmd::initial_export::dawn_boot_timing_window();
    let op = match attempt.run_operation_window(window, PRESENTABLE_WINDOW_TIMEOUT) {
        Ok(op) => op,
        Err(e) => return failed(e, json!({"attempt":attempt.record})),
    };
    let observed = (|| -> Result<Value> {
        let row = &op.report["milestones"]["animation_timings"][0];
        let seq = row["chunk_seq"]
            .as_u64()
            .context("DAWN_TIMING_CHUNK_MISSING")?;
        let idx = usize::try_from(seq)?;
        let ack = &op.report["chunks"][idx];
        let hash = ack["boot_chunk_sha256"]
            .as_str()
            .filter(|h| is_lower_hex_64(h))
            .context("DAWN_TIMING_CHUNK_HASH")?;
        anyhow::ensure!(
            row["kind"] == "boot"
                && row["drawn"].as_u64().is_some_and(|n| n > 0)
                && ack["chunk_seq"].as_u64() == Some(seq)
                && ack["host_commit_seq"].as_u64() == seq.checked_add(1)
                && op.report["binding"]["kernel_sha256"]
                    == target["artifact_stream"]["paused_kernel_load"]["kernel_elf_sha256"]
                && op.report["binding"]["kernel_sha256"]
                    .as_str()
                    .is_some_and(is_lower_hex_64)
                && op.report["window"] == "descriptor_to_acknowledged_boot_animation",
            "DAWN_TIMING_BINDING_INVALID"
        );
        let dir = op.chunk_dir.canonicalize()?;
        let leaf = dir.join(format!("chunk-{seq:020}-{hash}.klog"));
        let bytes = RootedDir::open(&dir)?.read_bound_parts(
            &leaf,
            ack["payload_len"].as_u64().context("DAWN_TIMING_LENGTH")?,
            hash,
            abi::klog2::KLOG2_DEFAULT_CHUNK_SIZE as u64,
        )?;
        let events = kagiroi_proof::runtime_chunk::parse_single_runtime_chunk_events(&bytes)
            .map_err(anyhow::Error::msg)?;
        let mut matches = 0;
        for e in &events {
            if let Some((0, decoded)) = kagiroi_artifact_stream_host::dawn_records::sample(e)?
                && decoded == *row
            {
                matches += 1;
            }
        }
        anyhow::ensure!(
            matches == 1
                && ack["payload_digest"]
                    == hex::encode(libos_common::trace::klog2::artifact_chunk_payload_digest(
                        &bytes
                    )),
            "DAWN_TIMING_GUEST_RECORD_MISMATCH"
        );
        Ok(
            json!({"chunk":leaf,"chunk_sha256":hash,"guest_ack":ack,"timing":row,"attempt_id":attempt.attempt_id,"target_run_id":attempt.bound_run_id(),
            "report":op.report_path,"report_sha256":op.report_sha256,"release_proof":false,"acceptance_eligible":false}),
        )
    })();
    let observed = match observed {
        Ok(v) => v,
        Err(e) => {
            return failed(
                ReceiptFailure::detail("DAWN_TIMING_WITNESS_INVALID", format!("{e:#}")),
                json!({"attempt":attempt.record,"report":op.report_path}),
            );
        }
    };
    let restore = match restore_verification(target_path, target, 2, &attempt.attempt_id) {
        Ok(v) => v,
        Err(e) => return failed(e, observed),
    };
    LiveOutcome {
        accepted: true,
        blocking_reason: "not_applicable".into(),
        failure_detail: None,
        restore_anchor: restore
            .pointer("/attempt/attempt_id")
            .cloned()
            .unwrap_or(Value::Null),
        evidence: json!({"operation_attempt":attempt.record,"dawn_boot":observed,"restore_verification":restore}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_timing_registration_may_change_in_a_shared_file() {
        let old = "unchanged\n";
        let current = format!("{INCLUDE}{old}");
        assert!(registry_matches(old, &current, &[INCLUDE]));
        assert!(registry_matches(&current, &current, &[INCLUDE]));
        assert!(!registry_matches(
            old,
            &format!("{current}something_else\n"),
            &[INCLUDE]
        ));
        assert!(!registry_matches(
            old,
            &format!("{INCLUDE}{current}"),
            &[INCLUDE]
        ));
    }
}
