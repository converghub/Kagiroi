//! One changed-impact contract: boot the AArch64 storage-channel Kernel/ABI
//! together with StorageOS, then save, reboot, read back, and restore the target.
use super::*;

fn storage_kernel_path(path: &str) -> bool {
    matches!(
        path,
        "kernel/src/arch/aarch64/syscall/namespace_storage.rs"
            | "kernel/src/storage/arch/aarch64.rs"
            | "kernel/src/storage/arch/mod.rs"
            | "kernel/src/storage/ipc.rs"
            | "kernel/src/storage/mod.rs"
            | "kernel/src/storage/queue.rs"
    )
}

fn storage_abi_path(path: &str) -> bool {
    matches!(
        path,
        "abi/src/storage.rs" | "abi/src/storage/file_record.rs" | "abi/src/storage_channel.rs"
    )
}

/// These are the x86 counterparts of the retired storage queue. Their
/// existing production-target compile is recorded separately from the
/// AArch64 guest observation.
fn x86_storage_path(path: &str) -> bool {
    matches!(
        path,
        "kernel/src/arch/x86_64/syscall/handlers/prelude_io.rs"
            | "kernel/src/arch/x86_64/syscall/handlers/storage_sys.rs"
            | "kernel/src/arch/x86_64/syscall/handlers/user_copy_dma.rs"
            | "kernel/src/arch/x86_64/syscall/table.rs"
            | "kernel/src/sched/arch/x86_64.rs"
            | "kernel/src/storage/arch/x86_64/ipc.rs"
            | "kernel/src/storage/arch/x86_64/mod.rs"
    )
}

pub(super) const X86_STORAGE_KERNEL_CHECK: &str = "cargo check --package kagiroi_kernel --bin kagiroi_kernel --features kernel-build --target x86_64-unknown-none";

const GIO_CPU_BOOTINFO: &str = "libraryOS/common/src/gio_cpu_bootinfo.rs";
const LIBOS_TESTS: &str = "cargo test --package libos_common";
pub(super) const KERNEL_TESTS: &str = "cargo test --package kagiroi_kernel --lib --tests";
const KERNEL_TEST_OBSERVER: &str = "kernel/src/proc/image_replacement_observer.rs";

pub(super) fn completed_gate(
    cycle_gates: Option<(&Value, &Path)>,
    source: &str,
    check: &str,
) -> Result<Value> {
    let (gates, report_path) = cycle_gates.context("LIVE_STORAGE_CYCLE_GATE_MISSING")?;
    let id = autogenesis_core::gate_plan::gate_id_for_command(check);
    anyhow::ensure!(
        gates["source_generation"] == source
            && gates["post_gate_source_generation"] == source
            && gates["completion_acceptance_eligible"] == true
            && gates["run_invalidated"]["all_passed"] == true
            && gates["gates"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["gate_id"] == id
                    && row["command"] == check
                    && row["invalidated"] == true
                    && row["execution_contract"]["obligation_argv"]
                        == json!(check.split_whitespace().collect::<Vec<_>>()))),
        "LIVE_STORAGE_CYCLE_GATE_INCOMPLETE: {check}"
    );
    let dir = report_path
        .parent()
        .context("LIVE_STORAGE_GATE_DIRECTORY_MISSING")?
        .join("gate-executions");
    anyhow::ensure!(
        gates["run_invalidated"]["execution_receipt_dir"]
            .as_str()
            .map(Path::new)
            == Some(dir.as_path()),
        "LIVE_STORAGE_CYCLE_GATE_RECEIPT_DIRECTORY_MISMATCH: {check}"
    );
    let path = dir.join(format!("{id}.json"));
    let bytes = fs::read(&path)?;
    let child = autogenesis_core::schema::validate_child_execution_verdict_v1(
        &serde_json::from_slice(&bytes)?,
    )?;
    anyhow::ensure!(
        child.gate_id == id
            && child.source_generation == source
            && gates["plan_input_digest"] == child.plan_input_digest
            && child.command_digest == format!("sha256:{}", sha256_text(check))
            && child.acceptance_eligible
            && child.process_exit_success
            && child.process_exit_code == Some(0),
        "LIVE_STORAGE_CYCLE_GATE_RECEIPT_INVALID: {check}"
    );
    Ok(
        json!({"path": path, "digest": format!("sha256:{}", hex::encode(Sha256::digest(bytes))),
        "command": check, "gate_id": id}),
    )
}

/// The package suite covers the final test module. Every preceding byte must
/// still match the merge base, including literals and production attributes.
pub(super) fn unchanged_test_production(gates: &Value, path: &'static str) -> Result<Value> {
    let base = gates["base"]
        .as_str()
        .context("LIVE_STORAGE_BASE_REVISION_MISSING")?;
    let revision = Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ])
        .output()?;
    anyhow::ensure!(
        revision.status.success(),
        "LIVE_STORAGE_BASE_REVISION_UNAVAILABLE"
    );
    let oid = std::str::from_utf8(&revision.stdout)?.trim();
    anyhow::ensure!(
        matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "LIVE_STORAGE_BASE_REVISION_INVALID"
    );
    let blob = Command::new("git")
        .args(["cat-file", "blob", &format!("{oid}:{path}")])
        .output()?;
    anyhow::ensure!(
        blob.status.success(),
        "LIVE_STORAGE_BASE_OBSERVER_UNAVAILABLE"
    );
    let current = fs::read_to_string(path)?;
    let digest = unchanged_final_test_production(std::str::from_utf8(&blob.stdout)?, &current)?;
    Ok(json!({"base_commit":oid, "path":path, "production_digest":digest}))
}

fn unchanged_final_test_production(base: &str, current: &str) -> Result<String> {
    use crate::cmd::boundary_policy::split_exact_final_cfg_test_module as split;
    let (base, _) = split(base).map_err(anyhow::Error::msg)?;
    let (current, _) = split(current).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        base.as_bytes() == current.as_bytes(),
        "LIVE_STORAGE_OBSERVER_PRODUCTION_CHANGED"
    );
    Ok(format!("sha256:{}", sha256_text(current)))
}

fn supports_item(item: &LiveItem) -> bool {
    let path = item.path.as_str();
    match item.rule.as_str() {
        "abi" => {
            storage_abi_path(path)
                || path == "abi/src/graphics_bootinfo.rs"
                || matches!(
                    path,
                    "abi/src/bootinfo.rs"
                        | "abi/src/iommu_bootinfo.rs"
                        | "abi/src/klog2.rs"
                        | "abi/src/lib.rs"
                        | "abi/src/virtio_pci_bootinfo.rs"
                )
        }
        "kernel-source" => {
            storage_kernel_path(path)
                || x86_storage_path(path)
                || path == KERNEL_TEST_OBSERVER
                || matches!(
                    path,
                    "kernel/src/arch/aarch64/entry.rs"
                        | "kernel/src/arch/aarch64/syscall/prelude_sched.rs"
                        | "kernel/src/arch/aarch64/syscall/trap_entry.rs"
                        | "kernel/src/arch/aarch64/usermode/copy.rs"
                        | "kernel/src/arch/aarch64/usermode/mod.rs"
                )
        }
        "kernel" => matches!(
            path,
            "kernel/tests/execution_lifecycle_output.rs"
                | "kernel/tests/source_guards/storage_pending_registry_retired.rs"
        ),
        "libos-common" => matches!(
            path,
            GIO_CPU_BOOTINFO
                | "libraryOS/common/src/lib.rs"
                | "libraryOS/common/src/root_graphics_observation.rs"
                | "libraryOS/common/src/bootinfo.rs"
                | "libraryOS/common/src/namespace_plan.rs"
                | "libraryOS/common/src/trace/klog2.rs"
        ),
        "libraryos-broad" => path == "libraryOS/linux_compat/src/api.rs",
        rule => TARGET_LIFECYCLE_RULES.contains(&rule),
    }
}

/// Only the intersection of the changed storage channel, its AArch64 Kernel
/// mechanism and its own service can choose this image. Other domains retain
/// their own live requirements.
pub(super) fn requested(impact: &Value, items: &[LiveItem]) -> bool {
    let service = live_items(impact, "storage-write-check");
    !service.is_empty()
        && service.iter().all(|item| item.rule == "storageos")
        && items
            .iter()
            .any(|item| item.rule == "kernel-source" && storage_kernel_path(&item.path))
        && items
            .iter()
            .any(|item| item.rule == "abi" && storage_abi_path(&item.path))
}

pub(super) fn supports(impact: &Value, items: &[LiveItem]) -> bool {
    requested(impact, items) && items.iter().all(supports_item)
}

pub(super) fn select(
    items: &[LiveItem],
    target: Option<&Value>,
    source: &str,
    gates: Option<(&Value, &Path)>,
    verify_consumers: impl FnOnce(&Value, &str, &str, &str) -> Result<Vec<String>>,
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
        .map(|item| item.path.as_str())
        .collect();
    if !uncovered.is_empty() {
        selection.blocking = Some("LIVE_STORAGE_KERNEL_ABI_PATH_UNSUPPORTED");
        selection.blocking_detail = Some(uncovered.join(", "));
        return selection;
    }
    if items.iter().any(|item| item.rule == "libraryos-broad") {
        let Some(target) = target else {
            selection.blocking = Some("LIVE_TARGET_SESSION_MISSING");
            return selection;
        };
        if let Err((reason, detail)) = target_source_binding(target, source) {
            selection.blocking = Some("LIVE_STORAGE_TARGET_SOURCE_UNBOUND");
            selection.blocking_detail = Some(format!("{reason}: {detail}"));
            return selection;
        }
        if target["profile"] != "qemu-aarch64-storage"
            || !super::super::target_artifact_stream_receipt::target_session_guest_receipt_verified(
                target,
            )
        {
            selection.blocking = Some("LIVE_STORAGE_TARGET_BOOT_UNVERIFIED");
            return selection;
        }
        let kernel = target
            .pointer("/artifact_stream/paused_kernel_load/kernel_elf_sha256")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match verify_consumers(
            &target["raw_kernel_image_step"],
            kernel,
            source,
            "linux_compat",
        ) {
            Ok(consumers) if !consumers.is_empty() => {
                selection.guest_linkage = json!({
                    "package": "linux_compat", "profile": "qemu-aarch64-storage",
                    "consumer_set_complete": true, "guest_consumers": consumers,
                    "kernel_elf_sha256": kernel, "source_generation": source,
                    "release_proof": false,
                });
            }
            result => {
                selection.blocking = Some("LIVE_GUEST_BUILD_PRODUCER_BINDING_MISSING");
                selection.blocking_detail = Some(match result {
                    Err(error) => format!("{error:#}"),
                    Ok(_) => "embedded LinuxCompat consumer missing from the storage image".into(),
                });
                return selection;
            }
        }
    }
    if items.iter().any(|item| x86_storage_path(&item.path)) {
        match completed_gate(gates, source, X86_STORAGE_KERNEL_CHECK) {
            Ok(compile) => selection.guest_linkage["separate_architecture_compile"] = compile,
            Err(error) => {
                selection.blocking = Some("LIVE_STORAGE_X86_KERNEL_COMPILE_UNVERIFIED");
                selection.blocking_detail = Some(format!("{error:#}"));
                return selection;
            }
        }
    }
    let test_paths = items
        .iter()
        .filter(|item| item.rule == "kernel" || item.path == KERNEL_TEST_OBSERVER)
        .map(|item| item.path.as_str())
        .collect::<Vec<_>>();
    if !test_paths.is_empty() {
        let verified = (|| -> Result<Value> {
            let receipt = completed_gate(gates, source, KERNEL_TESTS)?;
            let production = if test_paths.contains(&KERNEL_TEST_OBSERVER) {
                Some(unchanged_test_production(
                    gates.context("LIVE_STORAGE_CYCLE_GATE_MISSING")?.0,
                    KERNEL_TEST_OBSERVER,
                )?)
            } else {
                None
            };
            Ok(json!({"paths": test_paths, "kernel_test_receipt": receipt,
                "unchanged_production": production, "scope": "kernel_host_tests"}))
        })();
        match verified {
            Ok(tests) => selection.guest_linkage["kernel_tests"] = tests,
            Err(error) => {
                selection.blocking = Some("LIVE_STORAGE_KERNEL_TEST_SCOPE_UNVERIFIED");
                selection.blocking_detail = Some(format!("{error:#}"));
                return selection;
            }
        }
    }
    if items.iter().any(|item| item.path == GIO_CPU_BOOTINFO) {
        match completed_gate(gates, source, LIBOS_TESTS) {
            Ok(receipt) => {
                selection.guest_linkage["gio_cpu_bootinfo"] = json!({
                    "scope": "the CPU-only BootInfo parser rejects a storage transport record",
                    "package_test_receipt": receipt, "guest_profile_executed": false,
                })
            }
            Err(error) => {
                selection.blocking = Some("LIVE_STORAGE_GIO_CPU_CONTRACT_UNVERIFIED");
                selection.blocking_detail = Some(format!("{error:#}"));
                return selection;
            }
        }
    }
    selection.path = if items.iter().any(|item| {
        matches!(
            item.path.as_str(),
            "abi/src/graphics_bootinfo.rs" | "libraryOS/common/src/root_graphics_observation.rs"
        )
    }) {
        DevLoopLivePath::StorageKernelAbiRootGraphics
    } else {
        DevLoopLivePath::StorageKernelAbi
    };
    selection
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(rule: &str, path: &str) -> LiveItem {
        LiveItem {
            rule: rule.into(),
            class: String::new(),
            path: path.into(),
        }
    }

    #[test]
    fn test_only_observer_requires_unchanged_raw_production_and_a_final_test_module() {
        let base = "fn prod() -> &'static str { \"old\" }
#[cfg(test)]
mod tests { fn first() {} }";
        assert!(unchanged_final_test_production(base, &base.replace("first", "second")).is_ok());
        assert!(unchanged_final_test_production(base, &base.replace("old", "new")).is_err());
        assert!(
            unchanged_final_test_production(
                base,
                &format!(
                    "{base}
fn unchecked() {{}}"
                )
            )
            .is_err()
        );
    }

    #[test]
    fn scoped_storage_abi_requires_its_kernel_and_service_and_rejects_uncovered_paths() {
        let service = json!({"classifications":[{
            "requires_live":true, "scenario":"storage-write-check", "manifest_rule_id":"storageos",
            "path":"libraryOS/storageos/src/core/file_store.rs"
        }]});
        let core = [
            item("abi", "abi/src/storage_channel.rs"),
            item("kernel-source", "kernel/src/storage/ipc.rs"),
        ];
        assert!(supports(&service, &core));
        assert!(!supports(&Value::Null, &core));
        assert!(!supports(&service, &core[..1]));
        for other in [
            item("abi", "abi/src/unknown.rs"),
            item("kernel-source", "kernel/src/arch/x86_64/unrelated.rs"),
            item("libraryos-broad", "libraryOS/browseros/src/lib.rs"),
        ] {
            let mut changed = core.to_vec();
            changed.push(other);
            assert!(!supports(&service, &changed));
        }
        let mut with_graphics = core.to_vec();
        with_graphics.push(item("abi", "abi/src/graphics_bootinfo.rs"));
        assert!(supports(&service, &with_graphics));
        let graphics = select(&with_graphics, None, "", None, |_, _, _, _| {
            panic!("not a package change")
        });
        assert_eq!(graphics.path, DevLoopLivePath::StorageKernelAbiRootGraphics);

        let mut with_x86 = core.to_vec();
        with_x86.push(item(
            "kernel-source",
            "kernel/src/arch/x86_64/syscall/table.rs",
        ));
        assert!(supports(&service, &with_x86));
        let missing_compile = select(&with_x86, None, "", None, |_, _, _, _| {
            panic!("not a package change")
        });
        assert_eq!(
            missing_compile.blocking,
            Some("LIVE_STORAGE_X86_KERNEL_COMPILE_UNVERIFIED")
        );

        let mut with_package = core.to_vec();
        with_package.push(item("libraryos-broad", "libraryOS/linux_compat/src/api.rs"));
        assert!(supports(&service, &with_package));
        let blocked = select(&with_package, None, "", None, |_, _, _, _| {
            panic!("a missing target must not reach the producer")
        });
        assert_eq!(blocked.path, DevLoopLivePath::Missing);
        assert_eq!(blocked.blocking, Some("LIVE_TARGET_SESSION_MISSING"));
    }
}
