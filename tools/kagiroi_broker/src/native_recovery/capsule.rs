//! The signed native Cargo capsule of a stopped owner, shared by the capture
//! and docgen resource recoveries. Only the exact signed directory and
//! executable are removed; a replaced directory, a foreign entry or a changed
//! executable is preserved and rejected.
use crate::{fsio, native_resources::Resources, protected_data as data};
use std::{fs, io, path::Path};

fn missing(lane: &str, what: &str) -> io::Error {
    data::invalid(&format!("native_{lane}_{what}"))
}

/// `absent`, `empty_directory` or `file_present` for the signed capsule.
pub(super) fn state(resources: &Resources, lane: &str) -> io::Result<&'static str> {
    let capsule = resources
        .cargo_capsule
        .as_ref()
        .ok_or_else(|| missing(lane, "resource_capsule_missing"))?;
    if !fsio::lexists(&capsule.directory.path) {
        return Ok("absent");
    }
    if !capsule.directory.unchanged(true) {
        return Err(missing(lane, "capsule_directory_replaced"));
    }
    if fsio::lexists(&capsule.path) {
        capsule.verify_before_exec()?;
        return Ok("file_present");
    }
    if fs::read_dir(&capsule.directory.path)?
        .next()
        .transpose()?
        .is_some()
    {
        return Err(missing(lane, "capsule_directory_foreign_entry"));
    }
    Ok("empty_directory")
}

/// Remove the exact capsule, with `fence` before and after every effect.
pub(super) fn remove(
    resources: &Resources,
    owner: &Path,
    lane: &str,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    Resources::from_value(&resources.value(), owner)?;
    let capsule = resources
        .cargo_capsule
        .as_ref()
        .ok_or_else(|| missing(lane, "resource_capsule_missing"))?;
    fence()?;
    if state(resources, lane)? == "file_present" {
        fs::remove_file(&capsule.path)?;
        fsio::fsync_dir(&capsule.directory.path)?;
    }
    fence()?;
    if state(resources, lane)? == "empty_directory" {
        fs::remove_dir(&capsule.directory.path)?;
    }
    fsio::fsync_dir(owner)?;
    fence()?;
    if state(resources, lane)? != "absent" {
        return Err(missing(lane, "resource_cleanup_incomplete"));
    }
    Ok(())
}
