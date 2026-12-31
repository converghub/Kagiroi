//! Rust/Cargo host diagnostics and process-tree supervision (#138 M2).
//! A deny-default Seatbelt profile confines `cargo build|check|test` to a Task-private
//! workspace copy, and an embedded tree supervisor bounds and reaps the whole cargo process
//! tree. Seatbelt is deliberately not a broker execution class: every receipt from here keeps
//! `acceptance_eligible=false` and `release_proof=false`.
use crate::TaskError;
use crate::domain::{self, literal, rejected, write_new};
use serde_json::json;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub(crate) const CARGO_DOMAIN: &str = "host-sandbox-seatbelt-rust-cargo-diagnostic";
/// A host process under the tree supervisor only, e.g. an agent CLI that sandboxes its own
/// children. The supervisor bounds and reaps the tree; it confines nothing by itself.
pub(crate) const TREE_DOMAIN: &str = "host-process-tree-supervised-diagnostic";
pub(crate) const TREE_SUPERVISOR_SCHEMA: &str = "kagiroi.task.supervisor_tree.v1";
const RUSTUP_TOOLCHAINS: &str = ".rustup/toolchains";
const HOST_TRIPLE: &str = "aarch64-apple-darwin";
/// The channel of a source tree that pins none.
pub(crate) const DEFAULT_CHANNEL: &str = "stable";
const SUPERVISOR_INTERPRETERS: [&str; 2] = [
    "/Library/Developer/CommandLineTools/usr/bin/python3",
    "/Applications/Xcode.app/Contents/Developer/usr/bin/python3",
];
const OPENSSL_CONF: &str = "/private/etc/ssl/openssl.cnf";
/// Read-only system roots: the dyld shared cache, libSystem and system frameworks, plus the
/// system binaries that may be executed (rustc's `xcrun` lookup, `/bin/sleep` in tests).
const SYSTEM_READ_ROOTS: [&str; 6] = [
    "/System/Library",
    "/usr/lib",
    "/System/Volumes/Preboot/Cryptexes/OS/System/Library",
    "/System/Volumes/Preboot/Cryptexes/OS/usr/lib",
    "/usr/bin",
    "/bin",
];
/// Sysctls observed (with a reporting profile) being read by cargo, rustc, rustdoc, clang,
/// ld and test binaries, minus those whose denial a build and test run tolerated:
/// kern.argmax, machdep.cpu.brand_string and the uname(3) set clang reads (kern.hostname,
/// kern.ostype, kern.osrelease, kern.version, hw.machine). With no sysctl allowed at all,
/// cargo aborts at startup.
const SYSCTL_NAMES: [&str; 7] = [
    // libSystem/dyld initialisation of every process.
    "kern.bootargs",
    "security.mac.lockdown_mode_state",
    "kern.osvariant_status",
    "kern.iossupportversion",
    // Page size: without it Rust std aborts with "failed to allocate a guard page".
    "hw.pagesize_compat",
    // OS version checks in cargo, rustc, clang and ld.
    "kern.osproductversion",
    // available_parallelism(): cargo jobs and libtest threads.
    "hw.ncpu",
];

pub(crate) fn tree_supervised_domain(domain: &str) -> bool {
    matches!(domain, CARGO_DOMAIN | TREE_DOMAIN)
}

fn euid() -> u32 {
    unsafe { libc::geteuid() }
}

fn utf8(path: &Path) -> Result<&str, TaskError> {
    let text = path.to_str().ok_or_else(|| rejected("non_utf8_path"))?;
    if text.chars().any(|c| c.is_control() || c == ':') {
        return Err(rejected("path_character_not_permitted"));
    }
    Ok(text)
}

/// A channel a source tree may pin: `stable`, a dated `nightly-YYYY-MM-DD` or
/// `beta-YYYY-MM-DD`, or a release `X.Y` / `X.Y.Z`. An undated `nightly` or
/// `beta` would change under a Task and is refused.
pub(crate) fn channel_is_pinned(channel: &str) -> bool {
    let dated = |rest: &str| {
        rest.len() == 10
            && rest.bytes().enumerate().all(|(i, b)| match i {
                4 | 7 => b == b'-',
                _ => b.is_ascii_digit(),
            })
    };
    let release = |text: &str| {
        let parts: Vec<&str> = text.split('.').collect();
        (2..=3).contains(&parts.len())
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit()))
    };
    channel == "stable"
        || channel.strip_prefix("nightly-").is_some_and(dated)
        || channel.strip_prefix("beta-").is_some_and(dated)
        || release(channel)
}

/// The channel a source tree pins, as rustup reads it: the legacy
/// `rust-toolchain` file (a bare channel or TOML) wins over
/// `rust-toolchain.toml`; neither means [`DEFAULT_CHANNEL`]. A file that names
/// a local toolchain `path` instead of a channel is refused.
pub(crate) fn pinned_channel(
    legacy: Option<&[u8]>,
    toml_file: Option<&[u8]>,
) -> Result<String, TaskError> {
    #[derive(serde::Deserialize)]
    struct File {
        toolchain: Option<Section>,
    }
    #[derive(serde::Deserialize)]
    struct Section {
        channel: Option<String>,
    }
    let from_toml = |bytes: &[u8]| -> Result<String, TaskError> {
        let text =
            std::str::from_utf8(bytes).map_err(|_| rejected("rust_toolchain_file_unreadable"))?;
        let file: File =
            toml::from_str(text).map_err(|_| rejected("rust_toolchain_file_unreadable"))?;
        file.toolchain
            .and_then(|section| section.channel)
            .ok_or_else(|| rejected("rust_toolchain_channel_missing"))
    };
    let channel = match (legacy, toml_file) {
        (Some(bytes), _) => {
            let text = std::str::from_utf8(bytes)
                .map_err(|_| rejected("rust_toolchain_file_unreadable"))?
                .trim();
            if text.contains('[') {
                from_toml(text.as_bytes())?
            } else {
                text.to_string()
            }
        }
        (None, Some(bytes)) => from_toml(bytes)?,
        (None, None) => DEFAULT_CHANNEL.to_string(),
    };
    if !channel_is_pinned(&channel) {
        return Err(rejected("rust_toolchain_channel_not_pinned"));
    }
    Ok(channel)
}

/// The trusted toolchain directory of the default channel.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn rust_toolchain() -> Result<PathBuf, TaskError> {
    rust_toolchain_for(DEFAULT_CHANNEL)
}

/// The trusted toolchain directory of a pinned channel:
/// `~/.rustup/toolchains/<channel>-aarch64-apple-darwin`, never a rustup proxy
/// from `~/.cargo/bin`. It must be installed: nothing is downloaded.
pub(crate) fn rust_toolchain_for(channel: &str) -> Result<PathBuf, TaskError> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Err(rejected("rust_toolchain_platform_unsupported"));
    }
    if !channel_is_pinned(channel) {
        return Err(rejected("rust_toolchain_channel_not_pinned"));
    }
    let toolchain = fs::canonicalize(
        home()?
            .join(RUSTUP_TOOLCHAINS)
            .join(format!("{channel}-{HOST_TRIPLE}")),
    )
    .map_err(|_| rejected(format!("rust_toolchain_missing:{channel}")))?;
    let meta = fs::symlink_metadata(&toolchain).map_err(|e| rejected(e.to_string()))?;
    if !meta.is_dir() || meta.uid() != euid() || meta.mode() & 0o022 != 0 {
        return Err(rejected("rust_toolchain_identity_invalid"));
    }
    for tool in ["bin/cargo", "bin/rustc"] {
        let meta = fs::symlink_metadata(toolchain.join(tool))
            .map_err(|_| rejected("rust_toolchain_tool_missing"))?;
        if !meta.is_file()
            || meta.uid() != euid()
            || meta.mode() & 0o022 != 0
            || meta.mode() & 0o100 == 0
        {
            return Err(rejected("rust_toolchain_tool_identity_invalid"));
        }
    }
    utf8(&toolchain)?;
    Ok(toolchain)
}

/// Pinned channels whose trusted toolchain is installed, for the capability
/// report (names only).
pub(crate) fn installed_channels() -> Vec<String> {
    let Ok(root) = home().map(|home| home.join(RUSTUP_TOOLCHAINS)) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut channels: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|name| {
            name.strip_suffix(&format!("-{HOST_TRIPLE}"))
                .map(str::to_string)
        })
        .filter(|channel| rust_toolchain_for(channel).is_ok())
        .collect();
    channels.sort();
    channels
}

/// Whether `toolchain` is exactly the trusted directory of the channel its
/// name carries.
fn is_trusted_toolchain(toolchain: &Path) -> bool {
    toolchain
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(&format!("-{HOST_TRIPLE}")))
        .is_some_and(|channel| rust_toolchain_for(channel).ok().as_deref() == Some(toolchain))
}

fn home() -> Result<PathBuf, TaskError> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| rejected("home_directory_unavailable"))?;
    fs::canonicalize(home).map_err(|_| rejected("home_directory_unavailable"))
}

/// The Apple developer toolchain selected by `xcode-select`, resolved by the trusted host
/// before sandboxing. The SDK and the linker must be OS-owned and inside that directory.
struct AppleToolchain {
    developer_dir: PathBuf,
    sdk_root: PathBuf,
    linker: PathBuf,
    /// The archiver C build scripts (cc-rs) use for their static libraries.
    archiver: PathBuf,
}

fn apple_toolchain(deadline: Instant) -> Result<AppleToolchain, TaskError> {
    let developer_dir = os_owned(
        trusted_path(&["/usr/bin/xcode-select", "-p"], None, deadline)?,
        true,
    )?;
    let lookup = |args: &[&str], dir: bool| {
        os_owned(trusted_path(args, Some(&developer_dir), deadline)?, dir)
    };
    let sdk_root = lookup(
        &["/usr/bin/xcrun", "--sdk", "macosx", "--show-sdk-path"],
        true,
    )?;
    let linker = lookup(
        &["/usr/bin/xcrun", "--sdk", "macosx", "--find", "clang"],
        false,
    )?;
    let archiver = lookup(
        &["/usr/bin/xcrun", "--sdk", "macosx", "--find", "ar"],
        false,
    )?;
    if [&sdk_root, &linker, &archiver]
        .iter()
        .any(|path| !path.starts_with(&developer_dir))
    {
        return Err(rejected("apple_toolchain_outside_developer_dir"));
    }
    for path in [&developer_dir, &sdk_root, &linker, &archiver] {
        utf8(path)?;
    }
    Ok(AppleToolchain {
        developer_dir,
        sdk_root,
        linker,
        archiver,
    })
}

fn trusted_path(
    argv: &[&str],
    developer_dir: Option<&Path>,
    deadline: Instant,
) -> Result<PathBuf, TaskError> {
    let mut command = Command::new(argv[0]);
    command.args(&argv[1..]).current_dir("/");
    domain::clean_env(&mut command);
    if let Some(dir) = developer_dir {
        command.env("DEVELOPER_DIR", dir);
    }
    let bound = deadline.min(Instant::now() + Duration::from_secs(30));
    let receipt = domain::execute(
        command,
        bound,
        4096,
        || false,
        "host-trusted-apple-toolchain-diagnostic",
    )?;
    let text = std::str::from_utf8(&receipt.stdout).unwrap_or("");
    let line = text.strip_suffix('\n').unwrap_or(text);
    if receipt.outcome != "exited"
        || receipt.exit_code != Some(0)
        || !line.starts_with('/')
        || line.contains('\n')
    {
        return Err(rejected("apple_toolchain_unresolved"));
    }
    fs::canonicalize(line).map_err(|_| rejected("apple_toolchain_unresolved"))
}

fn os_owned(path: PathBuf, dir: bool) -> Result<PathBuf, TaskError> {
    let meta = fs::symlink_metadata(&path).map_err(|e| rejected(e.to_string()))?;
    let kind = if dir { meta.is_dir() } else { meta.is_file() };
    if !kind || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(rejected("apple_toolchain_not_os_owned"));
    }
    Ok(path)
}

/// Absolute canonical directories. `workspace` is the cwd; target, tmp and cargo home are
/// Task-private directories the caller creates. These four are the only writable roots.
pub(crate) struct CargoSandbox {
    pub workspace: PathBuf,
    pub target_dir: PathBuf,
    pub tmp_dir: PathBuf,
    pub cargo_home: PathBuf,
    pub toolchain: PathBuf,
    /// Task-private directories the sandbox may read but never write (the dependency
    /// directory source).
    pub read_only: Vec<PathBuf>,
}

impl CargoSandbox {
    fn writable(&self) -> [&Path; 4] {
        [
            &self.workspace,
            &self.target_dir,
            &self.tmp_dir,
            &self.cargo_home,
        ]
    }

    /// Every root the sandbox can read beyond the toolchains and system roots.
    fn task_roots(&self) -> Vec<&Path> {
        let mut roots = self.writable().to_vec();
        roots.extend(self.read_only.iter().map(PathBuf::as_path));
        roots
    }

    /// Whether the profile lets the child read `path`: under a Task root, the
    /// Rust toolchain or a system read root. The Apple developer directory is
    /// readable too but holds no Task path (`validate` refuses a Task root
    /// inside it), so no config file Cargo looks for lies there.
    pub(crate) fn readable(&self, path: &Path) -> bool {
        self.task_roots()
            .into_iter()
            .chain([self.toolchain.as_path()])
            .chain(SYSTEM_READ_ROOTS.iter().map(Path::new))
            .any(|root| path.starts_with(root))
    }

    /// The `build.jobs` settings Cargo reads for `cargo_args` in this sandbox
    /// ([`jobs_settings`]): from the workspace up and in the sandbox's
    /// `CARGO_HOME`, seen as the child sees them.
    pub(crate) fn jobs_settings(
        &self,
        cargo_args: &[&str],
        parallelism: u64,
    ) -> Result<Vec<JobsSetting>, TaskError> {
        let readable = |path: &Path| self.readable(path);
        jobs_settings(
            cargo_args,
            &SandboxJobsLookup {
                cwd: &self.workspace,
                cargo_home: &self.cargo_home,
                readable: &readable,
                parallelism,
            },
        )
    }

    fn validate(&self, apple: &AppleToolchain, evidence: &[&Path]) -> Result<(), TaskError> {
        if !is_trusted_toolchain(&self.toolchain) {
            return Err(rejected("rust_toolchain_identity_mismatch"));
        }
        let home = home()?;
        for root in self.task_roots() {
            utf8(root)?;
            if !root.is_absolute() || fs::canonicalize(root).ok().as_deref() != Some(root) {
                return Err(rejected("cargo_sandbox_root_not_canonical"));
            }
            let meta = fs::symlink_metadata(root).map_err(|e| rejected(e.to_string()))?;
            if !meta.is_dir() || meta.uid() != euid() || meta.mode() & 0o022 != 0 {
                return Err(rejected("cargo_sandbox_root_identity_invalid"));
            }
            // A Task root must not cover the home directory or the evidence paths, and
            // must neither cover nor sit inside a trusted toolchain.
            let trusted = [&self.toolchain, &apple.developer_dir];
            if home.starts_with(root)
                || evidence.iter().any(|path| path.starts_with(root))
                || trusted
                    .iter()
                    .any(|path| path.starts_with(root) || root.starts_with(path))
            {
                return Err(rejected("cargo_sandbox_root_overlaps_trusted_path"));
            }
        }
        // A read-only root stays read-only: it neither covers nor sits inside a writable one.
        for root in &self.read_only {
            if self
                .writable()
                .iter()
                .any(|writable| writable.starts_with(root) || root.starts_with(writable))
            {
                return Err(rejected(
                    "cargo_sandbox_read_only_root_overlaps_writable_root",
                ));
            }
        }
        for path in evidence {
            if !path.is_absolute() || path.parent().is_none() {
                return Err(rejected("cargo_sandbox_evidence_path_invalid"));
            }
        }
        Ok(())
    }
}

fn subpaths(paths: &[&Path]) -> Result<String, TaskError> {
    paths
        .iter()
        .map(|p| Ok(format!(" (subpath {})", literal(p)?)))
        .collect()
}

/// The installed broker and sealed test-view grant selected by GateLane for
/// the inventory gate. Any other Cargo command keeps its existing profile.
pub(crate) struct InputTestRunner {
    pub path: PathBuf,
    pub grant: autogenesis_core::source_context::launch::Sealed,
}

impl InputTestRunner {
    /// Cargo invokes this array only for the test executable. Keep the
    /// attempt-specific grant out of rustc and build-script environments.
    pub(crate) fn cargo_override(&self) -> Result<String, TaskError> {
        Self::override_for(utf8(&self.path)?, &self.grant.env_value())
    }

    pub(crate) fn override_for(path: &str, handoff: &str) -> Result<String, TaskError> {
        use kagiroi_broker::source_context_issue::{ISOLATED_TEST_RUNNER_SWITCH, host_triple};
        let host = host_triple().map_err(|e| rejected(e.to_string()))?;
        let words = json!([path, ISOLATED_TEST_RUNNER_SWITCH, handoff]);
        Ok(format!("target.{host}.runner={words}"))
    }

    fn seed_build(args: &[&str]) -> bool {
        args.strip_suffix(&["--no-run", "--message-format=json"])
            .is_some_and(Self::applies_to)
    }

    pub(crate) fn applies_to(args: &[&str]) -> bool {
        Self::document_gate(args)
            || Self::matches(
                args,
                autogenesis_core::gate_plan::CROSS_PACKAGE_INPUT_GUARD_OBLIGATION.verification,
            )
    }

    pub(super) fn document_gate(args: &[&str]) -> bool {
        Self::matches(args, autogenesis_core::gate_plan::ISOLATED_DOC_GOVERNANCE)
    }

    fn browser_python_gate(args: &[&str]) -> bool {
        Self::matches(args, "cargo test --package xtask browser_proc_ipc")
            || Self::matches(
                args,
                "cargo test --package xtask browser_full_boot -- --skip outside_isolation",
            )
    }

    fn matches(args: &[&str], command: &str) -> bool {
        autogenesis_core::gate_executor::cargo_gate_args(command).is_some_and(|canonical| {
            canonical
                .iter()
                .map(String::as_str)
                .eq(args.iter().copied())
        })
    }
}

fn seatbelt_profile(
    sandbox: &CargoSandbox,
    apple: &AppleToolchain,
    runner: Option<&InputTestRunner>,
) -> Result<String, TaskError> {
    let writable = sandbox.writable();
    let toolchains = [sandbox.toolchain.as_path(), apple.developer_dir.as_path()];
    let mut sb = String::from("(version 1)\n(deny default)\n");
    // cargo forks rustc, rustdoc, the linker, build scripts and test binaries.
    sb.push_str("(allow process-fork)\n");
    // Executables: the pinned Rust toolchain; the selected Apple developer directory (clang,
    // ld, and the libxcrun behind rustc's `xcrun --show-sdk-path`); /usr/bin and /bin system
    // binaries; build scripts and test binaries in target_dir; workspace executables.
    let mut exec = toolchains.to_vec();
    exec.extend([Path::new("/usr/bin"), Path::new("/bin")]);
    exec.extend([sandbox.target_dir.as_path(), sandbox.workspace.as_path()]);
    sb.push_str(&format!("(allow process-exec{})\n", subpaths(&exec)?));
    if let Some(runner) = runner {
        let exact = literal(&runner.path)?;
        sb.push_str(&format!(
            "(allow process-exec file-read* (literal {exact}))\n"
        ));
    }
    // Reads: both toolchains (the SDK lies inside the developer directory), system roots, the
    // four writable Task roots and the read-only ones (the dependency directory source),
    // /dev/null (null stdio of spawned tools), and the system LibreSSL config cargo loads at
    // startup (without it cargo exits with "Auto configuration failed"). No other home path:
    // not the host cargo home, its registry cache or its credentials.
    let mut read = toolchains.to_vec();
    read.extend(SYSTEM_READ_ROOTS.iter().map(Path::new));
    read.extend(sandbox.task_roots());
    sb.push_str(&format!(
        "(allow file-read*{} (literal \"/dev/null\") (literal {}))\n",
        subpaths(&read)?,
        literal(Path::new(OPENSSL_CONF))?
    ));
    // cargo aborts (SIGABRT) when file-read-data on "/" itself is denied; this exposes the
    // root directory's entries only, nothing below it.
    sb.push_str("(allow file-read-data (literal \"/\"))\n");
    // Path canonicalisation stats every ancestor of an allowed root (metadata only: no
    // listing, so $HOME itself is stat-able but unreadable).
    let mut ancestors = std::collections::BTreeSet::new();
    let mut allowed: Vec<&Path> = toolchains.to_vec();
    allowed.extend(sandbox.task_roots());
    allowed.extend(runner.map(|r| r.path.as_path()));
    allowed.push(Path::new(OPENSSL_CONF));
    for path in allowed {
        ancestors.extend(path.ancestors().skip(1));
    }
    sb.push_str("(allow file-read-metadata");
    for path in ancestors {
        sb.push_str(&format!(" (literal {})", literal(path)?));
    }
    sb.push_str(")\n");
    // Writes: only the four Task roots and /dev/null.
    sb.push_str(&format!(
        "(allow file-write*{} (literal \"/dev/null\"))\n",
        subpaths(&writable)?
    ));
    sb.push_str("(allow sysctl-read");
    for name in SYSCTL_NAMES {
        sb.push_str(&format!(" (sysctl-name \"{name}\")"));
    }
    // CPU feature detection (std_detect and cargo's crypto) reads hw.optional.*.
    sb.push_str(" (sysctl-name-prefix \"hw.optional.\"))\n");
    // Deliberately absent: network* (TCP, UDP and Unix sockets such as ssh-agent),
    // mach-lookup (denied and tolerated: opendirectoryd libinfo/membership,
    // notification_center, logd, configd, analyticsd, dirhelper; never SecurityServer, secd,
    // keychain or authorization services), signal, process-info, IOKit, /dev/tty, /etc and
    // other file reads or writes, and any read of $HOME beyond the toolchain directory.
    Ok(sb)
}

/// The build-artifact settings of a sandboxed cargo child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Artifacts {
    /// The source tree's own profiles, unchanged.
    AsConfigured,
    /// A verification gate: [`crate::cargo_artifact_policy`] for the argv, the same
    /// definition the host bounded gate uses.
    Verification,
}

/// The observed-memory stop of a whole cycle in a Task lane: the budget
/// `canonical::lane_limits` gives every lane command, the cycle flight included.
pub(crate) const LANE_MEMORY_STOP_BYTES: u64 = 32 << 30;
/// What the cycle controller and its broker keep while one of its gates runs.
pub(crate) const CONTROLLER_HEADROOM_BYTES: u64 = 4 << 30;
/// The most host RAM one isolated gate may be granted: the lane budget less
/// the controller's headroom, so a granted gate's stop always fits inside the
/// stop the runtime already applies to the cycle.
pub const GATE_MEMORY_STOP_MAX_BYTES: u64 = LANE_MEMORY_STOP_BYTES - CONTROLLER_HEADROOM_BYTES;
/// The memory budgeted per concurrent compile job of a granted gate. An
/// estimate for sizing jobs, not an OS limit.
pub use kagiroi_host_admission::cargo_jobs::PER_JOB_MEMORY_BYTES;

/// Host RAM granted to one isolated gate by an arbiter that accounts it for
/// the whole host (see [`crate::host_ram`]). Only a grant enables the managed
/// budget: without one a gate keeps the generic sandbox stop and Cargo's own
/// jobs. The stop stays an observed-memory stop, not a hard limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RamGrant {
    pub(crate) bytes: u64,
    /// The arbiter's record of the grant (holder, generation, scope).
    pub(crate) record: serde_json::Value,
}

/// The one common jobs bound; a budget smaller than one job is refused.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn granted_jobs(bytes: u64, parallelism: u64) -> Result<u64, TaskError> {
    kagiroi_host_admission::cargo_jobs::granted_jobs(bytes, parallelism)
        .map_err(|e| rejected(e.to_string()))
}

pub(crate) use kagiroi_host_admission::cargo_jobs::JobsSetting;

/// Sandbox-owned input observation for the common, I/O-free jobs parser.
pub(crate) struct SandboxJobsLookup<'a> {
    pub cwd: &'a Path,
    pub cargo_home: &'a Path,
    pub readable: &'a dyn Fn(&Path) -> bool,
    pub parallelism: u64,
}

pub(crate) fn jobs_settings(
    args: &[&str],
    lookup: &SandboxJobsLookup<'_>,
) -> Result<Vec<JobsSetting>, TaskError> {
    use kagiroi_host_admission::cargo_jobs as shared;
    let visible = |path: &Path| (lookup.readable)(path) && path.is_file();
    let read = |path: &Path| {
        domain::regular(path, shared::CONFIG_MAX_BYTES as u64)
            .map_err(|_| shared::JobsError("cargo_config_unreadable".into()))
    };
    shared::jobs_settings(
        args,
        &shared::JobsLookup {
            cwd: lookup.cwd,
            cargo_home: lookup.cargo_home,
            visible: &visible,
            read_file: &read,
            parallelism: lookup.parallelism,
            // cargo_command rejects ambient CARGO_BUILD_JOBS in this closed env.
            cargo_build_jobs: None,
        },
    )
    .map_err(|e| rejected(e.to_string()))
}

/// The resources of a sandboxed cargo child, as decided before it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Resources {
    pub memory_stop_bytes: u64,
    /// `CARGO_BUILD_JOBS` the child gets, if the budget sets it.
    pub jobs_env: Option<u64>,
    /// What was asked, allowed and in effect, for the record.
    pub record: serde_json::Value,
}

/// The record of a jobs decision: every setting found, the one Cargo uses
/// (`requested`), what the grant allows, and what is in effect with its source.
fn jobs_record(
    settings: &[JobsSetting],
    allowed: Option<u64>,
    effective: (u64, &str),
    parallelism: u64,
) -> serde_json::Value {
    json!({
        "requested": settings.first().map(JobsSetting::record),
        "allowed": allowed,
        "effective": effective.0,
        "effective_source": effective.1,
        "settings": settings.iter().map(JobsSetting::record).collect::<Vec<_>>(),
        "parallelism": parallelism,
        // The child's environment is closed: an ambient value never reaches it.
        "ambient_cargo_build_jobs": std::env::var("CARGO_BUILD_JOBS").ok(),
        "ambient_cargo_build_jobs_passed": false,
    })
}

impl Resources {
    /// The generic sandbox budget of a non-gate cargo child (dependency
    /// resolution, the generic verify profile): the default stop, Cargo's own jobs.
    pub(crate) fn generic() -> Self {
        let memory_stop_bytes = TreeLimits::default().memory_stop_bytes;
        Self {
            memory_stop_bytes,
            jobs_env: None,
            record: json!({"budget": "generic", "memory_stop_bytes": memory_stop_bytes}),
        }
    }

    /// The budget of an isolated gate without a grant: the generic sandbox
    /// stop and Cargo's own jobs, recorded as Cargo resolves them from
    /// `settings` ([`jobs_settings`]).
    pub(crate) fn unmanaged(settings: &[JobsSetting], parallelism: u64) -> Self {
        let memory_stop_bytes = TreeLimits::default().memory_stop_bytes;
        let effective = match settings.first() {
            Some(setting) => (setting.jobs, setting.source.as_str()),
            None => (parallelism, "cargo_default:available_parallelism"),
        };
        Self {
            memory_stop_bytes,
            jobs_env: None,
            record: json!({
                "budget": "unmanaged",
                "memory_stop_bytes": memory_stop_bytes,
                "grant": null,
                "jobs": jobs_record(settings, None, effective, parallelism),
            }),
        }
    }

    /// The managed budget of a granted gate: its stop is the grant, its jobs
    /// at most what the grant holds at [`PER_JOB_MEMORY_BYTES`] each. The jobs
    /// Cargo would use from `settings` ([`jobs_settings`]: argv, `--config`,
    /// config files) are refused before the child starts when they exceed
    /// that and kept otherwise; with no setting the child gets
    /// `CARGO_BUILD_JOBS` = the allowed jobs, which nothing it reads overrides.
    pub(crate) fn granted(
        settings: &[JobsSetting],
        grant: &RamGrant,
        parallelism: u64,
    ) -> Result<Self, TaskError> {
        if grant.bytes == 0 || grant.bytes > GATE_MEMORY_STOP_MAX_BYTES {
            return Err(rejected("ram_grant_outside_gate_budget"));
        }
        let decision = kagiroi_host_admission::cargo_jobs::constrained_jobs(
            settings,
            grant.bytes,
            parallelism,
        )
        .map_err(|e| rejected(e.to_string()))?;
        let allowed = decision.allowed;
        let effective = (decision.effective, decision.effective_source.as_str());
        Ok(Self {
            memory_stop_bytes: grant.bytes,
            jobs_env: decision.jobs_env,
            record: json!({
                "budget": "granted",
                "memory_stop_bytes": grant.bytes,
                "grant": grant.record,
                "jobs": jobs_record(settings, Some(allowed), effective, parallelism),
            }),
        })
    }
}

/// `cargo build|check|test|metadata` on an isolated workspace copy under the Seatbelt profile
/// and the process-tree supervisor. Run it with `domain::execute(.., CARGO_DOMAIN)`.
pub(crate) fn cargo_command(
    sandbox: &CargoSandbox,
    cargo_args: &[&str],
    artifacts: Artifacts,
    resources: &Resources,
    profile_path: &Path,
    receipt_path: &Path,
    deadline: Instant,
) -> Result<Command, TaskError> {
    cargo_command_with_nonce(
        sandbox,
        cargo_args,
        artifacts,
        resources,
        profile_path,
        receipt_path,
        deadline,
        None,
        None,
    )
}

pub(crate) fn cargo_command_with_nonce(
    sandbox: &CargoSandbox,
    cargo_args: &[&str],
    artifacts: Artifacts,
    resources: &Resources,
    profile_path: &Path,
    receipt_path: &Path,
    deadline: Instant,
    admission_nonce: Option<&str>,
    runner: Option<&InputTestRunner>,
) -> Result<Command, TaskError> {
    if !cargo_args
        .first()
        .is_some_and(|sub| matches!(*sub, "build" | "check" | "test" | "metadata"))
    {
        return Err(rejected("cargo_subcommand_not_permitted"));
    }
    if cargo_args
        .iter()
        .any(|arg| arg.is_empty() || arg.chars().any(char::is_control))
    {
        return Err(rejected("cargo_argument_not_permitted"));
    }
    let apple = apple_toolchain(deadline)?;
    sandbox.validate(&apple, &[profile_path, receipt_path])?;
    let developer_tools = InputTestRunner::document_gate(cargo_args)
        || InputTestRunner::browser_python_gate(cargo_args);
    write_new(
        profile_path,
        {
            let mut profile = seatbelt_profile(sandbox, &apple, runner)?;
            if developer_tools {
                // The document generator creates random staging directories.
                // The selected Python needs entropy to initialise its hash seed.
                profile.push_str("(allow file-read* (literal \"/dev/urandom\"))\n");
            }
            profile
        }
        .as_bytes(),
    )?;
    let bin = sandbox.toolchain.join("bin");
    let text = |path: &Path| utf8(path).map(str::to_string);
    let mut argv = vec![
        "/usr/bin/sandbox-exec".to_string(),
        "-f".to_string(),
        text(profile_path)?,
        text(&bin.join("cargo"))?,
    ];
    argv.extend(cargo_args.iter().map(|arg| arg.to_string()));
    let mut env = vec![
        ("PATH".into(), format!("{}:/usr/bin:/bin", text(&bin)?)),
        ("RUSTC".into(), text(&bin.join("rustc"))?),
        ("CARGO_HOME".into(), text(&sandbox.cargo_home)?),
        ("CARGO_TARGET_DIR".into(), text(&sandbox.target_dir)?),
        ("TMPDIR".into(), text(&sandbox.tmp_dir)?),
        ("HOME".into(), text(&sandbox.tmp_dir)?),
        ("CARGO_NET_OFFLINE".into(), "true".into()),
        ("CARGO_TERM_COLOR".into(), "never".into()),
        ("LC_ALL".into(), "C".into()),
        // rustc itself runs `xcrun --sdk macosx --show-sdk-path`; pin it to the trusted
        // selection instead of the xcode-select state file.
        ("DEVELOPER_DIR".into(), text(&apple.developer_dir)?),
        ("SDKROOT".into(), text(&apple.sdk_root)?),
        // Link with the selected clang directly: the /usr/bin/cc shim runs xcodebuild,
        // which needs Xcode's private frameworks and further Mach services.
        (
            "CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER".into(),
            text(&apple.linker)?,
        ),
        // Build scripts that compile C (cc-rs: ring, blake3) start the same /usr/bin/cc
        // and /usr/bin/ar shims and fail under the profile; give them the selected clang
        // and ar, which the profile already lets the sandbox execute.
        ("CC_aarch64_apple_darwin".into(), text(&apple.linker)?),
        ("AR_aarch64_apple_darwin".into(), text(&apple.archiver)?),
    ];
    // The child gets exactly these entries (the supervisor starts it with this env only),
    // so the policy reaches cargo here or not at all.
    if developer_tools {
        // Select Git or Python directly from the pinned developer directory.
        // The system shims require host discovery outside the lane.
        let path = env.iter_mut().find(|(key, _)| key == "PATH").unwrap();
        path.1 = format!(
            "{}:{}:/usr/bin:/bin",
            text(&bin)?,
            text(&apple.developer_dir.join("usr/bin"))?
        );
    }
    if InputTestRunner::document_gate(cargo_args) {
        // Only the disposable index, with no alternates, is visible to lint.
        env.push((
            "GIT_DIR".into(),
            text(&sandbox.tmp_dir.join("document.git"))?,
        ));
        env.push(("GIT_WORK_TREE".into(), text(&sandbox.workspace)?));
        env.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        env.push(("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()));
        env.push(("GIT_ATTR_NOSYSTEM".into(), "1".into()));
        env.push(("GIT_OPTIONAL_LOCKS".into(), "0".into()));
    }
    if artifacts == Artifacts::Verification {
        env.extend(
            crate::cargo_artifact_policy::for_cargo_args(cargo_args)
                .env
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string())),
        );
    }
    if let Some(runner) = runner {
        if !InputTestRunner::applies_to(cargo_args)
            || runner
                .path
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .any(u8::is_ascii_whitespace)
        {
            return Err(rejected("isolated_input_test_runner_shape_invalid"));
        }
        #[cfg(target_os = "macos")]
        kagiroi_broker::source_context_issue::check_isolated_test_target(
            &sandbox.workspace,
            &sandbox.cargo_home,
            |path| sandbox.readable(path),
        )
        .map_err(|e| rejected(e.to_string()))?;
        let split = argv
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(argv.len());
        argv.splice(split..split, ["--config".into(), runner.cargo_override()?]);
    }
    // The producer builds the same registry units in a --no-run stub.
    // Its compiler sees the same constant marker, and never receives a grant.
    if runner.is_some()
        || (artifacts == Artifacts::Verification && InputTestRunner::seed_build(cargo_args))
    {
        env.push((
            autogenesis_core::source_context::REQUIRED_TEST_VIEW_ENV.into(),
            "1".into(),
        ));
    }
    // Only the decision sets Cargo's jobs through the environment
    // (`jobs_settings` relies on it).
    if env.iter().any(|(key, _)| key == "CARGO_BUILD_JOBS") {
        return Err(rejected("cargo_jobs_env_undecided"));
    }
    if let Some(jobs) = resources.jobs_env {
        env.push(("CARGO_BUILD_JOBS".into(), jobs.to_string()));
    }
    tree_supervised_command_bound(
        argv,
        &sandbox.workspace,
        env,
        receipt_path,
        deadline,
        TreeLimits {
            memory_stop_bytes: resources.memory_stop_bytes,
            ..cargo_tree_limits(sandbox)
        },
        TreeBinding::Normal(admission_nonce),
    )
}

/// The tree limits of a command in `sandbox`.
pub(crate) fn cargo_tree_limits(sandbox: &CargoSandbox) -> TreeLimits {
    TreeLimits {
        // The cwd scan covers the writable roots. The read-only roots are
        // the shared dependency area (#195): build scripts of every Task and
        // lane using it run with a package directory there as cwd, so a cwd
        // there says nothing about whose process it is. They are marked
        // roots: an escaped process there is this run's only if it carries
        // this run's marker (see `TreeLimits::marked_roots`).
        scan_roots: sandbox
            .writable()
            .into_iter()
            .map(Path::to_path_buf)
            .collect(),
        marked_roots: sandbox.read_only.clone(),
        ..TreeLimits::default()
    }
}

/// The variable the tree supervisor sets, in its child's environment, to a
/// value of its own (#195): a process that carries it is a descendant of that
/// run, wherever it went.
pub(crate) const TREE_MARKER_ENV: &str = "KAGIROI_TREE_MARKER";

/// Limits the tree supervisor applies to the child (inherited by every descendant).
pub(crate) struct TreeLimits {
    /// Aggregate observed resident memory of the tree that stops it (not a hard limit).
    pub memory_stop_bytes: u64,
    pub fsize_bytes: u64,
    pub nofile: u64,
    /// Canonical roots for the escaped-descendant cwd scan; the child cwd is always one.
    pub scan_roots: Vec<PathBuf>,
    /// Canonical roots shared with other runs (#195). An escaped process whose cwd is
    /// under one is claimed only when its environment carries this run's marker
    /// ([`TREE_MARKER_ENV`], set by the supervisor to a value of its own and inherited
    /// by every descendant); a process of another run, or of none, is left alone.
    pub marked_roots: Vec<PathBuf>,
    /// Where the child records its own pid, process group and start time,
    /// durable, after its fork and before its exec (#160 E11a review 7/8): it
    /// never runs without it. Absolute; none (and no field in the
    /// specification) when None.
    pub child_record: Option<PathBuf>,
    /// Require the Task owner's durable spawn acknowledgement on the existing
    /// parent-liveness pipe before launching the payload lifecycle.
    pub wait_for_spawn_record: bool,
}

impl Default for TreeLimits {
    fn default() -> Self {
        Self {
            memory_stop_bytes: 4 << 30,
            fsize_bytes: 1 << 30,
            // rustc and cargo hold many object and rlib files open at once.
            nofile: 4096,
            scan_roots: Vec::new(),
            marked_roots: Vec::new(),
            child_record: None,
            wait_for_spawn_record: false,
        }
    }
}

fn supervisor_interpreter() -> Result<PathBuf, TaskError> {
    SUPERVISOR_INTERPRETERS
        .iter()
        .find_map(|program| domain::interpreter(program).ok())
        .map(|(executable, _)| executable)
        .ok_or_else(|| rejected("supervisor_interpreter_unavailable"))
}

/// Runs `argv` under the embedded process-tree supervisor. The returned command must be run
/// with `domain::execute` and a tree-supervised domain, which validates its receipt. The
/// spec, including `env`, is visible in the supervisor's argv: never put a secret in it.
pub(crate) fn tree_supervised_command(
    argv: Vec<String>,
    cwd: &Path,
    env: Vec<(String, String)>,
    receipt_path: &Path,
    deadline: Instant,
    limits: TreeLimits,
) -> Result<Command, TaskError> {
    tree_supervised_command_bound(
        argv,
        cwd,
        env,
        receipt_path,
        deadline,
        limits,
        TreeBinding::Normal(None),
    )
}

enum TreeBinding<'a> {
    Normal(Option<&'a str>),
    OwnerBoot,
}

/// Only the already-authorized owner cycle may run a Mac virtual CPU. This
/// is not an option in a candidate's environment or an execution profile.
pub(crate) fn owner_boot_command(
    command: crate::canonical::LaneCommand,
    receipt_path: &Path,
    deadline: Instant,
) -> Result<Command, TaskError> {
    let base = command
        .argv
        .get(6)
        .ok_or_else(|| rejected("owner_boot_command_invalid"))?;
    if !cfg!(all(target_os = "macos", target_arch = "aarch64"))
        || base.len() != 40
        || !base.bytes().all(|b| b.is_ascii_hexdigit())
        || crate::canonical::own_cycle(&command.cwd, base)?.argv != command.argv
    {
        return Err(rejected("owner_boot_command_invalid"));
    }
    tree_supervised_command_bound(
        command.argv,
        &command.cwd,
        command.env,
        receipt_path,
        deadline,
        crate::canonical::lane_limits(&[]),
        TreeBinding::OwnerBoot,
    )
}

fn tree_supervised_command_bound(
    argv: Vec<String>,
    cwd: &Path,
    env: Vec<(String, String)>,
    receipt_path: &Path,
    deadline: Instant,
    limits: TreeLimits,
    binding: TreeBinding<'_>,
) -> Result<Command, TaskError> {
    if !argv.first().is_some_and(|p| Path::new(p).is_absolute())
        || argv.iter().any(|a| a.contains('\0'))
    {
        return Err(rejected("tree_argv_not_permitted"));
    }
    // The marker is the supervisor's to set; a caller's value would claim for
    // this run whatever carries it.
    if env.iter().any(|(k, v)| {
        k.is_empty() || k.contains(['=', '\0']) || v.contains('\0') || k == TREE_MARKER_ENV
    }) {
        return Err(rejected("tree_env_not_permitted"));
    }
    let mut roots = vec![cwd.to_path_buf()];
    roots.extend(limits.scan_roots);
    for root in roots.iter().chain(&limits.marked_roots) {
        utf8(root)?;
        if root == Path::new("/") || fs::canonicalize(root).ok().as_ref() != Some(root) {
            return Err(rejected("tree_scan_root_not_canonical"));
        }
    }
    if limits.memory_stop_bytes == 0 || limits.fsize_bytes == 0 || limits.nofile < 64 {
        return Err(rejected("tree_limits_invalid"));
    }
    if !receipt_path.is_absolute() || receipt_path.parent().is_none() {
        return Err(rejected("tree_receipt_path_invalid"));
    }
    if limits
        .child_record
        .as_deref()
        .is_some_and(|path| !path.is_absolute() || path.parent().is_none())
    {
        return Err(rejected("tree_child_record_invalid"));
    }
    let mut spec = json!({
        "argv": argv,
        "cwd": utf8(cwd)?,
        "env": env,
        "timeout_ms": deadline.saturating_duration_since(Instant::now()).as_millis() as u64,
        "receipt": utf8(receipt_path)?,
        "limits": {
            "memory_stop_bytes": limits.memory_stop_bytes,
            "fsize_bytes": limits.fsize_bytes,
            "nofile": limits.nofile,
        },
        "scan_roots": roots.iter().map(|r| utf8(r)).collect::<Result<Vec<_>, _>>()?,
        "marked_roots": limits
            .marked_roots
            .iter()
            .map(|r| utf8(r))
            .collect::<Result<Vec<_>, _>>()?,
    });
    // #160 E11a review 8 (§18 L2): only when asked for, so that other
    // callers' specifications are unchanged.
    if let Some(path) = limits.child_record.as_deref() {
        spec["child_record"] = json!(utf8(path)?);
    }
    if limits.wait_for_spawn_record {
        if limits.child_record.is_none() {
            return Err(rejected("tree_spawn_record_required"));
        }
        spec["wait_for_spawn_record"] = json!(true);
    }
    if matches!(binding, TreeBinding::OwnerBoot) {
        spec["owner_boot_cpu_watch"] = json!(true);
    }
    if let TreeBinding::Normal(Some(nonce)) = binding {
        if nonce.len() != 64
            || !nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(rejected("host_admission_nonce_invalid"));
        }
        spec[kagiroi_broker::host_admission::CARGO_NONCE_KEY] = json!(nonce);
    }
    let mut command = Command::new(supervisor_interpreter()?);
    command
        .args(["-I", "-S", "-B", "-c", include_str!("supervisor_tree.py")])
        .arg(spec.to_string())
        .current_dir("/");
    domain::clean_env(&mut command);
    Ok(command)
}

#[cfg(all(test, target_os = "macos"))]
#[path = "cargo_domain_tests.rs"]
mod tests;
