//! Faults are injected only at the private publication seam. These fixtures
//! never execute a Cargo tool or manufacture an accepted owner receipt.
use super::*;
use crate::policy::testing::checkout_policy;
use std::process::Stdio;

struct Fixture {
    _directory: tempfile::TempDir,
    root: PathBuf,
    git: Git,
}
impl Fixture {
    fn new() -> Self {
        let directory = tempfile::Builder::new()
            .prefix("broker-docgen-publish.")
            .tempdir_in("/tmp")
            .unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let git = Git::new(&checkout_policy().policy, Path::new("/usr/bin/git"));
        let fixture = Self {
            _directory: directory,
            root,
            git,
        };
        fs::write(fixture.root.join(".gitignore"), "/out/\n").unwrap();
        for (index, path) in OUTPUTS.iter().enumerate() {
            let path = fixture.root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("original {index}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        }
        fixture.run_git(&["init", "-q"]);
        fixture.run_git(&["add", "-A"]);
        fixture.run_git(&["commit", "-q", "-m", "docgen publication fixture"]);
        fixture
    }
    fn run_git(&self, args: &[&str]) {
        let result = self
            .git
            .command(&self.root)
            .args(args)
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(result.success(), "git {args:?}");
    }
    fn session(&self, name: &str) -> Session {
        let flight = self
            .root
            .join(".git/kagiroi/build-broker/flights")
            .join(name);
        let owner = self
            .root
            .join("out/run/build-broker/owner-artifacts-v2")
            .join(name)
            .join("1.nonce");
        fsio::create_private_dirs(&flight).unwrap();
        fsio::create_private_dirs(&owner).unwrap();
        let unused_tool = CargoTool {
            value: json!({"trusted":false}),
            digest: String::new(),
            executable: PathBuf::new(),
        };
        let mut session = Session::new(
            &self.root,
            &flight,
            &owner,
            unused_tool,
            name,
            1,
            "nonce",
            &generation(&self.git, &self.root).unwrap(),
            "unused",
        );
        session.prepare(&self.git).unwrap();
        session
    }
}
fn stage(session: &Session, unchanged: bool) {
    for path in OUTPUTS {
        let bytes = if unchanged {
            session.pre[path].payload.clone()
        } else {
            format!("generated {path}\n").into_bytes()
        };
        fs::write(
            session.stage.join(Path::new(path).file_name().unwrap()),
            bytes,
        )
        .unwrap();
    }
}
fn no_target_temps(root: &Path) {
    assert!(
        fs::read_dir(root.join("docs/reference/traceability"))
            .unwrap()
            .all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".docgen-publish."))
    );
}

#[test]
fn publication_preserves_modes_and_records_a_pending_frontier() {
    let fixture = Fixture::new();
    let mut session = fixture.session("clean");
    stage(&session, false);
    session.publish().unwrap();
    assert_eq!(session.publication["status"], "published");
    assert_eq!(
        session.publication["changed_paths"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        session.journal.as_ref().unwrap()["phase"],
        "outputs_published_pending_broker"
    );
    assert!(session.publication_incomplete());
    for path in OUTPUTS {
        assert_eq!(
            fs::read(fixture.root.join(path)).unwrap(),
            format!("generated {path}\n").as_bytes()
        );
        assert_eq!(
            fs::metadata(fixture.root.join(path)).unwrap().mode() & 0o7777,
            0o640
        );
        let backup = session
            .journal_path
            .parent()
            .unwrap()
            .join("preimages")
            .join(Path::new(path).file_name().unwrap());
        assert_eq!(fs::read(backup).unwrap(), session.pre[path].payload);
    }
    no_target_temps(&fixture.root);
}

#[test]
fn dirty_outputs_allow_only_the_identical_generated_bytes() {
    let fixture = Fixture::new();
    fs::write(fixture.root.join(OUTPUTS[0]), "user work\n").unwrap();
    let mut unchanged = fixture.session("dirty-unchanged");
    stage(&unchanged, true);
    unchanged.publish().unwrap();
    assert_eq!(unchanged.publication["status"], "unchanged");
    assert!(!unchanged.publication_incomplete());
    let before = states(&snapshot(&fixture.root).unwrap());
    let mut changing = fixture.session("dirty-changing");
    stage(&changing, false);
    changing.publish().unwrap();
    assert_eq!(changing.publication["status"], "dirty_preimage_mismatch");
    assert_eq!(states(&snapshot(&fixture.root).unwrap()), before);
    assert!(!changing.journal_path.exists());
    no_target_temps(&fixture.root);
}

#[test]
fn invalid_stage_roster_and_changed_preimage_publish_nothing() {
    for defect in [
        "missing",
        "extra",
        "symlink",
        "directory",
        "changed-preimage",
        "changed-record",
    ] {
        let fixture = Fixture::new();
        let mut session = fixture.session(defect);
        stage(&session, false);
        let first = session.stage.join("doc-index.generated.yaml");
        match defect {
            "missing" => fs::remove_file(first).unwrap(),
            "extra" => fs::write(session.stage.join("foreign"), "foreign").unwrap(),
            "symlink" => {
                fs::remove_file(&first).unwrap();
                std::os::unix::fs::symlink(fixture.root.join(OUTPUTS[0]), first).unwrap();
            }
            "directory" => {
                fs::remove_file(&first).unwrap();
                fs::create_dir(first).unwrap();
            }
            "changed-preimage" => {
                fs::write(fixture.root.join(OUTPUTS[0]), "concurrent work\n").unwrap()
            }
            "changed-record" => fs::write(&session.pre_path, "{}\n").unwrap(),
            _ => unreachable!(),
        }
        let before = states(&snapshot(&fixture.root).unwrap());
        assert!(session.publish().is_err(), "{defect}");
        assert_eq!(
            states(&snapshot(&fixture.root).unwrap()),
            before,
            "{defect}"
        );
        assert!(!session.journal_path.exists(), "{defect}");
        no_target_temps(&fixture.root);
    }
}

#[test]
fn partial_publication_rolls_back_only_its_replaced_outputs() {
    let fixture = Fixture::new();
    let mut session = fixture.session("rollback");
    stage(&session, false);
    let before = states(&snapshot(&fixture.root).unwrap());
    assert!(
        session
            .publish_with(|index, _| if index == 1 {
                Err(invalid("injected_publish_fault"))
            } else {
                Ok(())
            })
            .is_err()
    );
    assert_eq!(states(&snapshot(&fixture.root).unwrap()), before);
    assert_eq!(session.publication["rollback_attempted"], true);
    assert_eq!(session.publication["rollback_complete"], true);
    assert_eq!(session.journal.as_ref().unwrap()["phase"], "rolled_back");
    assert!(!session.publication_incomplete());
    no_target_temps(&fixture.root);
}

#[test]
fn rollback_preserves_foreign_replacements_even_with_identical_bytes() {
    for same_bytes in [false, true] {
        let fixture = Fixture::new();
        let mut session = fixture.session("foreign");
        stage(&session, false);
        let first = *OUTPUTS.iter().min().unwrap();
        let target = fixture.root.join(first);
        let replacement = fixture.root.join("out/foreign-file");
        let foreign = if same_bytes {
            format!("generated {first}\n")
        } else {
            "foreign work\n".into()
        };
        fs::write(&replacement, &foreign).unwrap();
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o640)).unwrap();
        let identity = fsio::device_inode(&replacement).unwrap();
        assert!(
            session
                .publish_with(|index, _| {
                    if index == 1 {
                        fs::rename(&replacement, &target)?;
                        return Err(invalid("injected_after_foreign_replace"));
                    }
                    Ok(())
                })
                .is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), foreign.as_bytes());
        assert_eq!(fsio::device_inode(&target).unwrap(), identity);
        assert_eq!(session.publication["rollback_complete"], false);
        assert_eq!(
            session.journal.as_ref().unwrap()["phase"],
            "rollback_incomplete"
        );
        assert!(session.publication_incomplete());
        no_target_temps(&fixture.root);
    }
}

#[test]
fn uncertain_or_foreign_journal_never_retires_as_complete() {
    let fixture = Fixture::new();
    let mut session = fixture.session("journal-fault");
    stage(&session, false);
    fs::create_dir_all(&session.journal_path).unwrap();
    let before = states(&snapshot(&fixture.root).unwrap());
    assert!(session.publish().is_err());
    assert!(session.publication_incomplete());
    assert_eq!(states(&snapshot(&fixture.root).unwrap()), before);
    no_target_temps(&fixture.root);

    let mut session = fixture.session("journal-foreign");
    stage(&session, false);
    let journal = session.journal_path.clone();
    assert!(
        session
            .publish_with(|index, _| {
                if index == 1 {
                    fs::write(&journal, "foreign journal\n")?;
                    return Err(invalid("injected_journal_mutation"));
                }
                Ok(())
            })
            .is_err()
    );
    assert_eq!(fs::read(&journal).unwrap(), b"foreign journal\n");
    assert!(session.publication_incomplete());
    assert_eq!(states(&snapshot(&fixture.root).unwrap()), before);
    no_target_temps(&fixture.root);
}

#[test]
fn combined_preimage_and_stage_size_is_bounded_before_publication() {
    let fixture = Fixture::new();
    let mut session = fixture.session("size-limit");
    stage(&session, false);
    let first = session.stage.join("doc-index.generated.yaml");
    OpenOptions::new()
        .write(true)
        .open(first)
        .unwrap()
        .set_len(MAX_TOTAL as u64)
        .unwrap();
    let before = states(&snapshot(&fixture.root).unwrap());
    let error = session.publish().unwrap_err();
    assert_eq!(error.to_string(), "docgen_transaction_size_limit_exceeded");
    assert_eq!(states(&snapshot(&fixture.root).unwrap()), before);
    assert!(!session.journal_path.exists());
    no_target_temps(&fixture.root);
}

#[test]
fn tracking_flags_are_rejected_before_stage_or_preimage_creation() {
    for flag in ["--skip-worktree", "--assume-unchanged"] {
        let fixture = Fixture::new();
        fixture.run_git(&["update-index", flag, OUTPUTS[0]]);
        assert!(!tracked_regular(&fixture.git, &fixture.root), "{flag}");
    }
}
