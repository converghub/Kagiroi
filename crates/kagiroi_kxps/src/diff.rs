use crate::spec::KxpsSpec;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KxpsDiffSummary {
    pub changed: bool,
}

pub fn diff_specs(before: &KxpsSpec, after: &KxpsSpec) -> Result<KxpsDiffSummary> {
    let changed = before.version != after.version
        || before.principal.len() != after.principal.len()
        || before.namespace_acl.len() != after.namespace_acl.len()
        || before.pool.len() != after.pool.len()
        || before.device.len() != after.device.len()
        || before.channel.len() != after.channel.len()
        || before.influence.len() != after.influence.len();

    Ok(KxpsDiffSummary { changed })
}
