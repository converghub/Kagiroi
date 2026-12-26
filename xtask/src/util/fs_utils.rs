use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

pub fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<bool> {
    let unchanged = fs::read(path)
        .map(|current| current == bytes)
        .unwrap_or(false);
    if unchanged {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory: {}", parent.display()))?;
    }
    fs::write(path, bytes).with_context(|| format!("failed to write file: {}", path.display()))?;
    Ok(true)
}

pub fn copy_file(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory: {}", parent.display()))?;
    }
    fs::copy(src, dst).with_context(|| {
        format!(
            "failed to copy file: {} -> {}",
            src.display(),
            dst.display()
        )
    })?;
    Ok(())
}
