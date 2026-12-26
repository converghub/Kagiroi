//! Complete compiled-source binding for the read-only kernel inventory report.
//! This is test/diagnostic provenance, never acceptance or release authority.
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

pub(crate) const INPUTS: &[(&str, &[u8])] = &[
    (
        "xtask/src/cmd/boundary_policy/source_checks.rs",
        include_bytes!("source_checks.rs"),
    ),
    (
        "xtask/src/cmd/boundary_policy/source_io.rs",
        include_bytes!("source_io.rs"),
    ),
    (
        "xtask/src/cmd/boundary_policy/collector_sources.rs",
        include_bytes!("collector_sources.rs"),
    ),
];

pub(crate) fn verify(root: &Path) -> Result<serde_json::Value, String> {
    let mut records = Vec::new();
    for (relative, compiled) in INPUTS {
        let path = root.join(relative);
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("KERNEL_INVENTORY_COLLECTOR_SOURCE_UNAVAILABLE:{relative}:{e}"))?;
        if !metadata.is_file() || metadata.len() != compiled.len() as u64 {
            return Err(format!(
                "KERNEL_INVENTORY_COLLECTOR_SOURCE_STALE:{relative}"
            ));
        }
        let file = std::fs::File::open(&path)
            .map_err(|e| format!("KERNEL_INVENTORY_COLLECTOR_SOURCE_UNAVAILABLE:{relative}:{e}"))?;
        let mut actual = Vec::with_capacity(compiled.len());
        file.take(compiled.len() as u64 + 1)
            .read_to_end(&mut actual)
            .map_err(|e| format!("KERNEL_INVENTORY_COLLECTOR_SOURCE_UNAVAILABLE:{relative}:{e}"))?;
        if actual != *compiled {
            return Err(format!(
                "KERNEL_INVENTORY_COLLECTOR_SOURCE_STALE:{relative}"
            ));
        }
        let digest = format!("{:x}", Sha256::digest(&actual));
        records.push(serde_json::json!({"path":relative,"digest":digest,"compiled_digest":digest}));
    }
    Ok(serde_json::Value::Array(records))
}
