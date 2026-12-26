//! Native counterpart of the retired singleflight `assert_instruction_scanner_error`:
//! every scanner failure seen by the real `--check-instructions` query is a
//! 78 `instruction_scanner_error` record, never a clean or partial verdict.
use super::*;

use kagiroi_broker::instruction_check::SCANNER;

fn query(root: &Path) -> Output {
    binary(root, &["--check-instructions"]).output().unwrap()
}

fn record(root: &Path, output: &Output) -> Value {
    json_at(
        root,
        evidence(output)
            .last()
            .unwrap_or_else(|| panic!("{output:?}")),
    )
}

#[test]
fn every_instruction_scanner_failure_is_a_typed_scanner_error() {
    let fixture = checkout_inputs(&[]);
    let root = &fixture.root;
    let deep = root.join("docs/arbitrary/deep");
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("README.md"), "# Arbitrary fixture doc\n").unwrap();
    commit_inputs(root, "arbitrary docs");
    let clean = query(root);
    if runtime_unavailable(&clean) {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        return;
    }
    assert_eq!(clean.status.code(), Some(0), "{clean:?}");
    let scanner = root.join(SCANNER);
    let saved = fixture.scratch.join("scanner.py");
    let target_doc = fixture.scratch.join("symlinked-doc.md");
    fs::write(&target_doc, "# symlink target\n").unwrap();
    let target_dir = fixture.scratch.join("symlinked-docs-directory");
    fs::create_dir(&target_dir).unwrap();
    type Step = Box<dyn Fn()>;
    let cases: Vec<(&str, Step, Step)> = vec![
        (
            "invalid-utf8-doc",
            Box::new({
                let path = deep.join("invalid-utf8.md");
                move || fs::write(&path, b"\xff").unwrap()
            }),
            Box::new({
                let path = deep.join("invalid-utf8.md");
                move || fs::remove_file(&path).unwrap()
            }),
        ),
        (
            "symlinked-doc",
            Box::new({
                let (path, target) = (deep.join("symlinked.md"), target_doc.clone());
                move || std::os::unix::fs::symlink(&target, &path).unwrap()
            }),
            Box::new({
                let path = deep.join("symlinked.md");
                move || fs::remove_file(&path).unwrap()
            }),
        ),
        (
            "symlinked-doc-directory",
            Box::new({
                let path = root.join("docs/arbitrary/symlinked-directory");
                let target = target_dir.clone();
                move || std::os::unix::fs::symlink(&target, &path).unwrap()
            }),
            Box::new({
                let path = root.join("docs/arbitrary/symlinked-directory");
                move || fs::remove_file(&path).unwrap()
            }),
        ),
        (
            "missing-scanner",
            Box::new({
                let (scanner, saved) = (scanner.clone(), saved.clone());
                move || fs::rename(&scanner, &saved).unwrap()
            }),
            Box::new({
                let (scanner, saved) = (scanner.clone(), saved.clone());
                move || fs::rename(&saved, &scanner).unwrap()
            }),
        ),
        (
            "scanner-without-manifest",
            Box::new({
                let (scanner, saved) = (scanner.clone(), saved.clone());
                move || {
                    fs::rename(&scanner, &saved).unwrap();
                    fs::write(&scanner, "raise SystemExit(0)\n").unwrap();
                }
            }),
            Box::new({
                let (scanner, saved) = (scanner.clone(), saved.clone());
                move || fs::rename(&saved, &scanner).unwrap()
            }),
        ),
    ];
    for (case, apply, restore) in &cases {
        apply();
        let output = query(root);
        restore();
        assert_eq!(output.status.code(), Some(78), "{case}: {output:?}");
        let value = record(root, &output);
        assert_eq!(value["schema"], "kagiroi.build_singleflight.v1", "{case}");
        assert_eq!(value["status"], "awaiting_review", "{case}");
        assert_eq!(value["blocked"], true, "{case}");
        assert_eq!(value["exit_code"], 78, "{case}");
        assert_eq!(
            value["blocking_reason"], "instruction_scanner_error",
            "{case}: {value}"
        );
        assert_eq!(
            value["conflicts"][0]["kind"], "instruction_scanner_error",
            "{case}: {value}"
        );
        assert_eq!(value["acceptance_eligible"], false, "{case}");
        assert_eq!(value["release_proof"], false, "{case}");
        assert_ne!(
            value["runbook_command_governance_v2"]["complete"], true,
            "{case}: a failed scan claimed a complete governance verdict"
        );
    }
    let restored = query(root);
    assert_eq!(restored.status.code(), Some(0), "{restored:?}");
}
