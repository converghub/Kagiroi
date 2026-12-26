//! Native DevelopmentCycle publication and observation contracts.
//! These records describe host diagnostics, never descendant containment.

use crate::protected_data as data;
pub mod history;
pub mod parent;
pub mod plan;
pub mod pointer;
mod reuse;
pub mod session;
pub mod snapshot;
pub mod source;
pub mod writer;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

mod command;
pub use command::artifact_root;
pub(crate) use command::clean_live_owner;
pub use command::{cargo_runs_tool, command_plan_only, prebuilt_owner, prebuilt_tool};

#[derive(Clone, Debug)]
pub struct Context {
    pub workspace: PathBuf,
    pub artifact: PathBuf,
    pub owner_root: PathBuf,
    pub action: String,
    pub epoch: u64,
    pub nonce: String,
    pub admission_generation: String,
    pub owner_episode_digest: String,
    pub semantic_env_digest: String,
}
impl Context {
    pub fn broker_context(&self) -> serde_json::Value {
        serde_json::json!({"action_id":format!("sha256:{}",self.action),"owner_episode_digest":self.owner_episode_digest,"semantic_env_digest":self.semantic_env_digest,"source_generation":format!("sha256:{}",self.admission_generation)})
    }
}
pub const NATIVE_REASON: &str = "NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF";

#[derive(Clone, Debug)]
pub struct Evidence {
    pub parent: serde_json::Value,
    pub writer: serde_json::Value,
    pub transition: serde_json::Value,
}
impl Default for Evidence {
    fn default() -> Self {
        Self {
            parent: serde_json::json!({"required":false,"accepted":false,"path":"","digest":""}),
            writer: serde_json::json!({"required":false,"path_digest":"","lease_bound":false}),
            transition: crate::docgen::Evidence::default().transition,
        }
    }
}
pub fn cycle_id(value: &serde_json::Value) -> bool {
    value.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}
