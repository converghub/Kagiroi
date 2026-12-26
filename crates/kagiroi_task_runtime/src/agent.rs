//! The agent boundary (#180): the one place a run asks "which agent" and gets
//! back how to start it, how to read what it did and how to name its failure.
//! Everything around it (copies, scope check, verification, review, approval,
//! reflection) is the same for every adapter and does not look past this
//! module. An adapter module (`codex`, `claude`) is only called from here.

use crate::domain::rejected;
use crate::{AgentAdapterV1, AgentModelV1, TaskError, TaskSnapshotV1};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

/// The name of a canonical instruction file of a source tree.
pub(crate) const INSTRUCTION_FILE: &str = "AGENTS.md";
const MAX_INSTRUCTION_FILES: usize = 16;
const MAX_INSTRUCTION_BYTES: u64 = 128 * 1024;
const MAX_INSTRUCTIONS_TOTAL: usize = 256 * 1024;

/// One canonical instruction file of the source commit, with where it
/// applies and what it was: the runtime takes it from the Task's copy while
/// that copy is still the commit's tree, so its content is the commit's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Instruction {
    pub path: String,
    /// The directory it applies to (and everything under it); empty for the
    /// whole repository.
    pub applies_to: String,
    pub sha256: String,
    pub text: String,
}

/// The instruction files of a source tree that apply to a change inside
/// `scope`: the repository's own, the ones in the directories above each
/// scope entry, and the ones inside the scope's directories. Outermost
/// first; a deeper one takes precedence for its directory.
pub(crate) fn instruction_paths(
    names: &std::collections::BTreeSet<String>,
    scope: &[String],
) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut add = |path: String| {
        if names.contains(&path) && !paths.contains(&path) {
            paths.push(path);
        }
    };
    add(INSTRUCTION_FILE.to_string());
    for entry in scope {
        // The entry itself (when it is a directory) and every directory above it.
        let mut directory = String::new();
        for part in entry.split('/') {
            if !directory.is_empty() {
                directory.push('/');
            }
            directory.push_str(part);
            add(format!("{directory}/{INSTRUCTION_FILE}"));
        }
        let below = format!("{entry}/");
        let nested: Vec<String> = names
            .range(below.clone()..)
            .take_while(|name| name.starts_with(&below))
            .filter(|name| name.ends_with(&format!("/{INSTRUCTION_FILE}")))
            .cloned()
            .collect();
        for path in nested {
            add(path);
        }
    }
    paths.sort_by(|a, b| (a.matches('/').count(), a).cmp(&(b.matches('/').count(), b)));
    paths
}

/// Reads those files from the Task's copy. More files or bytes than a prompt
/// can carry stops the Task with a reason instead of dropping instructions.
pub(crate) fn instructions(
    names: &std::collections::BTreeSet<String>,
    workspace: &Path,
    scope: &[String],
) -> Result<Vec<Instruction>, TaskError> {
    let paths = instruction_paths(names, scope);
    if paths.len() > MAX_INSTRUCTION_FILES {
        return Err(rejected("agent_instructions_too_many"));
    }
    let mut total = 0usize;
    let mut found = Vec::new();
    for path in paths {
        let bytes = crate::domain::regular(&workspace.join(&path), MAX_INSTRUCTION_BYTES)
            .map_err(|_| rejected(format!("agent_instructions_unreadable:{path}")))?;
        total += bytes.len();
        if total > MAX_INSTRUCTIONS_TOTAL {
            return Err(rejected("agent_instructions_too_large"));
        }
        let sha256 = crate::sha256(&bytes);
        let text = String::from_utf8(bytes)
            .map_err(|_| rejected(format!("agent_instructions_not_text:{path}")))?;
        let applies_to = path
            .rsplit_once('/')
            .map(|(directory, _)| directory.to_string())
            .unwrap_or_default();
        found.push(Instruction {
            path,
            applies_to,
            sha256,
            text,
        });
    }
    Ok(found)
}

/// Task-private directories of one agent run.
pub(crate) struct AgentDirs<'a> {
    pub workspace: &'a Path,
    pub target_dir: &'a Path,
    pub tmp_dir: &'a Path,
    pub cargo_home: &'a Path,
    /// The agent's directory source of the pinned dependencies: read only.
    pub vendor: &'a Path,
    /// The trusted toolchain the source commit pins: read and execute only.
    pub toolchain: &'a Path,
    pub last_message: &'a Path,
    /// The source commit's instruction files that apply to this change, for
    /// an adapter whose agent does not read them from the copy itself.
    pub instructions: &'a [Instruction],
}

/// The adapter's name in records and answers.
pub fn name(adapter: &AgentAdapterV1) -> &str {
    adapter.as_str()
}

/// The model the request pins, checked the adapter's way. A run without one
/// never starts.
pub(crate) fn pinned_model(
    adapter: AgentAdapterV1,
    model: Option<&AgentModelV1>,
) -> Result<&AgentModelV1, TaskError> {
    match adapter {
        AgentAdapterV1::CodexCli => crate::codex::pinned_model(model),
        AgentAdapterV1::ClaudeAgentSdk => crate::claude::pinned_model(model),
        AgentAdapterV1::Unknown(_) => Err(rejected("agent_adapter_unknown")),
    }
}

/// An adapter found present and intact before the run has any effect.
pub(crate) enum Prepared {
    Codex { cli_version: String },
    Claude(Box<crate::claude::Installation>),
}

pub(crate) fn prepare(
    adapter: AgentAdapterV1,
    claude: &crate::claude::InstallSource,
) -> Result<Prepared, TaskError> {
    Ok(match adapter {
        AgentAdapterV1::CodexCli => Prepared::Codex {
            cli_version: crate::codex::installation()?.version,
        },
        AgentAdapterV1::ClaudeAgentSdk => Prepared::Claude(Box::new(claude.resolve()?)),
        // An adapter this build does not have is never run.
        AgentAdapterV1::Unknown(_) => return Err(rejected("agent_adapter_unknown")),
    })
}

impl Prepared {
    /// The source's canonical instructions this adapter hands to its agent.
    /// The Codex CLI reads the copy's own `AGENTS.md` itself; the Claude
    /// sidecar reads no project file on its own, so the runtime takes them
    /// from the copy (still the commit's tree) and passes them as instructions.
    pub(crate) fn instructions(
        &self,
        names: &std::collections::BTreeSet<String>,
        workspace: &Path,
        scope: &[String],
    ) -> Result<Vec<Instruction>, TaskError> {
        match self {
            Self::Codex { .. } => Ok(Vec::new()),
            Self::Claude(_) => instructions(names, workspace, scope),
        }
    }

    /// The supervised invocation that changes the Task's copy.
    pub(crate) fn command(
        &self,
        task: &TaskSnapshotV1,
        dirs: &AgentDirs<'_>,
        run_dir: &Path,
        deadline: Instant,
    ) -> Result<Command, TaskError> {
        let receipt = run_dir.join("agent.supervisor.json");
        match self {
            Self::Codex { .. } => crate::codex::command(task, dirs, &receipt, deadline),
            Self::Claude(install) => crate::claude::command(
                task,
                install,
                dirs,
                &run_dir.join("agent-request.json"),
                &receipt,
                deadline,
            ),
        }
    }

    pub(crate) fn domain(&self) -> &'static str {
        match self {
            Self::Codex { .. } => crate::codex::AGENT_DOMAIN,
            Self::Claude(_) => crate::claude::AGENT_DOMAIN,
        }
    }

    /// A compact account of what the agent's output stream says.
    pub(crate) fn events(&self, stdout: &[u8]) -> Value {
        match self {
            Self::Codex { .. } => crate::codex::summarize_events(stdout),
            Self::Claude(_) => crate::claude::summarize_events(stdout),
        }
    }

    /// The Task's failure when the agent step did not complete. An adapter
    /// that names its reason has it carried after `agent_failed:`.
    pub(crate) fn failure(&self, exit_code: Option<i32>, events: &Value) -> Result<(), TaskError> {
        match self {
            Self::Codex { .. } if exit_code == Some(0) => Ok(()),
            Self::Codex { .. } => Err(rejected("agent_failed")),
            Self::Claude(_) => match crate::claude::failure(exit_code, events) {
                None => Ok(()),
                Some(reason) => Err(rejected(format!("agent_failed:{reason}"))),
            },
        }
    }

    /// The review's account of the agent: which adapter and version ran, the
    /// model the request pinned against what the agent reported, and the
    /// summary of its stream.
    pub(crate) fn review(
        &self,
        model: &AgentModelV1,
        events: Value,
        instructions: &[Instruction],
    ) -> Value {
        let model = crate::codex::model_record(model, &events);
        match self {
            Self::Codex { cli_version } => json!({
                "adapter": "codex_cli", "cli_version": cli_version, "model": model, "events": events,
            }),
            Self::Claude(install) => json!({
                "adapter": crate::claude::ADAPTER, "cli_version": install.record["claude_code_version"],
                "sidecar": install.record, "model": model, "events": events,
                // What was handed to the agent as the project's instructions.
                "instructions": instructions.iter().map(|file| json!({
                    "path": file.path, "applies_to": file.applies_to,
                    "sha256": file.sha256, "bytes": file.text.len(),
                })).collect::<Vec<_>>(),
            }),
        }
    }
}
