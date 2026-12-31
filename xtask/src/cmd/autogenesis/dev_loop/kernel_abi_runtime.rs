//! #262, first combination: an AArch64 Kernel / ABI change in the frontier
//! scenario, optionally with the shared LibOS runtime, the LinuxCompat API and
//! the live controllers that ride along with every frontier change.
//!
//! The change reaches every guest program through the Kernel and the ABI, so a
//! resident image that only reloads a service never covers it. Both images
//! used here are built from the current source and booted fresh:
//! - the standard storage image: its structured start receipt, its LinuxCompat
//!   placement bound to the booted Kernel (#254) when that API changed, a
//!   StorageOS save and reboot readback on the same bytes, and a restored
//!   attempt; then the target this run ensured is stopped, because a live
//!   target root is never queued for and this path holds one at a time;
//! - a separately owned hello target: its start receipt, the hello hotload
//!   trip across OrchestratorOS, DiagnosticsOS and DisplayOS with the
//!   presentable-surface audit, a restored attempt and its closeout.
//!
//! What the AArch64 guest cannot observe is bound to this cycle's own gate
//! receipts: the x86_64 production compile and the Kernel host tests. x86_64
//! specific sources and any rule outside the list below stay typed blocked.
use super::*;

/// What an accepted check says, and nothing more.
pub(super) const GUARANTEE_SCOPE: &str = "the AArch64 Kernel and ABI built from this source generation boot fresh as the standard storage image (structured start receipt, LinuxCompat placement bound to the booted Kernel when that API changed), save and read back a StorageOS file across a reboot of the same bytes, and a separately built hello target of the same source completes the hello hotload trip with the presentable-surface audit; both targets restore and are reclaimed";

/// Recorded next to the scope: an accepted check never claims these.
const NOT_GUARANTEED: &[&str] = &[
    "each changed Kernel mechanism beyond what boot, storage readback and the hello trip execute",
    "x86_64 behavior (only its production compile receipt is bound)",
    "release or strict presentable-surface acceptance",
];

const LINUX_COMPAT_SOURCE: &str = "libraryOS/linux_compat/";

/// The AArch64 guest never executes these sources.
fn foreign_architecture(path: &str) -> bool {
    path.contains("x86_64") || path.contains("wasm32")
}

fn kernel_abi_item(item: &LiveItem) -> bool {
    let prefix = match item.rule.as_str() {
        "kernel-source" => "kernel/src/",
        "kernel" => "kernel/",
        "abi" => "abi/",
        _ => return false,
    };
    item.path.starts_with(prefix) && !foreign_architecture(&item.path)
}

/// Kernel sources with an exact rule of their own that the storage image
/// executes: the registered wait, the selected dispatch and its run queue,
/// blocked dispatch and the notification worklist run while it boots and
/// saves (live-route-hit on 5458215), and the build script links the archive
/// the booted Kernel carries. Their host contract stays bound to this
/// cycle's receipt of the registered-wait tests.
fn kernel_exact_item(item: &LiveItem) -> bool {
    super::self_host_runtime::registered_wait(item)
        || (item.rule == "kernel-codegen-source" && item.path == "kernel/build.rs")
}

fn supports_item(item: &LiveItem) -> bool {
    kernel_abi_item(item)
        || kernel_exact_item(item)
        || (item.rule == "libos-common" && item.path.starts_with("libraryOS/common/"))
        || (item.rule == "libraryos-broad" && item.path.starts_with(LINUX_COMPAT_SOURCE))
        || archive_exec::consumer(item).is_some()
        || linux_abi::consumer(item).is_some()
        || (item.rule == "cargo-authority-kernel-manifest" && item.path == "kernel/Cargo.toml")
        || TARGET_LIFECYCLE_RULES.contains(&item.rule.as_str())
}

/// A frontier requirement that changes the Kernel or the ABI comes here
/// (after the narrower storage, futex, Dawn and self-host contracts), so an
/// unsupported part is reported by path instead of a bare missing path.
pub(super) fn requested(items: &[LiveItem]) -> bool {
    items.iter().any(|item| {
        matches!(item.rule.as_str(), "kernel-source" | "kernel" | "abi") || kernel_exact_item(item)
    })
}

/// The target this path needs is the standard storage image.
pub(super) fn supports(items: &[LiveItem]) -> bool {
    requested(items) && items.iter().all(supports_item)
}

pub(super) fn select(
    items: &[LiveItem],
    target: Option<&Value>,
    source: &str,
    gates: Option<(&Value, &Path)>,
    verify_consumers: impl Fn(&Value, &str, &str, &str) -> Result<Vec<String>>,
) -> LiveSelection {
    let mut selection = LiveSelection {
        rules: items.iter().map(|item| item.rule.clone()).collect(),
        path: DevLoopLivePath::Missing,
        guest_linkage: Value::Null,
        blocking: None,
        blocking_detail: None,
    };
    let uncovered: Vec<_> = items
        .iter()
        .filter(|item| !supports_item(item))
        .map(|item| format!("{}:{}", item.rule, item.path))
        .collect();
    if !uncovered.is_empty() {
        selection.blocking = Some(PATH_UNSUPPORTED);
        selection.blocking_detail = Some(uncovered.join(", "));
        return selection;
    }
    // The guest boots only the AArch64 build and never runs the host tests.
    let receipts = (|| -> Result<Value> {
        Ok(json!({
            "separate_architecture_compile": super::storage_kernel_abi::completed_gate(
                gates,
                source,
                super::storage_kernel_abi::X86_STORAGE_KERNEL_CHECK,
            )?,
            "kernel_tests": super::storage_kernel_abi::completed_gate(
                gates,
                source,
                super::storage_kernel_abi::KERNEL_TESTS,
            )?,
            "registered_wait_tests": if items
                .iter()
                .any(super::self_host_runtime::registered_wait)
            {
                super::storage_kernel_abi::completed_gate(
                    gates,
                    source,
                    super::self_host_runtime::REGISTERED_WAIT_TESTS,
                )?
            } else {
                Value::Null
            },
        }))
    })();
    match receipts {
        Ok(receipts) => selection.guest_linkage = json!({"gate_receipts": receipts}),
        Err(error) => {
            selection.blocking = Some("LIVE_KERNEL_ABI_GATE_RECEIPT_MISSING");
            selection.blocking_detail = Some(format!("{error:#}"));
            return selection;
        }
    }
    let Some(target) = target else {
        selection.blocking = Some("LIVE_TARGET_SESSION_MISSING");
        return selection;
    };
    if let Err((reason, detail)) = target_source_binding(target, source) {
        selection.blocking = Some("LIVE_KERNEL_ABI_TARGET_SOURCE_UNBOUND");
        selection.blocking_detail = Some(format!("{reason}: {detail}"));
        return selection;
    }
    use super::super::target_artifact_stream_receipt::{
        is_lower_hex_64, target_session_guest_receipt_verified,
    };
    let booted = target["profile"] == "qemu-aarch64-storage"
        && target_session_guest_receipt_verified(target);
    let Some(kernel) = target
        .pointer("/artifact_stream/paused_kernel_load/kernel_elf_sha256")
        .and_then(Value::as_str)
        .filter(|value| booted && is_lower_hex_64(value))
    else {
        selection.blocking = Some("LIVE_KERNEL_ABI_TARGET_BOOT_UNVERIFIED");
        return selection;
    };
    selection.guest_linkage["storage_image"] = json!({
        "profile": target["profile"], "run_id": target["run_id"],
        "kernel_elf_sha256": kernel, "build_source_generation": source,
    });
    let packages = items
        .iter()
        .filter_map(|item| {
            if item.rule == "libraryos-broad" && item.path.starts_with(LINUX_COMPAT_SOURCE) {
                Some("linux_compat")
            } else {
                archive_exec::consumer(item).or_else(|| linux_abi::consumer(item))
            }
        })
        .collect::<std::collections::BTreeSet<_>>();
    for package in packages {
        match verify_consumers(&target["raw_kernel_image_step"], kernel, source, package) {
            Ok(consumers) if !consumers.is_empty() => {
                selection.guest_linkage[package] = json!({
                    "package": package, "profile": "qemu-aarch64-storage",
                    "consumer_set_complete": true, "guest_consumers": consumers,
                    "kernel_elf_sha256": kernel, "source_generation": source,
                    "release_proof": false,
                });
            }
            result => {
                selection.blocking = Some("LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING");
                selection.blocking_detail = Some(match result {
                    Err(error) => format!("{error:#}"),
                    Ok(_) => format!("embedded {package} consumer missing from the storage image"),
                });
                return selection;
            }
        }
    }
    selection.path = DevLoopLivePath::KernelAbiRuntime;
    selection
}

pub(super) const PATH_UNSUPPORTED: &str = "LIVE_KERNEL_ABI_PATH_UNSUPPORTED";

pub(super) fn verify(
    args: &DevLoopArgs,
    target_path: &Path,
    target: &Value,
    source: &str,
    selection: &Value,
) -> LiveOutcome {
    let archive = match selection["guest_linkage"].get("archive_exec_base") {
        Some(base) => match archive_exec::verify(source, base) {
            Ok(proof) if proof["target_run_id"] != target["run_id"] => Some(proof),
            other => {
                return failed(
                    super::super::target_artifact_stream_receipt::ReceiptFailure::detail(
                        "ARCHIVE_EXEC_WITNESS_INVALID",
                        format!("{other:?}"),
                    ),
                    Value::Null,
                );
            }
        },
        None => None,
    };
    // Checked before any target boots: a missing or stale witness, or one
    // condition that differs from Linux, ends the requirement here.
    let conditions = match selection["guest_linkage"].get("linux_abi_base") {
        Some(base) => match linux_abi::verify(source, base) {
            Ok(proof) => Some(proof),
            Err(error) => {
                return failed(
                    super::super::target_artifact_stream_receipt::ReceiptFailure::detail(
                        "LINUX_ABI_WITNESS_INVALID",
                        format!("{error:#}"),
                    ),
                    Value::Null,
                );
            }
        },
        None => None,
    };
    let rules = selection["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|rule| TARGET_LIFECYCLE_RULES.contains(rule))
        .map(str::to_string)
        .collect::<Vec<_>>();
    let ensured = args.target.is_none() && args.ensure_target;
    let mut primary = storage_readback(args, target_path, target, source, false);
    if primary.accepted && ensured {
        // A live target root is never queued for, so this path holds one at a
        // time: the storage target this run ensured is stopped, and its root
        // released, before the hello target starts. The closing stop of the
        // dev-loop finds this same accepted record.
        match stop_dev_loop_ensured_target(args, Some(target_path)) {
            Ok(Some(closeout)) => primary.evidence["storage_target_closeout"] = closeout,
            other => {
                primary = failed(
                    super::super::target_artifact_stream_receipt::ReceiptFailure::detail(
                        "KERNEL_ABI_STORAGE_TARGET_STOP_INCOMPLETE",
                        format!("{other:?}"),
                    ),
                    std::mem::take(&mut primary.evidence),
                );
            }
        }
    }
    let mut outcome = if primary.accepted {
        with_hello_target(
            args,
            "kernel-abi-hello",
            "KERNEL_ABI",
            target,
            source,
            &rules,
            primary,
        )
    } else {
        primary
    };
    if outcome.accepted
        && let Err(code) = evidence_complete(&outcome.evidence, source, target, ensured)
    {
        let evidence = std::mem::take(&mut outcome.evidence);
        outcome = failed(
            super::super::target_artifact_stream_receipt::ReceiptFailure::code(code),
            evidence,
        );
    }
    outcome.evidence["kernel_abi"] = json!({
        "guarantee_scope": GUARANTEE_SCOPE,
        "not_guaranteed": NOT_GUARANTEED,
        "selection_linkage": selection["guest_linkage"],
        "acceptance_eligible": false,
        "release_proof": false,
    });
    if let Some(archive) = archive {
        outcome.evidence["archive_exec"] = archive;
    }
    if let Some(conditions) = conditions {
        outcome.evidence["linux_abi"] = conditions;
    }
    outcome
}

/// Re-read every record the steps produced, bound to this source and to each
/// target's own run: a step that did not run, or ran on another image or
/// another run, cannot close the requirement.
fn evidence_complete(
    evidence: &Value,
    source: &str,
    storage: &Value,
    ensured: bool,
) -> std::result::Result<(), &'static str> {
    let text = |pointer: &str| evidence.pointer(pointer).and_then(Value::as_str);
    let flag = |pointer: &str| evidence.pointer(pointer).and_then(Value::as_bool);
    let storage_run = storage["run_id"].as_str().filter(|id| !id.is_empty());
    let kernel = storage
        .pointer("/artifact_stream/paused_kernel_load/kernel_elf_sha256")
        .and_then(Value::as_str);
    if storage_run.is_none()
        || text("/storage_target/run_id") != storage_run
        || flag("/storage_target/verification/start_receipt_verified") != Some(true)
    {
        return Err("KERNEL_ABI_STORAGE_START_UNBOUND");
    }
    if !source.starts_with("sha256:")
        || text("/storage_target/verification/storage_readback/source_generation") != Some(source)
        || kernel.is_none()
        || text("/storage_target/verification/storage_readback/kernel_elf_sha256") != kernel
    {
        return Err("KERNEL_ABI_STORAGE_READBACK_UNBOUND");
    }
    let restore = "/storage_target/verification/restore_verification";
    let attempt = text(&format!("{restore}/attempt/attempt_id"));
    if flag(&format!("{restore}/vm_snapshot_restore_verified")) != Some(true)
        || text(&format!("{restore}/attempt/run_id")) != storage_run
        || attempt.is_none()
        || text(&format!("{restore}/fresh_boot_receipt/attempt_id")) != attempt
    {
        return Err("KERNEL_ABI_STORAGE_RESTORE_NOT_VERIFIED");
    }
    let closeout = "/storage_target/verification/storage_target_closeout";
    if ensured
        && (flag(&format!("{closeout}/acceptance_eligible")) != Some(true)
            || text(&format!("{closeout}/target/run_id")) != storage_run
            || flag(&format!("{closeout}/shutdown_receipt/process_stopped")) != Some(true))
    {
        return Err("KERNEL_ABI_STORAGE_TARGET_NOT_RECLAIMED");
    }
    let hello_run = text("/hello_target_run_id").filter(|id| !id.is_empty());
    if hello_run.is_none()
        || hello_run == storage_run
        || text("/hello_target_build_source_generation") != Some(source)
        || text("/hello_guest_receipt/source_generation") != Some(source)
        || text("/hello_guest_receipt/target_run_id") != hello_run
    {
        return Err("KERNEL_ABI_HELLO_TARGET_UNBOUND");
    }
    if flag("/hello_target_closeout/acceptance_eligible") != Some(true) {
        return Err("KERNEL_ABI_HELLO_TARGET_NOT_RECLAIMED");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
    const KERNEL: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    fn item(rule: &str, path: &str) -> LiveItem {
        LiveItem {
            rule: rule.into(),
            class: String::new(),
            path: path.into(),
        }
    }

    /// The live items of a change that touches the ABI, the Kernel and the UI.
    fn native_ux_items() -> Vec<LiveItem> {
        vec![
            item("abi", "abi/src/spawn.rs"),
            item("abi", "abi/src/version.rs"),
            item("kernel-source", "kernel/src/memory/arch/aarch64.rs"),
            item(
                "kernel-source",
                "kernel/src/memory/arch/aarch64_el0_fault_window.rs",
            ),
            item("kernel-source", "kernel/src/cap/res_table.rs"),
            item(
                "kernel-source",
                "kernel/src/arch/aarch64/syscall/entry_resume_alloc_handoff.rs",
            ),
            item("kernel", "kernel/tests/proc_stats_snapshot.rs"),
            item("libos-common", "libraryOS/common/src/host_view.rs"),
            item("libraryos-broad", "libraryOS/linux_compat/src/api.rs"),
            item(
                "autogenesis-dev-loop-controller",
                "xtask/src/cmd/autogenesis/dev_loop/live_paths.rs",
            ),
            item(
                "development-cycle-controller",
                "xtask/src/cmd/autogenesis/development_cycle.rs",
            ),
        ]
    }

    fn no_consumers(_: &Value, _: &str, _: &str, _: &str) -> Result<Vec<String>> {
        panic!("the producer binding needs a verified storage target first")
    }

    #[test]
    fn kernel_abi_combination_is_supported_and_foreign_parts_stay_blocked() {
        assert!(supports(&native_ux_items()));
        // Controllers or the shared runtime alone are not a Kernel / ABI change.
        assert!(!requested(&native_ux_items()[7..]));
        for foreign in [
            item("kernel-source", "kernel/src/arch/x86_64/syscall/table.rs"),
            item("kernel-source", "kernel/src/storage/arch/x86_64/ipc.rs"),
            item("kernel-source", "kernel/src/arch/wasm32.rs"),
            item("libraryos-broad", "libraryOS/vfs/src/lib.rs"),
            item("libraryos-broad", "libraryOS/ioos/src/lib.rs"),
            item("libraryos-broad", "libraryOS/browseros/src/lib.rs"),
            item(
                "orchestratoros",
                "libraryOS/orchestratoros/src/spawn_server.rs",
            ),
            item("unknown-rule", "tools/other.rs"),
        ] {
            let mut items = native_ux_items();
            items.push(foreign.clone());
            assert!(requested(&items));
            assert!(!supports(&items), "{}", foreign.path);
            let selection = select(&items, None, SOURCE, None, no_consumers);
            assert_eq!(selection.path, DevLoopLivePath::Missing);
            assert_eq!(selection.blocking, Some(PATH_UNSUPPORTED));
            let detail = selection.blocking_detail.unwrap();
            assert_eq!(detail, format!("{}:{}", foreign.rule, foreign.path));
        }
    }

    #[test]
    fn selection_needs_the_cycle_receipts_and_a_verified_current_storage_target() {
        let items = native_ux_items();
        // Without this cycle's gate report the x86_64 compile is unobserved.
        let selection = select(&items, None, SOURCE, None, no_consumers);
        assert_eq!(selection.path, DevLoopLivePath::Missing);
        assert_eq!(
            selection.blocking,
            Some("LIVE_KERNEL_ABI_GATE_RECEIPT_MISSING")
        );
        // A gate report of another source generation is not this cycle's.
        let stale = json!({"source_generation": "sha256:other", "gates": []});
        let selection = select(
            &items,
            None,
            SOURCE,
            Some((&stale, Path::new("gate-plan/autogenesis-gate-plan.json"))),
            no_consumers,
        );
        assert_eq!(
            selection.blocking,
            Some("LIVE_KERNEL_ABI_GATE_RECEIPT_MISSING")
        );
        assert!(
            selection
                .blocking_detail
                .is_some_and(|detail| detail.contains("x86_64-unknown-none"))
        );
    }

    fn storage_target() -> Value {
        json!({
            "run_id": "storage-run",
            "profile": "qemu-aarch64-storage",
            "artifact_stream": {"paused_kernel_load": {"kernel_elf_sha256": KERNEL}},
        })
    }

    fn complete_evidence() -> Value {
        json!({
            "storage_target": {
                "run_id": "storage-run",
                "verification": {
                    "start_receipt_verified": true,
                    "storage_readback": {"source_generation": SOURCE, "kernel_elf_sha256": KERNEL},
                    "restore_verification": {
                        "vm_snapshot_restore_verified": true,
                        "attempt": {"run_id": "storage-run", "attempt_id": "restore-1"},
                        "fresh_boot_receipt": {"attempt_id": "restore-1"},
                    },
                    "storage_target_closeout": {
                        "acceptance_eligible": true,
                        "target": {"run_id": "storage-run"},
                        "shutdown_receipt": {"process_stopped": true},
                    },
                },
            },
            "hello_target_run_id": "hello-run",
            "hello_target_build_source_generation": SOURCE,
            "hello_guest_receipt": {"source_generation": SOURCE, "target_run_id": "hello-run"},
            "hello_target_closeout": {"acceptance_eligible": true},
        })
    }

    #[test]
    fn acceptance_rereads_every_step_on_current_images_and_both_reclaims() {
        assert_eq!(
            evidence_complete(&complete_evidence(), SOURCE, &storage_target(), true),
            Ok(())
        );
        let other = "sha256:3333333333333333333333333333333333333333333333333333333333333333";
        for (pointer, value, code) in [
            // A storage start receipt that was never verified.
            (
                "/storage_target/verification/start_receipt_verified",
                json!(false),
                "KERNEL_ABI_STORAGE_START_UNBOUND",
            ),
            // A readback that ran on an older image or source.
            (
                "/storage_target/verification/storage_readback/source_generation",
                json!(other),
                "KERNEL_ABI_STORAGE_READBACK_UNBOUND",
            ),
            (
                "/storage_target/verification/storage_readback/kernel_elf_sha256",
                json!("4".repeat(64)),
                "KERNEL_ABI_STORAGE_READBACK_UNBOUND",
            ),
            // A restore of another run, or a receipt of an older attempt.
            (
                "/storage_target/verification/restore_verification/attempt/run_id",
                json!("old-run"),
                "KERNEL_ABI_STORAGE_RESTORE_NOT_VERIFIED",
            ),
            (
                "/storage_target/verification/restore_verification/fresh_boot_receipt/attempt_id",
                json!("restore-0"),
                "KERNEL_ABI_STORAGE_RESTORE_NOT_VERIFIED",
            ),
            (
                "/storage_target/verification/restore_verification/vm_snapshot_restore_verified",
                json!(false),
                "KERNEL_ABI_STORAGE_RESTORE_NOT_VERIFIED",
            ),
            // A hello target reused from the storage run, built from another
            // source (another ABI), or whose guest receipt names another run.
            (
                "/hello_target_run_id",
                json!("storage-run"),
                "KERNEL_ABI_HELLO_TARGET_UNBOUND",
            ),
            (
                "/hello_target_build_source_generation",
                json!(other),
                "KERNEL_ABI_HELLO_TARGET_UNBOUND",
            ),
            (
                "/hello_guest_receipt/target_run_id",
                json!("old-hello"),
                "KERNEL_ABI_HELLO_TARGET_UNBOUND",
            ),
            // A storage target this run ensured that was not stopped first,
            // or whose stop record belongs to another run.
            (
                "/storage_target/verification/storage_target_closeout/acceptance_eligible",
                json!(false),
                "KERNEL_ABI_STORAGE_TARGET_NOT_RECLAIMED",
            ),
            (
                "/storage_target/verification/storage_target_closeout/target/run_id",
                json!("old-run"),
                "KERNEL_ABI_STORAGE_TARGET_NOT_RECLAIMED",
            ),
            (
                "/storage_target/verification/storage_target_closeout/shutdown_receipt/process_stopped",
                json!(false),
                "KERNEL_ABI_STORAGE_TARGET_NOT_RECLAIMED",
            ),
            // A hello target that was not stopped and reclaimed.
            (
                "/hello_target_closeout/acceptance_eligible",
                json!(false),
                "KERNEL_ABI_HELLO_TARGET_NOT_RECLAIMED",
            ),
        ] {
            let mut evidence = complete_evidence();
            *evidence.pointer_mut(pointer).unwrap() = value;
            assert_eq!(
                evidence_complete(&evidence, SOURCE, &storage_target(), true),
                Err(code),
                "{pointer}"
            );
        }
        let mut missing = complete_evidence();
        missing
            .as_object_mut()
            .unwrap()
            .remove("hello_target_closeout");
        assert_eq!(
            evidence_complete(&missing, SOURCE, &storage_target(), true),
            Err("KERNEL_ABI_HELLO_TARGET_NOT_RECLAIMED")
        );
        // A caller-supplied storage target stays live; only its records bind.
        let mut caller_owned = complete_evidence();
        caller_owned["storage_target"]["verification"]
            .as_object_mut()
            .unwrap()
            .remove("storage_target_closeout");
        assert_eq!(
            evidence_complete(&caller_owned, SOURCE, &storage_target(), false),
            Ok(())
        );
        assert_eq!(
            evidence_complete(&caller_owned, SOURCE, &storage_target(), true),
            Err("KERNEL_ABI_STORAGE_TARGET_NOT_RECLAIMED")
        );
        let mut other_kernel = storage_target();
        other_kernel["artifact_stream"]["paused_kernel_load"]["kernel_elf_sha256"] =
            json!("5".repeat(64));
        assert_eq!(
            evidence_complete(&complete_evidence(), SOURCE, &other_kernel, true),
            Err("KERNEL_ABI_STORAGE_READBACK_UNBOUND")
        );
    }
}
