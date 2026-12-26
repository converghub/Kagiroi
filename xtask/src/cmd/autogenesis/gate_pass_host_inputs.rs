//! The host inputs bound in the reuse key of `cargo test --package
//! kagiroi_task_runtime --lib --tests` (#239), observed by
//! the rules the tests and the production code they call use to pick a
//! tool, so the key follows the files that actually run and the attributes
//! that decide acceptance. Anything that cannot be observed is an error:
//! the set is then unobserved and the gate runs instead of reusing a pass.
//!
//! Inputs and their treatment (the table is also in workflow-gates.md,
//! "Same-lane gate pass reuse"):
//!
//! - observed before: macOS build (it seals the `/usr/bin`, `/bin`,
//!   `/usr/sbin` tools the tests start: the git / python3 shims,
//!   sandbox-exec, sh, kill, sleep, mkfifo, chflags, true, false, env, xcrun,
//!   xcode-select), `xcode-select -p`, `git --version`, `/usr/bin/python3
//!   -V`, `cc --version`, stable `rustc -vV`, USER / LOGNAME / TMPDIR / LANG
//!   / LC_ALL.
//! - added here: every `~/.rustup/toolchains/*-aarch64-apple-darwin`
//!   (`cargo_domain::rust_toolchain_for` / `installed_channels`: canonical
//!   directory, its kind / owner / mode, and `bin/cargo` / `bin/rustc` kind,
//!   owner, mode, content, with the production acceptance result); the
//!   account Rustup proxy `~/.cargo/bin/cargo` (link and target); both
//!   Python interpreters `domain::interpreter` admits (CLT, Xcode: launcher,
//!   framework executable and library, the OS-owned check, and which one
//!   `supervisor_interpreter` selects; host_repair names the CLT one);
//!   the Apple toolchain `cargo_domain::apple_toolchain` resolves through a
//!   clean environment (developer directory, SDK, clang, ar with their
//!   owner / mode) and the shim targets of git and python3; the node the
//!   sidecar test picks (pinned path first) and the pinned libnode; the
//!   effective git configuration outside a repository (digest only); the
//!   OpenSSL configuration the Cargo sandbox may read; the canonical HOME;
//!   the PATH the tests inherit and the git a bare `git` resolves to on it
//!   (`lane_sweep_tests`, since #258).
//! - the compiler the gate runs: resolved by the gate's own
//!   rule (the child environment of `native_cargo_gate_child_env` and the
//!   broker's `CargoTool::discover`) through the existing prebuilt producer
//!   input contract (`kagiroi_broker::prebuilt::inputs::observe`: rustc,
//!   cargo, the pinned sysroot libraries by content, SDK settings, cc, ld);
//!   every Cargo configuration file Cargo reads (ancestors' `.cargo` and
//!   `CARGO_HOME`) by content; the gate child's `CARGO_*` / `RUST*` values.
//!   A compiler, wrapper, rustdoc, target, toolchain, host linker or runner
//!   override in that environment or in a config file, or a config `[env]`
//!   / `include`, makes the gate not reusable (the set is not observed).
//! - sealed with the macOS build as well: `/usr/sbin/lsof` (its absence is
//!   a typed skip in the storage tests) and `/bin/cp` (since #258).
//! - out of scope, by reason: the `KAGIROI_FAULT_*` variables (read only by
//!   the fault matrix tests, which the `fault-matrix` feature compiles and
//!   this gate does not enable); `CARGO` / `RUSTC` (the gate's own cargo
//!   and rustc, bound by the toolchain identity digest); temporary
//!   directories and free space (each
//!   test creates its own directory and runs with a storage budget any
//!   filesystem meets); clock, pids, load and memory (a pass is one sample;
//!   a flaky test is a test defect, not a key input); the account's codex /
//!   claude installation, `~/.codex` and credentials (the tests build a
//!   temporary HOME with stand-in executables); the network (the tests are
//!   offline, dependencies are vendored); the bytes of the SDK and of the
//!   Xcode toolchain libraries (listed by metadata identity, see below; a
//!   change that keeps the inode, size and all three times is not seen); the
//!   environment allowlist, bound by the broker's semantic environment
//!   digest.
//! - the libraries the gate compiles with: the pinned
//!   toolchain's sysroot (`lib/` and `lib/rustlib/<host>/lib`) by content
//!   through the prebuilt contract, the stable toolchain's sysroot by the
//!   same rule and code (`prebuilt::inputs::sysroot_digest`), and the SDK
//!   and the Xcode toolchain `usr/lib` by a listing of every entry's kind,
//!   owner, mode, inode, size, mtime, ctime and birth time (no device: it can
//!   change across a reboot, #269).
use super::*;

/// Regular files up to this size are bound by their content digest; larger
/// ones (Xcode's clang) by their file identity (device, inode, size, mtime,
/// ctime), which a replacement or an in-place write changes.
const CONTENT_DIGEST_MAX_BYTES: u64 = 64 << 20;
const HOST_TRIPLE_SUFFIX: &str = "-aarch64-apple-darwin";
const MAX_TOOLCHAINS: usize = 256;
/// `kagiroi_task_runtime::domain::interpreter` admits exactly these, and
/// `cargo_domain::supervisor_interpreter` takes the first that resolves.
pub(super) const PYTHON_INTERPRETERS: [&str; 2] = [
    "/Library/Developer/CommandLineTools/usr/bin/python3",
    "/Applications/Xcode.app/Contents/Developer/usr/bin/python3",
];
/// The node of `claude_tests::the_sidecar_tools_stay_in_the_copy_and_the_scope`
/// after the pinned path: the first that `Path::is_file` accepts runs.
const NODE_FALLBACKS: [&str; 3] = [
    "/opt/homebrew/bin/node",
    "/usr/local/bin/node",
    "/usr/bin/node",
];
const SIDECAR_PINS: &str = "crates/kagiroi_task_runtime/claude_sidecar/pins.json";
const OPENSSL_CONF: &str = "/private/etc/ssl/openssl.cnf";
const TOOL_QUERY_TIMEOUT: Duration = Duration::from_secs(30);
/// Upper bound of a configuration file the observer reads (Cargo config,
/// the sidecar pins).
const MAX_INPUT_FILE_BYTES: u64 = 1 << 20;
/// The audited gate; its child environment is computed exactly as the gate
/// loop computes it (`native_cargo_gate_child_env`).
const TASK_RUNTIME_GATE_COMMAND: &str = "cargo test --package kagiroi_task_runtime --lib --tests";
const HOST_TRIPLE: &str = "aarch64-apple-darwin";
/// The gate child's environment is reusable only as a closed, known set
/// (an allowlist instead of a list of refused overrides). Every name
/// in the child's environment must be one of these; any other name, whatever
/// its value, makes the gate not reusable. In particular `RUSTFLAGS`,
/// `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_*`, `CARGO_TARGET_*`, `RUSTC*`,
/// `RUSTDOC*`, `SDKROOT`, `DEVELOPER_DIR`, `MACOSX_DEPLOYMENT_TARGET`,
/// `CC` / `CXX` / `AR` / `LD` and their flags, `LIBRARY_PATH`, `DYLD_*`
/// (but the one Cargo sets below), `LD_*`, `PKG_CONFIG*`, `CFLAGS` and the
/// like must be absent: their values are not interpreted.
///
/// Names whose value is bound in the key: each decides something the gate's
/// tests or the tools they start read, and the same value has the same
/// effect.
pub(super) const ENV_KEYED: &[(&str, &str)] = &[
    (
        "PATH",
        "the tools a bare name starts (git, the cc of the Cargo domain, the Rustup proxy)",
    ),
    (
        "HOME",
        "the account Rustup and Cargo homes, the toolchains and configs the tests read",
    ),
    ("USER", "read by the tests (owner checks)"),
    ("LOGNAME", "the account name tools may read"),
    ("SHELL", "the shell a tool may start"),
    ("TMPDIR", "where the tests and tools create temporary files"),
    ("LANG", "locale of tool output"),
    ("LC_ALL", "locale of tool output"),
    ("LC_CTYPE", "locale of tool output"),
    ("TERM", "terminal capabilities of tool output"),
    (
        "CARGO",
        "the cargo `cargo run` set for xtask; `deps_tests` runs it",
    ),
    (
        "CARGO_HOME",
        "where Cargo reads its config and registries (Rustup sets it)",
    ),
    ("CARGO_INCREMENTAL", "fixed by the gate's artifact policy"),
    (
        "CARGO_PROFILE_TEST_DEBUG",
        "fixed by the gate's artifact policy",
    ),
    (
        "CARGO_PROFILE_TEST_SPLIT_DEBUGINFO",
        "fixed by the gate's artifact policy",
    ),
    (
        "CARGO_PROFILE_DEV_DEBUG",
        "fixed by the gate's artifact policy",
    ),
    (
        "CARGO_PROFILE_DEV_SPLIT_DEBUGINFO",
        "fixed by the gate's artifact policy",
    ),
    (
        "DYLD_FALLBACK_LIBRARY_PATH",
        "set by `cargo run` for xtask to the target's deps and the toolchain's lib; the gate's own Cargo sets it again for the test binaries",
    ),
    ("RUST_RECURSION_COUNT", "the Rustup proxy's nesting counter"),
    (
        "GIT_EDITOR",
        "the editor git would start (the tests start none)",
    ),
    (
        "PYTHONDONTWRITEBYTECODE",
        "whether Python writes bytecode caches",
    ),
    (
        "NODE_USE_SYSTEM_CA",
        "node's TLS roots (the tests are offline)",
    ),
    ("MallocNanoZone", "the macOS allocator zone"),
    (
        "SSH_AUTH_SOCK",
        "the ssh agent socket (the tests isolate HOME/.ssh)",
    ),
    (
        "COREPACK_ENABLE_AUTO_PIN",
        "node corepack (not started by the tests)",
    ),
    (
        "RUSTUP_TOOLCHAIN_SOURCE",
        "how Rustup chose the xtask toolchain (the gate's toolchain is pinned by the broker and observed)",
    ),
    (
        "CARGO_BIN_DIR_KAGIROI_BROKER",
        "set by Cargo for xtask's artifact dependency on the broker binary (a path in this checkout's target dir)",
    ),
    (
        "CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker",
        "set by Cargo for xtask's artifact dependency on the broker binary (a path in this checkout's target dir)",
    ),
    (
        "CPATH",
        "C header search path; set by the xcrun shim of /usr/bin/python3 that starts the hostslot adapter (/usr/local/include); each directory is also listed (`c_search_paths`)",
    ),
    (
        "LIBRARY_PATH",
        "C library search path; set by the same xcrun shim (/usr/local/lib); each directory is also listed (`c_search_paths`)",
    ),
];
/// Names whose value does not change what the gate builds, runs or reads:
/// present or absent, any value, they are left out of the key.
pub(super) const ENV_HARMLESS: &[(&str, &str)] = &[
    (
        "KAGIROI_SOURCE_GENERATION",
        "the evidence binding the gate loop sets per run; the tests do not read it",
    ),
    (
        "KAGIROI_EVIDENCE_NONCE",
        "the evidence binding the gate loop sets per run; the tests do not read it",
    ),
    (
        "KAGIROI_BUILD_BROKER_ACTION_ID",
        "the broker flight identity (per flight)",
    ),
    (
        "KAGIROI_BUILD_BROKER_EVIDENCE_DIR",
        "the broker flight identity (per flight)",
    ),
    (
        "KAGIROI_BUILD_BROKER_EXECUTION_CLASS",
        "the broker flight identity (bound by the semantic environment digest)",
    ),
    (
        "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_PATH",
        "bound by the semantic environment digest",
    ),
    (
        "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256",
        "bound by the semantic environment digest",
    ),
    (
        "KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST",
        "the broker flight identity (per flight)",
    ),
    (
        "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS",
        "the broker flight identity (per flight)",
    ),
    (
        "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
        "the semantic environment digest itself (in the key)",
    ),
    (
        "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
        "the source generation (in the key)",
    ),
    (
        "KAGIROI_BUILD_BROKER_STATE_DIR",
        "the broker flight identity (per checkout)",
    ),
    (
        "PWD",
        "shell bookkeeping; the gate runs in the checkout root",
    ),
    ("OLDPWD", "shell bookkeeping"),
    ("SHLVL", "shell bookkeeping"),
    ("_", "shell bookkeeping"),
    ("COMMAND_MODE", "macOS launch bookkeeping"),
    ("SECURITYSESSIONID", "macOS login session bookkeeping"),
    ("LaunchInstanceID", "macOS launch bookkeeping"),
    ("OSLogRateLimit", "macOS unified logging rate"),
    ("XPC_FLAGS", "macOS launch bookkeeping"),
    ("XPC_SERVICE_NAME", "macOS launch bookkeeping"),
    (
        "__CF_USER_TEXT_ENCODING",
        "CoreFoundation text encoding of GUI apps",
    ),
    ("__CFBundleIdentifier", "the launching app's bundle id"),
    (
        "NoDefaultCurrentDirectoryInExePath",
        "a Windows-only lookup setting",
    ),
    (
        "MANPATH",
        "manual page search path (set by the xcrun shim); no test reads manual pages",
    ),
    (
        "CLAUDECODE",
        "the launching agent; the tests start no Claude process (stand-ins only)",
    ),
    ("CLAUDE_PID", "the launching agent"),
    ("CLAUDE_EFFORT", "the launching agent"),
    ("CLAUDE_PREVIEW_CLASSIFIER_FLOOR", "the launching agent"),
    ("AI_AGENT", "the launching agent"),
    (
        "ANTHROPIC_BASE_URL",
        "the launching agent's API endpoint (no test calls an API)",
    ),
    ("API_TIMEOUT_MS", "the launching agent"),
    ("BAGGAGE", "the launching agent's tracing context"),
    ("DISABLE_AUTOUPDATER", "the launching agent"),
    ("DISABLE_MICROCOMPACT", "the launching agent"),
    ("USE_LOCAL_OAUTH", "the launching agent"),
    ("USE_STAGING_OAUTH", "the launching agent"),
    ("MCP_CONNECTION_NONBLOCKING", "the launching agent"),
    ("MCP_SERVER_CONNECTION_BATCH_SIZE", "the launching agent"),
];
/// Name prefixes of the launching agent's own session settings (read only
/// by Claude Code and its SDK; the gate's tests start no Claude process).
pub(super) const ENV_HARMLESS_PREFIXES: &[&str] = &["CLAUDE_CODE_", "CLAUDE_AGENT_SDK_"];
/// The Cargo configuration a config file Cargo reads may hold, as key paths
/// (`*` for any one key). Any other key or table makes the gate not
/// reusable: `build.rustflags`, `build.rustc*`, `build.target`,
/// `target.<host>`, `target.<cfg>`, `[env]`, `include`, `[profile]`,
/// `[source]`, `[registries]`, `[patch]`, `[host]`, `[net]` and the like
/// must be absent. Values of the allowed keys are bound by the file's
/// content digest.
pub(super) const CONFIG_ALLOWED: &[(&[&str], &str)] = &[
    (
        &["unstable", "bindeps"],
        "artifact dependencies of this workspace; bound by content",
    ),
    (
        &["build", "target-dir"],
        "where Cargo writes; bound by content",
    ),
    (
        &["alias", "*"],
        "aliases; the gate runs the built-in `cargo test`, which an alias cannot replace",
    ),
    (
        &["target", "x86_64-unknown-none", "rustflags"],
        "the freestanding target; not the host, and the gate builds only for the host (no build.target, no --target)",
    ),
    (
        &["target", "aarch64-unknown-linux-musl", "linker"],
        "the Linux collector target; not the host",
    ),
    (
        &["target", "aarch64-unknown-linux-musl", "rustflags"],
        "the Linux collector target; not the host",
    ),
];
const TOOL_QUERY_MAX_BYTES: u64 = 256 * 1024;

fn not_found(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
}

/// The metadata identity of a file kept across cycles: inode, size, mtime,
/// ctime and birth time. The device number is left out (it can change
/// across a reboot, #269); a replacement or an in-place write changes the
/// inode or the ctime. Two files with the same inode, size and all three
/// times but other bytes (media corruption without a write) are not told
/// apart: that is outside what this identity guarantees.
pub(super) fn metadata_identity(meta: &fs::Metadata) -> Value {
    use std::os::unix::fs::MetadataExt as _;
    let birth_ns = meta
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_nanos());
    json!({
        "ino": meta.ino(),
        "size": meta.len(),
        "mtime_ns": i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
        "ctime_ns": i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()),
        "birth_ns": birth_ns.map(|ns| ns.to_string()),
    })
}

/// Upper bound of the entries one listing walks.
const MAX_LISTING_ENTRIES: u64 = 500_000;

/// What a listing accepts as symbolic links: the listing
/// records a link's text, not its target, so a link whose target is not
/// itself listed would leave that target unobserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ListingLinks {
    /// A search path (CPATH, LIBRARY_PATH): no link at all.
    Refuse,
    /// A bundle (the SDK, the Xcode toolchain libraries): links whose
    /// target, resolved lexically from the link's directory, stays inside
    /// the root (and so is listed itself); a link leaving it is refused.
    WithinRoot,
}

/// The target of the link at `path` (whose text is `text`), resolved
/// lexically: relative to the link's directory, `.` and `..` folded.
fn lexical_link_target(path: &Path, text: &Path) -> PathBuf {
    if text.is_absolute() {
        lexical_normal(text)
    } else {
        lexical_normal(&path.parent().unwrap_or(Path::new("/")).join(text))
    }
}

/// `path` with `.` and `..` folded, without touching the file system.
fn lexical_normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Every entry under `root` (not following symbolic links) with its kind,
/// owner, mode, metadata identity and link target, folded in path order
/// into one digest (the SDK and the Xcode toolchain libraries, whose
/// bytes are too many to hash each cycle). An entry added, removed,
/// replaced, rewritten or re-permissioned changes the digest. Links follow
/// `links`; a refused link is an error (the input is not observable).
pub(super) fn listing_digest(
    root: &Path,
    links: ListingLinks,
) -> std::result::Result<Value, String> {
    use sha2::{Digest as _, Sha256};
    use std::os::unix::fs::MetadataExt as _;
    let mut hasher = Sha256::new();
    let mut count = 0u64;
    let mut stack = vec![PathBuf::new()];
    while let Some(relative) = stack.pop() {
        let directory = root.join(&relative);
        let mut names = fs::read_dir(&directory)
            .map_err(|error| format!("list {}: {error}", directory.display()))?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(|error| format!("list {}: {error}", directory.display()))?;
        names.sort();
        // Pushed in reverse so the walk visits names in order.
        let mut subdirectories = Vec::new();
        for name in names {
            count += 1;
            if count > MAX_LISTING_ENTRIES {
                return Err(format!("too many entries under {}", root.display()));
            }
            let path = directory.join(&name);
            let meta = fs::symlink_metadata(&path)
                .map_err(|error| format!("inspect {}: {error}", path.display()))?;
            let kind = if meta.file_type().is_symlink() {
                "symlink"
            } else if meta.is_dir() {
                "directory"
            } else if meta.is_file() {
                "file"
            } else {
                "other"
            };
            let target = if meta.file_type().is_symlink() {
                let text = fs::read_link(&path)
                    .map_err(|error| format!("read {}: {error}", path.display()))?;
                match links {
                    ListingLinks::Refuse => {
                        return Err(format!(
                            "GATE_REUSE_SEARCH_PATH_LINK: {} -> {}",
                            path.display(),
                            text.display()
                        ));
                    }
                    ListingLinks::WithinRoot => {
                        let resolved = lexical_link_target(&path, &text);
                        if !resolved.starts_with(root) {
                            return Err(format!(
                                "GATE_REUSE_LINK_LEAVES_ROOT: {} -> {}",
                                path.display(),
                                text.display()
                            ));
                        }
                    }
                }
                path_str(&text)
            } else {
                String::new()
            };
            let line = format!(
                "{}\t{kind}\t{}\t{:o}\t{}\t{target}\n",
                path_str(&relative.join(&name)),
                meta.uid(),
                meta.mode() & 0o7777,
                metadata_identity(&meta),
            );
            hasher.update(line.as_bytes());
            if kind == "directory" {
                subdirectories.push(relative.join(&name));
            }
        }
        stack.extend(subdirectories.into_iter().rev());
    }
    Ok(json!({
        "root": path_str(root),
        "entries": count,
        "digest": format!("sha256:{:x}", hasher.finalize()),
    }))
}

/// Kind, owner, mode and content identity of `path` itself (a symlink is
/// not followed). Absence is an observation; any other error is not.
pub(super) fn file_identity(path: &Path) -> std::result::Result<Value, String> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if not_found(&error) => {
            return Ok(json!({"path": path_str(path), "state": "absent"}));
        }
        Err(error) => return Err(format!("inspect {}: {error}", path.display())),
    };
    let file_type = meta.file_type();
    let kind = if file_type.is_symlink() {
        "symlink"
    } else if file_type.is_file() {
        "file"
    } else if file_type.is_dir() {
        "directory"
    } else {
        "other"
    };
    let mut value = json!({
        "path": path_str(path),
        "state": "present",
        "kind": kind,
        "uid": meta.uid(),
        "gid": meta.gid(),
        "mode": format!("{:o}", meta.mode() & 0o7777),
    });
    if file_type.is_symlink() {
        let target =
            fs::read_link(path).map_err(|error| format!("read {}: {error}", path.display()))?;
        value["link_target"] = json!(path_str(&target));
    } else if file_type.is_file() {
        value["size"] = json!(meta.len());
        if meta.len() <= CONTENT_DIGEST_MAX_BYTES {
            let bytes = super::read_regular_at_most(path, CONTENT_DIGEST_MAX_BYTES)
                .map_err(|error| format!("read {}: {error:#}", path.display()))?;
            value["sha256"] = json!(sha256_bytes(&bytes));
        } else {
            value["file_identity"] = metadata_identity(&meta);
        }
    }
    Ok(value)
}

/// `path` as named and, when it resolves, the identity of what it resolves
/// to (what a process started through it actually runs or reads).
pub(super) fn resolved_identity(path: &Path) -> std::result::Result<Value, String> {
    let entry = file_identity(path)?;
    let resolved = match fs::canonicalize(path) {
        Ok(canonical) => file_identity(&canonical)?,
        Err(error) if not_found(&error) => json!({"state": "unresolved"}),
        Err(error) => return Err(format!("resolve {}: {error}", path.display())),
    };
    Ok(json!({"entry": entry, "resolved": resolved}))
}

fn mode_of(identity: &Value) -> Option<u32> {
    identity
        .get("mode")
        .and_then(Value::as_str)
        .and_then(|mode| u32::from_str_radix(mode, 8).ok())
}

/// `cargo_domain::rust_toolchain_for`'s acceptance of an observed toolchain:
/// an owned directory and owned, executable `bin/cargo` and `bin/rustc`
/// that no group or other may write.
fn toolchain_accepted(directory: &Value, tools: &[&Value], euid: u32) -> bool {
    let owned = |identity: &Value, kind: &str| {
        identity["state"] == "present"
            && identity["kind"] == kind
            && identity["uid"].as_u64() == Some(u64::from(euid))
            && mode_of(identity).is_some_and(|mode| mode & 0o022 == 0)
    };
    owned(directory, "directory")
        && tools
            .iter()
            .all(|tool| owned(tool, "file") && mode_of(tool).is_some_and(|mode| mode & 0o100 != 0))
}

/// The Rust toolchains of `home` as the Task runtime resolves them, and the
/// account Rustup proxy the agent pipeline test requires.
pub(super) fn observe_rust_toolchains(
    home: &Path,
    euid: u32,
) -> std::result::Result<Value, String> {
    let home = fs::canonicalize(home).map_err(|error| format!("canonicalize HOME: {error}"))?;
    let root = home.join(".rustup/toolchains");
    let toolchains = match fs::read_dir(&root) {
        Err(error) if not_found(&error) => json!("absent"),
        Err(error) => return Err(format!("list {}: {error}", root.display())),
        Ok(entries) => {
            let mut rows = serde_json::Map::new();
            for (index, entry) in entries.enumerate() {
                if index >= MAX_TOOLCHAINS {
                    return Err("too many Rust toolchains to observe".to_string());
                }
                let entry = entry.map_err(|error| format!("list {}: {error}", root.display()))?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.ends_with(HOST_TRIPLE_SUFFIX) {
                    continue;
                }
                let row = match fs::canonicalize(entry.path()) {
                    Err(error) if not_found(&error) => json!({"state": "unresolved"}),
                    Err(error) => return Err(format!("resolve toolchain {name}: {error}")),
                    Ok(canonical) => {
                        let directory = file_identity(&canonical)?;
                        let cargo = file_identity(&canonical.join("bin/cargo"))?;
                        let rustc = file_identity(&canonical.join("bin/rustc"))?;
                        let accepted = toolchain_accepted(&directory, &[&cargo, &rustc], euid);
                        json!({
                            "canonical": path_str(&canonical),
                            "directory": directory,
                            "cargo": cargo,
                            "rustc": rustc,
                            "accepted": accepted,
                        })
                    }
                };
                rows.insert(name, row);
            }
            Value::Object(rows)
        }
    };
    Ok(json!({
        "home": path_str(&home),
        "euid": euid,
        "toolchains": toolchains,
        "cargo_proxy": resolved_identity(&home.join(".cargo/bin/cargo"))?,
    }))
}

/// The Python interpreters `domain::interpreter` admits, resolved by its
/// rule (the launcher, the `3.9` framework root, the framework's
/// `Python.app` executable, OS-owned and not group / other writable), and
/// the one `supervisor_interpreter` selects (the first that passes).
/// `os_owner_uid` is root in production.
pub(super) fn observe_python_interpreters(
    candidates: &[PathBuf],
    os_owner_uid: u32,
) -> std::result::Result<Value, String> {
    let mut rows = Vec::new();
    let mut selected = Value::Null;
    for program in candidates {
        let entry = file_identity(program)?;
        let row = match fs::canonicalize(program) {
            Err(error) if not_found(&error) => {
                json!({"program": path_str(program), "entry": entry, "accepted": false,
                       "resolution": "absent"})
            }
            Err(error) => return Err(format!("resolve {}: {error}", program.display())),
            Ok(launcher) => {
                let launcher_identity = file_identity(&launcher)?;
                match launcher
                    .ancestors()
                    .find(|path| path.file_name().is_some_and(|name| name == "3.9"))
                {
                    None => json!({
                        "program": path_str(program), "entry": entry,
                        "launcher": launcher_identity, "accepted": false,
                        "resolution": "python_framework_identity_invalid",
                    }),
                    Some(root) => {
                        let named = root.join("Resources/Python.app/Contents/MacOS/Python");
                        let executable = match fs::canonicalize(&named) {
                            Ok(path) => file_identity(&path)?,
                            Err(error) if not_found(&error) => json!({"state": "absent"}),
                            Err(error) => {
                                return Err(format!("resolve {}: {error}", named.display()));
                            }
                        };
                        let accepted = executable["kind"] == "file"
                            && executable["uid"].as_u64() == Some(u64::from(os_owner_uid))
                            && mode_of(&executable).is_some_and(|mode| mode & 0o022 == 0);
                        let resolution = if accepted {
                            "accepted"
                        } else {
                            "python_executable_not_os_owned"
                        };
                        json!({
                            "program": path_str(program),
                            "entry": entry,
                            "launcher": launcher_identity,
                            "framework_root": path_str(root),
                            "executable": executable,
                            "framework_library": resolved_identity(&root.join("Python"))?,
                            "accepted": accepted,
                            "resolution": resolution,
                        })
                    }
                }
            }
        };
        if selected.is_null() && row["accepted"] == true {
            selected = json!(path_str(program));
        }
        rows.push(row);
    }
    Ok(json!({"candidates": rows, "selected": selected}))
}

/// The node the sidecar test runs (the first candidate `Path::is_file`
/// accepts) and the pinned libraries it loads.
pub(super) fn observe_node(
    candidates: &[PathBuf],
    libraries: &[PathBuf],
) -> std::result::Result<Value, String> {
    let selected = match candidates.iter().find(|path| path.is_file()) {
        Some(path) => json!({"path": path_str(path), "identity": resolved_identity(path)?}),
        None => json!("none"),
    };
    let libraries = libraries
        .iter()
        .map(|path| resolved_identity(path))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(json!({
        "candidates": candidates.iter().map(|path| path_str(path)).collect::<Vec<_>>(),
        "selected": selected,
        "libraries": libraries,
    }))
}

/// Whether this process may execute `path`, by its effective ids
/// (`faccessat(..., X_OK, AT_EACCESS)`), as `execve` decides.
pub(super) fn executable_by_effective_ids(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(raw) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `raw` is a valid NUL-terminated path for the call.
    unsafe { libc::faccessat(libc::AT_FDCWD, raw.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0 }
}

/// The program `Command::new(program)` starts with `path_env` as PATH
/// (`execvp`), resolved only where the choice cannot differ from
/// exec's: every PATH entry is absolute and not empty; an entry
/// without the name (`ENOENT`, `ENOTDIR`) is passed over; the first entry
/// that has the name must be a regular file, or a link whose target is one,
/// that this process may execute by its effective ids. Anything else before
/// the choice (no execute permission for this process, not regular, a link
/// whose target cannot be confirmed, an entry that cannot be inspected) is
/// an error: the gate is not reusable. `Ok(None)`: no entry has the name.
pub(super) fn path_program(
    program: &str,
    path_env: Option<&std::ffi::OsStr>,
) -> std::result::Result<Option<PathBuf>, String> {
    let path_env = path_env.ok_or("GATE_REUSE_PATH_UNSET")?;
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return Err(format!(
                "GATE_REUSE_PATH_ENTRY_NOT_ABSOLUTE: {}",
                dir.display()
            ));
        }
        let candidate = dir.join(program);
        let entry = match fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(error) if not_found(&error) || error.raw_os_error() == Some(libc::ENOTDIR) => {
                continue;
            }
            Err(error) => {
                return Err(format!(
                    "GATE_REUSE_PATH_CANDIDATE_UNCONFIRMED: {}: {error}",
                    candidate.display()
                ));
            }
        };
        let target = if entry.file_type().is_symlink() {
            fs::metadata(&candidate).map_err(|error| {
                format!(
                    "GATE_REUSE_PATH_CANDIDATE_UNCONFIRMED: {} (link target): {error}",
                    candidate.display()
                )
            })?
        } else {
            entry
        };
        if !target.is_file() {
            return Err(format!(
                "GATE_REUSE_PATH_CANDIDATE_NOT_REGULAR: {}",
                candidate.display()
            ));
        }
        if !executable_by_effective_ids(&candidate) {
            return Err(format!(
                "GATE_REUSE_PATH_CANDIDATE_NOT_EXECUTABLE: {}",
                candidate.display()
            ));
        }
        return Ok(Some(candidate));
    }
    Ok(None)
}

/// The PATH the tests inherit and the git a bare `git` resolves to.
pub(super) fn observe_path_tools(
    path_env: Option<&std::ffi::OsStr>,
) -> std::result::Result<Value, String> {
    let git = match path_program("git", path_env)? {
        Some(path) => json!({"path": path_str(&path), "identity": resolved_identity(&path)?}),
        None => json!("none"),
    };
    Ok(json!({
        "path_env": path_env.map(|value| value.to_string_lossy().into_owned()),
        "git": git,
    }))
}

/// The gate child's environment: every name must be in
/// `ENV_KEYED` (value bound) or `ENV_HARMLESS` / `ENV_HARMLESS_PREFIXES`
/// (left out); any other name makes the gate not reusable, naming it.
pub(super) fn gate_env_observation(
    env: &BTreeMap<std::ffi::OsString, std::ffi::OsString>,
) -> std::result::Result<Value, String> {
    let mut bound = serde_json::Map::new();
    let mut refused = Vec::new();
    for (key, value) in env {
        let key = key.to_string_lossy();
        if ENV_KEYED.iter().any(|(name, _)| *name == key) {
            bound.insert(key.into_owned(), json!(value.to_string_lossy()));
        } else if !(ENV_HARMLESS.iter().any(|(name, _)| *name == key)
            || ENV_HARMLESS_PREFIXES
                .iter()
                .any(|prefix| key.starts_with(prefix)))
        {
            refused.push(key.into_owned());
        }
    }
    if !refused.is_empty() {
        return Err(format!(
            "GATE_REUSE_ENV_NOT_ALLOWED: {}",
            refused.join(", ")
        ));
    }
    Ok(Value::Object(bound))
}

/// Whether the key path `path` is allowed by `CONFIG_ALLOWED` (a leaf or a
/// whole value under an allowed path) or leads to one (a table to descend).
fn config_path_status(path: &[String]) -> (bool, bool) {
    let matches = |pattern: &[&str], n: usize| {
        pattern.len() >= n
            && pattern[..n]
                .iter()
                .zip(path)
                .all(|(p, k)| *p == "*" || p == k)
    };
    let allowed = CONFIG_ALLOWED
        .iter()
        .any(|(pattern, _)| pattern.len() == path.len() && matches(pattern, path.len()));
    let leads = CONFIG_ALLOWED
        .iter()
        .any(|(pattern, _)| pattern.len() > path.len() && matches(pattern, path.len()));
    (allowed, leads)
}

/// Every key of a parsed config, checked against `CONFIG_ALLOWED`.
fn check_config_keys(
    table: &toml::Table,
    path: &mut Vec<String>,
) -> std::result::Result<(), String> {
    for (key, value) in table {
        path.push(key.clone());
        let (allowed, leads) = config_path_status(path);
        let result = if allowed {
            Ok(())
        } else if let (true, Some(inner)) = (leads, value.as_table()) {
            check_config_keys(inner, path)
        } else {
            Err(path.join("."))
        };
        path.pop();
        result?;
    }
    Ok(())
}

/// One Cargo configuration file: its identity (content included); a key
/// outside `CONFIG_ALLOWED` or a file that cannot be read or parsed makes
/// the gate not reusable.
fn cargo_config_file(path: &Path) -> std::result::Result<Value, String> {
    let identity = resolved_identity(path)?;
    if identity["resolved"]["state"] != "present" && identity["entry"]["state"] == "absent" {
        return Ok(identity);
    }
    if identity["resolved"]["kind"] != "file" {
        return Err(format!(
            "GATE_REUSE_CARGO_CONFIG_NOT_A_FILE: {}",
            path.display()
        ));
    }
    let text = String::from_utf8(
        super::read_regular_at_most(path, MAX_INPUT_FILE_BYTES)
            .map_err(|error| format!("read {}: {error:#}", path.display()))?,
    )
    .map_err(|error| format!("read {}: {error}", path.display()))?;
    let table: toml::Table = toml::from_str(&text).map_err(|error| {
        format!(
            "GATE_REUSE_CARGO_CONFIG_NOT_ALLOWED: {} unparsable: {error}",
            path.display()
        )
    })?;
    check_config_keys(&table, &mut Vec::new()).map_err(|key| {
        format!(
            "GATE_REUSE_CARGO_CONFIG_NOT_ALLOWED: {} {key}",
            path.display()
        )
    })?;
    Ok(identity)
}

/// The Cargo configuration files Cargo reads for a build run in `cwd`:
/// `config` and `config.toml` under every ancestor's `.cargo`
/// (from `cwd` up to `/`) and under `CARGO_HOME`.
pub(super) fn observe_cargo_config(
    cargo_home: &Path,
    cwd: &Path,
) -> std::result::Result<Value, String> {
    let mut directories: Vec<PathBuf> = cwd.ancestors().map(|dir| dir.join(".cargo")).collect();
    if !directories.iter().any(|dir| dir == cargo_home) {
        directories.push(cargo_home.to_path_buf());
    }
    let mut files = Vec::new();
    for directory in directories {
        for name in ["config", "config.toml"] {
            files.push(cargo_config_file(&directory.join(name))?);
        }
    }
    Ok(json!({"cargo_home": path_str(cargo_home), "files": files}))
}

/// `program` on `path_env` (exec's rule, `path_program`) must be the account
/// Rustup proxy `<home>/.cargo/bin/<program>`: the broker pins the toolchain
/// those proxies run to the one the prebuilt contract observes.
pub(super) fn check_proxy_on_path(
    program: &str,
    path_env: Option<&std::ffi::OsStr>,
    home: &Path,
) -> std::result::Result<(), String> {
    let found = path_program(program, path_env)?;
    let proxy = home.join(".cargo/bin").join(program);
    if found.as_deref() != Some(proxy.as_path()) {
        return Err(format!(
            "GATE_REUSE_PROXY_PATH_DIFFERS: {program} exec={found:?} proxy={}",
            proxy.display()
        ));
    }
    Ok(())
}

/// The gate's cargo is the Rustup proxy, and the proxy hands its child a
/// PATH with `<cargo home>/bin` inserted in front unless that entry is
/// already present (measured with rustup 1.29.2: `PATH=/usr/bin:/bin`
/// becomes `<cargo home>/bin:/usr/bin:/bin`; a PATH holding the entry is
/// passed unchanged). The tests' bare `git` is then resolved on that PATH,
/// not on the one observed. So the entry must already be in `path_env`,
/// byte for byte (any looser comparison rustup could make also finds it):
/// the PATH observed is the PATH the tests run with. Otherwise the gate is
/// not reusable.
pub(super) fn check_rustup_path_unchanged(
    path_env: Option<&std::ffi::OsStr>,
    cargo_home: &Path,
) -> std::result::Result<(), String> {
    let path_env = path_env.ok_or("GATE_REUSE_PATH_UNSET")?;
    let inserted = cargo_home.join("bin");
    if std::env::split_paths(path_env).any(|entry| entry.as_os_str() == inserted.as_os_str()) {
        return Ok(());
    }
    Err(format!(
        "GATE_REUSE_PATH_CHANGED_BY_RUSTUP: {} is not on PATH",
        inserted.display()
    ))
}

/// One install name of `otool -L`, resolved as dyld resolves it: a sealed
/// system library (`None`); an absolute path; `@loader_path/` from the
/// loading file's directory; `@executable_path/` from the executable's;
/// `@rpath/` against `rpaths` (already expanded) where exactly one candidate
/// exists. No candidate, more than one distinct candidate, or any other form
/// is an error: the library is not observed, so the gate is not reusable.
pub(super) fn classify_dylib(
    name: &str,
    loader_dir: &Path,
    executable_dir: &Path,
    rpaths: &[PathBuf],
) -> std::result::Result<Option<PathBuf>, String> {
    if name.starts_with("/usr/lib/") || name.starts_with("/System/") {
        return Ok(None);
    }
    if let Some(rest) = name.strip_prefix("@loader_path/") {
        return Ok(Some(lexical_normal(&loader_dir.join(rest))));
    }
    if let Some(rest) = name.strip_prefix("@executable_path/") {
        return Ok(Some(lexical_normal(&executable_dir.join(rest))));
    }
    if let Some(rest) = name.strip_prefix("@rpath/") {
        let mut found: Vec<(PathBuf, PathBuf)> = Vec::new();
        for rpath in rpaths {
            let candidate = lexical_normal(&rpath.join(rest));
            match fs::canonicalize(&candidate) {
                Ok(canonical) => {
                    if !found.iter().any(|(_, seen)| *seen == canonical) {
                        found.push((candidate, canonical));
                    }
                }
                Err(error) if not_found(&error) => {}
                Err(error) => {
                    return Err(format!("GATE_REUSE_DYLIB_UNRESOLVED: {name}: {error}"));
                }
            }
        }
        return match found.as_slice() {
            [(path, _)] => Ok(Some(path.clone())),
            [] => Err(format!("GATE_REUSE_DYLIB_UNRESOLVED: {name}")),
            _ => Err(format!("GATE_REUSE_DYLIB_AMBIGUOUS: {name}")),
        };
    }
    if !name.starts_with('/') {
        return Err(format!("GATE_REUSE_DYLIB_UNRESOLVED: {name}"));
    }
    Ok(Some(PathBuf::from(name)))
}

/// The install names `otool -L` lists for a file (its own id included).
pub(super) fn otool_dependencies(output: &str) -> Vec<String> {
    output
        .lines()
        .filter(|line| line.starts_with('\t'))
        .filter_map(|line| line.trim_start().split(" (").next())
        .map(str::to_string)
        .collect()
}

/// The `LC_RPATH` paths `otool -l` lists for a file.
pub(super) fn otool_rpaths(output: &str) -> Vec<String> {
    let mut rpaths = Vec::new();
    let mut in_rpath = false;
    for line in output.lines() {
        let line = line.trim();
        if line.starts_with("cmd ") {
            in_rpath = line == "cmd LC_RPATH";
        } else if in_rpath {
            if let Some(rest) = line.strip_prefix("path ") {
                rpaths.push(rest.split(" (offset").next().unwrap_or(rest).to_string());
                in_rpath = false;
            }
        }
    }
    rpaths
}

/// An `LC_RPATH` entry expanded as dyld expands it; any form other than an
/// absolute path, `@loader_path/` or `@executable_path/` is an error.
pub(super) fn expand_rpath(
    rpath: &str,
    loader_dir: &Path,
    executable_dir: &Path,
) -> std::result::Result<PathBuf, String> {
    if let Some(rest) = rpath.strip_prefix("@loader_path") {
        return Ok(lexical_normal(
            &loader_dir.join(rest.trim_start_matches('/')),
        ));
    }
    if let Some(rest) = rpath.strip_prefix("@executable_path") {
        return Ok(lexical_normal(
            &executable_dir.join(rest.trim_start_matches('/')),
        ));
    }
    if rpath.starts_with('/') {
        return Ok(lexical_normal(Path::new(rpath)));
    }
    Err(format!("GATE_REUSE_DYLIB_RPATH_UNRESOLVED: {rpath}"))
}

/// The expanded `LC_RPATH` entries of `file`.
fn file_rpaths(file: &Path, executable_dir: &Path) -> std::result::Result<Vec<PathBuf>, String> {
    let output = query(
        clean("/usr/bin/otool", &["-l", &path_str(file)], None),
        "otool -l",
    )?;
    let loader_dir = file.parent().unwrap_or(Path::new("/"));
    otool_rpaths(&output)
        .iter()
        .map(|rpath| expand_rpath(rpath, loader_dir, executable_dir))
        .collect()
}

/// Every non-system dynamic library `binary` loads, transitively: the node
/// the sidecar test runs loads Homebrew libraries beyond the pinned libnode.
/// Each is observed by identity (content). `@rpath` is searched in the loading file's
/// `LC_RPATH` and then the executable's; an install name that cannot be
/// resolved to exactly one file, or more than 64 libraries, makes the gate
/// not reusable.
fn observe_dylib_closure(binary: &Path) -> std::result::Result<Value, String> {
    let executable =
        fs::canonicalize(binary).map_err(|e| format!("resolve {}: {e}", binary.display()))?;
    let executable_dir = executable.parent().unwrap_or(Path::new("/")).to_path_buf();
    let executable_rpaths = file_rpaths(&executable, &executable_dir)?;
    let mut queue = vec![executable];
    let mut seen = std::collections::BTreeSet::new();
    let mut libraries = serde_json::Map::new();
    while let Some(file) = queue.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        if seen.len() > 64 {
            return Err("GATE_REUSE_DYLIB_CLOSURE_TOO_LARGE".to_string());
        }
        let output = query(
            clean("/usr/bin/otool", &["-L", &path_str(&file)], None),
            "otool -L",
        )?;
        let loader_dir = file.parent().unwrap_or(Path::new("/")).to_path_buf();
        let mut rpaths = file_rpaths(&file, &executable_dir)?;
        rpaths.extend(executable_rpaths.iter().cloned());
        for name in otool_dependencies(&output) {
            let Some(path) = classify_dylib(&name, &loader_dir, &executable_dir, &rpaths)? else {
                continue;
            };
            let canonical = fs::canonicalize(&path)
                .map_err(|e| format!("GATE_REUSE_DYLIB_UNRESOLVED: {name}: {e}"))?;
            let key = path_str(&canonical);
            if !libraries.contains_key(&key) {
                libraries.insert(key, resolved_identity(&path)?);
            }
            queue.push(canonical);
        }
    }
    Ok(Value::Object(libraries))
}

/// CPATH / LIBRARY_PATH name directories clang searches:
/// each entry must be absolute; an absent directory is recorded as absent;
/// a present one must not be a link and is listed with no link inside it
/// (a link would leave its target unobserved).
pub(super) fn observe_c_search_paths(
    env: &BTreeMap<std::ffi::OsString, std::ffi::OsString>,
) -> std::result::Result<Value, String> {
    let mut c_search_paths = serde_json::Map::new();
    for name in ["CPATH", "LIBRARY_PATH"] {
        let mut listings = Vec::new();
        for dir in env
            .get(std::ffi::OsStr::new(name))
            .map(std::env::split_paths)
            .into_iter()
            .flatten()
        {
            if dir.as_os_str().is_empty() || !dir.is_absolute() {
                return Err(format!(
                    "GATE_REUSE_SEARCH_PATH_ENTRY_NOT_ABSOLUTE: {name}={}",
                    dir.display()
                ));
            }
            listings.push(match fs::symlink_metadata(&dir) {
                Err(error) if not_found(&error) => {
                    json!({"root": path_str(&dir), "state": "absent"})
                }
                Err(error) => return Err(format!("inspect {}: {error}", dir.display())),
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(format!("GATE_REUSE_SEARCH_PATH_LINK: {}", dir.display()));
                }
                Ok(_) => listing_digest(&dir, ListingLinks::Refuse)?,
            });
        }
        c_search_paths.insert(name.to_string(), json!(listings));
    }
    Ok(Value::Object(c_search_paths))
}

/// `DYLD_FALLBACK_LIBRARY_PATH` (set by `cargo run` for xtask, inherited by
/// what the gate starts) names directories dyld falls back to. Each entry
/// must be inside this checkout (its own build output), inside the observed
/// sysroot (hashed), `/usr/lib` (the sealed system
/// volume), or absent; any other present directory is not observed, so the
/// gate is not reusable.
pub(super) fn check_dyld_fallback(
    value: Option<&std::ffi::OsStr>,
    checkout: &Path,
    sysroot: &Path,
) -> std::result::Result<(), String> {
    for dir in value.map(std::env::split_paths).into_iter().flatten() {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return Err(format!(
                "GATE_REUSE_SEARCH_PATH_ENTRY_NOT_ABSOLUTE: DYLD_FALLBACK_LIBRARY_PATH={}",
                dir.display()
            ));
        }
        let lexical = lexical_normal(&dir);
        if lexical.starts_with(checkout)
            || lexical.starts_with(sysroot)
            || lexical == Path::new("/usr/lib")
        {
            continue;
        }
        match fs::symlink_metadata(&dir) {
            Err(error) if not_found(&error) => {}
            Err(error) => return Err(format!("inspect {}: {error}", dir.display())),
            Ok(_) => {
                return Err(format!(
                    "GATE_REUSE_SEARCH_PATH_UNOBSERVED: DYLD_FALLBACK_LIBRARY_PATH={}",
                    dir.display()
                ));
            }
        }
    }
    Ok(())
}

/// The compiler the gate actually runs, resolved by the gate's own rule:
/// the gate child's environment (`native_cargo_gate_child_env`),
/// the broker's Cargo discovery (`CargoTool::discover`, as
/// `supervise_native_cargo` does for this gate) and the existing prebuilt
/// producer input contract (`prebuilt::inputs::observe`: rustc, cargo, the
/// sysroot libraries by content, the SDK settings, cc and ld; it refuses
/// compiler, toolchain and linker overrides), plus the Cargo configuration
/// files and the bound Cargo / Rust environment.
fn observe_gate_compiler(
    env: &BTreeMap<std::ffi::OsString, std::ffi::OsString>,
) -> std::result::Result<Value, String> {
    let bound_env = gate_env_observation(env)?;
    let c_search_paths = observe_c_search_paths(env)?;
    let cwd = fs::canonicalize(".").map_err(|error| format!("canonicalize checkout: {error}"))?;
    let cargo_home = match env.get(std::ffi::OsStr::new("CARGO_HOME")) {
        Some(home) if !home.is_empty() => PathBuf::from(home),
        _ => env
            .get(std::ffi::OsStr::new("HOME"))
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .ok_or("HOME unset or relative")?
            .join(".cargo"),
    };
    let config = observe_cargo_config(&cargo_home, &cwd)?;
    let broker_env: kagiroi_broker::envscan::Env = env
        .iter()
        .map(|(key, value)| {
            use std::os::unix::ffi::OsStrExt as _;
            (key.as_bytes().to_vec(), value.as_bytes().to_vec())
        })
        .collect();
    let interrupt = std::sync::atomic::AtomicI32::new(0);
    let observed = kagiroi_broker::prebuilt::inputs::observe(&cwd, &broker_env, &interrupt)
        .map_err(|failure| format!("GATE_REUSE_COMPILER_UNOBSERVED: {failure:?}"))?;
    let toolchain = observed.toolchain();
    check_dyld_fallback(
        env.get(std::ffi::OsStr::new("DYLD_FALLBACK_LIBRARY_PATH"))
            .map(|v| v.as_os_str()),
        &cwd,
        Path::new(toolchain.sysroot()),
    )?;
    // The cc rustc runs as the linker and the cargo the
    // broker discovers are taken from the child's PATH by exec's rule; the
    // contract's own choice must be the one that rule makes.
    let path_env = env.get(std::ffi::OsStr::new("PATH")).map(|v| v.as_os_str());
    let cc = path_program("cc", path_env)?;
    let contract_cc = toolchain.value()["linker"]["path"]
        .as_str()
        .map(PathBuf::from);
    if cc != contract_cc {
        return Err(format!(
            "GATE_REUSE_LINKER_PATH_DIFFERS: exec={cc:?} contract={contract_cc:?}"
        ));
    }
    // Cargo runs `rustc` from PATH (RUSTC and build.rustc are absent by
    // the allowlists): both must be the account Rustup proxies, which the
    // broker pins to the observed toolchain.
    let home = env
        .get(std::ffi::OsStr::new("HOME"))
        .map(PathBuf::from)
        .ok_or("HOME unset")?;
    for program in ["cargo", "rustc"] {
        check_proxy_on_path(program, path_env, &home)?;
    }
    // The tests inherit the PATH the proxy hands its cargo: it must be this
    // one, or the git observed on it is not the git they start.
    check_rustup_path_unchanged(path_env, &cargo_home)?;
    Ok(json!({
        "toolchain": toolchain.value(),
        "toolchain_digest": toolchain.digest(),
        "cargo_config": config,
        "environment": bound_env,
        "c_search_paths": c_search_paths,
    }))
}

/// The SDK and toolchain the gate resolves from its own
/// environment (the prebuilt contract's `apple_developer_dir`, `apple_sdk`
/// and `linker`) must be those whose libraries are listed (the Cargo
/// domain's clean-environment resolution, which the task_runtime tests also
/// use). With `SDKROOT` / `DEVELOPER_DIR` absent they agree; any difference
/// makes the gate not reusable.
pub(super) fn check_toolchain_paths(
    gate_toolchain: &Value,
    apple: &Value,
) -> std::result::Result<(), String> {
    let text = |value: &Value, pointer: &str| {
        value
            .pointer(pointer)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("GATE_REUSE_TOOLCHAIN_PATHS_UNKNOWN: {pointer}"))
    };
    let parent = |path: String| {
        Path::new(&path)
            .parent()
            .map(path_str)
            .ok_or_else(|| format!("GATE_REUSE_TOOLCHAIN_PATHS_UNKNOWN: {path}"))
    };
    let pairs = [
        (
            "developer_dir",
            text(gate_toolchain, "/apple_developer_dir")?,
            text(apple, "/developer_dir/path")?,
        ),
        (
            "sdk",
            text(gate_toolchain, "/apple_sdk/canonical_path")?,
            text(apple, "/sdk_listing/root")?,
        ),
        (
            "linker_bin",
            parent(text(gate_toolchain, "/linker/resolved_path")?)?,
            parent(text(apple, "/linker/path")?)?,
        ),
    ];
    for (name, gate, listed) in pairs {
        if gate != listed {
            return Err(format!(
                "GATE_REUSE_TOOLCHAIN_PATHS_DIFFER: {name} gate={gate} listed={listed}"
            ));
        }
    }
    Ok(())
}

/// The file-based part of the set, observed under the given roots (the
/// real ones in `observe_task_runtime_host_inputs`, a temporary tree in the
/// tests).
pub(super) fn observe_host_files(
    home: &Path,
    euid: u32,
    python_candidates: &[PathBuf],
    python_owner_uid: u32,
    node_candidates: &[PathBuf],
    node_libraries: &[PathBuf],
) -> std::result::Result<Value, String> {
    Ok(json!({
        "rust": observe_rust_toolchains(home, euid)?,
        "python_interpreters": observe_python_interpreters(python_candidates, python_owner_uid)?,
        "node": observe_node(node_candidates, node_libraries)?,
    }))
}

/// Run a query with a bound; its exit status and (bounded) stdout.
fn bounded_output(mut command: Command, label: &str) -> std::result::Result<(i32, String), String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("spawn {label}: {error}"))?;
    let started = Instant::now();
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("wait {label}: {error}"))?
        {
            let mut out = String::new();
            if let Some(stdout) = child.stdout.take() {
                stdout
                    .take(TOOL_QUERY_MAX_BYTES)
                    .read_to_string(&mut out)
                    .map_err(|error| format!("read {label}: {error}"))?;
            }
            return Ok((status.code().unwrap_or(-1), out));
        }
        if started.elapsed() > TOOL_QUERY_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{label} query timed out"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// A query that must succeed and print something.
pub(super) fn query(command: Command, label: &str) -> std::result::Result<String, String> {
    let (code, out) = bounded_output(command, label)?;
    if code != 0 {
        return Err(format!("{label} query failed: exit {code}"));
    }
    if out.trim().is_empty() {
        return Err(format!("{label} query printed nothing"));
    }
    Ok(out)
}

fn plain(program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    command
}

/// `kagiroi_task_runtime::domain::clean_env` with the working directory
/// `trusted_path` uses, and `DEVELOPER_DIR` when it passes one.
fn clean(program: &str, args: &[&str], developer_dir: Option<&str>) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/var/empty")
        .env("LC_ALL", "C")
        .env("TMPDIR", "/var/empty")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ATTR_NOSYSTEM", "1");
    if let Some(dir) = developer_dir {
        command.env("DEVELOPER_DIR", dir);
    }
    command
}

/// One line naming an absolute path, canonicalized, as `trusted_path` reads it.
fn resolved_line(command: Command, label: &str) -> std::result::Result<PathBuf, String> {
    let out = query(command, label)?;
    let line = out.strip_suffix('\n').unwrap_or(&out);
    if !line.starts_with('/') || line.contains('\n') {
        return Err(format!("{label} printed no single absolute path"));
    }
    fs::canonicalize(line).map_err(|error| format!("resolve {label} output: {error}"))
}

/// The Apple toolchain of `cargo_domain::apple_toolchain` and the targets of
/// the git / python3 shims.
fn observe_apple_toolchain() -> std::result::Result<Value, String> {
    let developer_dir = resolved_line(
        clean("/usr/bin/xcode-select", &["-p"], None),
        "xcode-select -p",
    )?;
    let dir = path_str(&developer_dir);
    let xcrun = |args: &[&str], label: &str| {
        resolved_line(clean("/usr/bin/xcrun", args, Some(&dir)), label)
    };
    let sdk = xcrun(&["--sdk", "macosx", "--show-sdk-path"], "xcrun sdk path")?;
    let clang = xcrun(&["--sdk", "macosx", "--find", "clang"], "xcrun clang")?;
    let ar = xcrun(&["--sdk", "macosx", "--find", "ar"], "xcrun ar")?;
    let git = xcrun(&["--find", "git"], "xcrun git")?;
    let python3 = xcrun(&["--find", "python3"], "xcrun python3")?;
    Ok(json!({
        "developer_dir": file_identity(&developer_dir)?,
        "sdk_root": file_identity(&sdk)?,
        "sdk_settings": file_identity(&sdk.join("SDKSettings.json"))?,
        "linker": file_identity(&clang)?,
        "linker_version": query(plain(&path_str(&clang), &["--version"]), "clang --version")?,
        "archiver": file_identity(&ar)?,
        "git_shim_target": file_identity(&git)?,
        "python3_shim_target": resolved_identity(&python3)?,
        // The SDK the Cargo domain resolves and the libraries of the
        // Xcode toolchain the linker uses, by listing (not by content).
        "sdk_listing": listing_digest(&sdk, ListingLinks::WithinRoot)?,
        "toolchain_lib_listing": listing_digest(
            &clang
                .parent()
                .and_then(Path::parent)
                .ok_or("clang has no toolchain directory")?
                .join("lib"),
            ListingLinks::WithinRoot,
        )?,
    }))
}

/// The stable toolchain's sysroot libraries, which the tests compile their
/// fixtures with (`rust_toolchain_for("stable")`), by the same rule and code
/// as the prebuilt producer contract observes the pinned one.
fn observe_stable_sysroot(home: &Path) -> std::result::Result<Value, String> {
    let toolchain = home.join(".rustup/toolchains/stable-aarch64-apple-darwin");
    let canonical = match fs::canonicalize(&toolchain) {
        Ok(path) => path,
        Err(error) if not_found(&error) => return Ok(json!("absent")),
        Err(error) => return Err(format!("resolve {}: {error}", toolchain.display())),
    };
    let (digest, files) = kagiroi_broker::prebuilt::inputs::sysroot_digest(&canonical, HOST_TRIPLE)
        .map_err(|error| format!("stable sysroot: {error}"))?;
    Ok(json!({"path": path_str(&canonical), "digest": digest, "files": files}))
}

/// The effective git configuration outside a repository (system, global and
/// included files) as the tests' inheriting git calls see it. Only a digest
/// is kept: the values may name the account.
fn observe_git_config() -> std::result::Result<Value, String> {
    let mut command = plain(
        "/usr/bin/git",
        &["config", "--list", "--show-origin", "--includes"],
    );
    command.current_dir("/");
    let (code, out) = bounded_output(command, "git config --list")?;
    Ok(json!({"exit": code, "sha256": format!("sha256:{}", sha256_text(&out))}))
}

/// The pinned node path and libraries of the sidecar (tracked in the tree).
fn sidecar_pins() -> std::result::Result<(PathBuf, Vec<PathBuf>), String> {
    let pins: Value = serde_json::from_slice(
        &super::read_regular_at_most(Path::new(SIDECAR_PINS), MAX_INPUT_FILE_BYTES)
            .map_err(|error| format!("read {SIDECAR_PINS}: {error:#}"))?,
    )
    .map_err(|error| format!("parse {SIDECAR_PINS}: {error}"))?;
    let path = pins
        .pointer("/node/path")
        .and_then(Value::as_str)
        .ok_or("sidecar pins name no node path")?;
    let libraries = pins
        .pointer("/node/libraries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|library| {
            library
                .get("path")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .ok_or("sidecar pins name a library without a path")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok((PathBuf::from(path), libraries))
}

/// The whole set (`contract::TASK_RUNTIME_HOST_INPUTS`), observed once per
/// cycle. Any query or inspection that fails makes the set unobserved.
pub(super) fn observe_task_runtime_host_inputs() -> std::result::Result<(String, Value), String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or("HOME unset or relative")?;
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    let (pinned_node, node_libraries) = sidecar_pins()?;
    let mut node_candidates = vec![pinned_node];
    node_candidates.extend(NODE_FALLBACKS.iter().map(PathBuf::from));
    let python_candidates = PYTHON_INTERPRETERS.map(PathBuf::from);
    let files = observe_host_files(
        &home,
        euid,
        &python_candidates,
        0,
        &node_candidates,
        &node_libraries,
    )?;
    // The node the sidecar test runs: every library it loads.
    let node_dylibs = match files["node"]["selected"]["path"].as_str() {
        Some(path) => observe_dylib_closure(Path::new(path))?,
        None => json!("none"),
    };
    // The Python frameworks the runtime admits: their whole tree (the
    // standard library the verifier imports), by listing.
    let mut python_frameworks = serde_json::Map::new();
    for candidate in files["python_interpreters"]["candidates"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(root) = candidate["framework_root"].as_str() {
            python_frameworks.insert(
                root.to_string(),
                listing_digest(Path::new(root), ListingLinks::WithinRoot)?,
            );
        }
    }
    let stable_rustc = fs::canonicalize(&home)
        .map_err(|error| format!("canonicalize HOME: {error}"))?
        .join(".rustup/toolchains/stable-aarch64-apple-darwin/bin/rustc");
    let stable = match fs::metadata(&stable_rustc) {
        Ok(meta) if meta.is_file() => json!(query(
            plain(&path_str(&stable_rustc), &["-vV"]),
            "stable rustc -vV"
        )?),
        Ok(_) => return Err(format!("{} is not a file", stable_rustc.display())),
        Err(error) if not_found(&error) => json!("absent"),
        Err(error) => return Err(format!("inspect {}: {error}", stable_rustc.display())),
    };
    let env = ["USER", "LOGNAME", "TMPDIR", "LANG", "LC_ALL"]
        .iter()
        .map(|key| {
            (
                key.to_string(),
                json!(std::env::var_os(key).map(|v| v.to_string_lossy().into_owned())),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let apple = observe_apple_toolchain()?;
    // One environment for the compiler and for the git: the gate child's
    // (observation and execution resolve from the same PATH).
    let gate_env = super::super::native_cargo_gate_child_env(
        TASK_RUNTIME_GATE_COMMAND,
        "sha256:observation",
        "sha256:observation",
        std::env::vars_os(),
    );
    let gate_compiler = observe_gate_compiler(&gate_env)?;
    check_toolchain_paths(&gate_compiler["toolchain"], &apple)?;
    let value = json!({
        "schema": contract::TASK_RUNTIME_HOST_INPUTS,
        "macos_build": query(plain("/usr/bin/sw_vers", &["-buildVersion"]), "sw_vers")?,
        "git": query(plain("/usr/bin/git", &["--version"]), "git --version")?,
        "python3": query(plain("/usr/bin/python3", &["-V"]), "python3 -V")?,
        "cc": query(plain("/usr/bin/cc", &["--version"]), "cc --version")?,
        "apple_toolchain": apple,
        "git_config": observe_git_config()?,
        "path_tools": observe_path_tools(
            gate_env
                .get(std::ffi::OsStr::new("PATH"))
                .map(|v| v.as_os_str())
        )?,
        "gate_compiler": gate_compiler,
        "openssl_conf": file_identity(Path::new(OPENSSL_CONF))?,
        "home_stable_rustc_vv": stable,
        "stable_sysroot": observe_stable_sysroot(
            &fs::canonicalize(&home).map_err(|error| format!("canonicalize HOME: {error}"))?,
        )?,
        "node_dylibs": node_dylibs,
        "python_frameworks": python_frameworks,
        "files": files,
        "environment": env,
    });
    Ok((sha256_json(&value), value))
}
