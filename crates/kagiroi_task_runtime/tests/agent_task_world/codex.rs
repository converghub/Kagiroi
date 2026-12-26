//! The generic Rust/Cargo profile with the Codex stand-in: the whole
//! pipeline, the bad inputs that stop it early, the shared dependency area and
//! the copies.

use super::*;

pub(crate) fn pipeline_reaches_a_branch_with_an_external_dependency(world: &World) {
    let task = run(world, "agent-ok", "Add a double function with a test.");
    assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
    assert_order(
        &started(&task),
        &[
            "workspace-tree",
            "dependencies",
            "dependencies-check",
            "agent",
            "agent-dependencies",
            "verify-dependencies",
            "verify",
        ],
    );
    let prepared = receipt(&task, "dependencies");
    assert_eq!(prepared["outcome"], "prepared", "{prepared:#}");
    assert_eq!(prepared["network"], "not_used");
    assert_eq!(receipt(&task, "dependencies-check")["exit_code"], 0);
    assert_eq!(receipt(&task, "agent-dependencies")["outcome"], "matched");
    assert_eq!(receipt(&task, "verify-dependencies")["outcome"], "matched");
    let reviewed = review(&task).clone();
    assert_eq!(reviewed["changed_paths"], serde_json::json!(["src/lib.rs"]));
    assert_eq!(reviewed["verification"]["exit_code"], 0);
    assert_eq!(
        reviewed["dependencies"]["vendor_sha256"],
        prepared["vendor_sha256"]
    );
    // The pinned model and effort reach the CLI explicitly; the stand-in,
    // like the CLI, names neither, and the review says so.
    let argv = argv(&task);
    let flag = argv.iter().position(|arg| arg == "-m").expect("model flag");
    assert_eq!(argv[flag + 1], "gpt-test-model", "{argv:?}");
    assert!(
        argv.iter()
            .any(|arg| arg == "model_reasoning_effort=\"high\""),
        "{argv:?}"
    );
    assert_eq!(
        reviewed["agent"]["model"]["comparison"],
        "not_reported_by_cli"
    );
    // The scratch was reclaimed before the review, after every artifact was
    // checked; approval and reflection below run without it.
    let closeout = &reviewed["storage"]["closeout"];
    assert_eq!(closeout["status"], "reclaimed", "{closeout:#}");
    let task_dir = world.state.join(&task.task_id);
    assert!(kagiroi_task_runtime::closeout::present(&task_dir).is_empty());
    // Both test functions ran: the dependency resolved, its build script
    // ran, and every credential, cache and original access was refused.
    let stdout = runner::read_artifact(&world.store, &task.task_id, "verify.stdout").unwrap();
    let stdout = String::from_utf8_lossy(&stdout);
    assert!(
        stdout.contains("test credentials_cache_and_original_are_out_of_reach ... ok"),
        "{stdout}"
    );
    assert!(stdout.contains("test doubles ... ok"), "{stdout}");
    assert_source_untouched(&world.repository, &world.commit);

    // Exact approval, then a branch whose tree is exactly the verified tree.
    approve_and_reflect(world, &task, &world.commit, "kagiroi/agent-ok");
    let branch = "refs/heads/kagiroi/agent-ok";
    assert_eq!(
        git(
            &world.repository,
            &["rev-parse", &format!("{branch}^{{tree}}")]
        ),
        reviewed["verified_git_tree"].as_str().unwrap()
    );
    assert!(
        git(&world.repository, &["ls-tree", branch, "--", "run.sh"]).starts_with("100755 blob "),
        "the executable bit survives the copies"
    );
    // The reviewed change carries no dependency data or configuration.
    assert_eq!(
        git(&world.repository, &["ls-tree", "-r", "--name-only", branch]),
        ".gitignore\nCargo.lock\nCargo.toml\nrun.sh\nsrc/lib.rs"
    );
    assert_source_untouched(&world.repository, &world.commit);
}

pub(crate) fn bad_changes_stop_early(world: &World) {
    // A change outside the scope stops before anything is verified.
    let outside = run(world, "agent-outside", "OUTSIDE: write build.rs");
    failed_with(&outside, "agent_change_outside_scope");
    assert!(!started(&outside).iter().any(|s| s == "verify"));

    // Git config, attributes and filters planted in the copy never run:
    // the copy's repository lives outside the copy.
    let planted = run(world, "agent-plant", "PLANT a filter in the copy");
    assert!(
        !world.home.join("filter-ran").exists(),
        "a filter planted by the agent ran outside its sandbox"
    );
    assert_eq!(planted.state, TaskState::AwaitingApproval, "{planted:#?}");
    assert_eq!(
        review(&planted)["changed_paths"],
        serde_json::json!(["src/.gitattributes", "src/lib.rs"])
    );
    assert_source_untouched(&world.repository, &world.commit);
}

pub(crate) fn tampered_dependency_areas_are_not_inherited(world: &World) {
    let pristine_lib = "pub const BUILD_CHECKED: &str = env!(\"FIXDEP_BUILD_CHECKED\");\npub fn triple(v: i32) -> i32 {\n    v * 3\n}\n";
    // The shared area (#195), changed during the agent: the change is
    // caught right after the agent and nothing it saw is carried on.
    let agent = run(world, "tamper-agent", "TAMPER-AGENT dependency area");
    failed_with(&agent, "agent_dependency_area_modified");
    let steps = started(&agent);
    assert!(
        !steps.iter().any(|s| s == "change-stage" || s == "verify"),
        "{steps:?}"
    );
    let area = PathBuf::from(
        receipt(&agent, "dependencies")["area"]["path"]
            .as_str()
            .unwrap(),
    );
    assert!(area.starts_with(&world.home), "{area:?}");
    let lib = area.join("vendor/fixdep-0.1.0/src/lib.rs");
    assert_ne!(fs::read_to_string(&lib).unwrap(), pristine_lib);
    // A later Task of the same package set refuses the changed area
    // before its agent; it neither repairs nor replaces it.
    let later = run(world, "after-tamper", "PLAIN after the area changed");
    failed_with(&later, "dependency_area_invalid");
    assert!(!started(&later).iter().any(|s| s == "agent"));
    assert_ne!(fs::read_to_string(&lib).unwrap(), pristine_lib);
    // Removing it (what an operator does) lets the next Task build it
    // again.
    writable(&area);
    fs::remove_dir_all(&area).unwrap();

    // The verification's configuration changed behind the runtime's
    // back: the verification does not start.
    let task = run(world, "tamper-config", "TAMPER-CONFIG cargo configuration");
    failed_with(&task, "verify_dependency_config_modified");
    assert_eq!(receipt(&task, "dependencies")["area"]["built"], true);
    assert_eq!(receipt(&task, "verify-dependencies")["outcome"], "stopped");
    assert!(!started(&task).iter().any(|s| s == "verify"));
    assert_eq!(fs::read_to_string(&lib).unwrap(), pristine_lib);
    assert_source_untouched(&world.repository, &world.commit);
}

/// #141 review: a test that only marks a file executable in the verified
/// copy changes nothing git would see as content, but git records the
/// mode; the Task must not reach review with a tree the verification
/// changed.
pub(crate) fn mode_changes_during_verification_are_caught(world: &World) {
    let task = run(world, "verify-chmod", "CHMOD the manifest during the tests");
    failed_with(&task, "verification_failed");
    assert_eq!(
        receipt(&task, "verify")["exit_code"],
        0,
        "cargo test itself passed; the change of mode is what stops the Task"
    );
    assert!(
        !task
            .evidence
            .iter()
            .any(|e| e["schema"] == "kagiroi.task.review.v1")
    );
    assert_source_untouched(&world.repository, &world.commit);
}
