//! Exact Rustup/Cargo identity shared by native capture and future producers.
//! Resolve through the account home, bind both proxy entries and the actual
//! toolchain executable, and execute only an independently verified capsule.

use crate::{
    compiler_wrapper,
    envscan::{self, Env},
    fsio, runtime, supervise,
};
use serde_json::{Value, json};
use std::ffi::{CStr, OsStr};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt, net::UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicI32;
use std::time::Duration;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn account_home() -> io::Result<PathBuf> {
    // SAFETY: getpwuid_r writes only into the supplied passwd and scratch buffers.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0u8; 65536];
    let mut result = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() || entry.pw_dir.is_null() {
        return Err(invalid("account home unavailable"));
    }
    // SAFETY: a successful getpwuid_r returns NUL-terminated strings in buffer.
    let home = unsafe { CStr::from_ptr(entry.pw_dir) };
    Ok(PathBuf::from(OsStr::from_bytes(home.to_bytes())))
}

pub fn entry_identity(path: &Path) -> io::Result<Value> {
    let m = fs::symlink_metadata(path)?;
    Ok(
        json!({"device":m.dev(),"inode":m.ino(),"mode":m.mode() & 0o7777,
        "size":m.size(),"mtime_ns":i128::from(m.mtime())*1_000_000_000+i128::from(m.mtime_nsec()),
        "ctime_ns":i128::from(m.ctime())*1_000_000_000+i128::from(m.ctime_nsec()),"uid":m.uid()}),
    )
}

/// Stable executable bytes. The Rustup proxy may be a hard link, but no
/// writable group/other file or symlink target is admitted.
pub fn executable_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_file()
        || m.file_type().is_symlink()
        || m.mode() & 0o022 != 0
        || !runtime::executable_by_caller(path)
    {
        return Err(invalid("unprotected executable"));
    }
    fsio::stable_read(path, 256 << 20, &[m.nlink()], None)
}

pub(crate) fn executable_digest(bytes: &[u8]) -> io::Result<String> {
    Ok(hex::encode(crate::bounded_payload_hash::digest(bytes)?))
}

#[derive(Clone, Debug)]
pub struct CargoTool {
    pub value: Value,
    pub digest: String,
    pub executable: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ObservationState {
    NotStarted,
    Ended,
    EndUnknown,
    Interrupted,
}
impl ObservationState {
    pub(crate) fn stops_build(self) -> bool {
        matches!(self, Self::EndUnknown | Self::Interrupted)
    }
    fn name(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::Ended => "ended_observation_failed",
            Self::EndUnknown => "end_unknown",
            Self::Interrupted => "interrupted",
        }
    }
}

/// Preserve the supervised child's outcome through io::Result callers.
/// A read/hash/parse failure never erases whether a query child has ended.
#[derive(Debug)]
pub(crate) struct ObservationFailure {
    error: io::Error,
    pub(crate) state: ObservationState,
    argv: Vec<String>,
    run: Option<supervise::Supervised>,
}
impl std::fmt::Display for ObservationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.state.name(), self.error)
    }
}
impl std::error::Error for ObservationFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}
impl ObservationFailure {
    pub(crate) fn from_error(error: &io::Error) -> Option<&Self> {
        error.get_ref()?.downcast_ref()
    }
    pub(crate) fn record(&self) -> Value {
        let run = self.run.as_ref();
        json!({"schema": "kagiroi.build_flight_broker.tool_observation_failure.v1",
               "state": self.state.name(), "argv": self.argv, "error": self.error.to_string(),
               "spawned": run.is_some_and(|r| r.spawned), "pid": run.map(|r| r.pid),
               "start_token": run.map(|r| &r.start_token), "exit_code": run.map(|r| r.exit_code),
               "exit_observed": run.is_some_and(|r| r.exited.is_some()),
               "timed_out": run.is_some_and(|r| r.timed_out),
               "interrupted_by": run.and_then(|r| r.interrupted_by),
               "surviving_members": run.map(|r| &r.surviving_members),
               "cleanup_error": run.and_then(|r| r.cleanup_error.as_ref()),
               "cleanup_complete": run.is_none_or(supervise::Supervised::cleanup_complete),
               "build_started": false, "role": "diagnostic_fallback",
               "acceptance_eligible": false, "release_proof": false, "direct_merge": false})
    }
}

pub(crate) fn observation_error(
    error: io::Error,
    argv: &[&[u8]],
    run: Option<&supervise::Supervised>,
) -> io::Error {
    let state = match run {
        Some(run) if !run.cleanup_complete() || (run.spawned && run.exited.is_none()) => {
            ObservationState::EndUnknown
        }
        Some(run) if run.interrupted_by.is_some() => ObservationState::Interrupted,
        Some(run) if run.spawned => ObservationState::Ended,
        _ => ObservationState::NotStarted,
    };
    io::Error::new(
        error.kind(),
        ObservationFailure {
            error,
            state,
            argv: argv
                .iter()
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect(),
            run: run.cloned(),
        },
    )
}

/// `RUSTUP_TOOLCHAIN` / `RUSTUP_HOME` for the toolchain at `executable`,
/// which must be exactly `<rustup home>/toolchains/<name>/bin/cargo`.
pub fn pinned_toolchain(
    rustup_home: &Path,
    executable: &Path,
) -> io::Result<[(Vec<u8>, Vec<u8>); 2]> {
    let bin = executable
        .parent()
        .ok_or_else(|| invalid("toolchain cargo without parent"))?;
    let toolchain = bin
        .parent()
        .ok_or_else(|| invalid("toolchain bin without parent"))?;
    let name = toolchain
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && !name.contains('/'))
        .ok_or_else(|| invalid("toolchain name invalid"))?;
    if executable.file_name() != Some(OsStr::new("cargo"))
        || bin.file_name() != Some(OsStr::new("bin"))
        || toolchain.parent() != Some(rustup_home.join("toolchains").as_path())
    {
        return Err(invalid(
            "toolchain cargo is not <rustup home>/toolchains/<name>/bin/cargo",
        ));
    }
    Ok([
        (b"RUSTUP_TOOLCHAIN".to_vec(), name.as_bytes().to_vec()),
        (
            b"RUSTUP_HOME".to_vec(),
            rustup_home.as_os_str().as_bytes().to_vec(),
        ),
    ])
}

impl CargoTool {
    /// The toolchain the checkout pin selected at discovery (`rustup which
    /// cargo` in the repository root), for the capsule child.  The capsule
    /// executes the toolchain `cargo` directly, so Rustup does not export
    /// this toolchain to nested `rustc` / `rustdoc` proxies; without it they
    /// resolve by their working directory (registry crates build outside the
    /// checkout) and the host default, which mixed compilers in one target
    /// directory (`E0514`, plan §12.31).
    pub fn pinned_environment(&self) -> io::Result<[(Vec<u8>, Vec<u8>); 2]> {
        let rustup_home = fs::canonicalize(account_home()?.join(".rustup"))?;
        pinned_toolchain(&rustup_home, &self.executable)
    }

    pub fn discover(root: &Path, env: &Env, interrupt: &AtomicI32) -> io::Result<Self> {
        let mut observed = None;
        Self::discover_observed(root, env, interrupt, &mut observed).map_err(|error| {
            observation_error(error, &[b"rustup", b"which", b"cargo"], observed.as_ref())
        })
    }

    /// Resource bridge only: expose the actual internally supervised query,
    /// never accept a caller-supplied outcome or turn JSON into supervision.
    pub(crate) fn discover_recorded(
        root: &Path,
        env: &Env,
        interrupt: &AtomicI32,
    ) -> io::Result<(Self, supervise::Supervised)> {
        let mut observed = None;
        let tool =
            Self::discover_observed(root, env, interrupt, &mut observed).map_err(|error| {
                observation_error(error, &[b"rustup", b"which", b"cargo"], observed.as_ref())
            })?;
        let run =
            observed.ok_or_else(|| invalid("Cargo discovery supervisor observation absent"))?;
        Ok((tool, run))
    }

    fn discover_observed(
        root: &Path,
        env: &Env,
        interrupt: &AtomicI32,
        observed: &mut Option<supervise::Supervised>,
    ) -> io::Result<Self> {
        if env.iter().any(|(key, value)| {
            key.starts_with(b"CARGO_ALIAS_")
                || (matches!(key.as_slice(), b"RUSTUP_TOOLCHAIN" | b"RUSTUP_HOME")
                    && !value.is_empty())
        }) {
            return Err(invalid("Cargo override is forbidden for capture"));
        }
        // The compiler is the observed toolchain's: `RUSTC`,
        // `CARGO_BUILD_RUSTC` and Cargo config `build.rustc*` are refused.
        compiler_wrapper::refuse_compiler_override(root, env)
            .map_err(|refusal| compiler_wrapper::io_error(&refusal))?;
        if compiler_wrapper::refuse_ambient_wrapper(env).is_err() {
            return Err(invalid("Cargo override is forbidden for capture"));
        }
        let home = account_home()?;
        let expected = home.join(".cargo/bin/cargo");
        let rustup = home.join(".cargo/bin/rustup");
        let path = envscan::lookup(env, "PATH").unwrap_or(b"");
        let invoked = path
            .split(|byte| *byte == b':')
            .map(|p| PathBuf::from(OsStr::from_bytes(p)).join("cargo"))
            .find(|p| p.is_file() && runtime::executable_by_caller(p))
            .ok_or_else(|| invalid("Cargo not found"))?;
        if invoked != expected {
            return Err(invalid("Cargo is not the account Rustup proxy"));
        }
        let invoked_id = entry_identity(&expected)?;
        let rustup_id = entry_identity(&rustup)?;
        if fsio::device_inode(&expected)? != fsio::device_inode(&rustup)? {
            // device_inode uses lstat; symbolic proxies also have to resolve to
            // precisely the same underlying Rustup file.
            let a = fs::metadata(&expected)?;
            let b = fs::metadata(&rustup)?;
            if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
                return Err(invalid("Cargo proxy differs from Rustup"));
            }
        }
        let resolved = fs::canonicalize(&expected)?;
        let resolved_id = entry_identity(&resolved)?;
        let proxy = executable_bytes(&resolved)?;
        let (mut reader, writer) = UnixStream::pair()?;
        reader.set_read_timeout(Some(Duration::from_secs(1)))?;
        let writer = File::from(OwnedFd::from(writer));
        let run = {
            let query = supervise::Spawn {
                argv: vec![
                    rustup.as_os_str().as_bytes().to_vec(),
                    b"which".to_vec(),
                    b"cargo".to_vec(),
                ],
                env: env.clone(),
                cwd: root.to_path_buf(),
                timeout_secs: Some(10),
                stdout: Some(writer),
            };
            // This fixed read-only Rustup identity query precedes ActiveV2.
            // It does not claim a recoverable workload launch. Recheck its
            // pinned executable at the same pre-exec gate used by workloads.
            supervise::run(&query, interrupt, |_| {
                if entry_identity(&expected)? != invoked_id
                    || entry_identity(&rustup)? != rustup_id
                    || entry_identity(&resolved)? != resolved_id
                    || executable_bytes(&resolved)? != proxy
                {
                    return Err(invalid("Rustup changed before query exec"));
                }
                Ok(())
            })
        };
        #[cfg(test)]
        let run = discovery_test_hook::observe(run);
        *observed = Some(run.clone());
        if !run.spawned
            || run.exited.is_none()
            || run.exit_code != 0
            || run.timed_out
            || run.interrupted_by.is_some()
            || !run.cleanup_complete()
        {
            return Err(invalid("Rustup query did not close cleanly"));
        }
        let mut output = Vec::new();
        (&mut reader).take(4097).read_to_end(&mut output)?;
        if output.len() > 4096 {
            return Err(invalid("Rustup query output is oversized"));
        }
        let text = std::str::from_utf8(&output)
            .map_err(|_| invalid("Rustup query is not UTF-8"))?
            .trim();
        if text.contains(['\n', '\r']) || !Path::new(text).is_absolute() {
            return Err(invalid("Rustup query path is invalid"));
        }
        let executable = fs::canonicalize(text)?;
        if !executable.starts_with(fs::canonicalize(home.join(".rustup/toolchains"))?) {
            return Err(invalid("Cargo escaped Rustup toolchains"));
        }
        let tool_id = entry_identity(&executable)?;
        let tool = executable_bytes(&executable)?;
        if entry_identity(&expected)? != invoked_id
            || entry_identity(&rustup)? != rustup_id
            || entry_identity(&resolved)? != resolved_id
            || entry_identity(&executable)? != tool_id
        {
            return Err(invalid("Cargo identity changed during discovery"));
        }
        let value = json!({"schema":"kagiroi.build_flight_broker.cargo_tool_identity.v1",
            "invoked_path":expected,"resolved_path":resolved,"sha256":executable_digest(&proxy)?,"size":proxy.len(),
            "toolchain_cargo_path":executable,"toolchain_cargo_sha256":executable_digest(&tool)?,"toolchain_cargo_size":tool.len(),
            "invoked_entry_identity":invoked_id,"rustup_entry_identity":rustup_id,"resolved_entry_identity":resolved_id,
            "toolchain_entry_identity":tool_id,"rustup_proxy_same_file":true,"writable_by_group_or_other":false,"test_only":false});
        Ok(Self {
            digest: fsio::sha256_label(fsio::canonical_json(&value).as_bytes()),
            value,
            executable,
        })
    }

    /// Recheck both executables for this observation. Capsule preparation
    /// copies the very bytes that passed the checks, with no second read.
    pub(crate) fn checked_executable(&self) -> io::Result<Vec<u8>> {
        let path = |key: &str| {
            self.value[key]
                .as_str()
                .map(Path::new)
                .ok_or_else(|| invalid("tool path missing"))
        };
        let check = |file: &Path, entry: &str, digest: &str, size: &str| {
            let bytes = executable_bytes(file)?;
            if entry_identity(file)? != self.value[entry]
                || executable_digest(&bytes)? != self.value[digest]
                || self.value[size] != bytes.len()
            {
                return Err(invalid("Cargo bytes changed"));
            }
            Ok(bytes)
        };
        let cargo = path("toolchain_cargo_path")?;
        if cargo.as_os_str() != self.executable.as_os_str() {
            return Err(invalid("Cargo executable path changed"));
        }
        check(
            path("resolved_path")?,
            "resolved_entry_identity",
            "sha256",
            "size",
        )?;
        let payload = check(
            cargo,
            "toolchain_entry_identity",
            "toolchain_cargo_sha256",
            "toolchain_cargo_size",
        )?;
        let invoked = path("invoked_path")?;
        if entry_identity(invoked)? != self.value["invoked_entry_identity"]
            || entry_identity(&invoked.with_file_name("rustup"))?
                != self.value["rustup_entry_identity"]
        {
            return Err(invalid("Rustup proxy changed"));
        }
        Ok(payload)
    }

    pub fn still_matches(&self) -> bool {
        self.checked_executable().is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_toolchain_is_the_exact_rustup_toolchain_of_the_cargo() {
        let home = Path::new("/h/.rustup");
        let pinned = pinned_toolchain(
            home,
            Path::new("/h/.rustup/toolchains/nightly-2026-02-04-aarch64-apple-darwin/bin/cargo"),
        )
        .unwrap();
        assert_eq!(
            pinned,
            [
                (
                    b"RUSTUP_TOOLCHAIN".to_vec(),
                    b"nightly-2026-02-04-aarch64-apple-darwin".to_vec()
                ),
                (b"RUSTUP_HOME".to_vec(), b"/h/.rustup".to_vec()),
            ]
        );
        for bad in [
            "/h/.rustup/toolchains/x/lib/cargo",
            "/h/.rustup/toolchains/x/bin/rustc",
            "/h/.rustup/other/x/bin/cargo",
            "/elsewhere/toolchains/x/bin/cargo",
            "/h/.rustup/toolchains/x/y/bin/cargo",
            "cargo",
        ] {
            assert!(pinned_toolchain(home, Path::new(bad)).is_err(), "{bad}");
        }
    }

    /// A replaced compiler is refused before any query: asking it would run it.
    #[test]
    fn discovery_refuses_a_replaced_compiler_before_any_query() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        for key in ["RUSTC", "CARGO_BUILD_RUSTC"] {
            let env: Env = vec![
                (b"PATH".to_vec(), b"/usr/bin:/bin".to_vec()),
                (key.as_bytes().to_vec(), b"/usr/bin/false".to_vec()),
            ];
            let error = CargoTool::discover(root, &env, &AtomicI32::new(0)).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("compiler_wrapper_compiler_override:{key}")),
                "{error}"
            );
            assert_eq!(
                ObservationFailure::from_error(&error).map(|f| f.state),
                Some(ObservationState::NotStarted)
            );
        }
    }

    /// The discovered toolchain of this checkout is its `rust-toolchain.toml`
    /// pin, and the capsule environment names exactly that toolchain.
    #[test]
    fn capsule_environment_is_bound_to_the_checkout_pin() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let pin = fs::read_to_string(root.join("rust-toolchain.toml")).unwrap();
        let channel = pin
            .lines()
            .find_map(|line| line.trim().strip_prefix("channel = "))
            .unwrap()
            .trim_matches('"')
            .to_string();
        let Ok(home) = account_home() else {
            return;
        };
        let path: Vec<u8> = format!("{}/.cargo/bin:/usr/bin:/bin", home.display()).into_bytes();
        let env: Env = vec![
            (b"PATH".to_vec(), path),
            (b"HOME".to_vec(), home.as_os_str().as_bytes().to_vec()),
        ];
        let interrupt = AtomicI32::new(0);
        let Ok(tool) = CargoTool::discover(root, &env, &interrupt) else {
            // No account Rustup proxy on this host.
            return;
        };
        let pinned = tool.pinned_environment().unwrap();
        let name = String::from_utf8(pinned[0].1.clone()).unwrap();
        assert!(
            name == channel || name.starts_with(&format!("{channel}-")),
            "{name} is not the checkout pin {channel}"
        );
    }
}

/// Fault injection is confined to the test thread, after a real supervised
/// rustup child has completed. It never changes production configuration.
#[cfg(test)]
pub(crate) mod discovery_test_hook {
    use super::*;
    use std::cell::Cell;
    thread_local! { static AT: Cell<Option<usize>> = const { Cell::new(None) }; }
    pub(crate) struct Guard;
    pub(crate) fn set(call: usize) -> Guard {
        AT.with(|v| {
            assert!(v.get().is_none());
            v.set(Some(call));
        });
        Guard
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            AT.with(|v| v.set(None));
        }
    }
    pub(crate) fn observe(mut run: supervise::Supervised) -> supervise::Supervised {
        AT.with(|v| match v.get() {
            Some(1) => {
                v.set(None);
                run.cleanup_error = Some("injected_discovery_end_unknown".into());
            }
            Some(n) => v.set(Some(n - 1)),
            None => {}
        });
        run
    }
}
