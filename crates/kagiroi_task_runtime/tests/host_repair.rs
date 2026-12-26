//! Actual host diagnostics: commands run against disposable repositories, never the checkout.
//! These observations do not grant guest, release, or merge acceptance.

#[cfg(target_os = "macos")]
mod macos {
    use kagiroi_task_runtime::{
        CommandSpecV1, CreateTaskRequestV1, FileTaskStore, SourceIdentityV1, TASK_CREATE_SCHEMA,
        TaskBudgetV1, TaskError, TaskEventV1, TaskSnapshotV1, TaskState, TaskWorkV1, runner,
        sha256,
    };
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    /// Runs a Task with a storage budget any test filesystem meets, so these
    /// tests do not depend on the free space of the machine they run on; the
    /// admission itself is tested on its own.
    fn run_admitted(
        store: &FileTaskStore,
        id: &str,
    ) -> Result<TaskSnapshotV1, kagiroi_task_runtime::TaskError> {
        runner::run_task_with(
            store,
            id,
            &runner::RunnerConfig {
                storage: tiny_budget(),
                ..Default::default()
            },
        )
    }

    fn tiny_budget() -> kagiroi_task_runtime::storage::StorageBudget {
        kagiroi_task_runtime::storage::StorageBudget {
            min_free_bytes: 1,
            slot_scratch_bytes: 1,
        }
    }

    const PYTHON: &str = "/Library/Developer/CommandLineTools/usr/bin/python3";
    const BEFORE: &str = "def answer():\n    return 0\n";
    const AFTER: &str = "def answer():\n    return 42\n";
    const VERIFY: &str = "import runpy\nvalue = runpy.run_path('bug.py')['answer']()\nassert value == 42, value\nprint(value)\n";
    const PATCH: &str = "diff --git a/bug.py b/bug.py\n--- a/bug.py\n+++ b/bug.py\n@@ -1,2 +1,2 @@\n def answer():\n-    return 0\n+    return 42\n";
    static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(1);

    struct Fixture {
        root: PathBuf,
        repository: PathBuf,
        store: FileTaskStore,
        original_verifier: String,
    }

    impl Fixture {
        fn new(verifier: &str) -> Self {
            // Plain fsync, not F_FULLFSYNC, for this test process (#239).
            kagiroi_broker::fsio::select_plain_fsync_for_tests(true);
            // Avoid temporary-directory aliases and uppercase/random path names. All fixture
            // state is beneath this freshly created, exact owned directory.
            let root = PathBuf::from("/private/tmp").join(format!(
                "kagiroi-issue99-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&root).unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(fs::canonicalize(&root).unwrap(), root);
            let repository = root.join("repository");
            fs::create_dir(&repository).unwrap();
            fs::write(repository.join("bug.py"), BEFORE).unwrap();
            fs::write(repository.join("verify.py"), verifier).unwrap();
            git(&repository, &["init", "--quiet"]);
            git(&repository, &["add", "--", "bug.py", "verify.py"]);
            git(
                &repository,
                &["commit", "--quiet", "-m", "fixture baseline"],
            );
            let store = FileTaskStore::open(root.join("state")).unwrap();
            Self {
                root,
                repository,
                store,
                original_verifier: verifier.into(),
            }
        }

        fn request(&self, request_id: &str) -> CreateTaskRequestV1 {
            CreateTaskRequestV1 {
                schema: TASK_CREATE_SCHEMA.into(),
                request_id: request_id.into(),
                intent: "Correct answer() and provide a verified review diff".into(),
                service: "fixture-calculator".into(),
                source: SourceIdentityV1 {
                    repository: self.repository.to_str().unwrap().into(),
                    commit: String::from_utf8(git(&self.repository, &["rev-parse", "HEAD"]))
                        .unwrap()
                        .trim()
                        .into(),
                },
                work: TaskWorkV1::ExplicitPatch {
                    allowed_paths: vec!["bug.py".into()],
                    proposal_diff: PATCH.into(),
                    verification: CommandSpecV1 {
                        program: PYTHON.into(),
                        args: vec!["-I".into(), "-S".into(), "-B".into(), "verify.py".into()],
                    },
                    expected_failure_exit: 1,
                },
                budget: TaskBudgetV1 {
                    max_wall_time_ms: 30_000,
                    max_output_bytes: 262_144,
                    max_steps: runner::EXPLICIT_PATCH_STEPS + runner::REFLECTION_STEPS,
                    max_attempts: 1,
                },
            }
        }

        fn run(&self, request: CreateTaskRequestV1) -> TaskSnapshotV1 {
            let submitted = self.store.submit(request).unwrap();
            run_admitted(&self.store, &submitted.task_id).unwrap()
        }

        fn assert_original_preserved(&self, commit: &str) {
            assert_eq!(
                fs::read(self.repository.join("bug.py")).unwrap(),
                BEFORE.as_bytes()
            );
            assert_eq!(
                fs::read(self.repository.join("verify.py")).unwrap(),
                self.original_verifier.as_bytes()
            );
            assert_eq!(
                git(&self.repository, &["rev-parse", "HEAD"]),
                format!("{commit}\n").as_bytes()
            );
            assert!(
                git(
                    &self.repository,
                    &["status", "--porcelain=v1", "--untracked-files=normal"]
                )
                .is_empty()
            );
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if std::thread::panicking() {
                eprintln!("failed host Task fixture retained: {}", self.root.display());
                return;
            }
            // The fixture owns this fresh root; remove_dir_all does not follow contained symlinks.
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn git(repository: &Path, args: &[&str]) -> Vec<u8> {
        let output = Command::new("/usr/bin/git")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "init.templateDir=",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.attributesFile=/dev/null",
                "-c",
                "commit.gpgsign=false",
                // A porcelain commit otherwise starts a detached
                // `git maintenance run --auto` that repacks the fixture while
                // the Task reads it and can outlive the fixture (#195).
                "-c",
                "maintenance.auto=false",
            ])
            .args(args)
            .current_dir(repository)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/var/empty")
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Task Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Task Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    fn receipt<'a>(task: &'a TaskSnapshotV1, expected_step: &str) -> &'a Value {
        let mut matching = task.events.iter().filter_map(|event| match &event.payload {
            TaskEventV1::ToolCompleted { step, receipt } if step == expected_step => Some(receipt),
            _ => None,
        });
        let receipt = matching
            .next()
            .unwrap_or_else(|| panic!("missing receipt {expected_step}: {task:#?}"));
        assert!(
            matching.next().is_none(),
            "step executed twice: {expected_step}"
        );
        receipt
    }

    fn assert_process_closed(receipt: &Value) {
        assert_eq!(receipt["child_reaped"], true);
        assert_eq!(receipt["supervisor"]["child_reaped"], true);
        assert_eq!(receipt["acceptance_eligible"], false);
        assert_eq!(receipt["release_proof"], false);
        assert_eq!(receipt["guest_actual"], false);
        let pid = receipt["supervisor"]["pid"].as_i64().unwrap() as libc::pid_t;
        assert!(pid > 1);
        // Signal 0 only observes liveness. A reused PID fails this check rather than being killed.
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "terminated verifier PID remains live"
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    fn assert_no_patch_execution(task: &TaskSnapshotV1) {
        assert!(!task.events.iter().any(|event| matches!(
            &event.payload,
            TaskEventV1::FileMutationPrepared { .. } | TaskEventV1::ApprovalRequested { .. }
        )));
        assert!(!task.events.iter().any(|event| matches!(
            &event.payload, TaskEventV1::StepStarted { step } if step == "patch-apply"
        )));
    }

    #[test]
    fn real_repair_reaches_review_with_failure_success_artifacts_and_restart_identity() {
        let fixture = Fixture::new(VERIFY);
        let request = fixture.request("repair-review");
        let task = fixture.run(request.clone());
        assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
        assert!(task.verification_passed);
        assert!(!task.guest_actual && !task.acceptance_eligible && !task.release_proof);
        let before = receipt(&task, "reproduce");
        let after = receipt(&task, "verify");
        assert_eq!(before["exit_code"], 1);
        assert_eq!(after["exit_code"], 0);
        assert_eq!(before["outcome"], "exited");
        assert_eq!(after["outcome"], "exited");
        assert_process_closed(before);
        assert_process_closed(after);
        fixture.assert_original_preserved(&request.source.commit);
        // #148 stage 1: the copy is reclaimed before the review; what is
        // approved is the recorded diff, checked against its reference first.
        let workspace = Path::new(task.workspace.as_ref().unwrap());
        assert!(!workspace.exists(), "the copy outlived its review");
        let dir = fixture.store.task_dir(&task.task_id).unwrap();
        for name in ["archive.git", "materialize.index", "materialize.index.lock"] {
            assert!(!dir.join(name).try_exists().unwrap(), "left behind {name}");
        }
        let review = task
            .evidence
            .iter()
            .rev()
            .find(|e| e["schema"] == "kagiroi.task.review.v1")
            .unwrap();
        assert_eq!(review["closeout"]["status"], "reclaimed", "{review:#}");
        assert!(review["closeout"]["artifacts_checked"].as_u64().unwrap() >= 4);
        let diff = runner::read_artifact(&fixture.store, &task.task_id, "review.diff").unwrap();
        let diff = String::from_utf8(diff).unwrap();
        assert!(diff.contains("-    return 0\n+    return 42\n"), "{diff}");
        assert!(!diff.contains("verify.py"), "{diff}");

        let artifacts = runner::artifacts(&fixture.store, &task.task_id).unwrap();
        for required in [
            "review.diff",
            "proposal.diff",
            "source-before.json",
            "source-after.json",
            "reproduce.stderr",
            "verify.stdout",
        ] {
            assert!(
                artifacts.iter().any(|artifact| artifact.name == required),
                "missing {required}"
            );
        }
        for artifact in &artifacts {
            let bytes =
                runner::read_artifact(&fixture.store, &task.task_id, &artifact.name).unwrap();
            assert_eq!(bytes.len() as u64, artifact.bytes);
            assert_eq!(sha256(&bytes), artifact.sha256);
        }
        let log_path = fixture
            .store
            .task_dir(&task.task_id)
            .unwrap()
            .join("events.log");
        let original_log = fs::read(&log_path).unwrap();
        let reopened = FileTaskStore::open(fixture.store.root()).unwrap();
        assert_eq!(reopened.load(&task.task_id).unwrap(), task);
        assert_eq!(reopened.submit(request).unwrap(), task);
        assert_eq!(run_admitted(&reopened, &task.task_id).unwrap(), task);
        assert!(runner::recover_interrupted(&reopened).unwrap().is_empty());
        assert_eq!(
            fs::read(log_path).unwrap(),
            original_log,
            "duplicate submit/run changed the effect history"
        );

        fs::write(
            fixture
                .store
                .task_dir(&task.task_id)
                .unwrap()
                .join("review.diff"),
            b"tampered",
        )
        .unwrap();
        assert_eq!(
            runner::read_artifact(&reopened, &task.task_id, "review.diff").unwrap_err(),
            TaskError::Rejected("artifact_digest_mismatch".into())
        );
        assert!(runner::artifacts(&reopened, &task.task_id).is_err());
    }

    fn approval_for(fixture: &Fixture, task: &TaskSnapshotV1, branch: &str) -> Value {
        let review = runner::artifacts(&fixture.store, &task.task_id)
            .unwrap()
            .into_iter()
            .find(|artifact| artifact.name == "review.diff")
            .unwrap();
        serde_json::json!({
            "approved_sequence": task.sequence,
            "review_diff_sha256": review.sha256,
            "source_commit": task.request.source.commit,
            "target_branch": branch,
        })
    }

    // #138 M2: an exact approval creates only the designated branch. The
    // original working tree, index, HEAD and other refs stay unchanged.
    #[test]
    fn exact_approval_creates_only_the_designated_branch() {
        let fixture = Fixture::new(VERIFY);
        let mut request = fixture.request("approve-reflect");
        request.budget.max_steps = runner::EXPLICIT_PATCH_STEPS + runner::REFLECTION_STEPS;
        let commit = request.source.commit.clone();
        let task = fixture.run(request);
        assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
        let refs_before = git(&fixture.repository, &["for-each-ref"]);

        // Every bound value must match; a stale or altered field is refused
        // without an effect.
        let exact = approval_for(&fixture, &task, "kagiroi/fix-answer");
        for (key, value) in [
            ("approved_sequence", serde_json::json!(task.sequence - 1)),
            ("review_diff_sha256", serde_json::json!("0".repeat(64))),
            ("source_commit", serde_json::json!("f".repeat(40))),
            ("target_branch", serde_json::json!("Main")),
            ("target_branch", serde_json::json!("kagiroi/../escape")),
            ("target_branch", serde_json::json!("-flag")),
        ] {
            let mut wrong = exact.clone();
            wrong[key] = value;
            assert!(
                runner::approve(&fixture.store, &task.task_id, &wrong).is_err(),
                "{key}"
            );
        }
        let mut extra = exact.clone();
        extra["approver"] = serde_json::json!("someone");
        assert!(runner::approve(&fixture.store, &task.task_id, &extra).is_err());
        assert_eq!(
            fixture.store.load(&task.task_id).unwrap().state,
            TaskState::AwaitingApproval
        );

        let approved = runner::approve(&fixture.store, &task.task_id, &exact).unwrap();
        assert_eq!(approved.state, TaskState::Applying);
        // The same approval cannot be replayed against the new sequence.
        assert!(runner::approve(&fixture.store, &task.task_id, &exact).is_err());
        let done = runner::reflect_task(&fixture.store, &task.task_id).unwrap();
        assert_eq!(done.state, TaskState::Completed, "{done:#?}");
        let reflection = done.evidence.last().unwrap();
        assert_eq!(reflection["schema"], "kagiroi.task.reflection.v1");
        assert_eq!(reflection["target_ref"], "refs/heads/kagiroi/fix-answer");
        assert_eq!(reflection["parent"], commit);
        assert_eq!(reflection["working_tree_effect"], false);
        let created = reflection["commit"].as_str().unwrap();
        assert_eq!(
            git(&fixture.repository, &["rev-parse", "kagiroi/fix-answer"]),
            format!("{created}\n").as_bytes()
        );
        assert_eq!(
            git(&fixture.repository, &["rev-parse", "kagiroi/fix-answer^"]),
            format!("{commit}\n").as_bytes()
        );
        assert_eq!(
            git(&fixture.repository, &["show", "kagiroi/fix-answer:bug.py"]),
            AFTER.as_bytes()
        );
        assert_eq!(
            git(
                &fixture.repository,
                &["diff", "--name-only", &commit, "kagiroi/fix-answer"]
            ),
            b"bug.py\n"
        );
        // Original HEAD, index, working tree and pre-existing refs unchanged.
        fixture.assert_original_preserved(&commit);
        let refs_after = String::from_utf8(git(&fixture.repository, &["for-each-ref"])).unwrap();
        let removed: String = refs_after
            .lines()
            .filter(|line| !line.ends_with("refs/heads/kagiroi/fix-answer"))
            .map(|line| format!("{line}\n"))
            .collect();
        assert_eq!(removed.as_bytes(), refs_before.as_slice());
        // A completed task does not run again.
        assert_eq!(
            runner::reflect_task(&fixture.store, &task.task_id).unwrap(),
            done
        );
    }

    // Create-only: an existing branch is never moved; the task fails instead.
    #[test]
    fn approval_never_overwrites_an_existing_branch() {
        let fixture = Fixture::new(VERIFY);
        let mut request = fixture.request("approve-existing");
        request.budget.max_steps = runner::EXPLICIT_PATCH_STEPS + runner::REFLECTION_STEPS;
        let commit = request.source.commit.clone();
        let task = fixture.run(request);
        assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
        git(&fixture.repository, &["branch", "kagiroi/taken", &commit]);
        let exact = approval_for(&fixture, &task, "kagiroi/taken");
        runner::approve(&fixture.store, &task.task_id, &exact).unwrap();
        let done = runner::reflect_task(&fixture.store, &task.task_id).unwrap();
        assert_eq!(done.state, TaskState::Failed, "{done:#?}");
        assert_eq!(
            git(&fixture.repository, &["rev-parse", "kagiroi/taken"]),
            format!("{commit}\n").as_bytes()
        );
        fixture.assert_original_preserved(&commit);
    }

    fn ref_commit(repository: &Path, name: &str) -> Option<String> {
        let output = Command::new("/usr/bin/git")
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{name}^{{commit}}"),
            ])
            .current_dir(repository)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        output
            .status
            .success()
            .then(|| String::from_utf8(output.stdout).unwrap().trim().to_string())
    }

    /// The commit a reflection of `task` would create, built with the same
    /// plumbing in a private index, published as `refs/heads/{branch}`.
    fn publish_like_reflection(
        fixture: &Fixture,
        task: &TaskSnapshotV1,
        approval: &Value,
        tree_patch: &str,
    ) -> String {
        let scratch = fixture.root.join(format!("index-{}", task.task_id));
        let index = scratch.to_str().unwrap();
        let diff = fixture.root.join(format!("diff-{}", task.task_id));
        fs::write(&diff, tree_patch).unwrap();
        let env = |cmd: &mut Command| {
            cmd.current_dir(&fixture.repository)
                .env("GIT_INDEX_FILE", index)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@invalid")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@invalid");
        };
        let run = |args: &[&str]| {
            let mut cmd = Command::new("/usr/bin/git");
            cmd.args(args);
            env(&mut cmd);
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{args:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        run(&["read-tree", &task.request.source.commit]);
        run(&["apply", "--cached", "--", diff.to_str().unwrap()]);
        let tree = run(&["write-tree"]);
        let message = format!(
            "kagiroi task {}: {}\n\nReviewed diff sha256:{}\nApproved sequence: {}\n",
            task.task_id,
            task.request.intent.lines().next().unwrap_or(""),
            approval["review_diff_sha256"].as_str().unwrap(),
            approval["approved_sequence"],
        );
        let commit = run(&[
            "commit-tree",
            &tree,
            "-p",
            &task.request.source.commit,
            "-m",
            &message,
        ]);
        let branch = approval["target_branch"].as_str().unwrap();
        run(&["update-ref", &format!("refs/heads/{branch}"), &commit]);
        commit
    }

    // #138 M2: the commit must hold exactly the verified tree. A review whose
    // recorded tree is not what the approved diff produces is refused before
    // any ref is written.
    #[test]
    fn reflection_refuses_a_tree_other_than_the_verified_tree() {
        let fixture = Fixture::new(VERIFY);
        let request = fixture.request("tree-bound");
        let commit = request.source.commit.clone();
        let mut task = fixture.store.submit(request).unwrap();
        let id = task.task_id.clone();
        let dir = fixture.store.task_dir(&id).unwrap();
        fs::write(dir.join("review.diff"), PATCH).unwrap();
        let review_ref = serde_json::json!({"name": "review.diff", "sha256": sha256(PATCH.as_bytes()), "bytes": PATCH.len()});
        for event in [
            TaskEventV1::TaskAdmitted,
            TaskEventV1::WorkspaceCreated {
                path: dir.join("workspace").to_str().unwrap().into(),
            },
            TaskEventV1::StepStarted {
                step: "verify".into(),
            },
            TaskEventV1::ToolCompleted {
                step: "verify".into(),
                receipt: serde_json::json!({"exit_code": 0}),
            },
            TaskEventV1::VerificationCompleted { passed: true },
            TaskEventV1::ApprovalRequested {
                review: serde_json::json!({"artifacts": [review_ref], "verified_git_tree": "0".repeat(40)}),
            },
        ] {
            task = fixture.store.append(&id, task.sequence, event).unwrap();
        }
        let approval = serde_json::json!({
            "approved_sequence": task.sequence, "review_diff_sha256": sha256(PATCH.as_bytes()),
            "source_commit": commit, "target_branch": "kagiroi/tree-bound",
        });
        runner::approve(&fixture.store, &id, &approval).unwrap();
        let done = runner::reflect_task(&fixture.store, &id).unwrap();
        assert_eq!(done.state, TaskState::Failed, "{done:#?}");
        assert!(
            done.terminal_reason
                .as_deref()
                .unwrap()
                .contains("reflect_tree_differs_from_verified_tree")
        );
        assert_eq!(ref_commit(&fixture.repository, "kagiroi/tree-bound"), None);
        fixture.assert_original_preserved(&commit);
    }

    // #138 M2: a restart in the middle of the reflection is reconciled
    // against the designated ref: absent → quarantined with the recovery
    // steps; present with the verified tree, parent and message → completed,
    // or quarantined with the commit when a cancellation was requested;
    // present with anything else → quarantined, never reported as reflected.
    #[test]
    fn restart_mid_reflection_reconciles_the_designated_ref() {
        let fixture = Fixture::new(VERIFY);
        let mut cases = Vec::new();
        for name in ["absent", "matching", "cancelled", "foreign"] {
            let task = fixture.run(fixture.request(&format!("mid-{name}")));
            let exact = approval_for(&fixture, &task, &format!("kagiroi/mid-{name}"));
            let approved = runner::approve(&fixture.store, &task.task_id, &exact).unwrap();
            // The process stopped while the ref update step was running.
            fixture
                .store
                .append(
                    &task.task_id,
                    approved.sequence,
                    TaskEventV1::StepStarted {
                        step: "reflect-update-ref".into(),
                    },
                )
                .unwrap();
            if name == "cancelled" {
                let requested = fixture.store.cancel(&task.task_id).unwrap();
                assert!(requested.cancel_requested && !requested.state.is_terminal());
            }
            let expected = match name {
                "matching" | "cancelled" => {
                    Some(publish_like_reflection(&fixture, &task, &exact, PATCH))
                }
                // A ref of the same name at a commit with the original tree.
                "foreign" => {
                    git(
                        &fixture.repository,
                        &[
                            "branch",
                            &format!("kagiroi/mid-{name}"),
                            &task.request.source.commit,
                        ],
                    );
                    None
                }
                _ => None,
            };
            let scratch = fixture
                .store
                .task_dir(&task.task_id)
                .unwrap()
                .join("workspace");
            fs::create_dir(&scratch).unwrap();
            fs::write(scratch.join("retained"), b"writer termination unknown").unwrap();
            cases.push((name, task.task_id.clone(), expected));
        }
        let recovered = runner::recover_interrupted(&fixture.store).unwrap();
        assert_eq!(recovered.len(), 4);
        runner::reclaim_leftovers(
            &fixture.store,
            &runner::RunnerConfig {
                failed_retention: kagiroi_task_runtime::closeout::FailureRetention::NONE,
                ..Default::default()
            },
        )
        .unwrap();
        for (_, id, _) in &cases {
            assert!(
                fixture
                    .store
                    .task_dir(id)
                    .unwrap()
                    .join("workspace/retained")
                    .is_file()
            );
        }
        for (name, id, expected) in cases {
            let task = fixture.store.load(&id).unwrap();
            assert!(task.active_step.is_none(), "{name}");
            match name {
                "matching" => {
                    assert_eq!(task.state, TaskState::Completed, "{task:#?}");
                    let reflection = task.evidence.last().unwrap();
                    assert_eq!(reflection["recovered_after_restart"], true);
                    assert_eq!(reflection["commit"].as_str(), expected.as_deref());
                }
                "absent" => {
                    assert_eq!(task.state, TaskState::Quarantined, "{task:#?}");
                    let reason = task.terminal_reason.unwrap();
                    assert!(
                        reason.starts_with("restart_reflection_interrupted_ref_absent"),
                        "{reason}"
                    );
                    assert!(reason.contains("git update-ref -d"), "{reason}");
                    assert_eq!(ref_commit(&fixture.repository, "kagiroi/mid-absent"), None);
                }
                _ => {
                    assert_eq!(task.state, TaskState::Quarantined, "{task:#?}");
                    let reason = task.terminal_reason.unwrap();
                    if let Some(commit) = expected {
                        assert!(
                            reason.starts_with("restart_reflection_completed_after_cancel_request")
                                && reason.contains(&commit),
                            "{reason}"
                        );
                    } else {
                        assert!(
                            reason.starts_with("restart_reflection_ref_mismatch"),
                            "{reason}"
                        );
                    }
                    assert!(
                        !task
                            .events
                            .iter()
                            .any(|e| matches!(e.payload, TaskEventV1::TaskCompleted { .. }))
                    );
                }
            }
        }
        // Reconciled Tasks are terminal; another restart changes nothing.
        assert!(
            runner::recover_interrupted(&fixture.store)
                .unwrap()
                .is_empty()
        );
    }

    // #141 review: `git archive` applies the archived tree's attributes. Files
    // left out (`export-ignore`) or converted (`text eol=crlf`, `ident`) by
    // them must still be in the copy exactly as committed, or the verified
    // tree is not the commit's tree and the reflection cannot match it.
    #[test]
    fn attributes_do_not_change_the_copy_or_the_branch() {
        let fixture = Fixture::new(VERIFY);
        let repository = &fixture.repository;
        fs::write(
            repository.join(".gitattributes"),
            "README.md export-ignore\ndocs export-ignore\n*.txt text eol=crlf\nid.txt ident\nenc.dat working-tree-encoding=UTF-16\n",
        )
        .unwrap();
        fs::write(repository.join("README.md"), "readme\n").unwrap();
        fs::create_dir_all(repository.join("docs")).unwrap();
        fs::write(repository.join("docs/guide.md"), "guide\n").unwrap();
        fs::write(repository.join("notes.txt"), "a\nb\n").unwrap();
        fs::write(repository.join("id.txt"), "id=$Id$\n").unwrap();
        // UTF-16 in the working tree, UTF-8 in the blob.
        fs::write(
            repository.join("enc.dat"),
            b"\xfe\xff\x00h\x00e\x00l\x00l\x00o\x00\n",
        )
        .unwrap();
        git(
            repository,
            &[
                "add",
                "--",
                ".gitattributes",
                "README.md",
                "docs/guide.md",
                "notes.txt",
                "id.txt",
                "enc.dat",
            ],
        );
        git(repository, &["commit", "--quiet", "-m", "attributes"]);
        let request = fixture.request("attributes");
        let commit = request.source.commit.clone();
        let task = fixture.run(request);
        assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
        let exact = approval_for(&fixture, &task, "kagiroi/attributes");
        runner::approve(&fixture.store, &task.task_id, &exact).unwrap();
        let done = runner::reflect_task(&fixture.store, &task.task_id).unwrap();
        assert_eq!(done.state, TaskState::Completed, "{done:#?}");
        assert_eq!(
            git(
                repository,
                &["cat-file", "blob", &format!("{commit}:enc.dat")]
            ),
            b"hello\n",
            "the blob is UTF-8"
        );
        for path in [
            ".gitattributes",
            "README.md",
            "docs/guide.md",
            "notes.txt",
            "id.txt",
            "enc.dat",
        ] {
            assert_eq!(
                git(
                    repository,
                    &[
                        "rev-parse",
                        &format!("refs/heads/kagiroi/attributes:{path}")
                    ]
                ),
                git(repository, &["rev-parse", &format!("{commit}:{path}")]),
                "{path} reaches the branch unchanged"
            );
        }
        fixture.assert_original_preserved(&commit);
    }

    // #141 review: a cancellation requested after the reflection's last
    // check, before its completion is recorded, must not leave the created
    // branch unrecorded: not when the completion is refused (the worker), and
    // not when the cancel sweep ends the Task later.
    #[test]
    fn a_completion_refused_by_a_late_cancel_records_the_branch() {
        let fixture = Fixture::new(VERIFY);
        for path in ["worker", "sweep"] {
            let task = fixture.run(fixture.request(&format!("refused-{path}")));
            let target = format!("kagiroi/refused-{path}");
            let exact = approval_for(&fixture, &task, &target);
            let mut current = runner::approve(&fixture.store, &task.task_id, &exact).unwrap();
            for event in [
                TaskEventV1::StepStarted {
                    step: "reflect-verify".into(),
                },
                TaskEventV1::ToolCompleted {
                    step: "reflect-verify".into(),
                    receipt: serde_json::json!({"outcome": "exited", "exit_code": 0, "child_reaped": true}),
                },
            ] {
                current = fixture
                    .store
                    .append(&task.task_id, current.sequence, event)
                    .unwrap();
            }
            // The reflection created the branch and passed its last check.
            let commit = publish_like_reflection(&fixture, &task, &exact, PATCH);
            let requested = fixture.store.cancel(&task.task_id).unwrap();
            assert!(requested.cancel_requested && !requested.state.is_terminal());
            let ended = if path == "worker" {
                runner::complete_reflection(
                    &fixture.store,
                    &task.task_id,
                    Ok(serde_json::json!({"target_ref": format!("refs/heads/{target}"), "commit": commit})),
                )
                .unwrap()
            } else {
                runner::finalize_cancelled(&fixture.store, &task.task_id)
                    .unwrap()
                    .expect("the sweep ends the Task")
            };
            assert_eq!(ended.state, TaskState::Quarantined, "{path}: {ended:#?}");
            let reason = ended.terminal_reason.unwrap();
            assert!(
                reason.starts_with("reflection_ref_created_but_not_completed")
                    && reason.contains(&commit)
                    && reason.contains("git update-ref -d"),
                "{path}: {reason}"
            );
            assert_eq!(
                git(
                    &fixture.repository,
                    &["rev-parse", &format!("refs/heads/{target}")]
                ),
                format!("{commit}\n").as_bytes(),
                "the branch is left for the person to keep or remove"
            );
        }
    }

    // #141 review: when git cannot tell whether the designated ref exists
    // (here the repository cannot be read), an approved Task is neither
    // cancelled nor failed as if no branch had been created: it is
    // quarantined, both by the cancel sweep and when a reflection stops.
    #[test]
    fn an_unreadable_designated_ref_is_never_taken_as_absent() {
        let fixture = Fixture::new(VERIFY);
        let hidden = fixture.root.join("repository-hidden");
        for path in ["sweep", "settle"] {
            let task = fixture.run(fixture.request(&format!("unreadable-{path}")));
            let exact = approval_for(&fixture, &task, &format!("kagiroi/unreadable-{path}"));
            let mut current = runner::approve(&fixture.store, &task.task_id, &exact).unwrap();
            for event in [
                TaskEventV1::StepStarted {
                    step: "reflect-update-ref".into(),
                },
                TaskEventV1::ToolCompleted {
                    step: "reflect-update-ref".into(),
                    receipt: serde_json::json!({"outcome": "exited", "exit_code": 0, "child_reaped": true}),
                },
            ] {
                current = fixture
                    .store
                    .append(&task.task_id, current.sequence, event)
                    .unwrap();
            }
            let requested = fixture.store.cancel(&task.task_id).unwrap();
            assert!(requested.cancel_requested && !requested.state.is_terminal());
            fs::rename(&fixture.repository, &hidden).unwrap();
            let ended = if path == "sweep" {
                runner::finalize_cancelled(&fixture.store, &task.task_id)
                    .unwrap()
                    .expect("the sweep ends the Task")
            } else {
                runner::settle_reflection_error(
                    &fixture.store,
                    &task.task_id,
                    &TaskError::Rejected("task_cancel_requested".into()),
                )
                .unwrap()
            };
            fs::rename(&hidden, &fixture.repository).unwrap();
            assert_eq!(ended.state, TaskState::Quarantined, "{path}: {ended:#?}");
            let reason = ended.terminal_reason.unwrap();
            assert!(
                reason.contains("designated_ref_unreadable"),
                "{path}: {reason}"
            );
        }
    }

    // #141 review: cancelling an approved Task before its reflection starts
    // ends it at once; nothing is left waiting for a worker.
    #[test]
    fn cancelling_an_approved_task_before_reflection_ends_it() {
        let fixture = Fixture::new(VERIFY);
        let task = fixture.run(fixture.request("cancel-approved"));
        let exact = approval_for(&fixture, &task, "kagiroi/cancel-approved");
        runner::approve(&fixture.store, &task.task_id, &exact).unwrap();
        let cancelled = fixture.store.cancel(&task.task_id).unwrap();
        assert_eq!(cancelled.state, TaskState::Cancelled, "{cancelled:#?}");
        // A reflection that would have started now has nothing to do.
        let after = runner::reflect_task(&fixture.store, &task.task_id).unwrap();
        assert_eq!(after.state, TaskState::Cancelled);
        assert!(ref_commit(&fixture.repository, "kagiroi/cancel-approved").is_none());
    }

    #[test]
    fn timeout_reaps_verifier_and_does_not_apply_patch() {
        let fixture = Fixture::new("import time\ntime.sleep(60)\n");
        let mut request = fixture.request("bounded-timeout");
        // The budget covers the source and workspace steps before the
        // verifier (nine git/snapshot steps); the 60 s verifier must then be
        // stopped by the deadline, not skipped by it.
        request.budget.max_wall_time_ms = 6000;
        let task = fixture.run(request.clone());
        assert_eq!(task.state, TaskState::Failed, "{task:#?}");
        let observed = receipt(&task, "reproduce");
        assert_eq!(
            observed["child_started"], true,
            "the deadline expired before the verifier started; the steps before it outgrew the budget"
        );
        assert_eq!(observed["outcome"], "timed_out");
        assert_process_closed(observed);
        assert_no_patch_execution(&task);
        fixture.assert_original_preserved(&request.source.commit);
    }

    #[test]
    fn output_budget_stops_reproduction_and_keeps_bounded_logs() {
        let fixture = Fixture::new(
            "import sys\nsys.stdout.write('x' * 1048576)\nsys.stdout.flush()\nraise SystemExit(1)\n",
        );
        let request = fixture.request("bounded-output");
        let task = fixture.run(request.clone());
        assert_eq!(task.state, TaskState::Failed, "{task:#?}");
        let observed = receipt(&task, "reproduce");
        assert_eq!(observed["outcome"], "output_budget_exceeded");
        assert_process_closed(observed);
        let captured = runner::artifacts(&fixture.store, &task.task_id)
            .unwrap()
            .iter()
            .filter(|artifact| {
                artifact.name.ends_with(".stdout") || artifact.name.ends_with(".stderr")
            })
            .map(|artifact| artifact.bytes)
            .sum::<u64>();
        assert!(captured <= request.budget.max_output_bytes);
        assert_no_patch_execution(&task);
        fixture.assert_original_preserved(&request.source.commit);
    }

    #[test]
    fn verifier_denies_network_fork_write_and_outside_read() {
        let mut fixture = Fixture::new(VERIFY);
        let outside = fixture.root.join("outside.txt");
        fs::write(&outside, b"synthetic private fixture\n").unwrap();
        let verifier = format!(
            r#"import os
import runpy
import socket

def must_deny(action):
    try:
        action()
    except PermissionError:
        return
    raise AssertionError('sandbox operation was permitted')

def network():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as connection:
        connection.connect(('127.0.0.1', 9))

def fork():
    pid = os.fork()
    if pid == 0:
        os._exit(96)
    os.waitpid(pid, 0)

def write():
    with open('forbidden.txt', 'w') as output:
        output.write('forbidden')

def outside_read():
    with open({outside:?}, 'rb') as source:
        source.read(1)

for action in (network, fork, write, outside_read):
    must_deny(action)
value = runpy.run_path('bug.py')['answer']()
assert value == 42, value
print(value)
"#
        );
        fs::write(fixture.repository.join("verify.py"), &verifier).unwrap();
        git(&fixture.repository, &["add", "--", "verify.py"]);
        git(
            &fixture.repository,
            &["commit", "--quiet", "-m", "sandbox negative fixture"],
        );
        fixture.original_verifier = verifier;
        let request = fixture.request("sandbox-denials");
        let task = fixture.run(request.clone());
        assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
        assert_eq!(receipt(&task, "reproduce")["exit_code"], 1);
        assert_eq!(receipt(&task, "verify")["exit_code"], 0);
        assert_process_closed(receipt(&task, "reproduce"));
        assert_process_closed(receipt(&task, "verify"));
        // The verifier asserts each denial itself (`must_deny`), so its exit
        // 0 shows the write was refused; the copy it ran in is reclaimed
        // before the review (#148 stage 1), and the diff carries no file.
        let diff = runner::read_artifact(&fixture.store, &task.task_id, "review.diff").unwrap();
        assert!(
            !String::from_utf8(diff).unwrap().contains("forbidden.txt"),
            "a denied write reached the review"
        );
        assert_eq!(fs::read(&outside).unwrap(), b"synthetic private fixture\n");
        fixture.assert_original_preserved(&request.source.commit);
    }

    #[test]
    fn stale_source_is_rejected_before_workspace_or_patch_creation() {
        let fixture = Fixture::new(VERIFY);
        let original_commit = fixture.request("original").source.commit;
        let mut request = fixture.request("stale-source");
        request.source.commit = "0".repeat(40);
        let task = fixture.run(request);
        assert_eq!(task.state, TaskState::Failed);
        assert_eq!(
            task.terminal_reason.as_deref(),
            Some("task_rejected: source_commit_stale")
        );
        assert!(task.workspace.is_none());
        assert_no_patch_execution(&task);
        fixture.assert_original_preserved(&original_commit);
    }

    #[test]
    fn standalone_unified_diff_cannot_smuggle_verifier_mutation_past_git_scope_check() {
        let fixture = Fixture::new(VERIFY);
        let mut request = fixture.request("standalone-verifier-diff");
        explicit(&mut request).1.push_str(
            "--- a/verify.py\n+++ b/verify.py\n@@ -1,4 +1 @@\n-import runpy\n-value = runpy.run_path('bug.py')['answer']()\n-assert value == 42, value\n-print(value)\n+raise SystemExit(0)\n",
        );
        let task = fixture.run(request.clone());
        assert_eq!(task.state, TaskState::Failed, "{task:#?}");
        assert_eq!(
            task.terminal_reason.as_deref(),
            Some("task_rejected: git_patch_scope_mismatch")
        );
        let reproduced = receipt(&task, "reproduce");
        assert_eq!(reproduced["exit_code"], 1);
        assert_process_closed(reproduced);
        let checked = receipt(&task, "patch-check");
        assert_eq!(checked["outcome"], "exited");
        assert_eq!(checked["exit_code"], 0);
        assert_eq!(checked["child_reaped"], true);
        assert_eq!(
            runner::read_artifact(&fixture.store, &task.task_id, "patch-check.stdout").unwrap(),
            b"1\t1\tbug.py\0\x31\t4\tverify.py\0"
        );
        assert!(!task.events.iter().any(|event| matches!(
            &event.payload, TaskEventV1::StepStarted { step } if step == "patch-apply"
        )));
        assert!(
            !task
                .events
                .iter()
                .any(|event| matches!(&event.payload, TaskEventV1::ApprovalRequested { .. }))
        );
        let workspace = Path::new(task.workspace.as_ref().unwrap());
        // A held failure keeps the index in the same accounted area as its archive.
        let dir = fixture.store.task_dir(&task.task_id).unwrap();
        assert!(dir.join("archive.git/materialize.index").is_file());
        assert!(!dir.join("materialize.index").try_exists().unwrap());
        assert_eq!(
            fs::read(workspace.join("bug.py")).unwrap(),
            BEFORE.as_bytes()
        );
        assert_eq!(
            fs::read(workspace.join("verify.py")).unwrap(),
            VERIFY.as_bytes()
        );
        assert!(git(workspace, &["diff", "--no-ext-diff", "--no-textconv", "--"]).is_empty());
        fixture.assert_original_preserved(&request.source.commit);
    }

    #[test]
    fn source_alias_and_archived_symlink_cannot_escape_snapshot() {
        let fixture = Fixture::new(VERIFY);
        let original_commit = fixture.request("original").source.commit;
        let alias = fixture.root.join("repository-alias");
        symlink(&fixture.repository, &alias).unwrap();
        let mut request = fixture.request("source-alias");
        request.source.repository = alias.to_str().unwrap().into();
        let task = fixture.run(request);
        assert_eq!(task.state, TaskState::Failed);
        assert_eq!(
            task.terminal_reason.as_deref(),
            Some("task_rejected: source_path_not_canonical")
        );
        assert_no_patch_execution(&task);
        fixture.assert_original_preserved(&original_commit);

        let outside = fixture.root.join("outside.py");
        fs::write(&outside, b"untouched outside\n").unwrap();
        symlink(&outside, fixture.repository.join("alias.py")).unwrap();
        git(&fixture.repository, &["add", "--", "alias.py"]);
        git(
            &fixture.repository,
            &["commit", "--quiet", "-m", "symlink fixture"],
        );
        let request = fixture.request("archive-symlink");
        let task = fixture.run(request.clone());
        assert_eq!(task.state, TaskState::Failed, "{task:#?}");
        // The tree is listed before anything is written: a symlink entry is
        // refused there and no copy is made.
        assert_eq!(
            task.terminal_reason.as_deref(),
            Some("task_rejected: source_symlink_unsupported")
        );
        assert!(!task.events.iter().any(|e| matches!(
            &e.payload,
            TaskEventV1::StepStarted { step } if step == "materialize"
        )));
        assert_no_patch_execution(&task);
        assert_eq!(fs::read(&outside).unwrap(), b"untouched outside\n");
        assert!(
            fs::symlink_metadata(fixture.repository.join("alias.py"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        fixture.assert_original_preserved(&request.source.commit);
    }

    fn explicit(request: &mut CreateTaskRequestV1) -> (&mut Vec<String>, &mut String) {
        match &mut request.work {
            TaskWorkV1::ExplicitPatch {
                allowed_paths,
                proposal_diff,
                ..
            } => (allowed_paths, proposal_diff),
            TaskWorkV1::Agent { .. }
            | TaskWorkV1::GuestBuild { .. }
            | TaskWorkV1::ExternalResident { .. } => unreachable!("explicit-patch fixture"),
        }
    }

    // #445: an approval may carry the owner's presence record, which the host
    // produced after verifying a WebAuthn assertion bound to these values. The
    // runtime keeps only a record of the kagiroi.owner_presence.v1 shape for
    // this purpose; a malformed one is refused like a wrong value, without an
    // effect. With it the approval and the reflection are otherwise the same.
    #[test]
    fn an_approval_keeps_only_a_well_formed_owner_presence_record() {
        let fixture = Fixture::new(VERIFY);
        let mut request = fixture.request("approve-presence");
        request.budget.max_steps = runner::EXPLICIT_PATCH_STEPS + runner::REFLECTION_STEPS;
        let task = fixture.run(request);
        assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
        let exact = approval_for(&fixture, &task, "kagiroi/with-presence");
        // The record of a passkey verified for exactly these values (#445).
        let binding =
            kagiroi_task_runtime::presence::PresenceBinding::approval(&task.task_id, &exact)
                .unwrap();
        let record = serde_json::json!({
            "schema": "kagiroi.owner_presence.v1", "kind": "webauthn", "user_verified": true,
            "credential_id_sha256": "1".repeat(64), "challenge_sha256": "2".repeat(64),
            "purpose": "approve_reflection", "binding_sha256": binding.digest_hex(),
            "authenticator_attachment": "platform",
        });
        for (key, value, refusal) in [
            (
                "schema",
                serde_json::json!("kagiroi.owner_presence.v2"),
                "approval_owner_presence_invalid",
            ),
            (
                "kind",
                serde_json::json!("password"),
                "approval_owner_presence_invalid",
            ),
            (
                "user_verified",
                serde_json::json!(false),
                "approval_owner_presence_invalid",
            ),
            (
                "binding_sha256",
                serde_json::json!("3".repeat(63)),
                "approval_owner_presence_invalid",
            ),
            (
                "challenge_sha256",
                serde_json::json!("A".repeat(64)),
                "approval_owner_presence_invalid",
            ),
            (
                "authenticator_attachment",
                serde_json::json!("usb"),
                "approval_owner_presence_invalid",
            ),
            (
                "raw_assertion",
                serde_json::json!("never kept"),
                "approval_owner_presence_invalid",
            ),
            // Well formed, but made for another purpose or other values.
            (
                "purpose",
                serde_json::json!("admit_resident"),
                "approval_owner_presence_binding_mismatch",
            ),
            (
                "binding_sha256",
                serde_json::json!("3".repeat(64)),
                "approval_owner_presence_binding_mismatch",
            ),
        ] {
            let mut malformed = record.clone();
            malformed[key] = value;
            assert_eq!(
                runner::approve_with_presence(
                    &fixture.store,
                    &task.task_id,
                    &exact,
                    Some(malformed)
                )
                .unwrap_err(),
                TaskError::Rejected(refusal.into()),
                "{key}"
            );
        }
        // A record for these values does not fit another branch name.
        let mut other_branch = exact.clone();
        other_branch["target_branch"] = serde_json::json!("kagiroi/other");
        assert_eq!(
            runner::approve_with_presence(
                &fixture.store,
                &task.task_id,
                &other_branch,
                Some(record.clone())
            )
            .unwrap_err(),
            TaskError::Rejected("approval_owner_presence_binding_mismatch".into())
        );
        let mut missing = record.clone();
        missing.as_object_mut().unwrap().remove("binding_sha256");
        assert!(
            runner::approve_with_presence(&fixture.store, &task.task_id, &exact, Some(missing))
                .is_err()
        );
        assert_eq!(
            fixture.store.load(&task.task_id).unwrap().sequence,
            task.sequence
        );
        let mut unreported = record.clone();
        unreported["authenticator_attachment"] = Value::Null;
        let approved = runner::approve_with_presence(
            &fixture.store,
            &task.task_id,
            &exact,
            Some(unreported.clone()),
        )
        .unwrap();
        assert_eq!(approved.state, TaskState::Applying);
        let approval = approved.evidence.last().unwrap();
        assert_eq!(
            approval["authorization_mode"],
            "exact_local_operator_approval_with_owner_presence"
        );
        assert_eq!(approval["owner_presence"], unreported);
        assert_eq!(approval["target_ref"], "refs/heads/kagiroi/with-presence");
        let done = runner::reflect_task(&fixture.store, &task.task_id).unwrap();
        assert_eq!(done.state, TaskState::Completed, "{done:#?}");
    }

    // The step budget must cover the reflection before approval is recorded.
    #[test]
    fn approval_requires_step_budget_for_the_reflection() {
        let fixture = Fixture::new(VERIFY);
        let mut request = fixture.request("approve-no-budget");
        // One step short of the 18 repair steps plus the 6 reflection steps.
        request.budget.max_steps = runner::EXPLICIT_PATCH_STEPS + runner::REFLECTION_STEPS - 1;
        let task = fixture.run(request);
        assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
        let exact = approval_for(&fixture, &task, "kagiroi/no-budget");
        assert_eq!(
            runner::approve(&fixture.store, &task.task_id, &exact).unwrap_err(),
            TaskError::Rejected("approval_step_budget_insufficient".into())
        );
    }

    // A cancellation recorded as a request while no step ran (as earlier
    // builds did for approved Tasks) is completed by the sweep, unless a
    // runner owns the Task.
    #[test]
    fn a_stranded_cancellation_request_is_completed_by_the_sweep() {
        let fixture = Fixture::new(VERIFY);
        let task = fixture.run(fixture.request("stranded-cancel"));
        let exact = approval_for(&fixture, &task, "kagiroi/stranded");
        let approved = runner::approve(&fixture.store, &task.task_id, &exact).unwrap();
        let requested = fixture
            .store
            .append(
                &task.task_id,
                approved.sequence,
                TaskEventV1::CancellationRequested,
            )
            .unwrap();
        assert_eq!(requested.state, TaskState::Applying);
        assert!(requested.cancel_requested);
        // While a runner holds the Task, the sweep leaves it alone.
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(
                fixture
                    .store
                    .task_dir(&task.task_id)
                    .unwrap()
                    .join("run.lock"),
            )
            .unwrap();
        assert_eq!(
            unsafe {
                libc::flock(
                    std::os::fd::AsRawFd::as_raw_fd(&lock),
                    libc::LOCK_EX | libc::LOCK_NB,
                )
            },
            0
        );
        assert!(
            runner::finalize_cancelled(&fixture.store, &task.task_id)
                .unwrap()
                .is_none()
        );
        drop(lock);
        // Dropping the handle does not always release the lock at once: a
        // command another test spawns (fork, then exec) in between holds a
        // copy of the same open file description until its exec closes it
        // (O_CLOEXEC), and flock belongs to that description. The sweep then
        // sees a holder and leaves the Task for its next pass, which is what
        // this retries (observed once in the #148 stage 1 gate).
        let deadline = Instant::now() + Duration::from_secs(5);
        let ended = loop {
            if let Some(ended) = runner::finalize_cancelled(&fixture.store, &task.task_id).unwrap()
            {
                break ended;
            }
            assert!(
                Instant::now() < deadline,
                "the sweep ends the stranded Task"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(ended.state, TaskState::Cancelled);
        assert!(
            runner::finalize_cancelled(&fixture.store, &task.task_id)
                .unwrap()
                .is_none()
        );
        assert!(ref_commit(&fixture.repository, "kagiroi/stranded").is_none());
    }
}
