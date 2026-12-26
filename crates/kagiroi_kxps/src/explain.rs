use crate::obligations::ObligationReport;
use crate::solver::SolverResult;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ExplainSnapshot {
    pub summary: String,
}

pub fn build_explain(
    solution: &SolverResult,
    obligations: &ObligationReport,
) -> Result<ExplainSnapshot> {
    Ok(ExplainSnapshot {
        summary: format!(
            "status={} obligations={}",
            solution.status,
            obligations.checks.len()
        ),
    })
}
