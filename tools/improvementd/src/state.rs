use crate::config::ServeConfig;
use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct ImprovementState {
    pub config: ServeConfig,
}

impl ImprovementState {
    pub fn new(config: ServeConfig) -> Self {
        Self { config }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    ContextCollecting,
    Running,
    Completed,
    Failed,
}

impl JobState {
    pub fn parse(input: &str) -> Result<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "queued" => Ok(Self::Queued),
            "context_collecting" => Ok(Self::ContextCollecting),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            other => Err(anyhow!("unsupported job state: {other}")),
        }
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        match (self, next) {
            (Self::Queued, Self::ContextCollecting) => true,
            (Self::ContextCollecting, Self::Running) => true,
            (Self::Running, Self::Completed) => true,
            (Self::Queued, Self::Failed)
            | (Self::ContextCollecting, Self::Failed)
            | (Self::Running, Self::Failed) => true,
            (current, target) => current == target,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::ContextCollecting => "context_collecting",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MutationClass {
    Tunable,
    OrchestratorConfig,
    LibOsPatch,
    #[default]
    ToolingPatch,
    KxpsDiff,
    FreeFormKernelPatch,
}

impl MutationClass {
    pub fn parse(input: &str) -> Result<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "tunable" => Ok(Self::Tunable),
            "orchestratorconfig" | "orchestrator_config" => Ok(Self::OrchestratorConfig),
            "libospatch" | "libos_patch" => Ok(Self::LibOsPatch),
            "toolingpatch" | "tooling_patch" => Ok(Self::ToolingPatch),
            "kxpsdiff" | "kxps_diff" => Ok(Self::KxpsDiff),
            "freeformkernelpatch" | "free_form_kernel_patch" => Ok(Self::FreeFormKernelPatch),
            other => Err(anyhow!("unsupported mutation class: {other}")),
        }
    }
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GateDecision {
    Allow,
    AllowWithHuman,
    Deny,
}

impl GateDecision {
    pub fn parse(input: &str) -> Result<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "allow" => Ok(Self::Allow),
            "allowwithhuman" | "allow_with_human" => Ok(Self::AllowWithHuman),
            "deny" => Ok(Self::Deny),
            other => Err(anyhow!("unsupported gate decision: {other}")),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::AllowWithHuman => "allow_with_human",
            Self::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub job_id: String,
    pub title: String,
    pub symptom_query: String,
    #[serde(default)]
    pub mutation_class: MutationClass,
    #[serde(default)]
    pub target_arch: Option<String>,
    #[serde(default = "default_priority")]
    pub priority: u32,
    pub state: JobState,
    pub created_at_unix_ms: u128,
    #[serde(default)]
    pub updated_at_unix_ms: u128,
}

impl JobRecord {
    pub fn new(
        job_id: String,
        title: String,
        symptom_query: String,
        mutation_class: MutationClass,
        target_arch: Option<String>,
        priority: u32,
        state: JobState,
    ) -> Self {
        let now = unix_ms_now();
        Self {
            job_id,
            title,
            symptom_query,
            mutation_class,
            target_arch,
            priority,
            state,
            created_at_unix_ms: now,
            updated_at_unix_ms: now,
        }
    }
}

const fn default_priority() -> u32 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobEvent {
    pub seq_no: u64,
    pub ts_ms: u128,
    pub job_id: String,
    pub actor: String,
    pub from_state: String,
    pub to_state: String,
    pub note: String,
}

impl JobEvent {
    pub fn new(
        seq_no: u64,
        job_id: String,
        actor: String,
        from_state: JobState,
        to_state: JobState,
        note: String,
    ) -> Self {
        Self {
            seq_no,
            ts_ms: unix_ms_now(),
            job_id,
            actor,
            from_state: from_state.as_str().to_string(),
            to_state: to_state.as_str().to_string(),
            note,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImprovementTelemetryRecord {
    pub version: u32,
    pub ts_ms: u64,
    pub attempt: u32,
    pub phase: String,
    pub change_surface: String,
    pub approval_mode: String,
    pub blocked: bool,
    pub summary: String,
}

pub fn unix_ms_now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}
