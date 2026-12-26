use crate::kirx::KirxDocument;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SolverResult {
    pub status: String,
}

pub fn solve(_kirx: &KirxDocument) -> Result<SolverResult> {
    Ok(SolverResult {
        status: "stub".to_string(),
    })
}
