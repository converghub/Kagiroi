//! The Claude adapter (#180) through the same pipeline as the Codex one.

use super::*;

/// A stand-in for the Claude sidecar (#180): it reads the request file the
/// runtime wrote, changes the copy and writes the sidecar's frames. The
/// real sidecar is checked against the provider outside this test.
const CLAUDE_STAND_IN: &str = r#"#!/bin/sh
req="$2"
field() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p" "$req"; }
ws=$(field workspace); out=$(field last_message); model=$(field model)
printf '%s\n' '{"v":1,"seq":0,"type":"started","protocol":"kagiroi.claude_sidecar.v1"}'
printf '%s\n' '{"v":1,"seq":1,"type":"auth","known":true,"logged_in":true,"auth_method":"api_key","api_provider":"firstParty","api_key_source":"ANTHROPIC_API_KEY","api_key":"own_key_file","provider_fallback":"none"}'
printf '{"v":1,"seq":2,"type":"init","claude_code_version":"stand-in","model":"%s","api_key_source":"ANTHROPIC_API_KEY","tools":["mcp__kagiroi__edit_file"]}\n' "$model"
env | sed 's/=.*//' | sort | tr '\n' ' ' > "$HOME/claude-env-names.log"
case "$(cat "$req")" in
  *CLAUDE-SILENT*)
    exit 0;;
  *CLAUDE-HANG*)
    # Waits with a descendant of its own until it is stopped; the test
    # cancels the Task once both are named.
    /bin/sleep 600 &
    printf '%s\n' "$!" > "$HOME/claude-hang-child.pid"
    printf '%s\n' "$$" > "$HOME/claude-hang.pid"
    wait
    exit 0;;
  *)
    printf '\n#[test]\nfn adds_with_claude() {\n    assert_eq!(add(2, 2), 4);\n}\n' >> "$ws/src/lib.rs";;
esac
printf '%s\n' '{"v":1,"seq":3,"type":"tool","tool":"edit_file","path":"src/lib.rs","outcome":"ok"}'
printf 'changed by the stand-in\n' > "$out"
printf '%s\n' '{"v":1,"seq":4,"type":"finished","outcome":"completed","reason":null}'
"#;

/// A made-up key: only the file's path may appear in what a run leaves.
const CLAUDE_KEY: &str = "sk-made-up-for-this-world";

fn claude_config(world: &World) -> runner::RunnerConfig {
    let stand_in = world.home.join("claude-stand-in.sh");
    fs::write(&stand_in, CLAUDE_STAND_IN).unwrap();
    let api_key_file = world.home.join("claude-api-key");
    fs::write(&api_key_file, CLAUDE_KEY).unwrap();
    fs::set_permissions(&api_key_file, fs::Permissions::from_mode(0o600)).unwrap();
    runner::RunnerConfig {
        storage: tiny_budget(),
        failed_retention: keep_failures(),
        claude: kagiroi_task_runtime::claude::InstallSource::Fixed(
            kagiroi_task_runtime::claude::Installation {
                node: "/bin/sh".into(),
                sidecar: stand_in,
                claude: "/usr/bin/true".into(),
                home: world.home.clone(),
                user: "tester".into(),
                api_key_file,
                record: serde_json::json!({
                    "sidecar_id": "stand-in", "claude_code_version": "stand-in", "pins": "fixed_for_test",
                }),
            },
        ),
        ..Default::default()
    }
}

fn submit_claude(world: &World, id: &str, intent: &str) -> String {
    let mut request = request(&world.repository, &world.commit, id, intent);
    request.work = TaskWorkV1::Agent {
        adapter: AgentAdapterV1::ClaudeAgentSdk,
        profile: VerificationProfileV1::RustCargoTest,
        path_scope: vec!["src".into()],
        model: Some(AgentModelV1 {
            id: "claude-test-model".into(),
            reasoning_effort: "high".into(),
            origin: AgentModelOriginV1::Picked,
        }),
    };
    world.store.submit(request).unwrap().task_id
}

/// #179 L07, the Claude stop: a cancel that reaches the Claude adapter's
/// child while it runs goes through the same runner, supervisor and
/// ledger as the Codex one. The sidecar and its descendant are stopped,
/// the step's receipt says so, the Task ends cancelled without a review,
/// and the reservation made before the run is released once by the run
/// itself. Nothing reaches a branch.
pub(crate) fn claude_cancel_stops_the_sidecar_and_ends_its_reservation(world: &World) {
    let config = claude_config(world);
    let pid_file = world.home.join("claude-hang.pid");
    let before = branches(&world.repository);
    let task_id = submit_claude(world, "claude-cancel", "CLAUDE-HANG");
    let (task, generation) = std::thread::scope(|scope| {
        let running = scope.spawn(|| runner::run_task_with(&world.store, &task_id, &config));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
        while !pid_file.exists() {
            assert!(
                std::time::Instant::now() < deadline && !running.is_finished(),
                "the Claude stand-in never started waiting"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let generation = reserved_while_running(world, &task_id);
        world.store.cancel(&task_id).unwrap();
        (running.join().unwrap().unwrap(), generation)
    });
    assert_eq!(task.state, TaskState::Cancelled, "{task:#?}");
    assert!(
        !task
            .events
            .iter()
            .any(|e| matches!(e.payload, TaskEventV1::ApprovalRequested { .. }))
    );
    assert_gone(&pid_file, "the Claude stand-in");
    assert_gone(
        &world.home.join("claude-hang-child.pid"),
        "the Claude stand-in's descendant",
    );
    let stopped = receipt(&task, "agent");
    assert_eq!(stopped["outcome"], "cancelled", "{stopped:#}");
    assert_eq!(stopped["child_reaped"], true, "{stopped:#}");
    // The step after the agent never started.
    let steps = started(&task);
    assert!(
        !steps.iter().any(|step| step == "agent-dependencies"),
        "{steps:?}"
    );
    reservation_ended_once(world, &task_id, generation);
    // A cancelled Task has nothing to approve, and a reflection asked for
    // anyway changes nothing.
    let approval = serde_json::json!({
        "approved_sequence": task.sequence, "review_diff_sha256": "0".repeat(64),
        "source_commit": world.commit, "target_branch": "kagiroi/claude-cancel",
    });
    assert!(runner::approve(&world.store, &task_id, &approval).is_err());
    let after = runner::reflect_task(&world.store, &task_id).unwrap();
    assert_eq!(
        (after.state, after.sequence),
        (TaskState::Cancelled, task.sequence)
    );
    assert_eq!(branches(&world.repository), before);
    assert_source_untouched(&world.repository, &world.commit);
}

/// The Claude adapter goes through the same pipeline as the Codex one
/// (#180). What differs is inside the agent step: the request is a private
/// file, the environment is the fixed one, and a run that ended without a
/// final frame is an unknown outcome, never a success.
pub(crate) fn claude_adapter_runs_the_same_pipeline_and_names_its_failures(world: &World) {
    let config = claude_config(world);
    let run = |id: &str, intent: &str| {
        let task_id = submit_claude(world, id, intent);
        runner::run_task_with(&world.store, &task_id, &config).unwrap()
    };
    let task = run("claude-ok", "Add a test for add.");
    assert_eq!(task.state, TaskState::AwaitingApproval, "{task:#?}");
    let reviewed = review(&task).clone();
    let agent = &reviewed["agent"];
    assert_eq!(agent["adapter"], "claude_agent_sdk", "{agent:#}");
    // The program names the model it ran and never the effort.
    assert_eq!(agent["model"]["reported"]["model"], "claude-test-model");
    assert_eq!(agent["model"]["comparison"], "partly_reported");
    assert_eq!(
        agent["events"]["exposure"]["api_key_source"],
        "ANTHROPIC_API_KEY"
    );
    assert_eq!(agent["events"]["finished"]["outcome"], "completed");
    assert_eq!(reviewed["changed_paths"], serde_json::json!(["src/lib.rs"]));
    assert_eq!(reviewed["verification_passed"], true);

    // What was started: the fixed program with the request file's path and
    // nothing of the request itself.
    let dir = world.store.task_dir(&task.task_id).unwrap();
    let request_file = dir.join("agent-request.json");
    assert_eq!(
        argv(&task),
        [
            "/bin/sh",
            world.home.join("claude-stand-in.sh").to_str().unwrap(),
            "run",
            request_file.to_str().unwrap(),
        ]
    );
    // The whole environment is six names; the shell and the system add the
    // rest themselves.
    let seen = fs::read_to_string(world.home.join("claude-env-names.log")).unwrap();
    let given = ["HOME", "LANG", "LOGNAME", "PATH", "TMPDIR", "USER"];
    let added = ["PWD", "OLDPWD", "SHLVL", "_", "__CF_USER_TEXT_ENCODING"];
    for name in given {
        assert!(seen.split_whitespace().any(|x| x == name), "{name}: {seen}");
    }
    for name in seen.split_whitespace() {
        assert!(
            given.contains(&name) || added.contains(&name),
            "unexpected variable {name}"
        );
    }
    // The request file is private and carries the pinned model, the effort
    // and the scope.
    let metadata = fs::metadata(&request_file).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    let sent: Value = serde_json::from_slice(&fs::read(&request_file).unwrap()).unwrap();
    assert_eq!(sent["model"], "claude-test-model");
    assert_eq!(sent["effort"], "high");
    assert_eq!(sent["path_scope"], serde_json::json!(["src"]));
    // It names the key file; the key itself is in nothing the Task keeps.
    let key_file = world.home.join("claude-api-key");
    assert_eq!(sent["api_key_file"], key_file.to_str().unwrap());
    let mut kept = vec![dir.clone()];
    while let Some(at) = kept.pop() {
        for entry in fs::read_dir(&at).unwrap().map(Result::unwrap) {
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                kept.push(entry.path());
            } else if kind.is_file() {
                let bytes = fs::read(entry.path()).unwrap();
                let key = CLAUDE_KEY.as_bytes();
                assert!(
                    !bytes.windows(key.len()).any(|window| window == key),
                    "{:?}",
                    entry.path()
                );
            }
        }
    }

    let silent = run("claude-silent", "CLAUDE-SILENT");
    failed_with(&silent, "agent_failed:provider_outcome_unknown");
    assert_source_untouched(&world.repository, &world.commit);
}
