//! The DevelopmentCycle current pointer: which completed owner the last cycle
//! of an artifact root ended with.
//!
//! This is a subset of the checks finalize makes
//! (`history::validate_pointer_value`), made before a cycle runs: a pointer
//! that is [`Pointer::Invalid`] here would be rejected after the workload.
//! It is decided by structure and by the references it binds. A pointer whose
//! owner names no custody record this broker writes is invalid; it is never
//! repaired, moved or read as another format.

use super::{history, snapshot};
use crate::{fsio, protected_data as data, scheduler};
use serde_json::Value;
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const NAME: &str = "broker-process-exit-current.json";
const TERMINAL_SCHEMA: &str = "kagiroi.build_flight_broker.terminal.v2";
const MAX_BYTES: usize = 64 * 1024;
const INVALID: &str = "development_history_pointer_invalid";

#[derive(Debug)]
pub enum Pointer {
    Absent,
    /// The pointer; every reference it holds binds existing bytes, and its
    /// owner completed.
    Bound(Value),
    Invalid(String),
}

pub fn path(artifact: &Path) -> PathBuf {
    artifact.join(NAME)
}

pub fn read(workspace: &Path, artifact: &Path) -> Pointer {
    let path = path(artifact);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Pointer::Absent,
        Err(error) => Pointer::Invalid(format!("development_history_pointer_unreadable: {error}")),
        Ok(metadata) => match checked(workspace, &path, metadata.mode()) {
            Ok(value) => Pointer::Bound(value),
            Err(error) => Pointer::Invalid(error.to_string()),
        },
    }
}

fn checked(workspace: &Path, path: &Path, mode: u32) -> io::Result<Value> {
    let bytes = fsio::stable_read(path, MAX_BYTES, &[1], Some(mode & 0o7777))
        .map_err(|_| data::invalid(INVALID))?;
    let value = data::unique_json(&bytes).map_err(|_| data::invalid(INVALID))?;
    if !history::pointer_form(&value) {
        return Err(data::invalid(INVALID));
    }
    let terminal = history::bound(workspace, &value["final_broker_terminal"], true)?;
    history::bound(workspace, &value["snapshot_manifest"], false)?;
    let owner = terminal.path.parent();
    let owner_artifacts = owner.and_then(Path::parent).and_then(Path::parent);
    let (Some(owner), Some(owner_artifacts)) = (owner, owner_artifacts) else {
        return Err(data::invalid(
            "development_history_terminal_not_canonical_owner",
        ));
    };
    if terminal.path.file_name() != Some(std::ffi::OsStr::new("terminal.json"))
        || owner_artifacts != workspace.join("out/run/build-broker/owner-artifacts-v2")
    {
        return Err(data::invalid(
            "development_history_terminal_not_canonical_owner",
        ));
    }
    let record = terminal.json()?;
    if record["schema"] != TERMINAL_SCHEMA
        || record["process_custody"]["terminal_path"]
            != scheduler::supervision_paths(owner)
                .terminal
                .to_string_lossy()
                .as_ref()
    {
        return Err(data::invalid(
            "development_history_terminal_custody_unknown",
        ));
    }
    if record["role"] != "owner" || record["complete"] != true {
        return Err(data::invalid(
            "development_history_terminal_not_complete_owner",
        ));
    }
    snapshot::resolve(workspace, &value["snapshot_path"])?;
    Ok(value)
}
