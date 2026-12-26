//! The files a tool call may name.
//!
//! A path in a tool call is the caller's text, and the caller is an AI that may
//! be repeating text from somewhere else. A path is accepted only when it stays
//! inside one directory of the repository the bridge was started in.
use anyhow::{Context, Result, bail, ensure};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

/// The repository: the bridge is started at its root, as its default paths
/// (`.agents`, `out/logs`) already assume.
pub(crate) fn repository_root() -> Result<PathBuf> {
    std::env::current_dir()
        .and_then(|directory| directory.canonicalize())
        .context("the bridge has no usable working directory")
}

/// Resolves `raw` to a path below `<root>/<area>` that passes through no
/// symbolic link. The path itself need not exist.
pub(crate) fn resolve_below(root: &Path, area: &str, raw: &Path) -> Result<PathBuf> {
    let refused = || format!("path must be inside {area} of this repository");
    let relative = if raw.is_absolute() {
        raw.strip_prefix(root).ok().with_context(refused)?
    } else {
        raw
    };
    let mut names = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => names.push(name),
            Component::CurDir => {}
            _ => bail!("{}: `..` is not accepted", refused()),
        }
    }
    ensure!(
        names.len() > 1 && names[0] == area,
        "{}: {}",
        refused(),
        raw.display()
    );

    let mut resolved = root.to_path_buf();
    let last = names.len() - 1;
    for (index, name) in names.into_iter().enumerate() {
        resolved.push(name);
        match fs::symlink_metadata(&resolved) {
            Ok(found) => ensure!(
                !found.file_type().is_symlink() && (index == last || found.is_dir()),
                "{} is a symbolic link or not a directory",
                resolved.display()
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("cannot check {}", resolved.display()));
            }
        }
    }
    Ok(resolved)
}

/// Reads a record file; `None` when nothing is there. Any other failure to read
/// is an error, so an unreadable file is never replaced by a new one.
pub(crate) fn read_record(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Adds `addition` at the end of an existing record file.
pub(crate) fn append_record(path: &Path, addition: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .append(true)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    file.write_all(addition.as_bytes())?;
    Ok(())
}

/// Makes a record file, only where nothing is, not even a dangling link.
pub(crate) fn create_record(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    file.write_all(content.as_bytes())?;
    Ok(())
}
