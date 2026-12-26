//! Codex CLI adapter: the one place that knows how to launch the Codex agent
//! and read its event stream; a run reaches it through `agent`. The Task runtime around it (records,
//! verification, approval, reflection) does not depend on which agent made the
//! change.
//!
//! Credentials: the CLI reads its own login from its home directory through
//! its canonical path. This adapter never reads, copies or passes them. Every
//! command the agent starts runs in the CLI's Seatbelt sandbox under a
//! permission profile that can read only system files, the toolchain and the
//! Task's own directories, can write only the Task's directories and has no
//! network; that is what keeps the login, `~/.ssh`, other tokens, the host
//! cargo home (its credentials and registry cache) and the original
//! repository out of reach of the agent's commands and of the code they build
//! and run. Dependencies come from the agent's own read-only directory source,
//! prepared by the runtime (`deps`).

use crate::cargo_domain::{self, TreeLimits};
use crate::domain::rejected;
use crate::{
    AgentModelOriginV1, AgentModelV1, TaskError, TaskSnapshotV1, TaskWorkV1, cli_identifier,
};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// Execution domain of the agent step: the CLI runs under the process-tree
/// supervisor; the commands it starts run in the CLI's own Seatbelt sandbox.
pub(crate) const AGENT_DOMAIN: &str = cargo_domain::TREE_DOMAIN;
/// Permission profile name passed to the CLI with `-c` overrides only; the
/// user's own configuration files are not read (`--ignore-user-config`).
const PROFILE: &str = "kagiroi_task";
/// CLI features that reach beyond the isolated copy and the model
/// conversation (browsers, desktop control, plugins, apps, memory, sub-agents,
/// hooks). They are off for every Task.
const DISABLED_FEATURES: &[&str] = &[
    "apps",
    "browser_use",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "computer_use",
    "hooks",
    "image_generation",
    "in_app_browser",
    "memories",
    "multi_agent",
    "plugins",
    "remote_plugin",
    "skill_mcp_dependency_install",
    "tool_suggest",
];

/// The installed CLI and its home directory, located without reading any file
/// content inside that home.
pub(crate) struct Installation {
    pub executable: PathBuf,
    pub codex_home: PathBuf,
    pub home: PathBuf,
    pub version: String,
}

pub(crate) fn installation() -> Result<Installation, TaskError> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| rejected("codex_home_unavailable"))?;
    let executable = fs::canonicalize(home.join(".local/bin/codex"))
        .map_err(|_| rejected("codex_cli_not_installed"))?;
    owned_by_user(&executable, false).map_err(|_| rejected("codex_cli_identity_invalid"))?;
    let codex_home = home.join(".codex");
    owned_by_user(&codex_home, true).map_err(|_| rejected("codex_home_identity_invalid"))?;
    // Releases live at .../releases/<version>-<target>/bin/codex.
    let version = executable
        .ancestors()
        .nth(2)
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str())
        .and_then(|name| name.split_once('-').map(|(version, _)| version.to_string()))
        .filter(|version| version.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        .unwrap_or_else(|| "unknown".into());
    Ok(Installation {
        executable,
        codex_home,
        home,
        version,
    })
}

fn owned_by_user(path: &Path, directory: bool) -> Result<(), ()> {
    let metadata = fs::metadata(path).map_err(|_| ())?;
    let kind_ok = if directory {
        metadata.is_dir()
    } else {
        metadata.is_file() && metadata.mode() & 0o111 != 0
    };
    if !kind_ok || metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
        return Err(());
    }
    Ok(())
}

/// What the server reports as the agent capability. Availability means the
/// CLI resolves; whether the login is valid is only known when the CLI runs.
/// Each Task uses the toolchain its source commit pins (`rust-toolchain.toml`,
/// else stable); it must already be installed.
pub fn status() -> Value {
    match installation() {
        Ok(install) => json!({
            "adapter": "codex_cli", "profile": "rust_cargo_test", "available": true,
            "cli_version": install.version,
            "toolchain": "per_task_pinned_channel_installed_only",
            "installed_toolchains": cargo_domain::installed_channels(),
            "credential_handling": "cli_canonical_login_not_read_by_runtime",
            "agent_command_sandbox": "codex_seatbelt_permission_profile_no_network",
            "dependencies": "cargo_lock_pinned_crates_io_packages_from_host_registry_cache_checksum_verified_task_private_read_only_offline",
            "verification": "cargo test --offline --locked (rust-cargo seatbelt domain)",
        }),
        Err(error) => json!({
            "adapter": "codex_cli", "profile": "rust_cargo_test", "available": false,
            "reason": error.to_string(),
        }),
    }
}

pub(crate) use crate::agent::AgentDirs;

fn toml_string(path: &Path) -> Result<String, TaskError> {
    let text = path.to_str().ok_or_else(|| rejected("non_utf8_path"))?;
    if text
        .chars()
        .any(|c| c.is_control() || c == '"' || c == '\\')
    {
        return Err(rejected("agent_path_not_representable"));
    }
    Ok(format!("\"{text}\""))
}

pub(crate) fn prompt(intent: &str, path_scope: &[String]) -> String {
    format!(
        "You are making a change in an isolated copy of a Rust/Cargo repository (the current directory).\n\n\
         Request:\n{intent}\n\n\
         Rules:\n\
         - Change only files under these paths: {}. Changes anywhere else are rejected.\n\
         - Do not add, remove or update dependencies: only the crates pinned in Cargo.lock are available, from a local read-only source. There is no network access; check your work with `cargo build --offline --locked` and `cargo test --offline --locked`.\n\
         - Do not commit, create branches or change git configuration; leave the change in the working tree.\n\
         - Do not create symlinks or binary files.\n\
         - When you are done, reply with a short summary of what you changed and how you checked it.\n",
        path_scope.join(", ")
    )
}

/// The supervised `codex exec` invocation for one Task. The CLI process itself
/// talks to its model provider with its own login; everything it starts runs in
/// its sandbox under the Task permission profile. The process tree is
/// supervised (deadline, cancellation, memory threshold, survivor scan).
pub(crate) fn command(
    task: &TaskSnapshotV1,
    dirs: &AgentDirs<'_>,
    receipt: &Path,
    deadline: Instant,
) -> Result<Command, TaskError> {
    let TaskWorkV1::Agent {
        path_scope, model, ..
    } = &task.request.work
    else {
        return Err(rejected("agent_command_requires_agent_work"));
    };
    let model = pinned_model(model.as_ref())?;
    let install = installation()?;
    let toolchain = dirs.toolchain.to_path_buf();
    let filesystem = format!(
        "{{\":minimal\"=\"read\", \":workspace_roots\"=\"write\", {}=\"read\", {}=\"read\", {}=\"write\", {}=\"write\", {}=\"write\"}}",
        toml_string(&toolchain)?,
        toml_string(dirs.vendor)?,
        toml_string(dirs.target_dir)?,
        toml_string(dirs.tmp_dir)?,
        toml_string(dirs.cargo_home)?,
    );
    let text = |path: &Path| -> Result<String, TaskError> {
        path.to_str()
            .map(str::to_string)
            .ok_or_else(|| rejected("non_utf8_path"))
    };
    let mut argv = vec![
        text(&install.executable)?,
        "exec".into(),
        "--json".into(),
        "--ephemeral".into(),
        "--ignore-user-config".into(),
        "--ignore-rules".into(),
        "--skip-git-repo-check".into(),
        "--color".into(),
        "never".into(),
        "-C".into(),
        text(dirs.workspace)?,
        "-o".into(),
        text(dirs.last_message)?,
        "-c".into(),
        "approval_policy=\"never\"".into(),
        "-c".into(),
        format!("default_permissions=\"{PROFILE}\""),
        "-c".into(),
        format!("permissions.{PROFILE}.filesystem={filesystem}"),
        "-c".into(),
        format!("permissions.{PROFILE}.network.enabled=false"),
        "-c".into(),
        "shell_environment_policy.inherit=\"all\"".into(),
        // Project instructions are looked up from the copy's root only: the
        // CLI reads them through the sandboxed environment, and directories
        // above the copy are outside the profile (the read is refused and the
        // session would not start). The copy's own AGENTS.md is honoured.
        "-c".into(),
        "project_root_markers=[\"Cargo.toml\"]".into(),
        // The request's model and effort, never the CLI's defaults.
        "-m".into(),
        model.id.clone(),
        "-c".into(),
        format!("model_reasoning_effort=\"{}\"", model.reasoning_effort),
    ];
    for feature in DISABLED_FEATURES {
        argv.push("--disable".into());
        argv.push((*feature).into());
    }
    argv.push("--".into());
    argv.push(prompt(&task.request.intent, path_scope));
    // The whole environment of the CLI and of every command it starts: no
    // inherited variable reaches the agent's commands.
    let env = vec![
        (
            "PATH".into(),
            format!("{}/bin:/usr/bin:/bin", text(&toolchain)?),
        ),
        ("HOME".into(), text(&install.home)?),
        ("CODEX_HOME".into(), text(&install.codex_home)?),
        ("TMPDIR".into(), text(dirs.tmp_dir)?),
        ("CARGO_TARGET_DIR".into(), text(dirs.target_dir)?),
        ("CARGO_HOME".into(), text(dirs.cargo_home)?),
        ("RUSTC".into(), format!("{}/bin/rustc", text(&toolchain)?)),
        ("CARGO_NET_OFFLINE".into(), "true".into()),
        ("CARGO_TERM_COLOR".into(), "never".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("LANG".into(), "en_US.UTF-8".into()),
        ("NO_COLOR".into(), "1".into()),
    ];
    // The shared dependency area (#195) is a marked root, not a scan root:
    // other Tasks' and lanes' build scripts run there, so only a process that
    // carries this run's marker is claimed there.
    let limits = TreeLimits {
        scan_roots: [
            dirs.workspace,
            dirs.target_dir,
            dirs.tmp_dir,
            dirs.cargo_home,
        ]
        .iter()
        .map(|dir| dir.to_path_buf())
        .collect(),
        marked_roots: vec![dirs.vendor.to_path_buf()],
        ..TreeLimits::default()
    };
    cargo_domain::tree_supervised_command(argv, dirs.workspace, env, receipt, deadline, limits)
}

/// A compact account of the agent's JSONL event stream for the review record:
/// counts by event type, the commands it ran (with exit codes) and the files
/// it reported changing. The full stream stays an artifact.
pub(crate) fn summarize_events(stdout: &[u8]) -> Value {
    let mut types: std::collections::BTreeMap<String, u64> = Default::default();
    let mut commands = Vec::new();
    let mut usage = Value::Null;
    let mut unparsed = 0u64;
    let mut reported_model: Option<String> = None;
    let mut reported_effort: Option<String> = None;
    for line in stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let Ok(event) = serde_json::from_slice::<Value>(line) else {
            unparsed += 1;
            continue;
        };
        let kind = event["type"].as_str().unwrap_or("unknown").to_string();
        *types.entry(kind.clone()).or_default() += 1;
        let item = &event["item"];
        if kind == "item.completed" && item["type"] == "command_execution" && commands.len() < 64 {
            commands.push(json!({
                "command": item["command"].as_str().map(|c| c.chars().take(300).collect::<String>()),
                "exit_code": item["exit_code"], "status": item["status"],
            }));
        }
        if kind == "turn.completed" {
            usage = event["usage"].clone();
        }
        // The CLI may name the model and effort it used on the thread or turn.
        for scope in [&event, &event["thread"], &event["turn"]] {
            if reported_model.is_none() {
                reported_model = scope["model"].as_str().map(bounded);
            }
            if reported_effort.is_none() {
                reported_effort = scope["reasoning_effort"].as_str().map(bounded);
            }
        }
    }
    json!({
        "event_types": types, "commands": commands, "usage": usage, "unparsed_lines": unparsed,
        "reported_model": {"model": reported_model, "reasoning_effort": reported_effort},
    })
}

fn bounded(value: &str) -> String {
    value.chars().take(64).collect()
}

/// The model the request pins; a run without one never starts.
pub(crate) fn pinned_model(model: Option<&AgentModelV1>) -> Result<&AgentModelV1, TaskError> {
    let model = model.ok_or_else(|| rejected("agent_model_not_pinned"))?;
    if !cli_identifier(&model.id, 64) || !cli_identifier(&model.reasoning_effort, 16) {
        return Err(rejected("agent_model_invalid"));
    }
    Ok(model)
}

/// The review's account of the model: what the request pinned (and so what
/// the CLI was told), and what the CLI itself reported, if anything. A value
/// the CLI did not report is never taken as matching.
pub(crate) fn model_record(requested: &AgentModelV1, events: &Value) -> Value {
    let reported = &events["reported_model"];
    let checks = [
        (reported["model"].as_str(), requested.id.as_str()),
        (
            reported["reasoning_effort"].as_str(),
            requested.reasoning_effort.as_str(),
        ),
    ];
    let comparison = if checks
        .iter()
        .any(|(seen, want)| seen.is_some_and(|seen| seen != *want))
    {
        "mismatch"
    } else if checks.iter().all(|(seen, _)| seen.is_some()) {
        "match"
    } else if checks.iter().any(|(seen, _)| seen.is_some()) {
        "partly_reported"
    } else {
        "not_reported_by_cli"
    };
    json!({"requested": requested, "reported": reported, "comparison": comparison})
}

/// Reasoning efforts the CLI offers that a Task cannot use, with the reason:
/// `ultra` delegates to sub-agents, which every Task disables (`multi_agent`).
pub const TASK_EXCLUDED_EFFORTS: &[(&str, &str)] = &[("ultra", "multi_agent_disabled_for_tasks")];

/// One model the CLI offers the signed-in account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogModel {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Efforts a Task may use, in the CLI's order, with the CLI's wording.
    pub efforts: Vec<(String, String)>,
    pub default_effort: String,
    pub is_default: bool,
}

/// The models the CLI offers, as its own app server lists them for the login
/// it holds. The runtime reads no file in the CLI's home to build it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCatalog {
    pub cli_version: String,
    pub models: Vec<CatalogModel>,
}

impl ModelCatalog {
    /// The CLI's default for the account and that model's default effort,
    /// when the CLI names one and a Task may use it.
    pub fn default_choice(&self) -> Option<(&str, &str)> {
        let model = self.models.iter().find(|model| model.is_default)?;
        model
            .efforts
            .iter()
            .any(|(effort, _)| *effort == model.default_effort)
            .then_some((model.id.as_str(), model.default_effort.as_str()))
    }

    /// Whether a request's pinned model is one the CLI offers now. A request
    /// that says it took the default must still match the default.
    pub fn check(&self, choice: &AgentModelV1) -> Result<(), &'static str> {
        let Some(model) = self.models.iter().find(|model| model.id == choice.id) else {
            return Err("agent_model_not_offered");
        };
        if !model
            .efforts
            .iter()
            .any(|(effort, _)| *effort == choice.reasoning_effort)
        {
            return Err(
                if TASK_EXCLUDED_EFFORTS
                    .iter()
                    .any(|(effort, _)| *effort == choice.reasoning_effort)
                {
                    "agent_effort_not_available_for_tasks"
                } else {
                    "agent_effort_not_offered"
                },
            );
        }
        if choice.origin == AgentModelOriginV1::CliDefault
            && self.default_choice() != Some((choice.id.as_str(), choice.reasoning_effort.as_str()))
        {
            return Err("agent_model_default_changed");
        }
        Ok(())
    }

    pub fn to_json(&self) -> Value {
        let default = self.default_choice();
        json!({
            "available": true,
            "source": "codex_app_server_model_list",
            "cli_version": self.cli_version,
            "default": default.map(|(id, effort)| json!({"id": id, "reasoning_effort": effort})),
            "default_reason": if default.is_none() { Some("cli_names_no_usable_default") } else { None },
            "models": self.models.iter().map(|model| json!({
                "id": model.id, "name": model.name, "description": model.description,
                "default_effort": model.default_effort,
                "efforts": model.efforts.iter().map(|(effort, description)| json!({"effort": effort, "description": description})).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "excluded_efforts": TASK_EXCLUDED_EFFORTS.iter().map(|(effort, reason)| json!({"effort": effort, "reason": reason})).collect::<Vec<_>>(),
        })
    }
}

/// Builds the catalog from the app server's `model/list` pages. Hidden
/// models, efforts a Task cannot use and entries whose identifiers are not
/// plain CLI identifiers are left out; an empty result is an error.
pub fn parse_model_pages(cli_version: &str, pages: &[Value]) -> Result<ModelCatalog, TaskError> {
    let text = |value: &Value, bound: usize| -> String {
        value
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(bound)
            .collect()
    };
    let mut models = Vec::new();
    for entry in pages
        .iter()
        .flat_map(|page| page["data"].as_array().into_iter().flatten())
    {
        let id = entry["model"].as_str().unwrap_or_default();
        if entry["hidden"] == true
            || !cli_identifier(id, 64)
            || models.iter().any(|m: &CatalogModel| m.id == id)
        {
            continue;
        }
        let efforts: Vec<(String, String)> = entry["supportedReasoningEfforts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|level| {
                let effort = level["reasoningEffort"].as_str()?;
                (cli_identifier(effort, 16)
                    && !TASK_EXCLUDED_EFFORTS
                        .iter()
                        .any(|(excluded, _)| *excluded == effort))
                .then(|| (effort.to_string(), text(&level["description"], 200)))
            })
            .take(16)
            .collect();
        if efforts.is_empty() {
            continue;
        }
        models.push(CatalogModel {
            id: id.to_string(),
            name: text(&entry["displayName"], 64),
            description: text(&entry["description"], 200),
            default_effort: text(&entry["defaultReasoningEffort"], 16),
            is_default: entry["isDefault"] == true,
            efforts,
        });
        if models.len() == 64 {
            break;
        }
    }
    if models.is_empty() {
        return Err(rejected("codex_model_catalog_empty"));
    }
    Ok(ModelCatalog {
        cli_version: cli_version.to_string(),
        models,
    })
}

/// Asks the installed CLI which models the signed-in account may use: its app
/// server is started over stdio with a cleared environment (home, CLI home and
/// system path only), asked for `model/list` and stopped. The CLI uses its own
/// login and network as it does for any run; nothing it reads reaches a Task.
pub fn model_catalog() -> Result<ModelCatalog, TaskError> {
    let install = installation()?;
    let pages = app_server_model_list(&install, std::time::Duration::from_secs(20))?;
    parse_model_pages(&install.version, &pages)
}

fn app_server_model_list(
    install: &Installation,
    timeout: std::time::Duration,
) -> Result<Vec<Value>, TaskError> {
    use std::io::{BufRead, Write};
    use std::os::unix::process::CommandExt;
    let unavailable = || rejected("codex_model_catalog_unavailable");
    let mut child = Command::new(&install.executable)
        .args(["app-server", "--stdio"])
        .env_clear()
        .env("HOME", &install.home)
        .env("CODEX_HOME", &install.codex_home)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .current_dir("/")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| unavailable())?;
    let group = child.id() as i32;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        stop_group(group, &mut child);
        return Err(unavailable());
    };
    let (sender, lines) = std::sync::mpsc::channel::<String>();
    let reader = std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut send = |message: Value| -> Result<(), TaskError> {
        let mut bytes = serde_json::to_vec(&message).map_err(|_| unavailable())?;
        bytes.push(b'\n');
        stdin
            .write_all(&bytes)
            .and_then(|()| stdin.flush())
            .map_err(|_| unavailable())
    };
    let answer = |id: u64| -> Result<Value, TaskError> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(rejected("codex_model_catalog_timeout"));
            }
            let line = lines.recv_timeout(left).map_err(|_| unavailable())?;
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if message["id"] == id {
                return message
                    .get("result")
                    .cloned()
                    .ok_or_else(|| rejected("codex_model_catalog_refused"));
            }
        }
    };
    let result = (|| {
        send(
            json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "kagiroi_task_runtime", "version": env!("CARGO_PKG_VERSION")}}}),
        )?;
        answer(1)?;
        send(json!({"method": "initialized"}))?;
        let mut pages = Vec::new();
        let mut cursor = Value::Null;
        for id in 2..10u64 {
            let params = if cursor.is_null() {
                json!({})
            } else {
                json!({"cursor": cursor})
            };
            send(json!({"id": id, "method": "model/list", "params": params}))?;
            let page = answer(id)?;
            cursor = page["nextCursor"].clone();
            pages.push(page);
            if cursor.is_null() {
                return Ok(pages);
            }
        }
        Err(rejected("codex_model_catalog_too_many_pages"))
    })();
    stop_group(group, &mut child);
    drop(stdin);
    let _ = reader.join();
    result
}

/// Stops the app server and anything it started in its process group.
fn stop_group(group: i32, child: &mut std::process::Child) {
    unsafe {
        libc::kill(-group, libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        model: &str,
        efforts: &[&str],
        default_effort: &str,
        is_default: bool,
        hidden: bool,
    ) -> Value {
        json!({
            "id": model, "model": model, "displayName": model.to_uppercase(),
            "description": format!("{model} description"), "hidden": hidden, "isDefault": is_default,
            "defaultReasoningEffort": default_effort,
            "supportedReasoningEfforts": efforts.iter().map(|effort| json!({"reasoningEffort": effort, "description": format!("{effort} words")})).collect::<Vec<_>>(),
        })
    }

    fn catalog() -> ModelCatalog {
        let pages = [
            json!({"data": [
                entry("gpt-a", &["low", "medium", "high", "ultra"], "low", true, false),
                entry("gpt-hidden", &["low"], "low", false, true),
                entry("-flag", &["low"], "low", false, false),
            ], "nextCursor": "page-2"}),
            json!({"data": [
                entry("gpt-b", &["low", "medium"], "medium", false, false),
                entry("gpt-only-ultra", &["ultra"], "ultra", false, false),
                entry("gpt-a", &["low"], "low", false, false),
            ], "nextCursor": null}),
        ];
        parse_model_pages("0.167.0", &pages).unwrap()
    }

    fn choice(id: &str, effort: &str, origin: AgentModelOriginV1) -> AgentModelV1 {
        AgentModelV1 {
            id: id.into(),
            reasoning_effort: effort.into(),
            origin,
        }
    }

    #[test]
    fn a_choice_must_be_offered_now_and_a_default_must_still_be_the_default() {
        use AgentModelOriginV1::{CliDefault, Picked};
        let catalog = catalog();
        assert_eq!(catalog.check(&choice("gpt-b", "medium", Picked)), Ok(()));
        assert_eq!(catalog.check(&choice("gpt-a", "low", CliDefault)), Ok(()));
        assert_eq!(
            catalog.check(&choice("gpt-c", "low", Picked)),
            Err("agent_model_not_offered")
        );
        assert_eq!(
            catalog.check(&choice("gpt-b", "high", Picked)),
            Err("agent_effort_not_offered")
        );
        assert_eq!(
            catalog.check(&choice("gpt-a", "ultra", Picked)),
            Err("agent_effort_not_available_for_tasks")
        );
        assert_eq!(
            catalog.check(&choice("gpt-b", "medium", CliDefault)),
            Err("agent_model_default_changed")
        );
        // No usable default: nothing can claim to be it.
        let mut without = catalog.clone();
        without.models[0].is_default = false;
        assert_eq!(without.default_choice(), None);
        assert_eq!(
            without.to_json()["default_reason"],
            "cli_names_no_usable_default"
        );
        assert_eq!(
            without.check(&choice("gpt-a", "low", CliDefault)),
            Err("agent_model_default_changed")
        );
    }

    #[test]
    fn an_unreported_model_is_never_taken_as_matching() {
        let requested = choice("gpt-a", "high", AgentModelOriginV1::Picked);
        let silent = summarize_events(
            b"{\"type\":\"thread.started\",\"thread_id\":\"t\"}\n{\"type\":\"turn.started\"}\n",
        );
        assert_eq!(
            model_record(&requested, &silent)["comparison"],
            "not_reported_by_cli"
        );
        let same = summarize_events(b"{\"type\":\"thread.started\",\"thread\":{\"model\":\"gpt-a\",\"reasoning_effort\":\"high\"}}\n");
        assert_eq!(model_record(&requested, &same)["comparison"], "match");
        let partly =
            summarize_events(b"{\"type\":\"turn.started\",\"turn\":{\"model\":\"gpt-a\"}}\n");
        assert_eq!(
            model_record(&requested, &partly)["comparison"],
            "partly_reported"
        );
        let other = summarize_events(
            b"{\"type\":\"turn.started\",\"model\":\"gpt-b\",\"reasoning_effort\":\"high\"}\n",
        );
        let record = model_record(&requested, &other);
        assert_eq!(record["comparison"], "mismatch");
        assert_eq!(record["reported"]["model"], "gpt-b");
    }

    #[test]
    fn a_run_needs_a_pinned_plain_model() {
        assert!(pinned_model(None).is_err());
        assert!(pinned_model(Some(&choice("gpt-a", "high", AgentModelOriginV1::Picked))).is_ok());
        for (id, effort) in [
            ("-m", "high"),
            ("gpt a", "high"),
            ("gpt-a", "hi\"gh"),
            ("GPT-A", "high"),
            ("", "high"),
        ] {
            assert!(
                pinned_model(Some(&choice(id, effort, AgentModelOriginV1::Picked))).is_err(),
                "{id} {effort}"
            );
        }
    }
}
