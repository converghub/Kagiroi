//! The source contexts a flight hands its child (#239 K3-2b) and the cargo
//! target runner that turns a launch grant into the descriptor of the
//! executable cargo starts.
//!
//! A flight child that is this checkout's prebuilt xtask or development
//! controller gets a sealed descriptor at descriptor 197; a `cargo run` of
//! either (`cargo xt` included) gets a sealed launch grant at descriptor 196
//! and `CARGO_TARGET_<HOST>_RUNNER=<this executable> --source-context-runner`,
//! so cargo starts the built binary through [`run_runner`], which hashes it,
//! seals its descriptor and execs it with that descriptor at 197. Both are
//! role `controller_checkout`, root = the flight's checkout, view
//! `kagiroi.source_view.git_generation.v1` = the flight's fenced source
//! generation, attempt = the action id and the owner nonce, access = the
//! whole checkout. Nothing else is issued: `cargo test` gets no runner (the
//! test executables keep the cargo test declaration until K3-2c/K3-2d issue
//! test views), and a root without the controller checkout shape gets
//! nothing.
//!
//! The descriptor is added after the action identity is computed: it is not
//! an input of the action. The handoff variables a caller passes are
//! `broker_internal_ignored` (execution-input contract) and are removed from
//! the child environment; the numbers 196/197 a caller passes are closed at
//! the broker's entry ([`release_inherited_handoffs`]).
//!
//! All of this is `acceptance_eligible=false`, `release_proof=false`.

use crate::envscan::Env;
use autogenesis_core::source_context::launch::{self, LaunchGrant, Sealed};
use autogenesis_core::source_context::{
    self as context, ContextRequest, DESCRIPTOR_FD, GRANT_ENV, GRANT_FD, SourceContextError,
    SourceRole, ViewKind, ViewRequest,
};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The argument that selects the target runner mode of the broker entry.
pub const RUNNER_SWITCH: &str = "--source-context-runner";
pub const ISOLATED_TEST_RUNNER_SWITCH: &str = "--isolated-input-test-runner";
/// The handoff variables of a source context, removed from every flight
/// child environment before the flight adds its own.
pub const HANDOFF_ENV: [&str; 2] = [context::DESCRIPTOR_ENV, GRANT_ENV];
/// The exit status of a refused runner launch.
pub const RUNNER_REFUSED_EXIT: i32 = 78;
/// The record of an issued handoff in the owner root.
pub const RECORD: &str = "source-context-handoff.v1.json";

/// What a flight child is, for the source context it gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    /// The checkout's prebuilt xtask or controller: the canonical path
    /// below the flight's checkout that the command names.
    Prebuilt(PathBuf),
    /// A `cargo run` of xtask or of the controller; `alias` for `cargo xt`.
    CargoRun { alias: bool },
}

/// A typed refusal to issue or to launch: a fixed `source_context_*` code
/// and its detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: String,
    pub detail: String,
}

impl Refusal {
    fn new(code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
        }
    }
}

impl From<SourceContextError> for Refusal {
    fn from(error: SourceContextError) -> Self {
        Self::new(error.code().as_str(), error.detail())
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.code, self.detail)
    }
}

/// The shape of the flight child `command` (started in `repo_root`), or
/// `None` when it gets no source context. A root that is not a controller
/// checkout (a foreign repository) gets none; one whose shape cannot be
/// read is refused. In a controller checkout, a command of an issued shape
/// whose executable or manifest is not, by construction, this checkout's is
/// refused before the child: issuing is limited to
/// launch shapes bound to the checkout, not widened by later checks.
pub fn shape(repo_root: &Path, command: &[Vec<u8>]) -> Result<Option<Shape>, Refusal> {
    enum Found<'a> {
        Prebuilt(&'static [u8]),
        CargoRun(&'a [Vec<u8>]),
    }
    let found = if let Some(tool) = crate::devcycle::prebuilt_tool(command) {
        Found::Prebuilt(tool)
    } else if crate::devcycle::cargo_runs_tool(command)
        .map_err(|error| Refusal::new("source_context_launch_shape_invalid", error.to_string()))?
    {
        Found::CargoRun(command)
    } else {
        return Ok(None);
    };
    if !context::is_controller_checkout(repo_root)? {
        return Ok(None);
    }
    match found {
        Found::Prebuilt(tool) => prebuilt_in_checkout(repo_root, &command[0], tool).map(Some),
        Found::CargoRun(command) => cargo_run_arguments(command).map(Some),
    }
}

/// The prebuilt executable `first` names, required to be the checkout's own
/// file at `repo_root/<tool>`: the child starts in `repo_root`, so a relative
/// name resolves there; an absolute name must be that same path. Both are
/// resolved (`realpath`) and compared, so a path elsewhere ending in the same
/// suffix, or a link out of the checkout, is refused.
fn prebuilt_in_checkout(repo_root: &Path, first: &[u8], tool: &[u8]) -> Result<Shape, Refusal> {
    let named = Path::new(std::ffi::OsStr::from_bytes(first));
    let named = if named.is_absolute() {
        named.to_path_buf()
    } else {
        repo_root.join(named)
    };
    let expected = repo_root.join(std::ffi::OsStr::from_bytes(tool));
    let outside = |why: String| {
        Refusal::new(
            "source_context_prebuilt_outside_checkout",
            format!(
                "{} is not the checkout's {}: {why}",
                named.display(),
                expected.display()
            ),
        )
    };
    let resolved = fs::canonicalize(&named).map_err(|error| outside(error.to_string()))?;
    if resolved != expected {
        return Err(outside(format!("it resolves to {}", resolved.display())));
    }
    let metadata = fs::metadata(&resolved).map_err(|error| outside(error.to_string()))?;
    if !metadata.is_file() {
        return Err(outside("not a regular file".into()));
    }
    Ok(Shape::Prebuilt(resolved))
}

/// The cargo arguments of a `cargo run` / `cargo xt` shape that could make
/// Cargo build or run something other than this checkout's tool for this
/// host: a manifest path (refused; the manifest is the checkout's own, at
/// the child's start directory) and a target other than the host's. Cargo
/// global options that change the configuration (`--config`, `-C`, an
/// unknown alias) are refused before a flight by the command grammar
/// (`command::classify_cargo`).
fn cargo_run_arguments(command: &[Vec<u8>]) -> Result<Shape, Refusal> {
    let mut index = 1;
    if command
        .get(index)
        .is_some_and(|word| word.starts_with(b"+"))
    {
        index += 1;
    }
    while index < command.len() && command[index] != b"run" && command[index] != b"xt" {
        index += 1;
    }
    let alias = command.get(index).is_some_and(|word| word == b"xt");
    let host = host_triple()?;
    let mut targets = Vec::new();
    let mut words = command[index + 1..].iter();
    while let Some(word) = words.next() {
        let word = word.as_slice();
        if word == b"--" {
            break;
        }
        if word == b"--manifest-path" || word.starts_with(b"--manifest-path=") {
            return Err(Refusal::new(
                "source_context_cargo_manifest_path_forbidden",
                "a cargo run that is issued a source context builds the checkout's own manifest",
            ));
        }
        if word == b"--target" {
            targets.push(words.next().cloned().unwrap_or_default());
        } else if let Some(value) = word.strip_prefix(b"--target=") {
            targets.push(value.to_vec());
        }
    }
    for target in targets {
        if target != host.as_bytes() {
            return Err(Refusal::new(
                "source_context_cargo_target_not_host",
                format!(
                    "--target {} is not the host target {host} (the runner is set for the host target only)",
                    String::from_utf8_lossy(&target)
                ),
            ));
        }
    }
    Ok(Shape::CargoRun { alias })
}

/// The target triple of this host (the one the runner variable names).
pub fn host_triple() -> Result<&'static str, Refusal> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("linux", "aarch64") if cfg!(target_env = "gnu") => Ok("aarch64-unknown-linux-gnu"),
        ("linux", "x86_64") if cfg!(target_env = "gnu") => Ok("x86_64-unknown-linux-gnu"),
        (os, arch) => Err(Refusal::new(
            context::ErrorCode::PlatformUnverified.as_str(),
            format!("the cargo target runner on {os}/{arch}"),
        )),
    }
}

/// The cargo configuration variable naming the target runner of this host.
pub fn runner_env_name() -> Result<&'static str, Refusal> {
    Ok(match host_triple()? {
        "aarch64-apple-darwin" => "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER",
        "x86_64-apple-darwin" => "CARGO_TARGET_X86_64_APPLE_DARWIN_RUNNER",
        "aarch64-unknown-linux-gnu" => "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER",
        _ => "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
    })
}

/// The expanded `cargo xt` alias this shape assumes (`.cargo/config.toml`).
const XT_ALIAS: [&str; 4] = ["run", "--package", "xtask", "--"];
const MAX_CARGO_CONFIG: u64 = 1 << 20;

/// The Cargo configuration a `cargo run` in `repo_root` with `child_env`
/// would use, as far as it decides what is built and run: the build target
/// (`CARGO_BUILD_TARGET`, then the deepest config file with `build.target`)
/// must be the host's, and for `cargo xt` the alias (`CARGO_ALIAS_XT`, then
/// the deepest file with `alias.xt`) must be the checkout's
/// `run --package xtask --`. Config files: `.cargo/config` and
/// `.cargo/config.toml` of `repo_root` and its ancestors (deepest first),
/// then of the Cargo home. A file that cannot be read or parsed, or that
/// pulls in others with `include`, is refused.
fn check_cargo_config(
    repo_root: &Path,
    child_env: &Env,
    alias: bool,
    mut read: impl FnMut(&Path) -> Result<Option<toml::Table>, Refusal>,
) -> Result<(), Refusal> {
    let unobservable = |why: String| Refusal::new("source_context_cargo_config_unobservable", why);
    let host = host_triple()?;
    let lookup = |name: &str| {
        crate::envscan::lookup(child_env, name)
            .filter(|value| !value.is_empty())
            .map(|value| PathBuf::from(std::ffi::OsStr::from_bytes(value)))
    };
    if let Some(target) = crate::envscan::lookup(child_env, "CARGO_BUILD_TARGET")
        && target != host.as_bytes()
    {
        return Err(Refusal::new(
            "source_context_cargo_target_not_host",
            format!(
                "CARGO_BUILD_TARGET={} is not the host target {host}",
                String::from_utf8_lossy(target)
            ),
        ));
    }
    if alias && crate::envscan::lookup(child_env, "CARGO_ALIAS_XT").is_some() {
        return Err(Refusal::new(
            "source_context_cargo_alias_changed",
            "CARGO_ALIAS_XT is set; `cargo xt` is issued only as the checkout's alias",
        ));
    }
    let home = match lookup("CARGO_HOME") {
        Some(home) => home,
        None => lookup("HOME")
            .ok_or_else(|| unobservable("neither CARGO_HOME nor HOME is set".into()))?
            .join(".cargo"),
    };
    if !home.is_absolute() {
        return Err(unobservable(format!("{} is not absolute", home.display())));
    }
    let mut candidates = Vec::new();
    for dir in repo_root.ancestors() {
        candidates.push(dir.join(".cargo/config"));
        candidates.push(dir.join(".cargo/config.toml"));
    }
    candidates.push(home.join("config"));
    candidates.push(home.join("config.toml"));
    let mut target: Option<toml::Value> = None;
    let mut xt: Option<toml::Value> = None;
    for path in candidates {
        let Some(table) = read(&path)? else {
            continue;
        };
        if target.is_none() {
            target = table
                .get("build")
                .and_then(|build| build.get("target"))
                .cloned();
        }
        if xt.is_none() {
            xt = table
                .get("alias")
                .and_then(|aliases| aliases.get("xt"))
                .cloned();
        }
    }
    if crate::envscan::lookup(child_env, "CARGO_BUILD_TARGET").is_none()
        && let Some(target) = target
        && target.as_str() != Some(host)
    {
        return Err(Refusal::new(
            "source_context_cargo_target_not_host",
            format!("the Cargo config sets build.target = {target:?}, not the host target {host}"),
        ));
    }
    if alias {
        let words: Option<Vec<String>> = match &xt {
            Some(toml::Value::String(text)) => {
                Some(text.split_whitespace().map(str::to_string).collect())
            }
            Some(toml::Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().map(str::to_string))
                .collect(),
            _ => None,
        };
        if words.as_deref() != Some(&XT_ALIAS.map(str::to_string)[..]) {
            return Err(Refusal::new(
                "source_context_cargo_alias_changed",
                format!("alias.xt is {xt:?}, not `run --package xtask --`"),
            ));
        }
    }
    Ok(())
}

/// Check the isolated Cargo's configured target before granting the host runner.
/// Its environment is closed, and only configs visible inside its Seatbelt
/// profile participate. Never follow a link from a candidate file on the host.
#[cfg(target_os = "macos")]
pub fn check_isolated_test_target(
    workspace: &Path,
    cargo_home: &Path,
    readable: impl Fn(&Path) -> bool,
) -> Result<(), Refusal> {
    let env = vec![(
        b"CARGO_HOME".to_vec(),
        cargo_home.as_os_str().as_bytes().to_vec(),
    )];
    check_cargo_config(workspace, &env, false, |path| {
        if readable(path) {
            read_cargo_config(path, libc::O_NOFOLLOW_ANY)
        } else {
            Ok(None)
        }
    })
}

/// One Cargo config file: absent is `None`; anything but a readable regular
/// file within the bound that parses without `include` is refused. Opened
/// once, without waiting on a FIFO; the type and size come from the opened
/// descriptor and the read is bounded.
fn read_cargo_config(path: &Path, flags: i32) -> Result<Option<toml::Table>, Refusal> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let unobservable = |why: String| {
        Refusal::new(
            "source_context_cargo_config_unobservable",
            format!("{}:{why}", path.display()),
        )
    };
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | flags)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return match fs::symlink_metadata(path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                _ => Err(unobservable("a dangling link".into())),
            };
        }
        Err(error) => return Err(unobservable(error.to_string())),
    };
    let metadata = file
        .metadata()
        .map_err(|error| unobservable(error.to_string()))?;
    if !metadata.is_file() || metadata.len() > MAX_CARGO_CONFIG {
        return Err(unobservable("not a regular file within the bound".into()));
    }
    let mut bytes = Vec::new();
    file.take(MAX_CARGO_CONFIG + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| unobservable(error.to_string()))?;
    if bytes.len() as u64 > MAX_CARGO_CONFIG {
        return Err(unobservable("grew past the bound".into()));
    }
    let text = std::str::from_utf8(&bytes).map_err(|error| unobservable(error.to_string()))?;
    let table: toml::Table =
        toml::from_str(text).map_err(|error| unobservable(error.to_string()))?;
    if table.contains_key("include") {
        return Err(unobservable("include".into()));
    }
    Ok(Some(table))
}

/// What the flight knows about the child it issues a context to.
pub struct Facts<'a> {
    /// The flight's canonical checkout (the child's start directory).
    pub repo_root: &'a Path,
    /// The fenced source generation (64 lowercase hex).
    pub source_generation: &'a str,
    pub action: &'a str,
    pub owner_nonce: &'a str,
    /// The owner root (a private directory) the handoff is sealed in.
    pub private_dir: &'a Path,
    /// The broker executable the runner variable names.
    pub runner: &'a Path,
}

/// An issued handoff: the sealed file, the variables to add to the child
/// environment besides the handoff variable (the runner), and its record.
#[derive(Debug)]
pub struct Issued {
    pub sealed: Sealed,
    pub env: Env,
    pub record: Value,
}

fn request<'a>(facts: &'a Facts<'a>, view: &'a str) -> ContextRequest<'a> {
    ContextRequest {
        role: SourceRole::ControllerCheckout,
        root: facts.repo_root,
        view: ViewRequest::Attested {
            kind: ViewKind::GitGeneration,
            digest: view,
        },
        attempt_id: facts.action,
        attempt_nonce: facts.owner_nonce,
        read: &["."],
        write: &["."],
        write_external: &[],
    }
}

/// Seals the handoff for `shape` (see the module documentation). `child_env`
/// is the child environment without handoff variables; a runner variable
/// already in it is refused, not replaced.
pub fn issue(shape: &Shape, facts: &Facts<'_>, child_env: &Env) -> Result<Issued, Refusal> {
    if fs::canonicalize(facts.repo_root).ok().as_deref() != Some(facts.repo_root) {
        return Err(Refusal::new(
            "source_context_root_not_repo_root",
            format!("{} is not canonical", facts.repo_root.display()),
        ));
    }
    let view = format!("sha256:{}", facts.source_generation);
    let request = request(facts, &view);
    let (value, env, executable, runner_env) = match shape {
        Shape::Prebuilt(executable) => {
            let resolved = fs::canonicalize(executable).map_err(|error| {
                Refusal::new("source_context_prebuilt_changed", error.to_string())
            })?;
            if !executable.starts_with(facts.repo_root) || resolved != *executable {
                return Err(Refusal::new(
                    "source_context_prebuilt_changed",
                    format!(
                        "{} is no longer canonical in the checkout",
                        executable.display()
                    ),
                ));
            }
            let before = file_identity(executable)?;
            let (digest, opened) =
                context::checkout_executable_digest(executable).map_err(|error| {
                    Refusal::new("source_context_prebuilt_changed", error.to_string())
                })?;
            if metadata_identity(&opened) != before || file_identity(executable)? != before {
                return Err(Refusal::new(
                    "source_context_prebuilt_changed",
                    format!("{} changed while it was hashed", executable.display()),
                ));
            }
            (
                context::descriptor(&request, &digest)?,
                Env::new(),
                Some(executable.clone()),
                None,
            )
        }
        Shape::CargoRun { alias } => {
            check_cargo_config(facts.repo_root, child_env, *alias, |path| {
                read_cargo_config(path, 0)
            })?;
            let name = runner_env_name()?;
            if crate::envscan::lookup(child_env, name).is_some() {
                return Err(Refusal::new(
                    "source_context_runner_already_set",
                    format!("the request sets {name}; the flight's runner does not replace it"),
                ));
            }
            let runner = facts.runner.as_os_str().as_bytes();
            if !facts.runner.is_absolute() || runner.iter().any(u8::is_ascii_whitespace) {
                return Err(Refusal::new(
                    "source_context_runner_path_invalid",
                    format!(
                        "{} is not an absolute path without whitespace (cargo splits the runner value on whitespace)",
                        facts.runner.display()
                    ),
                ));
            }
            let mut value = runner.to_vec();
            value.push(b' ');
            value.extend_from_slice(RUNNER_SWITCH.as_bytes());
            (
                context::launch_grant(&request)?,
                vec![(name.as_bytes().to_vec(), value)],
                None,
                Some(name),
            )
        }
    };
    // The issued root is the flight's checkout itself (the plan and the
    // feedback reconcile resolve paths from that same root).
    if value.get("root").and_then(Value::as_str) != facts.repo_root.to_str() {
        return Err(Refusal::new(
            "source_context_root_not_repo_root",
            format!(
                "issued root {:?} is not the flight checkout {}",
                value.get("root"),
                facts.repo_root.display()
            ),
        ));
    }
    let sealed = launch::seal(&value, facts.private_dir)?;
    let record = json!({
        "schema": "kagiroi.build_broker.source_context_handoff.v1",
        "shape": match shape { Shape::Prebuilt(_) => "prebuilt", Shape::CargoRun { .. } => "cargo_run" },
        "slot": match sealed.slot() {
            launch::Slot::Descriptor => "descriptor",
            launch::Slot::Grant => "launch_grant",
        },
        "fd": sealed.slot().fd(),
        "env": sealed.slot().env(),
        "sha256": sealed.sha256(),
        "executable": executable,
        "runner_env": runner_env,
        "bytes": value,
        "issued_after_action_identity": true,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    });
    Ok(Issued {
        sealed,
        env,
        record,
    })
}

/// Closes the handoff numbers 196/197 this process inherited (a caller's
/// handoff is addressed to the caller; the flight hands its child its own,
/// and holds these numbers while it does). Called at the broker's entry,
/// before any thread or file of this process exists.
pub fn release_inherited_handoffs() {
    for fd in [DESCRIPTOR_FD, GRANT_FD] {
        // SAFETY: closing a descriptor number this process holds no handle
        // on (the entry has opened nothing yet).
        unsafe {
            libc::close(fd);
        }
    }
}

/// The identity of an executable file: what a replacement or a write
/// between hashing it and starting it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    dev: u64,
    ino: u64,
    size: u64,
    mode: u32,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

fn file_identity(path: &Path) -> Result<FileIdentity, Refusal> {
    let metadata = fs::metadata(path).map_err(|error| {
        Refusal::new(
            "source_context_runner_executable_unreadable",
            format!("{}:{error}", path.display()),
        )
    })?;
    if !metadata.is_file() {
        return Err(Refusal::new(
            "source_context_runner_executable_unreadable",
            format!("{}:not a regular file", path.display()),
        ));
    }
    Ok(metadata_identity(&metadata))
}

fn metadata_identity(metadata: &fs::Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt;
    FileIdentity {
        dev: metadata.dev(),
        ino: metadata.ino(),
        size: metadata.size(),
        mode: metadata.mode(),
        mtime: (metadata.mtime(), metadata.mtime_nsec()),
        ctime: (metadata.ctime(), metadata.ctime_nsec()),
    }
}

/// The points of a runner launch a test can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunnerPhase {
    /// The executable was hashed into its descriptor.
    Hashed,
}

/// A private directory (`0700`, canonical) below `base` for one seal; the
/// caller removes it.
fn private_dir(base: &Path) -> Result<PathBuf, Refusal> {
    use std::os::unix::fs::DirBuilderExt;
    let failed = |why: String| Refusal::new(context::ErrorCode::SealFailed.as_str(), why);
    let base =
        fs::canonicalize(base).map_err(|error| failed(format!("{}:{error}", base.display())))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let dir = base.join(format!(
        "kagiroi-source-context-runner.{}.{nanos}",
        std::process::id()
    ));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|error| failed(format!("{}:{error}", dir.display())))?;
    Ok(dir)
}

/// The command that starts `executable` with `args` under `grant`: the
/// executable is hashed into the descriptor `grant` makes for it, the
/// descriptor is sealed (in a private directory below `base`, removed
/// again), the executable must still have the identity it had before it was
/// hashed, and the command gets the descriptor at 197 (held by this process
/// until the command is dropped), without the grant variable, cargo's
/// package metadata and the runner variable. `observe` is a test seam.
pub fn runner_command(
    grant: &LaunchGrant,
    executable: &Path,
    args: &[OsString],
    base: &Path,
    observe: &mut dyn FnMut(RunnerPhase),
) -> Result<Command, Refusal> {
    if grant.role() != SourceRole::ControllerCheckout {
        return Err(Refusal::new(
            context::ErrorCode::WrongRole.as_str(),
            format!(
                "the runner launches a controller_checkout, the grant names {}",
                grant.role().as_str()
            ),
        ));
    }
    // Cargo hands the runner the binary it built: it must be a file below
    // the grant's checkout's `out/cargo` (the checkout's target directory),
    // resolved, so a target directory elsewhere or a link out of the
    // checkout is refused before anything is hashed or started.
    command_in_target(
        grant,
        &grant.root().join("out/cargo"),
        executable,
        args,
        base,
        observe,
    )
}

/// Cargo runs a package test from its manifest directory. The isolated
/// GateLane is the issuer of this git-tree view; the host Cargo target and
/// scratch are siblings of its gitless workspace. The launcher has no
/// caller-selectable program or argument outside that one gate.
fn isolated_input_runner(
    grant: &LaunchGrant,
    executable: &Path,
    args: &[OsString],
    cwd: &Path,
    scratch: &Path,
) -> Result<Command, Refusal> {
    if grant.role() != SourceRole::TestSourceView || grant.view_kind() != ViewKind::GitTree {
        return Err(Refusal::new(
            context::ErrorCode::WrongRole.as_str(),
            "expected isolated git-tree test view",
        ));
    }
    let root = grant.root();
    let lane = root.parent().ok_or_else(|| {
        Refusal::new(
            "source_context_isolated_layout_invalid",
            "missing lane root",
        )
    })?;
    let inventory = cwd == root.join("crates/autogenesis_core")
        && args == [OsString::from("cross_package_inputs")];
    let document = cwd == root.join("xtask")
        && autogenesis_core::gate_plan::ISOLATED_DOC_GOVERNANCE
            .split_once(" -- ")
            .is_some_and(|(_, test)| {
                args.iter()
                    .map(OsString::as_os_str)
                    .eq(test.split_whitespace().map(std::ffi::OsStr::new))
            });
    if root.file_name() != Some(std::ffi::OsStr::new("workspace"))
        || scratch != lane.join("tmp")
        || !(inventory || document)
    {
        return Err(Refusal::new(
            "source_context_isolated_layout_invalid",
            "unexpected Cargo test cwd, scratch or arguments",
        ));
    }
    command_in_target(
        grant,
        &lane.join("target"),
        executable,
        args,
        scratch,
        &mut |_| {},
    )
}

fn command_in_target(
    grant: &LaunchGrant,
    target_dir: &Path,
    executable: &Path,
    args: &[OsString],
    base: &Path,
    observe: &mut dyn FnMut(RunnerPhase),
) -> Result<Command, Refusal> {
    let executable = &fs::canonicalize(executable).map_err(|error| {
        Refusal::new(
            "source_context_runner_executable_outside_checkout",
            format!("{}:{error}", executable.display()),
        )
    })?;
    if !executable.starts_with(target_dir) {
        return Err(Refusal::new(
            "source_context_runner_executable_outside_checkout",
            format!(
                "{} is not below the checkout's {}",
                executable.display(),
                target_dir.display()
            ),
        ));
    }
    let before = file_identity(executable)?;
    let value = grant.descriptor_for(executable)?;
    observe(RunnerPhase::Hashed);
    let dir = private_dir(base)?;
    let sealed = launch::seal(&value, &dir);
    let removed = fs::remove_dir(&dir);
    let sealed = sealed?;
    removed.map_err(|error| {
        Refusal::new(
            context::ErrorCode::SealFailed.as_str(),
            format!("remove {}:{error}", dir.display()),
        )
    })?;
    if file_identity(executable)? != before {
        return Err(Refusal::new(
            "source_context_runner_executable_changed",
            format!(
                "{} changed while it was hashed into its descriptor",
                executable.display()
            ),
        ));
    }
    let mut command = Command::new(executable);
    command.args(args);
    command.env_remove(runner_env_name()?);
    sealed.attach(&mut command)?;
    Ok(command)
}

fn refused(refusal: &Refusal) -> (Vec<u8>, i32) {
    let mut line = serde_json::to_vec(&json!({
        "schema": "kagiroi.build_broker.source_context_runner.v1",
        "blocked": true,
        "blocking_reason": refusal.code,
        "detail": refusal.detail,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
    .unwrap_or_default();
    line.push(b'\n');
    (line, RUNNER_REFUSED_EXIT)
}

/// The target runner mode: `kagiroi-broker --source-context-runner
/// <executable> <args...>`, started by cargo with the launch grant at 196.
/// The grant is read once, through the inherited descriptor
/// (`LaunchGrant::from_inherited_fd`, which closes 196), and the executable
/// is exec'd in place of this process ([`runner_command`]): no spawn, so no
/// exec-error pipe exists next to 197. Returns only on a refusal or a failed
/// exec: the bytes for stderr and the exit status. Called at the entry of a
/// single-threaded process.
pub fn run_runner(arguments: &[OsString]) -> (Vec<u8>, i32) {
    use std::os::unix::process::CommandExt;
    // A 197 this process inherited is not its own: the launch holds it.
    // SAFETY: closing a descriptor number this process holds no handle on.
    unsafe {
        libc::close(DESCRIPTOR_FD);
    }
    let isolated = arguments
        .first()
        .is_some_and(|s| s == ISOLATED_TEST_RUNNER_SWITCH);
    let (handoff, target) = if isolated {
        if std::env::var_os(GRANT_ENV).is_some()
            || std::env::var_os(context::REQUIRED_TEST_VIEW_ENV).as_deref()
                != Some(std::ffi::OsStr::new("1"))
        {
            return refused(&Refusal::new(
                "source_context_isolated_handoff_invalid",
                "expected runner-only grant",
            ));
        }
        (arguments.get(1).cloned(), arguments.get(2..))
    } else {
        (std::env::var_os(GRANT_ENV), arguments.get(1..))
    };
    let Some((executable, args)) = target.and_then(|args| args.split_first()) else {
        return refused(&Refusal::new(
            "source_context_runner_executable_missing",
            "missing target executable",
        ));
    };
    let Some(handoff) = handoff else {
        return refused(&Refusal::new(
            context::ErrorCode::Missing.as_str(),
            "the target runner needs a sealed launch grant",
        ));
    };
    let grant = match LaunchGrant::from_inherited_fd(&handoff) {
        Ok(grant) => grant,
        Err(error) => return refused(&error.into()),
    };
    let scratch = std::env::temp_dir();
    let prepared = if isolated {
        std::env::current_dir()
            .map_err(|err| Refusal::new("source_context_isolated_cwd_unavailable", err.to_string()))
            .and_then(|cwd| {
                isolated_input_runner(&grant, Path::new(executable), args, &cwd, &scratch)
            })
    } else {
        runner_command(&grant, Path::new(executable), args, &scratch, &mut |_| {})
    };
    let mut command = match prepared {
        Ok(command) => command,
        Err(refusal) => return refused(&refusal),
    };
    let error = command.exec();
    refused(&Refusal::new(
        "source_context_runner_exec_failed",
        format!("{}:{error}", Path::new(executable).display()),
    ))
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "source_context_issue_tests.rs"]
mod tests;
