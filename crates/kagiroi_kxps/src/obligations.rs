use crate::kirx::KirxDocument;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ObligationCheck {
    pub name: String,
    pub passed: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ObligationReport {
    pub checks: Vec<ObligationCheck>,
}

pub fn evaluate_obligations(_kirx: &KirxDocument) -> Result<ObligationReport> {
    Ok(ObligationReport {
        checks: vec![ObligationCheck {
            name: "kxps.module.split.stub".to_string(),
            passed: true,
        }],
    })
}
