//! Keep the CI checkout bootable with the same input classifier as the broker.
use kagiroi_broker::{command::cargo_facts, identity::Consumer, lanes::detect_external};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const KERNEL_LINUX_PERSONALITY_DISABLED_JOB: &str =
    "kernel-linux-personality-disabled-probe-aarch64";

/// One shell command of a workflow `run` step: leading `NAME=value`
/// assignments merged over the workflow, job and step `env`, then argv.
struct WorkflowCommand {
    job: String,
    /// Provisioning steps must run for every matrix entry and stop on failure.
    required: bool,
    env: BTreeMap<String, String>,
    argv: Vec<String>,
}

fn workflow_env(value: &serde_yaml::Value) -> BTreeMap<String, String> {
    value
        .get("env")
        .and_then(serde_yaml::Value::as_mapping)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let value = match value {
                serde_yaml::Value::String(text) => text.clone(),
                serde_yaml::Value::Number(number) => number.to_string(),
                serde_yaml::Value::Bool(flag) => flag.to_string(),
                _ => return None,
            };
            Some((key.as_str()?.to_string(), value))
        })
        .collect()
}

/// Commands of every job's `run` steps, parsed from the workflow YAML and
/// the runbook shell tokenizer. `echo`, comments and summaries stay plain
/// commands; nothing is matched as text.
/// One shell line as words. An open quote gives none.
fn shell_tokens(value: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    let mut started = false;
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        match quote {
            Some('\'') => {
                if character == '\'' {
                    quote = None;
                } else {
                    token.push(character);
                }
                started = true;
            }
            Some('"') => {
                if character == '"' {
                    quote = None;
                } else if character == '\\' {
                    match characters.peek().copied() {
                        Some(next @ ('$' | '`' | '"' | '\\')) => {
                            token.push(next);
                            characters.next();
                        }
                        Some('\n') => {
                            characters.next();
                        }
                        Some(_) => token.push('\\'),
                        None => token.push('\\'),
                    }
                } else {
                    token.push(character);
                }
                started = true;
            }
            Some(_) => unreachable!("unsupported shell quote"),
            None if character == '\'' || character == '"' => {
                quote = Some(character);
                started = true;
            }
            None if character == '\\' => {
                let escaped = characters.next()?;
                if escaped != '\n' {
                    token.push(escaped);
                    started = true;
                }
            }
            None if character.is_whitespace() => {
                if started {
                    tokens.push(std::mem::take(&mut token));
                    started = false;
                }
            }
            None => {
                token.push(character);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        tokens.push(token);
    }
    Some(tokens)
}

fn workflow_commands(workflow: &str) -> Result<Vec<WorkflowCommand>, String> {
    let document: serde_yaml::Value =
        serde_yaml::from_str(workflow).map_err(|error| format!("workflow_yaml: {error}"))?;
    let base = workflow_env(&document);
    let jobs = document
        .get("jobs")
        .and_then(serde_yaml::Value::as_mapping)
        .ok_or("workflow_jobs_missing")?;
    let mut commands = Vec::new();
    for (name, job) in jobs {
        let job_name = name.as_str().ok_or("workflow_job_name")?.to_string();
        let mut job_env = base.clone();
        job_env.extend(workflow_env(job));
        let steps = job
            .get("steps")
            .and_then(serde_yaml::Value::as_sequence)
            .into_iter()
            .flatten();
        for step in steps {
            let Some(run) = step.get("run").and_then(serde_yaml::Value::as_str) else {
                continue;
            };
            let mut env = job_env.clone();
            env.extend(workflow_env(step));
            let mut logical = String::new();
            for line in run.lines() {
                logical.push_str(line);
                if logical.ends_with('\\') {
                    logical.pop();
                    logical.push(' ');
                    continue;
                }
                // Heredoc bodies and multi-line quoting elsewhere are not
                // commands this contract reads; the probe job must tokenize.
                let Some(tokens) = shell_tokens(&logical) else {
                    if job_name == KERNEL_LINUX_PERSONALITY_DISABLED_JOB {
                        return Err(format!("{job_name}: unbalanced shell quoting"));
                    }
                    logical.clear();
                    continue;
                };
                logical.clear();
                let split = tokens
                    .iter()
                    .position(|token| {
                        !token.split_once('=').is_some_and(|(key, _)| {
                            !key.is_empty()
                                && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        })
                    })
                    .unwrap_or(tokens.len());
                let mut command_env = env.clone();
                for assignment in &tokens[..split] {
                    let (key, value) = assignment.split_once('=').expect("assignment");
                    command_env.insert(key.to_string(), value.to_string());
                }
                if split < tokens.len() {
                    commands.push(WorkflowCommand {
                        job: job_name.clone(),
                        required: job.get("continue-on-error").is_none()
                            && step.get("if").is_none()
                            && step.get("continue-on-error").is_none(),
                        env: command_env,
                        argv: tokens[split..].to_vec(),
                    });
                }
            }
        }
    }
    Ok(commands)
}

const INSTALL: [&str; 4] = ["python3", "-I", "-S", "scripts/kagiroi_broker_install.py"];
const REMOTE: &str = "KAGIROI_AGENT_WORKSPACE_REMOTE_URL";
const REPOSITORY: &str = "${{ github.server_url }}/${{ github.repository }}";
const PREPARE: &str = concat!(
    "out/broker/bin/kagiroi-broker --scope compat-rootfs-materialize ",
    "--execution-class authority-free-local-diagnostic --timeout-secs 1800 -- ",
    "python3 scripts/build_compat_rootfs.py --keep-cache ",
    r#"--agent-workspace-remote-url "$KAGIROI_AGENT_WORKSPACE_REMOTE_URL""#,
);

// The builder and every consumer must select the same image inputs.
fn selected_repository(command: &WorkflowCommand) -> bool {
    command.env.get(REMOTE).is_some_and(|url| url == REPOSITORY)
}

fn is_archive_step(command: &WorkflowCommand) -> bool {
    command.required
        && selected_repository(command)
        && command.argv == shell_tokens(PREPARE).unwrap()
}

fn invalid_archive_jobs(workflow: &str) -> BTreeSet<String> {
    let root = crate::env::workspace_context::test_source_root();
    let policy = kagiroi_broker::policy::load_from(root)
        .expect("broker policy")
        .policy;
    let mut installed = BTreeSet::new();
    let mut ready = BTreeSet::new();
    let mut invalid = BTreeSet::new();

    for command in workflow_commands(workflow).expect("workflow commands") {
        if command.required && command.argv == INSTALL {
            installed.insert(command.job);
            continue;
        }
        if command.argv[0] != "out/broker/bin/kagiroi-broker" {
            continue;
        }
        // A matrix expression in --scope can span several tokens until
        // Actions expands it. Only the payload determines external inputs.
        let Some(end) = command.argv.iter().position(|arg| arg == "--") else {
            continue;
        };
        let args = &command.argv[end + 1..];
        if args
            .iter()
            .any(|arg| Path::new(arg).ends_with("scripts/build_compat_rootfs.py"))
        {
            // Even a later invocation replaces the prepared archive. Reject
            // incorrect inputs, reordering and a second write in the same job.
            if !installed.contains(&command.job)
                || !is_archive_step(&command)
                || !ready.insert(command.job.clone())
            {
                invalid.insert(command.job);
            }
            continue;
        }
        let correct_url = selected_repository(&command);
        let job = command.job;
        let payload: Vec<_> = args.iter().map(|arg| arg.as_bytes().to_vec()).collect();
        let env = command
            .env
            .into_iter()
            .map(|(key, value)| (key.into_bytes(), value.into_bytes()))
            .collect();
        let facts = cargo_facts(&policy, &payload, &env);
        if detect_external(root, &payload, &facts).consumer != Consumer::NotApplicable
            && (!correct_url || !ready.contains(&job))
        {
            invalid.insert(job);
        }
    }
    invalid
}

fn ci_workflow() -> String {
    let root = crate::env::workspace_context::test_source_root();
    std::fs::read_to_string(root.join(".github/workflows/xtask-ci.yml")).unwrap()
}

#[test]
fn every_ci_job_prepares_the_compat_archive_before_its_first_consumer() {
    let workflow = ci_workflow();
    assert_eq!(invalid_archive_jobs(&workflow), BTreeSet::new());

    // Exercise job boundaries and ordering against real caller shapes.
    let prepare = format!("        run: {PREPARE}");
    let removed = workflow.replace(&prepare, "        run: echo preparation");
    assert_eq!(
        invalid_archive_jobs(&removed),
        BTreeSet::from(
            [
                "ci",
                "blessed-lanes",
                "semantic-nightly",
                "soak-aarch64",
                "linux-personality-evidence-aarch64",
                KERNEL_LINUX_PERSONALITY_DISABLED_JOB,
            ]
            .map(str::to_owned)
        )
    );
    for option in ["if: false", "continue-on-error: true"] {
        let conditional = workflow.replacen(&prepare, &format!("        {option}\n{prepare}"), 1);
        assert_eq!(
            invalid_archive_jobs(&conditional),
            BTreeSet::from(["ci".to_owned()])
        );
    }
    for second in [
        prepare.clone(),
        prepare.replace(
            "$KAGIROI_AGENT_WORKSPACE_REMOTE_URL",
            "https://example.test/other",
        ),
    ] {
        let twice = workflow.replacen(
            &prepare,
            &format!("{prepare}\n      - name: Overwrite archive\n{second}"),
            1,
        );
        assert_eq!(
            invalid_archive_jobs(&twice),
            BTreeSet::from(["ci".to_owned()])
        );
    }
    let wrong_url = workflow.replacen(REPOSITORY, "https://example.test/other", 1);
    assert_eq!(
        invalid_archive_jobs(&wrong_url),
        BTreeSet::from(["ci".to_owned()])
    );
    let install = format!("        run: {}", INSTALL.join(" "));
    let swapped = workflow
        .replacen(&prepare, "        run: placeholder", 1)
        .replacen(&install, &prepare, 1)
        .replacen("        run: placeholder", &install, 1);
    assert_eq!(
        invalid_archive_jobs(&swapped),
        BTreeSet::from(["ci".to_owned()])
    );
}

/// A command that CI runs must still exist with the options CI gives it.
#[test]
fn every_xtask_command_of_ci_is_accepted_by_the_command_line() {
    use clap::Parser;
    let workflow = ci_workflow().replace("${{ matrix.lane }}", "fullstack");
    let mut seen = BTreeSet::new();
    for command in workflow_commands(&workflow).unwrap() {
        let Some(end) = command.argv.iter().position(|arg| arg == "--") else {
            continue;
        };
        let payload = &command.argv[end + 1..];
        let Some(at) = payload.iter().position(|arg| arg == "--") else {
            continue;
        };
        if payload[..2] != ["cargo", "run"] {
            continue;
        }
        let args = ["xtask".to_owned()]
            .into_iter()
            .chain(payload[at + 1..].iter().cloned());
        if let Err(error) = super::super::Cli::try_parse_from(args) {
            panic!("{}: {payload:?}\n{error}", command.job);
        }
        seen.insert(command.job);
    }
    assert!(seen.len() > 5, "{seen:?}");
}

#[test]
fn source_docs_generation_lint_and_drift_must_run_and_propagate_failures() {
    let required_steps = [
        "out/broker/bin/kagiroi-broker --scope ci-doc-index --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- cargo run --package xtask -- docgen doc-index",
        "out/broker/bin/kagiroi-broker --scope ci-doc-lint --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- cargo run --package xtask -- check doc-lint",
        "git diff --exit-code -- docs/reference/traceability",
    ];
    let required = |workflow: &str| {
        let commands = workflow_commands(workflow).unwrap();
        let mut steps = commands.iter().filter(|cmd| cmd.required);
        let mut job = None;
        required_steps.iter().all(|step| {
            let expected = shell_tokens(step).unwrap();
            steps.any(|cmd| cmd.argv == expected && *job.get_or_insert(cmd.job.as_str()) == cmd.job)
        })
    };
    let workflow = ci_workflow();
    assert!(required(&workflow));
    for step in required_steps {
        let run = format!("        run: {step}");
        for option in ["if: false", "continue-on-error: true"] {
            let modified = workflow.replace(&run, &format!("        {option}\n{run}"));
            assert!(!required(&modified), "{option}: {step}");
        }
    }
}
