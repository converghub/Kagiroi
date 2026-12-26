//! Real in-process native flights whose owner TerminalV2 publication is
//! made to fail at one traced stage (`publication_failure::test_hook`, test
//! thread only). The failure receipt keeps its existing status, reason and
//! exit code and adds the diagnostic `execution.publication_failure_v1`.
//! Host diagnostics only: no acceptance or release proof.
use super::prejoin_lifecycle_tests as fixture;
use super::*;
use crate::publication_failure::test_hook;
use crate::{policy::testing::checkout_policy, runtime};

fn execute(root: &Path, marker: &Path) -> i32 {
    let loaded = checkout_policy();
    let governance = runtime::os_owned_runtime(
        &loaded.policy.preexec.os_owned_runtime,
        &runtime::host_identity().system,
    )
    .unwrap();
    let git = Git::new(&loaded.policy, &governance.git);
    let home = crate::cargo_tool::account_home().unwrap();
    let interrupt = AtomicI32::new(0);
    let outcome = run(Request {
        loaded: &loaded,
        git: git.clone(),
        python: governance.python.clone(),
        repo_root: root.into(),
        scope: b"publication-failure-diagnostic".to_vec(),
        class: "authority-free-local-diagnostic".into(),
        command: vec![
            b"/usr/bin/touch".to_vec(),
            marker.as_os_str().as_bytes().to_vec(),
        ],
        passthrough: vec![],
        targets: Targets::default(),
        timeout_secs: Some(30),
        broker_wait_secs: 20,
        capture_stdout: false,
        env: vec![
            (b"PATH".to_vec(), b"/usr/bin:/bin:/usr/sbin:/sbin".to_vec()),
            (b"HOME".to_vec(), home.as_os_str().as_bytes().to_vec()),
            (b"LC_ALL".to_vec(), b"C".to_vec()),
        ],
        native_platform: runtime::host_identity().system,
        source_before: sourcegen::source_generation(&git, root).unwrap(),
        request_started_mono_ms: hostproc::monotonic_ms(),
        interrupt: &interrupt,
    });
    let Outcome::Finished { exit_code, .. } = outcome else {
        panic!("not finished");
    };
    exit_code
}

/// `(path, bytes, value)` of every receipt-directory record.
fn records(root: &Path) -> Vec<(PathBuf, Vec<u8>, Value)> {
    let receipts = fixture::roots(root).receipts;
    let mut out: Vec<_> = fs::read_dir(&receipts)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .map(|path| {
            let bytes = fs::read(&path).unwrap();
            let value = serde_json::from_slice(&bytes).unwrap();
            (path, bytes, value)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn a_failed_owner_terminal_publication_records_its_stage_without_changing_the_verdict() {
    let base = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    fsio::create_private_dirs(&base.join("store")).unwrap();

    // The success flight: no record in any receipt or owner artifact.
    let root = fixture::checkout(&base, "success");
    assert_eq!(execute(&root, &base.join("success.marker")), 0);
    fn scan(dir: &Path, files: &mut usize) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, files);
            } else {
                *files += 1;
                let bytes = fs::read(&path).unwrap();
                assert!(
                    !bytes
                        .windows(b"publication_failure_v1".len())
                        .any(|window| window == b"publication_failure_v1"),
                    "{}",
                    path.display()
                );
            }
        }
    }
    let mut files = 0;
    scan(&fixture::roots(&root).evidence_dir, &mut files);
    assert!(files >= 4, "result, publication, diagnostic and terminal");

    for stage in [
        Stage::FenceActiveOwner,
        Stage::FenceGuestPublication,
        Stage::FenceCheckNamespace,
        Stage::ReservedBinding,
        Stage::ReservedSync,
        Stage::ReservedLink,
        Stage::FixedRename,
        Stage::FixedRenameSync,
        Stage::FixedFinalCompare,
    ] {
        let root = fixture::checkout(&base, stage.name());
        let guard = test_hook::set("terminal", stage);
        let exit = execute(&root, &base.join(format!("{}.marker", stage.name())));
        assert!(
            !test_hook::armed(),
            "{}: the fault never fired",
            stage.name()
        );
        drop(guard);
        assert_eq!(exit, 73, "{}", stage.name());
        let records = records(&root);
        let (receipt_path, receipt_bytes, receipt) = records
            .iter()
            .find(|(_, _, value)| value["contract"] == "BuildFlightBrokerV1")
            .unwrap();
        assert_eq!(
            receipt["blocking_reason"],
            "broker_terminal_publication_failed"
        );
        assert_eq!(receipt["execution"]["exit_code"], 73);
        assert_eq!(receipt["acceptance_eligible"], false);
        let failure = &receipt["execution"]["publication_failure_v1"];
        assert_eq!(
            *failure,
            json!({"role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,
                "step":"terminal_publish","stage":stage.name(),"io_kind":"Other","raw_os_error":null,
                "reason":format!("injected_publication_fault:{}", stage.name()),"reason_truncated":false}),
            "{}",
            stage.name()
        );
        // Only `execution` gained the diagnostic: removing it leaves the
        // receipt as it was rendered before this field existed.
        let text = String::from_utf8(receipt_bytes.clone()).unwrap();
        let mut stripped = receipt.clone();
        stripped["execution"]
            .as_object_mut()
            .unwrap()
            .remove("publication_failure_v1");
        assert_eq!(
            serde_json::from_str::<Value>(&text.replace(
                &format!(
                    ",\"publication_failure_v1\":{}",
                    crate::fsio::canonical_json(failure)
                ),
                ""
            ))
            .unwrap(),
            stripped
        );
        // The request TerminalV2 binds that receipt by digest, verdict unchanged.
        let terminal = &records
            .iter()
            .find(|(_, _, value)| value["contract"] == "BuildFlightBrokerTerminalV2")
            .unwrap()
            .2;
        assert_eq!(
            terminal["verdict"]["blocking_reason"],
            "broker_terminal_publication_failed"
        );
        assert_eq!(terminal["verdict"]["exit_code"], 73);
        assert_eq!(
            terminal["diagnostics"][0]["path"],
            receipt_path.to_string_lossy().as_ref()
        );
        assert_eq!(
            terminal["diagnostics"][0]["digest"],
            fsio::sha256_label(receipt_bytes)
        );
        assert!(terminal.get("publication_failure_v1").is_none());
    }
}
