use super::*;
use crate::AgentModelOriginV1;

/// A real run of the sidecar (haiku, low): one read, one edit, three
/// refusals (outside the change scope, a symlink, outside the copy), one
/// search. No account value and no host path is in it. It was recorded on a
/// claude.ai login; the credential fields (frames 2 to 4 and 6) are those the
/// pinned binary reports with an API key.
const RUN: &[u8] = include_bytes!("../claude_sidecar/fixtures/run-completed.jsonl");
/// The sidecar's real `models` answer, with the credential fields as in [`RUN`].
const MODELS: &str = include_str!("../claude_sidecar/fixtures/models.json");

fn choice(id: &str, effort: &str) -> AgentModelV1 {
    AgentModelV1 {
        id: id.into(),
        reasoning_effort: effort.into(),
        origin: AgentModelOriginV1::Picked,
    }
}

#[test]
fn a_completed_run_is_summarized_from_its_frames() {
    let events = summarize_events(RUN);
    assert_eq!(events["unparsed_lines"], 0);
    assert_eq!(events["event_types"]["tool"], 6);
    assert_eq!(events["tool_calls"], json!({"ok": 3, "refused": 3}));
    let refused: Vec<&str> = events["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["reason"].as_str())
        .collect();
    assert_eq!(
        refused,
        [
            "path_outside_change_scope",
            "path_has_symlink",
            "path_outside_the_copy"
        ]
    );
    // The credential and the exposure the binary itself reported.
    assert_eq!(events["auth"]["auth_method"], REQUIRED_AUTH_METHOD);
    assert_eq!(events["auth"]["api_key"], "own_key_file");
    assert_eq!(events["auth"]["provider_fallback"], "none");
    assert_eq!(events["exposure"]["api_key_source"], "ANTHROPIC_API_KEY");
    assert_eq!(events["exposure"]["slash_commands"], 0);
    assert!(
        events["exposure"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool.as_str().unwrap().starts_with("mcp__kagiroi__"))
    );
    assert_eq!(events["finished"]["outcome"], "completed");
    assert_eq!(failure(Some(0), &events), None);
    // The binary names the model, not the effort: never a full match.
    let record = crate::codex::model_record(&choice("claude-haiku-5-5", "low"), &events);
    assert_eq!(record["comparison"], "partly_reported");
    let other = crate::codex::model_record(&choice("claude-sonnet-5-5", "low"), &events);
    assert_eq!(other["comparison"], "mismatch");
}

#[test]
fn a_run_that_did_not_complete_names_its_reason_and_an_unknown_end_is_never_success() {
    let stream = |frames: &[Value]| -> Vec<u8> {
        frames
            .iter()
            .flat_map(|frame| {
                let mut line = serde_json::to_vec(frame).unwrap();
                line.push(b'\n');
                line
            })
            .collect()
    };
    let finished = |outcome: &str, reason: Value| json!({"v": 1, "seq": 9, "type": "finished", "outcome": outcome, "reason": reason});
    for (exit, frames, want) in [
        // The sidecar's own typed reason is carried as it is.
        (
            Some(1),
            vec![finished("failed", json!("provider_auth_failed"))],
            Some("provider_auth_failed"),
        ),
        (
            Some(1),
            vec![finished("failed", json!("provider_api_key_not_used"))],
            Some("provider_api_key_not_used"),
        ),
        (
            Some(1),
            vec![finished("failed", json!("provider_api_error_unclassified"))],
            Some("provider_api_error_unclassified"),
        ),
        (
            Some(143),
            vec![finished("stopped", json!("sidecar_signalled"))],
            Some("sidecar_signalled"),
        ),
        // No final frame, a final frame that disagrees with the exit, or a
        // reason that is not a plain identifier: the outcome is unknown.
        (Some(0), vec![], Some("provider_outcome_unknown")),
        (None, vec![], Some("provider_outcome_unknown")),
        (
            Some(1),
            vec![finished("completed", Value::Null)],
            Some("provider_outcome_unknown"),
        ),
        (
            Some(0),
            vec![finished("failed", Value::Null)],
            Some("provider_outcome_unknown"),
        ),
        (
            Some(1),
            vec![finished("failed", json!("Not logged in · run /login"))],
            Some("provider_outcome_unknown"),
        ),
        (Some(0), vec![finished("completed", Value::Null)], None),
    ] {
        let events = summarize_events(&stream(&frames));
        assert_eq!(
            failure(exit, &events).as_deref(),
            want,
            "{exit:?} {frames:?}"
        );
    }
    // Lines that are not frames of this protocol are counted, never read.
    let events = summarize_events(b"not json\n{\"type\":\"finished\",\"outcome\":\"completed\"}\n");
    assert_eq!(events["unparsed_lines"], 2);
    assert_eq!(
        failure(Some(0), &events).as_deref(),
        Some("provider_outcome_unknown")
    );
}

#[test]
fn the_catalog_lists_each_resolved_model_once_and_names_no_default_choice() {
    let answer: Value = serde_json::from_str(MODELS).unwrap();
    let catalog = parse_models(&answer).unwrap();
    let ids: Vec<&str> = catalog
        .models
        .iter()
        .map(|model| model.id.as_str())
        .collect();
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "{ids:?}");
    // Aliases are folded into the model they resolve to; a model without
    // efforts is not offered.
    assert!(
        ids.contains(&"claude-sonnet-5-5") && !ids.contains(&"sonnet") && !ids.contains(&"default")
    );
    assert!(!ids.contains(&"claude-haiku-4-5-20251001"));
    let default = catalog
        .models
        .iter()
        .find(|model| model.is_default)
        .unwrap();
    assert_eq!(default.id, "claude-fable-5-2");
    assert_eq!(default.name, "Fable 5.2");
    assert_eq!(catalog.default_choice(), None);
    assert_eq!(catalog.check(&choice("claude-sonnet-5-5", "high")), Ok(()));
    assert_eq!(
        catalog.check(&choice("sonnet", "high")),
        Err("agent_model_not_offered")
    );
    assert_eq!(
        catalog.check(&choice("claude-sonnet-5-5", "ultra")),
        Err("agent_effort_not_available_for_tasks")
    );
    assert_eq!(
        catalog.check(&choice("claude-sonnet-4-6", "xhigh")),
        Err("agent_effort_not_offered")
    );
    let reported = catalog_json(&catalog);
    assert_eq!(reported["default"], Value::Null);
    assert_eq!(
        reported["default_reason"],
        "provider_names_no_default_effort"
    );
    assert_eq!(
        reported["initial_choice"],
        json!({"id": "claude-fable-5-2", "reasoning_effort": "high", "basis": "provider_default_model_and_runtime_initial_effort"})
    );
    assert_eq!(reported["source"], "claude_agent_sdk_supported_models");
    assert_eq!(reported["auth_method"], REQUIRED_AUTH_METHOD);

    // An answer that is not available carries the sidecar's reason.
    for (answer, want) in [
        (
            json!({"schema": "kagiroi.claude_sidecar.models.v1", "available": false, "reason": "provider_api_key_not_used"}),
            "provider_api_key_not_used",
        ),
        (
            json!({"schema": "kagiroi.claude_sidecar.models.v1", "available": false, "reason": "Not logged in"}),
            "claude_model_catalog_unavailable",
        ),
        (
            json!({"schema": "something.else", "available": true}),
            "claude_model_catalog_invalid",
        ),
        (
            json!({"schema": "kagiroi.claude_sidecar.models.v1", "available": true, "models": []}),
            "claude_model_catalog_empty",
        ),
    ] {
        assert_eq!(
            parse_models(&answer).unwrap_err().to_string(),
            rejected(want).to_string()
        );
    }
}

#[test]
fn a_request_pins_a_plain_model_and_an_effort_the_sdk_takes() {
    assert!(pinned_model(Some(&choice("claude-sonnet-5-5", "high"))).is_ok());
    for (model, want) in [
        (None, "agent_model_not_pinned"),
        (
            Some(choice("claude-sonnet-5-5", "ultra")),
            "agent_model_invalid",
        ),
        (Some(choice("--model", "high")), "agent_model_invalid"),
        (
            Some(choice("claude-sonnet-5-5[1m]", "high")),
            "agent_model_invalid",
        ),
    ] {
        assert_eq!(
            pinned_model(model.as_ref()).unwrap_err().to_string(),
            rejected(want).to_string()
        );
    }
}

#[test]
fn claude_is_off_until_a_private_key_file_is_named() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let off = InstallSource::default();
    assert_eq!(off, InstallSource::Disabled);
    let want = |reason: &str| rejected(reason).to_string();
    let not_enabled = want("claude_agent_not_enabled");
    assert_eq!(off.resolve().unwrap_err().to_string(), not_enabled);
    assert_eq!(model_catalog(&off).unwrap_err().to_string(), not_enabled);
    let reported = status(&off);
    assert_eq!(reported["available"], false);
    assert_eq!(reported["reason"], not_enabled.as_str());

    const KEY: &str = "sk-made-up-for-this-test";
    let dir = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(dir.path()).unwrap();
    let file = |name: &str, content: &str, mode: u32| {
        let path = dir.join(name);
        fs::write(&path, content).unwrap();
        fs::set_permissions(&path, PermissionsExt::from_mode(mode)).unwrap();
        path
    };
    let good = file("key", KEY, 0o600);
    assert!(check_api_key_file(&good).is_ok());
    symlink(&good, dir.join("link")).unwrap();
    for path in [
        file("group", KEY, 0o640),
        file("others", KEY, 0o604),
        file("empty", "", 0o600),
        file("large", &"k".repeat(2000), 0o600),
        dir.join("link"),
        dir.join("missing"),
        dir.clone(),
        "key".into(),
    ] {
        let source = InstallSource::Pinned { api_key_file: path };
        let refusal = source.resolve().unwrap_err().to_string();
        assert_eq!(refusal, want("claude_api_key_file_invalid"), "{source:?}");
    }
}

#[test]
fn a_model_listing_that_is_stopped_at_the_limit_leaves_no_directory_behind() {
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("tmpdir");
    // Stands in for Node: it makes a home as the sidecar does, then never answers.
    let node = dir.path().join("node");
    fs::write(
        &node,
        format!(
            "#!/bin/sh\nmkdir \"$TMPDIR/claude-home-x\" && printf %s \"$TMPDIR\" > '{}'\nsleep 60\n",
            seen.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&node, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let install = Installation {
        node,
        sidecar: "/nowhere/sidecar.mjs".into(),
        claude: "/nowhere/claude".into(),
        home: dir.path().into(),
        user: "tester".into(),
        api_key_file: "/nowhere/key".into(),
        record: Value::Null,
    };
    let refusal = listed_models(&install, Duration::from_secs(3)).unwrap_err();
    assert_eq!(
        refusal.to_string(),
        rejected("claude_model_catalog_timeout").to_string()
    );
    let used = PathBuf::from(fs::read_to_string(&seen).unwrap());
    assert!(used.starts_with("/tmp"), "{used:?}");
    assert!(!used.exists(), "{used:?}");
}

#[test]
fn the_installed_sidecar_must_be_the_one_this_crate_was_built_with() {
    let home = tempfile::tempdir().unwrap();
    let home_path = fs::canonicalize(home.path()).unwrap();
    let refusal = || {
        installation_at(home_path.clone(), "tester".into(), "/nowhere/key".into())
            .unwrap_err()
            .to_string()
    };
    let want = |reason: &str| rejected(reason).to_string();
    // Nothing installed.
    assert_eq!(refusal(), want("claude_sidecar_not_installed"));
    let root = home_path.join(INSTALL_ROOT).join(sidecar_id());
    fs::create_dir_all(&root).unwrap();
    // A directory others can write is not an installation.
    fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
    assert_eq!(refusal(), want("claude_sidecar_not_installed"));
    fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    // A source that differs by one byte.
    for (name, bytes) in SOURCE_FILES {
        fs::write(root.join(name), bytes).unwrap();
    }
    let mut changed = SIDECAR.to_vec();
    changed[0] ^= 1;
    fs::write(root.join("sidecar.mjs"), &changed).unwrap();
    assert_eq!(refusal(), want("claude_sidecar_source_differs"));
    fs::write(root.join("sidecar.mjs"), SIDECAR).unwrap();
    // Dependencies that are not the pinned tree.
    assert_eq!(refusal(), want("claude_sidecar_dependencies_differ"));
    fs::create_dir(root.join("node_modules")).unwrap();
    fs::write(root.join("node_modules/extra.js"), b"export {}\n").unwrap();
    assert_eq!(refusal(), want("claude_sidecar_dependencies_differ"));
    std::os::unix::fs::symlink("/etc/hosts", root.join("node_modules/link")).unwrap();
    assert_eq!(refusal(), want("claude_sidecar_dependencies_differ"));
}

/// The sidecar's own tools and guards, against a real directory and without
/// the provider: the checks are in `claude_sidecar/sidecar_check.mjs`.
/// Without Node the test says so and checks nothing; a run that checked
/// prints what ran (see `--nocapture`).
#[test]
fn the_sidecar_tools_stay_in_the_copy_and_the_scope() {
    let pinned = pins().unwrap()["node"]["path"]
        .as_str()
        .unwrap()
        .to_string();
    let Some(node) = [
        pinned.as_str(),
        "/opt/homebrew/bin/node",
        "/usr/local/bin/node",
        "/usr/bin/node",
    ]
    .into_iter()
    .find(|path| Path::new(path).is_file()) else {
        eprintln!("SKIP sidecar: no node executable");
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let output = match Command::new(node)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/claude_sidecar/sidecar_check.mjs"
        ))
        .env_clear()
        .env("TMPDIR", scratch.path())
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            eprintln!("SKIP sidecar: {node} did not start ({error})");
            return;
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.trim_end().ends_with("sidecar checks passed: 11"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!("RAN sidecar: {node}: {}", stdout.trim());
}

/// The installer's deployment manifest and checks (#180, runbook section 8),
/// on a hermetic fixture checkout, home and server binary: the checks are in
/// `claude_sidecar/install_test.py` (nothing touches the real install root,
/// npm, the network or a credential). Without the system Python the test says
/// so and checks nothing; a run that checked prints what ran.
#[test]
fn the_installer_writes_a_manifest_only_for_a_verified_placement() {
    let python = "/usr/bin/python3";
    if !Path::new(python).is_file() {
        eprintln!("SKIP install_test: no {python}");
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let output = match Command::new(python)
        .args(["-I", "-S"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/claude_sidecar/install_test.py"
        ))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C")
        .env("TMPDIR", scratch.path())
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            eprintln!("SKIP install_test: {python} did not start ({error})");
            return;
        }
    };
    // unittest reports on stderr; the count guards against checks that
    // silently stop running.
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stderr.contains("\nRan 9 tests in ")
            && stderr.trim_end().ends_with("OK"),
        "{stderr}\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    eprintln!("RAN install_test: {python}: 9 tests OK");
}

/// The source's canonical instructions reach the agent as instructions, bound
/// to the commit and to where each applies (#180): the repository's own, the
/// ones above the change scope and the ones inside it; nothing from elsewhere.
#[test]
fn the_source_instructions_that_apply_to_the_scope_are_handed_over_as_instructions() {
    use crate::agent::{Instruction, instruction_paths, instructions};
    let names: std::collections::BTreeSet<String> = [
        "AGENTS.md",
        "README.md",
        "tools/AGENTS.md",
        "tools/improvementd/AGENTS.md",
        "tools/improvementd/src/api.rs",
        "tools/improvementd/src/deep/AGENTS.md",
        "tools/improvementdx/AGENTS.md",
        "tools/other/AGENTS.md",
        "docs/AGENTS.md",
        "docs/NOT-AGENTS.md",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let scope = ["tools/improvementd".to_string()];
    assert_eq!(
        instruction_paths(&names, &scope),
        [
            "AGENTS.md",
            "tools/AGENTS.md",
            "tools/improvementd/AGENTS.md",
            "tools/improvementd/src/deep/AGENTS.md",
        ]
    );
    // A scope that is one file: the directories above it, nothing beside it.
    assert_eq!(
        instruction_paths(&names, &["tools/improvementd/src/api.rs".to_string()]),
        [
            "AGENTS.md",
            "tools/AGENTS.md",
            "tools/improvementd/AGENTS.md"
        ]
    );
    assert_eq!(
        instruction_paths(&names, &["src".to_string()]),
        ["AGENTS.md"]
    );
    let none: std::collections::BTreeSet<String> = ["src/lib.rs".to_string()].into();
    assert!(instruction_paths(&none, &["src".to_string()]).is_empty());

    // Read from the copy, with the place each applies to and its digest.
    let copy = tempfile::tempdir().unwrap();
    for name in &names {
        let path = copy.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("rules of {name}\n")).unwrap();
    }
    let found = instructions(&names, copy.path(), &scope).unwrap();
    assert_eq!(
        found
            .iter()
            .map(|file| (file.path.as_str(), file.applies_to.as_str()))
            .collect::<Vec<_>>(),
        [
            ("AGENTS.md", ""),
            ("tools/AGENTS.md", "tools"),
            ("tools/improvementd/AGENTS.md", "tools/improvementd"),
            (
                "tools/improvementd/src/deep/AGENTS.md",
                "tools/improvementd/src/deep"
            ),
        ]
    );
    assert_eq!(found[0].sha256, crate::sha256(b"rules of AGENTS.md\n"));
    let commit = "a".repeat(40);
    let prompt = system_prompt(&commit, &found);
    assert!(prompt.starts_with(SYSTEM_PROMPT));
    assert!(prompt.contains(&format!("from the source commit {commit}")));
    assert!(prompt.contains("=== AGENTS.md (applies to: the whole repository; sha256 "));
    assert!(
        prompt
            .contains("=== tools/improvementd/AGENTS.md (applies to: tools/improvementd/; sha256 ")
    );
    assert!(prompt.contains("rules of tools/improvementd/src/deep/AGENTS.md"));
    assert!(
        !prompt.contains("rules of docs/AGENTS.md")
            && !prompt.contains("rules of tools/other/AGENTS.md")
    );
    // A source without one says so instead of leaving the question open.
    assert!(system_prompt(&commit, &[]).contains("has no AGENTS.md that applies to this change"));

    // What cannot be handed over whole stops the Task with a reason.
    fs::write(copy.path().join("AGENTS.md"), [0xffu8, 0xfe]).unwrap();
    assert_eq!(
        instructions(&names, copy.path(), &scope)
            .unwrap_err()
            .to_string(),
        rejected("agent_instructions_not_text:AGENTS.md").to_string()
    );
    fs::write(copy.path().join("AGENTS.md"), vec![b'x'; 200 * 1024]).unwrap();
    assert_eq!(
        instructions(&names, copy.path(), &scope)
            .unwrap_err()
            .to_string(),
        rejected("agent_instructions_unreadable:AGENTS.md").to_string()
    );
    fs::remove_file(copy.path().join("AGENTS.md")).unwrap();
    std::os::unix::fs::symlink("/etc/hosts", copy.path().join("AGENTS.md")).unwrap();
    assert_eq!(
        instructions(&names, copy.path(), &scope)
            .unwrap_err()
            .to_string(),
        rejected("agent_instructions_unreadable:AGENTS.md").to_string()
    );
    let many: std::collections::BTreeSet<String> =
        (0..20).map(|i| format!("src/d{i:02}/AGENTS.md")).collect();
    assert_eq!(
        instructions(&many, copy.path(), &["src".to_string()])
            .unwrap_err()
            .to_string(),
        rejected("agent_instructions_too_many").to_string()
    );
    let _: Option<Instruction> = None;
}
