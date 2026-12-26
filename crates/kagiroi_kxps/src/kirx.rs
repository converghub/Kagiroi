use crate::spec::KxpsSpec;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KirxDocument {
    pub spec_version: u32,
}

pub fn build_kirx(spec: &KxpsSpec) -> Result<KirxDocument> {
    if spec.version == 0 {
        bail!("invalid spec version: 0")
    }
    Ok(KirxDocument {
        spec_version: spec.version,
    })
}
