// Real Cargo-built DevelopmentCycle fixture. All modes are explicit tracked inputs.
// Plan templates are derived from the existing PY_DEV_PLAN_FIXTURE producer,
// and are bound to the current episode at runtime; no broker test switches.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < '\u{20}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
fn hash(path: &Path) -> String {
    let mut command = if cfg!(target_os = "macos") {
        let mut c = Command::new("/usr/bin/shasum");
        c.args(["-a", "256"]);
        c
    } else {
        Command::new("/usr/bin/sha256sum")
    };
    let output = command.arg(path).output().unwrap();
    assert!(output.status.success(), "digest producer: {output:?}");
    let digest = String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    assert!(digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()));
    digest
}
fn write(root: &Path, name: &str, value: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("{value}\n")).unwrap();
}
fn source_generation() -> String {
    // The existing classless read-only query supplies the producer's claimed
    // source id. The broker independently verifies the actual Git transition.
    let output = Command::new("out/broker/bin/kagiroi-broker")
        .arg("--print-source-generation")
        .output()
        .unwrap();
    assert!(output.status.success(), "source query: {output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let digest = text
        .split("\"internal_key\":\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    format!("sha256:{digest}")
}
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    // Both real CLI routes dispatch to run_development_cycle.
    let args = if args.first().map(String::as_str) == Some("autogenesis") {
        &args[1..]
    } else {
        &args[..]
    };
    assert_eq!(args.first().map(String::as_str), Some("dev"));
    let root = args
        .windows(2)
        .find(|p| p[0] == "--artifact-dir")
        .map(|p| PathBuf::from(&p[1]))
        .unwrap_or_else(|| "out/reactor/development-cycle-v1".into());
    fs::create_dir_all(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let mode = fs::read_to_string("devcycle-mode.txt").unwrap();
    let mode = mode.trim();
    let count_path = Path::new("out/devcycle-executions.txt");
    let count = fs::read_to_string(count_path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
        + 1;
    fs::write(count_path, format!("{count}\n")).unwrap();
    if mode == "missing-cycle" {
        std::process::exit(0);
    }
    if mode == "survivor" {
        use std::os::unix::process::CommandExt;
        // A session member outside the leader's process group: the broker's
        // session drain kills it after the wrapped command has exited.
        Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
    }
    if mode == "slow" || mode == "unowned-slow" {
        write(&root, "fixture-ready.json", "{}");
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
    if mode == "stale-child" {
        use std::io::Write;
        let ready = format!(
            "{{\"schema\":\"kagiroi.conformance.stale_child.v1\",\"pid\":{}}}",
            std::process::id()
        );
        let mut executions = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join("fixture-executions.jsonl"))
            .unwrap();
        writeln!(executions, "{ready}").unwrap();
        executions.sync_all().unwrap();
        write(&root, "fixture-ready.json", &ready);
        // A safety bound, not the expected cleanup mechanism. The conformance
        // observer requires the child to be gone before this natural exit.
        std::thread::sleep(std::time::Duration::from_secs(30));
    }
    let pre = std::env::var("KAGIROI_BUILD_BROKER_SOURCE_GENERATION").unwrap();
    let mut generation = pre.clone();
    if matches!(mode, "generated" | "dirty-generated") {
        let names = [
            "doc-index.generated.yaml",
            "traceability-matrix.md",
            "interface-governance-matrix.md",
            "release-0.3.0-acceptance-matrix.md",
            "release-0.4.0-acceptance-matrix.md",
        ];
        for name in names {
            fs::write(
                Path::new("docs/reference/traceability").join(name),
                format!("generated fixture {name}\n"),
            )
            .unwrap();
        }
        generation = source_generation();
        let outputs = names
            .iter()
            .map(|name| {
                let path = Path::new("docs/reference/traceability").join(name);
                format!(
                    "{{\"path\":{},\"exists\":true,\"digest\":\"sha256:{}\"}}",
                    quote(path.to_str().unwrap()),
                    hash(&path)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        write(
            &root,
            "generation-preparation.json",
            &format!(
                "{{\"schema\":\"kagiroi.autogenesis.generation_preparation.v1\",\"acceptance_eligible\":true,\"release_proof\":false,\"authorized_generation_transition\":true,\"generated_paths_were_clean_before_write\":true,\"pre_source_generation\":{},\"post_source_generation\":{},\"source_generation\":{},\"outputs\":[{outputs}]}}",
                quote(&pre),
                quote(&generation),
                quote(&generation)
            ),
        );
    }
    if mode == "unrelated-source" {
        fs::write("seed.txt", b"unrelated mutation\n").unwrap();
    }
    let action = std::env::var("KAGIROI_BUILD_BROKER_ACTION_ID").unwrap();
    let owner = std::env::var("KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST").unwrap();
    let owner = if mode == "unowned" || mode == "unowned-slow" {
        format!("sha256:{}", "0".repeat(64))
    } else {
        owner
    };
    let semantic = std::env::var("KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST").unwrap();
    // The optional recovery-test shapes are written before the terminal
    // time, so their writes never count toward `terminal_to_process_exit`.
    // Optional snapshot payload for recovery size tests: "<files> <bytes>"
    // (at most 4 files of at most 256 MiB). Absent for every corpus mode.
    if let Ok(shape) = fs::read_to_string("devcycle-payload.txt") {
        let shape: Vec<u64> = shape
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        assert!(shape.len() == 2 && shape[0] <= 4 && shape[1] <= 256 << 20);
        fs::create_dir_all(root.join("preflight")).unwrap();
        for index in 0..shape[0] {
            fs::write(
                root.join(format!("preflight/recovery-payload-{index}.bin")),
                vec![0x30 + index as u8; shape[1] as usize],
            )
            .unwrap();
        }
    }
    // Optional snapshot node shape for recovery node-count tests:
    // "<directories> <files>" adds preflight/nodes/ with that many
    // directories and 1-byte files spread over them. Absent for every corpus
    // mode.
    if let Ok(shape) = fs::read_to_string("devcycle-nodes.txt") {
        let shape: Vec<usize> = shape
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        assert!(shape.len() == 2 && shape[0] >= 1 && shape[0] + shape[1] <= 1 << 15);
        for directory in 0..shape[0] {
            fs::create_dir_all(root.join(format!("preflight/nodes/d{directory:05}"))).unwrap();
        }
        for index in 0..shape[1] {
            fs::write(
                root.join(format!(
                    "preflight/nodes/d{:05}/n{index:05}.bin",
                    index % shape[0]
                )),
                [0x31],
            )
            .unwrap();
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let id = format!("fixture-{}-{now}-{count}", std::process::id());
    let terminal_time = if mode == "slow-exit" { now - 6000 } else { now };
    let bind = |template: &str| {
        template
            .replace("@@SOURCE@@", &generation)
            .replace("@@ACTION@@", &action)
            .replace("@@OWNER@@", &owner)
            .replace("@@SEMANTIC@@", &semantic)
            .replace("@@ARTIFACT@@", root.to_str().unwrap())
            .replace("@@CYCLE@@", &id)
            .replace("\"@@TIME@@\"", &terminal_time.to_string())
    };
    if args.iter().any(|s| s == "--plan-only") {
        let plans = if mode == "plan-live" {
            PLAN_LIVE
        } else {
            PLAN_HOST
        };
        let mut phases = Vec::new();
        for (phase, name, status, template) in plans {
            write(&root, name, &bind(template));
            let path = root.join(name);
            phases.push(format!("{{\"phase\":{},\"status\":{},\"release_proof\":false,\"acceptance_eligible\":{},\"source_generation\":{},\"source_generation_matches\":true,\"artifact\":{{\"path\":{},\"exists\":true,\"digest\":\"sha256:{}\"}}}}",quote(phase),quote(status),matches!(*status,"passed"|"not_required"),quote(&generation),quote(path.to_str().unwrap()),hash(&path)));
        }
        let cycle = bind(PLAN_CYCLE).replace("\"@@PHASES@@\"", &format!("[{}]", phases.join(",")));
        write(&root, "development-cycle.json", &cycle);
        write(&root, "development-cycle-slo.json", &bind(PLAN_SLO));
        if mode == "plan-invalid" {
            write(&root, "impact/autogenesis-impact-report.json", "{}");
        }
    } else {
        let blocked = mode == "typed-block";
        let reason = if blocked {
            "IMPACT_NOT_ACCEPTED"
        } else {
            "not_applicable"
        };
        write(
            &root,
            "development-cycle.json",
            &format!(
                "{{\"schema\":\"kagiroi.autogenesis.development_cycle.v1\",\"cycle_id\":{},\"source_generation\":{},\"broker_context\":{{\"action_id\":{},\"owner_episode_digest\":{},\"semantic_env_digest\":{},\"source_generation\":{}}},\"plan_only\":false,\"release_proof\":false,\"acceptance_eligible\":{},\"status\":\"{}\",\"verdict\":\"{}\",\"blocked\":{blocked},\"blocking_reason\":{},\"structured_terminal_event\":{{\"event\":\"DevelopmentCycleTerminal\",\"emitted_at_unix_ms\":{terminal_time}}}}}",
                quote(&id),
                quote(&generation),
                quote(&action),
                quote(&owner),
                quote(&semantic),
                quote(&pre),
                !blocked,
                if blocked { "blocked" } else { "done" },
                if blocked { "blocked" } else { "pass" },
                quote(reason)
            ),
        );
        write(
            &root,
            "development-cycle-slo.json",
            &format!(
                "{{\"schema\":\"kagiroi.autogenesis.development_cycle_slo.v1\",\"cycle_id\":{},\"source_generation\":{},\"release_proof\":false,\"local_cycle_acceptance_eligible\":true,\"terminal_to_process_exit\":{{\"applicable\":true}}}}",
                quote(&id),
                quote(&generation)
            ),
        );
        write(
            &root,
            "review-decision.json",
            &format!(
                "{{\"schema\":\"kagiroi.autogenesis.development_cycle_review_decision.v1\",\"cycle_id\":{},\"source_generation\":{},\"release_proof\":false}}",
                quote(&id),
                quote(&generation)
            ),
        );
        write(&root, "artifact-lifecycle-closeout.json", "{}");
        write(
            &root,
            &format!("history/{id}.json"),
            &format!(
                "{{\"schema\":\"kagiroi.autogenesis.development_cycle_sample.v5\",\"cycle_id\":{},\"source_generation\":{},\"duration_ms\":1,\"impacted_feedback_applicable\":false,\"impacted_feedback_ms\":null,\"impacted_feedback_clock\":\"broker_request_to_first_impacted_semantic_verification_terminal_monotonic\",\"impacted_feedback_gate_id\":null,\"impacted_feedback_route_digest\":null,\"first_host_test_feedback_ms\":null,\"service_local_success_count\":0,\"service_local_no_build_count\":0,\"runtime_no_rebuild_applicable\":false,\"runtime_no_rebuild_observed\":false,\"orphan_zero_within_60s\":true,\"terminal_to_process_exit_ms\":null,\"terminal_observation_owner\":\"BuildFlightBrokerV1\",\"release_proof\":false,\"acceptance_eligible\":false,\"binding_pending\":true,\"final_broker_terminal\":null,\"snapshot_manifest\":null}}",
                quote(&id),
                quote(&generation)
            ),
        );
    }
    let hashes = ["development-cycle.json", "development-cycle-slo.json"]
        .iter()
        .map(|name| {
            format!(
                "{{\"name\":{},\"exists\":true,\"sha256\":{}}}",
                quote(name),
                quote(&hash(&root.join(name)))
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    write(
        &root,
        "artifact-hashes.json",
        &format!(
            "{{\"schema\":\"kagiroi.autogenesis.artifact_hashes.v1\",\"artifacts\":[{hashes}]}}"
        ),
    );
    if mode == "stale-hash" {
        fs::write(root.join("development-cycle-slo.json"), b"{}\n").unwrap();
    }
    if mode == "copy-large" {
        fs::create_dir_all(root.join("preflight")).unwrap();
        fs::write(
            root.join("preflight/large-copy-fixture.bin"),
            vec![0x5a; 64 << 20],
        )
        .unwrap();
    }
    if mode == "missing-slo" {
        fs::remove_file(root.join("development-cycle-slo.json")).unwrap();
    }
    if mode == "history-conflict" {
        let path = root.join(format!("history/{id}.json"));
        let payload = fs::read_to_string(&path).unwrap().replace(
            "\"final_broker_terminal\":null",
            "\"final_broker_terminal\":\"conflicting binding\"",
        );
        fs::write(path, payload).unwrap();
    }
    if mode == "typed-block" {
        std::process::exit(78);
    }
    if mode == "survivor" {
        let exit_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis();
        fs::write("out/devcycle-fixture-exit-ms.txt", format!("{exit_ms}\n")).unwrap();
    }
}
const PLAN_HOST: &[(&str, &str, &str, &str)] = &[
    (
        "generation_preparation",
        "generation-preparation.json",
        "passed",
        r###"{"acceptance_eligible":true,"base":"HEAD","blocking_reason":"not_applicable","changed_paths":["xtask/src/fixture.rs"],"docs_changed":false,"generator":"not_required","post_source_generation":"@@SOURCE@@","pre_source_generation":"@@SOURCE@@","release_proof":false,"role":"fast_path_structured_receipt","schema":"kagiroi.autogenesis.generation_preparation.v1"}"###,
    ),
    (
        "goal_current",
        "goal-current.json",
        "passed",
        r###"{"acceptance_eligible":true,"blocked":false,"blocking_reason":"not_applicable","composite_ssot_digest":"sha256:96b8c309b6b5b4586794082952a357b59d0f3c3c22f21eea70555ed7565d75f3","error":null,"execution_goal":{"acceptance_eligible":false,"artifact_root":"out/reactor/fixture","goal_id":"execution","local_acceptance":{"commit":null,"cycle_id":null,"manifest_path":null,"manifest_sha256":null,"schema":null,"source_generation":null},"progress":{"cycle_health":null,"governed_release":null,"implementation":null,"local_runtime":null,"review_lineage":null},"proof_posture_valid":true,"release_proof":false,"source_of_truth":"docs/goals/broker-feedback-test-v1.md","ssot_digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","ssot_path":"docs/goals/broker-feedback-test-v1.md","status":"active"},"execution_goal_id_matches":true,"execution_goal_proof_posture_valid":true,"execution_goal_status_matches":true,"product_goal":{"evidence_root":"out/review/fixture","goal_id":"product","phase":"fixture","primary_blocker":"not_applicable","ssot_digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","ssot_path":"docs/goal.md","status":"active"},"release_proof":false,"role":"goal_ssot_projection","schema":"kagiroi.autogenesis.goal_current.v1","selection_policy":"explicit_active_execution_goal_pointer","source_generation":"@@SOURCE@@","status":"done","verdict":"pass","verdict_scope":"goal_projection"}"###,
    ),
    (
        "impact",
        "impact/autogenesis-impact-report.json",
        "passed",
        r###"{"acceptance_eligible":true,"base":"HEAD","blocking_reason":"not_applicable","changed_path_count":1,"changed_paths":["xtask/src/fixture.rs"],"changed_paths_categorized":true,"classifications":[{"acceptance_eligible":true,"blocking_reason":"not_applicable","live_evidence_contract":"kagiroi.autogenesis.dev_loop_closeout.v1","path":"xtask/src/fixture.rs","requires_live":false,"scenario":"fixture-live"}],"diff_source":{"acceptance_eligible":true,"blocking_reason":"not_applicable","generation_after":"@@SOURCE@@","generation_before":"@@SOURCE@@","source_generation_stable":true,"stable_source_generation":"@@SOURCE@@"},"manifest":{"acceptance_eligible":true,"blocking_reason":"not_applicable","schema":"kagiroi.autogenesis.impact_manifest.v1"},"release_proof":false,"role":"fast_path_structured_receipt","schema":"kagiroi.autogenesis.impact_engine.v1"}"###,
    ),
    (
        "preflight",
        "preflight/autogenesis-preflight.json",
        "not_required",
        r###"{"acceptance_eligible":true,"cycle_id":"@@CYCLE@@","release_proof":false,"required":false,"schema":"kagiroi.autogenesis.development_cycle_preflight.v1","source_generation":"@@SOURCE@@","verdict":"not_required"}"###,
    ),
    (
        "gate_plan",
        "gate-plan/autogenesis-gate-plan.json",
        "planned",
        r###"{"acceptance_eligible":true,"blocking_reason":"not_applicable","completion_acceptance_eligible":false,"gate_count":1,"gates":[{"gate_id":"fixture-local-gate"}],"release_proof":false,"run_invalidated":{"all_passed":null,"completion_status":"not_run","executed":false,"execution_required":false,"requested":false},"schema":"kagiroi.autogenesis.gate_plan.v1","source_generation":"@@SOURCE@@"}"###,
    ),
    (
        "live",
        "live/development-cycle-live-requirements.json",
        "not_required",
        r###"{"acceptance_eligible":true,"blocking_reason":"not_applicable","completed_requirement_count":0,"cycle_id":"@@CYCLE@@","release_proof":false,"required":false,"required_requirement_count":0,"requirements":[],"results":[],"schema":"kagiroi.autogenesis.development_cycle_live_requirements.v1","source_generation":"@@SOURCE@@"}"###,
    ),
    (
        "cleanup",
        "artifact-lifecycle-closeout.json",
        "passed",
        r###"{"acceptance_eligible":true,"blocking_reason":"not_applicable","cycle_id":"@@CYCLE@@","cycle_owned_ram_backing_survivors":0,"global_cleanup_acceptance_eligible":true,"newly_unclassified_resource_count":0,"newly_unclassified_resources":[],"orphan_postcondition_deadline_ms":60000,"orphan_postcondition_met_within_deadline":true,"orphan_postcondition_observed_after_ms":500,"orphan_resource_state_final_digest":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","orphan_resource_state_first_digest":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","orphan_resource_state_stable":true,"orphan_target_resource_cleanup":{"acceptance_eligible":true,"apply_authorized":false,"release_proof":false,"resources":[],"schema":"kagiroi.autogenesis.orphan_target_resource_cleanup.v1"},"orphan_zero_stability_window_ms":500,"ownership_fenced_orphan_cleanup_applied":false,"release_proof":false,"role":"fast_path_structured_receipt","schema":"kagiroi.autogenesis.artifact_lifecycle_closeout.v1","unknown_resource_gc_applied":false}"###,
    ),
    (
        "review_decision",
        "review-decision.json",
        "planned",
        r###"{"acceptance_eligible":false,"blocking_reason":"DEVELOPMENT_CYCLE_PLAN_ONLY","cycle_id":"@@CYCLE@@","decision":"plan_ready","direct_merge":false,"release_proof":false,"schema":"kagiroi.autogenesis.development_cycle_review_decision.v1","source_generation":"@@SOURCE@@"}"###,
    ),
];

const PLAN_CYCLE: &str = r###"{"acceptance_eligible":false,"base":"HEAD","blocked":false,"blocking_reason":"DEVELOPMENT_CYCLE_PLAN_ONLY","broker_context":{"action_id":"@@ACTION@@","owner_episode_digest":"@@OWNER@@","semantic_env_digest":"@@SEMANTIC@@","source_generation":"@@SOURCE@@"},"cycle_id":"@@CYCLE@@","final_source_generation":"@@SOURCE@@","functional_acceptance_eligible":false,"goal":"docs/goal.md","phases":"@@PHASES@@","plan_only":true,"release_proof":false,"role":"diagnostic_fallback","schema":"kagiroi.autogenesis.development_cycle.v1","source_generation":"@@SOURCE@@","source_generation_stale":false,"status":"planned","structured_terminal_event":{"emitted_at_unix_ms":"@@TIME@@","event":"DevelopmentCyclePlanned"},"verdict":"diagnostic_planned"}"###;

const PLAN_SLO: &str = r###"{"acceptance_eligible":false,"blocking_reason":"DEVELOPMENT_CYCLE_PLAN_ONLY","cycle_id":"@@CYCLE@@","execution_metrics_applicable":false,"local_cycle_acceptance_eligible":false,"release_proof":false,"role":"diagnostic_fallback","schema":"kagiroi.autogenesis.development_cycle_slo.v1","source_generation":"@@SOURCE@@","terminal_to_process_exit":{"applicable":false}}"###;

const PLAN_LIVE: &[(&str, &str, &str, &str)] = &[
    (
        "generation_preparation",
        "generation-preparation.json",
        "passed",
        r###"{"acceptance_eligible":true,"base":"HEAD","blocking_reason":"not_applicable","changed_paths":["libraryOS/common/src/fixture.rs"],"docs_changed":false,"generator":"not_required","post_source_generation":"@@SOURCE@@","pre_source_generation":"@@SOURCE@@","release_proof":false,"role":"fast_path_structured_receipt","schema":"kagiroi.autogenesis.generation_preparation.v1"}"###,
    ),
    (
        "goal_current",
        "goal-current.json",
        "passed",
        r###"{"acceptance_eligible":true,"blocked":false,"blocking_reason":"not_applicable","composite_ssot_digest":"sha256:96b8c309b6b5b4586794082952a357b59d0f3c3c22f21eea70555ed7565d75f3","error":null,"execution_goal":{"acceptance_eligible":false,"artifact_root":"out/reactor/fixture","goal_id":"execution","local_acceptance":{"commit":null,"cycle_id":null,"manifest_path":null,"manifest_sha256":null,"schema":null,"source_generation":null},"progress":{"cycle_health":null,"governed_release":null,"implementation":null,"local_runtime":null,"review_lineage":null},"proof_posture_valid":true,"release_proof":false,"source_of_truth":"docs/goals/broker-feedback-test-v1.md","ssot_digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","ssot_path":"docs/goals/broker-feedback-test-v1.md","status":"active"},"execution_goal_id_matches":true,"execution_goal_proof_posture_valid":true,"execution_goal_status_matches":true,"product_goal":{"evidence_root":"out/review/fixture","goal_id":"product","phase":"fixture","primary_blocker":"not_applicable","ssot_digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","ssot_path":"docs/goal.md","status":"active"},"release_proof":false,"role":"goal_ssot_projection","schema":"kagiroi.autogenesis.goal_current.v1","selection_policy":"explicit_active_execution_goal_pointer","source_generation":"@@SOURCE@@","status":"done","verdict":"pass","verdict_scope":"goal_projection"}"###,
    ),
    (
        "impact",
        "impact/autogenesis-impact-report.json",
        "passed",
        r###"{"acceptance_eligible":true,"base":"HEAD","blocking_reason":"not_applicable","changed_path_count":1,"changed_paths":["libraryOS/common/src/fixture.rs"],"changed_paths_categorized":true,"classifications":[{"acceptance_eligible":true,"blocking_reason":"not_applicable","live_evidence_contract":"kagiroi.autogenesis.dev_loop_closeout.v1","path":"libraryOS/common/src/fixture.rs","requires_live":true,"scenario":"fixture-live"}],"diff_source":{"acceptance_eligible":true,"blocking_reason":"not_applicable","generation_after":"@@SOURCE@@","generation_before":"@@SOURCE@@","source_generation_stable":true,"stable_source_generation":"@@SOURCE@@"},"manifest":{"acceptance_eligible":true,"blocking_reason":"not_applicable","schema":"kagiroi.autogenesis.impact_manifest.v1"},"release_proof":false,"role":"fast_path_structured_receipt","schema":"kagiroi.autogenesis.impact_engine.v1"}"###,
    ),
    (
        "preflight",
        "preflight/autogenesis-preflight.json",
        "planned",
        r###"{"acceptance_eligible":false,"cycle_id":"@@CYCLE@@","release_proof":false,"required":false,"schema":"kagiroi.autogenesis.development_cycle_preflight.v1","source_generation":"@@SOURCE@@","verdict":"planned"}"###,
    ),
    (
        "gate_plan",
        "gate-plan/autogenesis-gate-plan.json",
        "planned",
        r###"{"acceptance_eligible":true,"blocking_reason":"not_applicable","completion_acceptance_eligible":false,"gate_count":1,"gates":[{"gate_id":"fixture-local-gate"}],"release_proof":false,"run_invalidated":{"all_passed":null,"completion_status":"not_run","executed":false,"execution_required":false,"requested":false},"schema":"kagiroi.autogenesis.gate_plan.v1","source_generation":"@@SOURCE@@"}"###,
    ),
    (
        "live",
        "live/development-cycle-live-requirements.json",
        "planned",
        r###"{"acceptance_eligible":false,"blocking_reason":"DEVELOPMENT_CYCLE_PLAN_ONLY","completed_requirement_count":0,"cycle_id":"@@CYCLE@@","release_proof":false,"required":true,"required_requirement_count":1,"requirements":[{"changed_paths":["libraryOS/common/src/fixture.rs"],"evidence_contract":"kagiroi.autogenesis.dev_loop_closeout.v1","scenario":"fixture-live"}],"results":[],"schema":"kagiroi.autogenesis.development_cycle_live_requirements.v1","source_generation":"@@SOURCE@@"}"###,
    ),
    (
        "cleanup",
        "artifact-lifecycle-closeout.json",
        "passed",
        r###"{"acceptance_eligible":true,"blocking_reason":"not_applicable","cycle_id":"@@CYCLE@@","cycle_owned_ram_backing_survivors":0,"global_cleanup_acceptance_eligible":true,"newly_unclassified_resource_count":0,"newly_unclassified_resources":[],"orphan_postcondition_deadline_ms":60000,"orphan_postcondition_met_within_deadline":true,"orphan_postcondition_observed_after_ms":500,"orphan_resource_state_final_digest":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","orphan_resource_state_first_digest":"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","orphan_resource_state_stable":true,"orphan_target_resource_cleanup":{"acceptance_eligible":true,"apply_authorized":false,"release_proof":false,"resources":[],"schema":"kagiroi.autogenesis.orphan_target_resource_cleanup.v1"},"orphan_zero_stability_window_ms":500,"ownership_fenced_orphan_cleanup_applied":false,"release_proof":false,"role":"fast_path_structured_receipt","schema":"kagiroi.autogenesis.artifact_lifecycle_closeout.v1","unknown_resource_gc_applied":false}"###,
    ),
    (
        "review_decision",
        "review-decision.json",
        "planned",
        r###"{"acceptance_eligible":false,"blocking_reason":"DEVELOPMENT_CYCLE_PLAN_ONLY","cycle_id":"@@CYCLE@@","decision":"plan_ready","direct_merge":false,"release_proof":false,"schema":"kagiroi.autogenesis.development_cycle_review_decision.v1","source_generation":"@@SOURCE@@"}"###,
    ),
];
