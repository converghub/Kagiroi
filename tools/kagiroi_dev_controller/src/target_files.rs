use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{
    ffi::{CString, OsStr},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::Component,
    sync::atomic::{AtomicU64, Ordering},
};
static TARGET_DELETE_QUARANTINE_NONCE: AtomicU64 = AtomicU64::new(1);
fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

include!("../../../xtask/src/cmd/autogenesis/target/identity.rs");
