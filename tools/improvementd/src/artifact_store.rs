use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

pub fn ensure_artifact_store(path: &Path, dry_run: bool) -> Result<()> {
    if dry_run {
        println!("[dry-run] mkdir -p {}", path.display());
        return Ok(());
    }
    fs::create_dir_all(path)
        .with_context(|| format!("failed to create artifact dir: {}", path.display()))?;
    Ok(())
}
