//! The broker runs Cargo with the compiler that `rust-toolchain.toml` names.
//! This module refuses a caller's setting that would replace the compiler or
//! put a wrapper in front of it: an environment variable, or a key of a Cargo
//! config file that Cargo reads for the checkout.

use crate::{cargo_tool, envscan::Env, protected_data as data};
use std::fs;
use std::io::{self, Read};
use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Environment that selects a rustc wrapper.
pub const WRAPPER_ENV: &[&str] = &[
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
];
/// Environment that replaces the compiler Cargo runs.
pub const COMPILER_ENV: &[&str] = &["RUSTC", "CARGO_BUILD_RUSTC"];

/// A typed refusal. [`Refusal::reason`] is its stable token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A non-empty wrapper variable.
    AmbientWrapper(&'static str),
    /// The compiler itself would be replaced (`RUSTC`, `CARGO_BUILD_RUSTC`
    /// or a Cargo config `build.rustc*` key).
    CompilerOverride(String),
    /// A Cargo config file the child would read cannot be observed
    /// (unreadable, oversized, not UTF-8, or using `include`).
    CargoConfigUnobservable,
}
impl Refusal {
    pub fn reason(&self) -> String {
        let token = match self {
            Self::AmbientWrapper(key) => format!("ambient_wrapper:{key}"),
            Self::CompilerOverride(key) => format!("compiler_override:{key}"),
            Self::CargoConfigUnobservable => "cargo_config_unobservable".into(),
        };
        format!("compiler_wrapper_{token}")
    }
}

/// Refuses a compiler wrapper in `env`.
pub(crate) fn refuse_ambient_wrapper(env: &Env) -> Result<(), Refusal> {
    // Every occurrence counts: a raw environment may repeat a name.
    for key in WRAPPER_ENV {
        if env
            .iter()
            .any(|(name, value)| name.as_slice() == key.as_bytes() && !value.is_empty())
        {
            return Err(Refusal::AmbientWrapper(*key));
        }
    }
    Ok(())
}

fn refuse_compiler_env(env: &Env) -> Result<(), Refusal> {
    for key in COMPILER_ENV {
        if env
            .iter()
            .any(|(name, value)| name.as_slice() == key.as_bytes() && !value.is_empty())
        {
            return Err(Refusal::CompilerOverride((*key).into()));
        }
    }
    Ok(())
}

/// The compiler settings of every request, also for a child that is not Cargo:
/// it may run Cargo later.
pub fn admit_request_env(env: &Env) -> Result<(), Refusal> {
    refuse_ambient_wrapper(env)?;
    refuse_compiler_env(env)
}
/// `[build]` keys that replace the compiler or put a wrapper in front of it
/// (Cargo config reference: `build.rustc`, `build.rustc-wrapper`,
/// `build.rustc-workspace-wrapper`), with the refusal name of each.
const BUILD_COMPILER_KEYS: &[(&str, &str)] = &[
    ("rustc", "build.rustc"),
    ("rustc-wrapper", "build.rustc-wrapper"),
    ("rustc-workspace-wrapper", "build.rustc-workspace-wrapper"),
];
/// `[env]` names that would hand another compiler or wrapper to the
/// processes Cargo runs (build scripts probe `$RUSTC`; rustc invocations
/// see the wrapper variables), refused with or without `force`.
const ENV_COMPILER_KEYS: &[(&str, &str)] = &[
    ("RUSTC", "env.RUSTC"),
    ("CARGO_BUILD_RUSTC", "env.CARGO_BUILD_RUSTC"),
    ("RUSTC_WRAPPER", "env.RUSTC_WRAPPER"),
    ("CARGO_BUILD_RUSTC_WRAPPER", "env.CARGO_BUILD_RUSTC_WRAPPER"),
    ("RUSTC_WORKSPACE_WRAPPER", "env.RUSTC_WORKSPACE_WRAPPER"),
    (
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
        "env.CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    ),
];
const MAX_CARGO_CONFIG: usize = 1 << 20;

/// Refuses a child whose compiler would not be the observed toolchain
/// `rustc`: a non-empty `RUSTC` / `CARGO_BUILD_RUSTC`, or, in a Cargo
/// config file Cargo reads for `root` (the checkout's and each ancestor's
/// `.cargo/config(.toml)`, then `$CARGO_HOME/config(.toml)`), a [`BUILD_COMPILER_KEYS`] key or an
/// [`ENV_COMPILER_KEYS`] name in `[env]`. Each file is parsed as TOML
/// (quoted and escaped keys, dotted keys, table headers and inline tables
/// all name the same structured key); a file that does not parse, uses
/// `include`, or gives `build` / `env` a non-table value is unobservable,
/// never read as "no override". `--config` arguments are the caller's argv
/// and are not seen here.
pub fn refuse_compiler_override(root: &Path, env: &Env) -> Result<(), Refusal> {
    refuse_compiler_env(env)?;
    let lookup = |name: &str| {
        env.iter()
            .rev()
            .find(|(n, v)| n.as_slice() == name.as_bytes() && !v.is_empty())
            .map(|(_, v)| PathBuf::from(std::ffi::OsStr::from_bytes(v)))
    };
    // Cargo's own order: `CARGO_HOME`, else `$HOME/.cargo`, else the
    // account home's `.cargo`.
    let home = match lookup("CARGO_HOME") {
        Some(home) => home,
        None => lookup("HOME")
            .or_else(|| cargo_tool::account_home().ok())
            .ok_or(Refusal::CargoConfigUnobservable)?
            .join(".cargo"),
    };
    if !home.is_absolute() {
        return Err(Refusal::CargoConfigUnobservable);
    }
    let mut candidates = Vec::new();
    for dir in root.ancestors() {
        candidates.push(dir.join(".cargo/config"));
        candidates.push(dir.join(".cargo/config.toml"));
    }
    candidates.push(home.join("config"));
    candidates.push(home.join("config.toml"));
    for path in candidates {
        // Absent is the only "nothing here": any other failure, a dangling
        // link, a FIFO or an oversized file is unobservable.
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(Refusal::CargoConfigUnobservable),
            Ok(_) => {}
        }
        let bytes =
            read_bounded(&path, MAX_CARGO_CONFIG).map_err(|_| Refusal::CargoConfigUnobservable)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Refusal::CargoConfigUnobservable)?;
        if let Some(key) = cargo_config_compiler_key(text)? {
            return Err(Refusal::CompilerOverride(key.into()));
        }
    }
    Ok(())
}

/// One Cargo config text as Cargo's TOML parser reads it. A text that does
/// not parse, or that pulls in other files with `include`, is unobservable.
fn cargo_config_table(text: &str) -> Result<toml::Table, Refusal> {
    let table: toml::Table = toml::from_str(text).map_err(|_| Refusal::CargoConfigUnobservable)?;
    if table.contains_key("include") {
        return Err(Refusal::CargoConfigUnobservable);
    }
    Ok(table)
}

/// The sub-table `name` of a parsed config: absent is `None`; a value that
/// is not a table is not what Cargo accepts there, so it is unobservable.
fn config_section<'a>(
    table: &'a toml::Table,
    name: &str,
) -> Result<Option<&'a toml::Table>, Refusal> {
    match table.get(name) {
        None => Ok(None),
        Some(toml::Value::Table(section)) => Ok(Some(section)),
        Some(_) => Err(Refusal::CargoConfigUnobservable),
    }
}

/// The first compiler-replacing key of one Cargo config text.
pub(crate) fn cargo_config_compiler_key(text: &str) -> Result<Option<&'static str>, Refusal> {
    let table = cargo_config_table(text)?;
    if let Some(build) = config_section(&table, "build")? {
        for (key, name) in BUILD_COMPILER_KEYS {
            if build.contains_key(*key) {
                return Ok(Some(name));
            }
        }
    }
    if let Some(section) = config_section(&table, "env")? {
        for (key, name) in ENV_COMPILER_KEYS {
            if section.contains_key(*key) {
                return Ok(Some(name));
            }
        }
    }
    Ok(None)
}

/// Reads at most `max` bytes of a regular file, following links as Cargo
/// does. The file is opened once with `O_NONBLOCK` (a FIFO or device swapped
/// in never blocks the open), its kind is taken from that same descriptor,
/// and the read itself is capped at `max + 1` bytes.
fn read_bounded(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > max as u64 {
        return Err(data::invalid("compiler_wrapper_input_not_admissible"));
    }
    let mut bytes = Vec::new();
    (&file).take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(data::invalid("compiler_wrapper_input_oversized"));
    }
    Ok(bytes)
}

/// An io error carrying a refusal's reason, for io::Result callers.
pub fn io_error(refusal: &Refusal) -> io::Error {
    data::invalid(&refusal.reason())
}

#[cfg(test)]
mod tests;
