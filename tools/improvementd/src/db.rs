use anyhow::{Context, Result};
use std::fs::{self, OpenOptions};
use std::path::Path;

pub fn ensure_sqlite_file(path: &Path, dry_run: bool) -> Result<()> {
    ensure_parent_dir(path, dry_run)?;
    if dry_run {
        println!("[dry-run] touch {}", path.display());
        return Ok(());
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("failed to initialize sqlite file: {}", path.display()))?;
    Ok(())
}

fn ensure_parent_dir(path: &Path, dry_run: bool) -> Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    if dry_run {
        println!("[dry-run] mkdir -p {}", parent.display());
        return Ok(());
    }
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create parent dir: {}", parent.display()))?;
    Ok(())
}
