//! Run both real browser engines against a private byte-checked copy of this source's Wasm build.
use super::super::target_artifact_stream_receipt::ReceiptFailure;
use super::*;

pub(super) fn supports(item: &LiveItem) -> bool {
    match (item.rule.as_str(), item.path.as_str()) {
        ("browser-proc-ipc-kernel", "kernel/src/arch/wasm32.rs")
        | ("browser-proc-ipc-notify", "kernel/src/arch/wasm32/notify.rs")
        | ("browser-proc-ipc-kernel-handover", "kernel/src/arch/wasm32/handover.rs")
        | ("browser-proc-ipc-app", "apps/proc_ipc_demo/src/browser.rs")
        | ("browser-proc-ipc-orchestrator", "libraryOS/orchestratoros/src/browser.rs")
        | ("browser-proc-ipc-apps", "libraryOS/orchestratoros/src/browser/apps.rs")
        | ("browser-proc-ipc-replies", "libraryOS/orchestratoros/src/browser/replies.rs")
        | (
            "browser-proc-ipc-orchestrator-handover",
            "libraryOS/orchestratoros/src/browser/handover.rs",
        )
        | ("browser-proc-ipc-witness", "web/dawn-wasm/tests/browser-proc-ipc-live.py")
        | (
            "browser-proc-ipc-controller",
            "xtask/src/cmd/autogenesis/dev_loop/browser_proc_ipc.rs",
        ) => true,
        _ => false,
    }
}

pub(super) fn verify(args: &DevLoopArgs, source: &str) -> LiveOutcome {
    let wasm = crate::paths::out_paths::resolve_wasm_dir();
    let evidence = args.artifact_dir.join("browser-proc-ipc");
    let observed = (|| -> Result<Value> {
        let report = read_json(&wasm.join("browser-system/build-report.json"));
        if !report.is_ok_and(|v| v["source_generation"] == source && v["compiled_all"] == true)
            || !wasm.join("dawn/index.html").is_file()
        {
            crate::cmd::build::browser_system::prepare_live_package()?;
        }
        let status = Command::new("python3")
            .args(["-I", "-S", "web/dawn-wasm/tests/browser-proc-ipc-live.py"])
            .arg(&wasm)
            .arg(&evidence)
            .arg(source)
            .status()?;
        anyhow::ensure!(status.success(), "browser verification failed: {status}");
        let witness = read_json(&evidence.join("witness.json"))?;
        anyhow::ensure!(
            witness["schema"] == "kagiroi.browser_proc_ipc_live.v1"
                && witness["source_generation"] == source
                && witness["release_proof"] == false
                && witness["browsers"]["chromium"]["boot"].is_string()
                && witness["browsers"]["webkit"]["boot"].is_string()
                && witness["browsers"]["chromium"]["boot"] != witness["browsers"]["webkit"]["boot"],
            "wrong source or browser records"
        );
        Ok(witness)
    })();
    match observed {
        Ok(witness) => LiveOutcome {
            accepted: true,
            blocking_reason: "not_applicable".into(),
            failure_detail: None,
            restore_anchor: witness["source_revision"].clone(),
            evidence: witness,
        },
        Err(error) => failed(
            ReceiptFailure::detail("BROWSER_PROC_IPC_LIVE_FAILED", format!("{error:#}")),
            json!({"evidence_directory": evidence}),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_proc_ipc_rejects_foreign_or_replayed_observations() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../web/dawn-wasm/tests/browser-proc-ipc-live-test.py");
        assert!(
            Command::new("python3")
                .args(["-I", "-S"])
                .arg(script)
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn browser_proc_ipc_selects_only_its_own_scenario_and_items() {
        fn select(items: &[LiveItem], scenario: &str) -> DevLoopLivePath {
            select_live_path(scenario, items, || panic!("unexpected native guest graph")).path
        }
        let browser = LiveItem {
            rule: "browser-proc-ipc-kernel".into(),
            class: "kernel-abi-runtime".into(),
            path: "kernel/src/arch/wasm32.rs".into(),
        };
        let mislabeled = LiveItem {
            path: "kernel/src/arch/aarch64.rs".into(),
            ..browser.clone()
        };
        assert_eq!(
            select(&[mislabeled], "browser-proc-ipc"),
            DevLoopLivePath::Missing
        );
        let native = LiveItem {
            rule: "kernel-source".into(),
            class: "kernel-abi-runtime".into(),
            path: "kernel/src/sched.rs".into(),
        };
        assert_eq!(
            select(std::slice::from_ref(&browser), "browser-proc-ipc"),
            DevLoopLivePath::BrowserProcIpc
        );
        assert_eq!(
            select(std::slice::from_ref(&browser), "frontier-plus-domain-check"),
            DevLoopLivePath::Missing
        );
        assert_eq!(
            select(&[browser, native], "browser-proc-ipc"),
            DevLoopLivePath::Missing
        );
        assert_eq!(select(&[], "browser-proc-ipc"), DevLoopLivePath::Missing);
    }
}
