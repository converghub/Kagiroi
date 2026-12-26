//! Trusted, finite identity of the prepared pure power-contract execution.
//!
//! The actual closed supervisor spec is inspected, not the controller's
//! ambient environment. Task-private locations become roles only after exact
//! sandbox-shape checks. Other environment or command forms are not reusable.
use crate::cargo_domain::InputTestRunner;
use crate::verification_reuse::{self as reuse, Refusal, ReuseContextV1, ReuseResult};
use kagiroi_broker::protected_data as data;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Instant;

pub const SCHEMA: &str = "kagiroi.autogenesis.power_execution_context.v1";
const CONTRACT: &str = "prepared-seatbelt-power-context.v1";
const MAX_SPEC: usize = 1 << 20;
const MAX_FILE: u64 = 1 << 30;
const MAX_TOTAL: u64 = 4 << 30;
const MAX_ENTRIES: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerExecutionContextV1 {
    pub schema: String,
    pub contract: String,
    pub context: ReuseContextV1,
    pub normalized_spec: Value,
    pub tool_inputs: BTreeMap<String, Value>,
    pub input_capture_bytes: u64,
    pub capture_bytes_scope: String,
    pub capture_elapsed_ns: u64,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

/// Non-Deserialize file/directory witness. Each hash is rechecked against
/// its opened identity; replacement or in-place mutation before adoption or
/// after a fresh child makes the observation unusable.
pub struct CapturedPowerExecution {
    record: PowerExecutionContextV1,
    guards: Vec<(PathBuf, data::Identity)>,
    vendor: PathBuf,
    vendor_digest: String,
    absent: Vec<PathBuf>,
    private_roots: Vec<(PathBuf, (u64, u64))>,
}
impl CapturedPowerExecution {
    pub fn context(&self) -> &ReuseContextV1 {
        &self.record.context
    }
    pub fn record(&self) -> &PowerExecutionContextV1 {
        &self.record
    }
    pub fn recheck(&self) -> ReuseResult<()> {
        if self.guards.iter().any(|(path, id)| !id.unchanged(path)) {
            return Err(Refusal::InputChangedDuringRead);
        }
        for path in &self.absent {
            match fs::symlink_metadata(path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err(Refusal::InputChangedDuringRead),
            }
        }
        for (path, identity) in &self.private_roots {
            let meta = fs::symlink_metadata(path).map_err(|_| Refusal::InputChangedDuringRead)?;
            if !meta.is_dir() || (meta.dev(), meta.ino()) != *identity {
                return Err(Refusal::InputChangedDuringRead);
            }
        }
        if crate::deps::vendor_digest(&self.vendor).ok().as_deref() != Some(&self.vendor_digest) {
            return Err(Refusal::InputChangedDuringRead);
        }
        Ok(())
    }
}

/// Only the trusted prepared command from CargoSandbox is eligible. The
/// controller path/digest is the already sealed finite producer executable;
/// this function additionally retains and rechecks its opened identity.
/// `vendor_digest` is the existing prepared dependency-area seal, not a new
/// input list. This function launches no discovery/query/test processes.
pub fn capture_power_execution(
    checkout: &Path,
    prepared: &Command,
    controller: &Path,
    controller_sha256: &str,
    vendor: &Path,
    vendor_digest: &str,
    deadline: Instant,
) -> ReuseResult<CapturedPowerExecution> {
    let started = Instant::now();
    let power_args = crate::isolated::cargo_gate_args(reuse::POWER_COMMAND)
        .ok_or(Refusal::UnsupportedContext)?;
    let shape = prepared_shape(checkout, prepared, vendor, &power_args, None)?;
    let mut private_roots = Vec::new();
    for (path, role) in &shape.roles {
        if role == "$DEPENDENCY_SOURCE" {
            continue;
        }
        let path = PathBuf::from(path);
        let meta = fs::symlink_metadata(&path).map_err(|_| Refusal::InputUnavailable)?;
        if !meta.is_dir()
            || meta.mode() & 0o022 != 0
            || fs::canonicalize(&path).ok().as_ref() != Some(&path)
        {
            return Err(Refusal::UnsupportedContext);
        }
        private_roots.push((path, (meta.dev(), meta.ino())));
    }
    if !digest(controller_sha256)
        || vendor_digest.len() != 64
        || !vendor_digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || crate::deps::vendor_digest(vendor).ok().as_deref() != Some(vendor_digest)
    {
        return Err(Refusal::InvalidIdentity);
    }
    let mut files = Capture::new(deadline);
    let controller_digest = files.file(controller, true)?;
    if controller_digest != controller_sha256 {
        return Err(Refusal::InvalidIdentity);
    }
    let policy = checkout.join("xtask/support/broker-policy.v1.json");
    let policy_digest = files.file(&policy, false)?;
    let (tools, profile_normalized) = capture_tools(&mut files, &shape, prepared)?;
    let config = crate::domain::regular(&shape.cargo_home.join("config.toml"), 64 << 10)
        .map_err(|_| Refusal::InputUnavailable)?;
    if config
        != crate::deps::cargo_config(vendor)
            .map_err(|_| Refusal::UnsupportedContext)?
            .as_bytes()
    {
        return Err(Refusal::UnsupportedContext);
    }
    files.entry(&shape.cargo_home.join("config.toml"))?;
    let absent = vec![
        shape.cargo_home.join("config"),
        shape.cargo_home.join("credentials"),
        shape.cargo_home.join("credentials.toml"),
    ];
    // Ancestor configs outside the workspace/cargo-home are not readable by
    // the exact CargoSandbox profile. Cargo-home's lock/cache files may be
    // created by Cargo and are not this pure check's input; do not bind the
    // whole mutable home directory's mtime as a freshness condition.
    for path in &absent {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(Refusal::UnsupportedContext),
        }
    }
    let normalized = json!({"contract":CONTRACT,"argv":shape.argv,"env":shape.env,
        "profile_sha256":sha(profile_normalized.as_bytes()),"cargo_config":"verified_dependency_directory_source.v1",
        "dependency_source_sha256":format!("sha256:{vendor_digest}"),
        "cargo_home_absent":["config","credentials","credentials.toml"],
        "limits":shape.limits,"supervisor_sha256":sha(include_bytes!("supervisor_tree.py")),
        "candidate_execution":reuse::ISOLATED_CANDIDATE});
    let context = ReuseContextV1 {
        gate_id: reuse::POWER_GATE_ID.into(),
        semantic_version: 1,
        input_contract: reuse::POWER_CONTRACT.into(),
        executor_kind: "cargo".into(),
        verifier_sha256: controller_digest,
        policy_sha256: sha(&data::encode(
            &json!({"broker":policy_digest,"cargo_artifacts":crate::cargo_artifact_policy::summary(),"contract":CONTRACT}),
        )),
        executor_sha256: tools["cargo"]["sha256"]
            .as_str()
            .ok_or(Refusal::InvalidIdentity)?
            .into(),
        toolchain_sha256: sha(&data::encode(&json!(tools))),
        public_environment_sha256: sha(&data::encode(&normalized)),
        effective_argv: reuse::POWER_COMMAND.split(' ').map(String::from).collect(),
        scope: "local".into(),
        lane: "local_interactive".into(),
        strictness: "non_strict".into(),
        execution_class: reuse::DIAGNOSTIC_CLASS.into(),
        candidate_execution: reuse::ISOLATED_CANDIDATE.into(),
    };
    context.validate()?;
    let mut capture = CapturedPowerExecution {
        record: PowerExecutionContextV1 {
            schema: SCHEMA.into(),
            contract: CONTRACT.into(),
            context,
            normalized_spec: normalized,
            tool_inputs: tools,
            input_capture_bytes: files.bytes,
            capture_bytes_scope: "hashed_regular_tool_and_policy_files".into(),
            capture_elapsed_ns: started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            acceptance_eligible: false,
            release_proof: false,
        },
        guards: files.guards,
        vendor: vendor.into(),
        vendor_digest: vendor_digest.into(),
        absent,
        private_roots,
    };
    capture.recheck()?;
    capture.record.capture_elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    Ok(capture)
}

/// The tool, toolchain and SDK content observation of a prepared command and
/// its normalized Seatbelt profile (shared by the power reuse context and
/// the gate target seed key, #239 P4).
fn capture_tools(
    files: &mut Capture,
    shape: &Shape,
    prepared: &Command,
) -> ReuseResult<(BTreeMap<String, Value>, String)> {
    let mut tools = BTreeMap::new();
    for (role, path) in [
        ("cargo", shape.toolchain.join("bin/cargo")),
        ("rustc", shape.toolchain.join("bin/rustc")),
        ("sandbox", PathBuf::from("/usr/bin/sandbox-exec")),
        (
            "supervisor_interpreter",
            PathBuf::from(prepared.get_program()),
        ),
        ("linker", shape.linker.clone()),
        ("archiver", shape.archiver.clone()),
    ] {
        tools.insert(
            role.into(),
            json!({"path":path,"sha256":files.file(&path,true)?}),
        );
    }
    // The compiler driver and host Rust standard-library files; this is a
    // content observation, never a version label or component-manifest hit.
    tools.insert(
        "rust_driver".into(),
        files.tree(&shape.toolchain.join("lib"), false)?,
    );
    tools.insert(
        "rust_host".into(),
        files.tree(
            &shape.toolchain.join("lib/rustlib/aarch64-apple-darwin/lib"),
            true,
        )?,
    );
    // SDK membership and bytes matter even when its version string is the
    // same. Bounded failure makes reuse ineligible; it never guesses a hit.
    tools.insert("sdk".into(), files.tree(&shape.sdk, true)?);
    let linker_bin = shape.linker.parent().ok_or(Refusal::UnsupportedContext)?;
    for (role, path) in [
        ("ld", linker_bin.join("ld")),
        (
            "lto",
            linker_bin
                .parent()
                .ok_or(Refusal::UnsupportedContext)?
                .join("lib"),
        ),
    ] {
        let value = if path.is_dir() {
            files.tree(&path, false)?
        } else {
            json!({"path":path,"sha256":files.file(&path,true)?})
        };
        tools.insert(role.into(), value);
    }
    let system = Path::new("/System/Library/CoreServices/SystemVersion.plist");
    tools.insert(
        "system_version".into(),
        json!({"path":system,"sha256":files.file(system,false)?}),
    );
    // The existing profile is generated from the same finite sandbox paths.
    // Normalize those literal locations only, leaving every policy byte.
    let profile =
        crate::domain::regular(&shape.profile, 64 << 10).map_err(|_| Refusal::InputUnavailable)?;
    let profile_text = std::str::from_utf8(&profile).map_err(|_| Refusal::UnsupportedContext)?;
    let profile_normalized = normalize_profile(profile_text, &shape.roles)?;
    files.entry(&shape.profile)?;
    Ok((tools, profile_normalized))
}

/// What a prepared isolated `cargo` command reads besides its workspace,
/// normalized to the lane's roles (#239 P4, the gate target seed key): the
/// tool and toolchain contents, the argv and environment (without
/// `CARGO_BUILD_JOBS`), the normalized Seatbelt profile and the cargo home's
/// configuration. Launches nothing.
pub(crate) struct PreparedInputs {
    /// Observed at this placement. This executable only runs tests; the
    /// registry seed producer uses --no-run and never invokes it.
    pub test_runner_observation: Option<Value>,
    pub tools: BTreeMap<String, Value>,
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub profile_sha256: String,
    pub limits: Value,
    pub capture_bytes: u64,
}

pub(crate) fn capture_prepared_inputs(
    checkout: &Path,
    prepared: &Command,
    runner: Option<&InputTestRunner>,
    cargo_args: &[String],
    vendor: &Path,
    deadline: Instant,
) -> ReuseResult<PreparedInputs> {
    let shape = prepared_shape(checkout, prepared, vendor, cargo_args, runner)?;
    let mut files = Capture::new(deadline);
    let (tools, profile_normalized) = capture_tools(&mut files, &shape, prepared)?;
    let test_runner_observation = match runner {
        Some(runner) => Some(
            json!({"path":runner.path, "sha256":files.file(&runner.path, true)?,
            "grant_sha256":runner.grant.sha256(), "used_by":"fresh_test_execution"}),
        ),
        None => None,
    };
    let config = crate::domain::regular(&shape.cargo_home.join("config.toml"), 64 << 10)
        .map_err(|_| Refusal::InputUnavailable)?;
    if config
        != crate::deps::cargo_config(vendor)
            .map_err(|_| Refusal::UnsupportedContext)?
            .as_bytes()
    {
        return Err(Refusal::UnsupportedContext);
    }
    let mut env = shape.env.clone();
    env.remove("CARGO_BUILD_JOBS");
    Ok(PreparedInputs {
        test_runner_observation,
        tools,
        argv: shape.argv.clone(),
        env,
        profile_sha256: sha(profile_normalized.as_bytes()),
        limits: shape.limits.clone(),
        capture_bytes: files.bytes,
    })
}

/// The signed original isolated run carries this record. Checking its internal
/// digests does not replace authenticating the containing broker snapshot.
pub fn validate_record(record: &Value) -> ReuseResult<PowerExecutionContextV1> {
    let record: PowerExecutionContextV1 =
        serde_json::from_value(record.clone()).map_err(|_| Refusal::OriginalMalformed)?;
    record.context.validate()?;
    if record.schema != SCHEMA
        || record.contract != CONTRACT
        || record.acceptance_eligible
        || record.release_proof
        || record.capture_bytes_scope != "hashed_regular_tool_and_policy_files"
        || record.context.toolchain_sha256 != sha(&data::encode(&json!(record.tool_inputs)))
        || record.context.public_environment_sha256 != sha(&data::encode(&record.normalized_spec))
        || record
            .tool_inputs
            .get("cargo")
            .and_then(|v| v["sha256"].as_str())
            != Some(record.context.executor_sha256.as_str())
    {
        return Err(Refusal::OriginalBindingMismatch);
    }
    Ok(record)
}

struct Shape {
    toolchain: PathBuf,
    sdk: PathBuf,
    linker: PathBuf,
    archiver: PathBuf,
    profile: PathBuf,
    cargo_home: PathBuf,
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    roles: BTreeMap<String, String>,
    limits: Value,
}

fn prepared_shape(
    checkout: &Path,
    command: &Command,
    vendor: &Path,
    cargo_args: &[String],
    runner: Option<&InputTestRunner>,
) -> ReuseResult<Shape> {
    let args = command
        .get_args()
        .map(|s| s.to_str().ok_or(Refusal::UnsupportedContext))
        .collect::<ReuseResult<Vec<_>>>()?;
    if args.len() != 6
        || args[..4] != ["-I", "-S", "-B", "-c"]
        || args[4] != include_str!("supervisor_tree.py")
        || args[5].len() > MAX_SPEC
        || command.get_current_dir() != Some(Path::new("/"))
    {
        return Err(Refusal::UnsupportedContext);
    }
    let interpreter = Path::new(command.get_program());
    let allowed = [
        "/Library/Developer/CommandLineTools/usr/bin/python3",
        "/Applications/Xcode.app/Contents/Developer/usr/bin/python3",
    ];
    if !allowed
        .iter()
        .filter_map(|p| crate::domain::interpreter(p).ok())
        .any(|(p, _)| p == interpreter)
    {
        return Err(Refusal::UnsupportedContext);
    }
    let spec = data::unique_json(args[5].as_bytes()).map_err(|_| Refusal::UnsupportedContext)?;
    normalize_spec(checkout, &spec, vendor, cargo_args, runner)
}

fn normalize_spec(
    checkout: &Path,
    spec: &Value,
    vendor: &Path,
    cargo_args: &[String],
    runner: Option<&InputTestRunner>,
) -> ReuseResult<Shape> {
    let required: BTreeSet<_> = [
        "argv",
        "cwd",
        "env",
        "timeout_ms",
        "receipt",
        "limits",
        "scan_roots",
        "marked_roots",
    ]
    .into_iter()
    .collect();
    let actual: BTreeSet<_> = spec
        .as_object()
        .ok_or(Refusal::UnsupportedContext)?
        .keys()
        .map(String::as_str)
        .collect();
    if !required.is_subset(&actual)
        || actual
            .difference(&required)
            .any(|k| *k != kagiroi_broker::host_admission::CARGO_NONCE_KEY)
        || spec["timeout_ms"].as_u64().is_none_or(|v| v == 0)
        || spec
            .get(kagiroi_broker::host_admission::CARGO_NONCE_KEY)
            .is_some_and(|v| {
                !v.as_str()
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            })
    {
        return Err(Refusal::UnsupportedContext);
    }
    let getpath = |v: &Value| -> ReuseResult<PathBuf> {
        let p = PathBuf::from(v.as_str().ok_or(Refusal::UnsupportedContext)?);
        if !absolute(&p) {
            return Err(Refusal::UnsupportedContext);
        }
        Ok(p)
    };
    let workspace = getpath(&spec["cwd"])?;
    let root = workspace.parent().ok_or(Refusal::UnsupportedContext)?;
    if workspace.file_name().and_then(|s| s.to_str()) != Some("workspace")
        || root.parent() != Some(checkout.join("out/isolated-candidate").as_path())
    {
        return Err(Refusal::UnsupportedContext);
    }
    let mut env = BTreeMap::new();
    for item in spec["env"].as_array().ok_or(Refusal::UnsupportedContext)? {
        let pair = item
            .as_array()
            .filter(|p| p.len() == 2)
            .ok_or(Refusal::UnsupportedContext)?;
        let k = pair[0].as_str().ok_or(Refusal::UnsupportedContext)?;
        let v = pair[1].as_str().ok_or(Refusal::UnsupportedContext)?;
        if env.insert(k.to_string(), v.to_string()).is_some() {
            return Err(Refusal::UnsupportedContext);
        }
    }
    let mut expected: BTreeSet<_> = [
        "PATH",
        "RUSTC",
        "CARGO_HOME",
        "CARGO_TARGET_DIR",
        "TMPDIR",
        "HOME",
        "CARGO_NET_OFFLINE",
        "CARGO_TERM_COLOR",
        "LC_ALL",
        "DEVELOPER_DIR",
        "SDKROOT",
        "CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER",
        "CC_aarch64_apple_darwin",
        "AR_aarch64_apple_darwin",
        "CARGO_INCREMENTAL",
        "CARGO_PROFILE_TEST_DEBUG",
        "CARGO_PROFILE_TEST_SPLIT_DEBUGINFO",
    ]
    .into_iter()
    .collect();
    if runner.is_some() {
        let required = autogenesis_core::source_context::REQUIRED_TEST_VIEW_ENV;
        if env.get(required).map(String::as_str) != Some("1") {
            return Err(Refusal::UnsupportedContext);
        }
        expected.insert(required);
    }
    let got: BTreeSet<_> = env.keys().map(String::as_str).collect();
    if !expected.is_subset(&got) || got.difference(&expected).any(|k| *k != "CARGO_BUILD_JOBS") {
        return Err(Refusal::UnsupportedContext);
    }
    for (key, value) in [
        ("CARGO_NET_OFFLINE", "true"),
        ("CARGO_TERM_COLOR", "never"),
        ("LC_ALL", "C"),
        ("CARGO_INCREMENTAL", "0"),
        ("CARGO_PROFILE_TEST_DEBUG", "0"),
        ("CARGO_PROFILE_TEST_SPLIT_DEBUGINFO", "off"),
    ] {
        if env.get(key).map(String::as_str) != Some(value) {
            return Err(Refusal::UnsupportedContext);
        }
    }
    if env.get("CARGO_BUILD_JOBS").is_some_and(|s| {
        s.parse::<u64>()
            .map_or(true, |n| n == 0 || n > 1024 || n.to_string() != *s)
    }) {
        return Err(Refusal::UnsupportedContext);
    }
    let mut argv: Vec<String> =
        serde_json::from_value(spec["argv"].clone()).map_err(|_| Refusal::UnsupportedContext)?;
    // Only the exact runner option generated for this sealed view is run-local.
    // Cargo passes it to the test launcher. It is absent from the environment of
    // the dependency-only seed producer, rustc and build scripts.
    if let Some(runner) = runner {
        use autogenesis_core::source_context::{SourceRole, ViewKind, launch::LaunchGrant};
        let entry = kagiroi_broker::entry_lock::Contract::compiled()
            .ok_or(Refusal::UnsupportedContext)?
            .entry;
        let grant = LaunchGrant::from_file(runner.grant.file(), runner.grant.sha256())
            .map_err(|_| Refusal::UnsupportedContext)?;
        let args: Vec<_> = cargo_args.iter().map(String::as_str).collect();
        if !InputTestRunner::applies_to(&args)
            || runner.path != checkout.join(entry)
            || grant.role() != SourceRole::TestSourceView
            || grant.view_kind() != ViewKind::GitTree
            || grant.root() != workspace
            || argv.pop()
                != Some(
                    runner
                        .cargo_override()
                        .map_err(|_| Refusal::UnsupportedContext)?,
                )
            || argv.pop().as_deref() != Some("--config")
        {
            return Err(Refusal::UnsupportedContext);
        }
    }
    if argv.len() != 4 + cargo_args.len()
        || argv[..2] != ["/usr/bin/sandbox-exec", "-f"]
        || argv[4..] != *cargo_args
    {
        return Err(Refusal::UnsupportedContext);
    }
    let cargo = PathBuf::from(&argv[3]);
    let toolchain = cargo
        .parent()
        .and_then(Path::parent)
        .ok_or(Refusal::UnsupportedContext)?
        .to_path_buf();
    if !absolute(&toolchain)
        || cargo != toolchain.join("bin/cargo")
        || env["RUSTC"] != toolchain.join("bin/rustc").to_string_lossy()
        || env["PATH"] != format!("{}:/usr/bin:/bin", toolchain.join("bin").display())
    {
        return Err(Refusal::UnsupportedContext);
    }
    let profile = PathBuf::from(&argv[2]);
    let name = profile
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or(Refusal::UnsupportedContext)?;
    let run = name
        .strip_prefix("gate-")
        .and_then(|v| v.strip_suffix(".sb"))
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .ok_or(Refusal::UnsupportedContext)?;
    if profile.parent() != Some(root)
        || spec["receipt"]
            != root
                .join(format!("gate-{run}.supervisor.json"))
                .to_string_lossy()
                .as_ref()
    {
        return Err(Refusal::UnsupportedContext);
    }
    let cargo_home = root.join("cargo-home");
    let target = root.join("target");
    let tmp = root.join("tmp");
    let mut roles = BTreeMap::new();
    roles.insert(
        workspace.to_string_lossy().into_owned(),
        "$WORKSPACE".into(),
    );
    for (key, path, role) in [
        ("CARGO_HOME", &cargo_home, "$CARGO_HOME"),
        ("CARGO_TARGET_DIR", &target, "$TARGET"),
        ("TMPDIR", &tmp, "$TMP"),
        ("HOME", &tmp, "$TMP"),
    ] {
        if env[key] != path.to_string_lossy() {
            return Err(Refusal::UnsupportedContext);
        }
        roles.insert(path.to_string_lossy().into_owned(), role.into());
        env.insert(key.into(), role.into());
    }
    roles.insert(
        vendor.to_string_lossy().into_owned(),
        "$DEPENDENCY_SOURCE".into(),
    );
    if spec["scan_roots"] != json!([workspace, workspace, target, tmp, cargo_home])
        || spec["marked_roots"] != json!([vendor])
    {
        return Err(Refusal::UnsupportedContext);
    }
    let developer = getpath(&json!(env["DEVELOPER_DIR"]))?;
    let sdk = getpath(&json!(env["SDKROOT"]))?;
    let linker = getpath(&json!(env["CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER"]))?;
    let archiver = getpath(&json!(env["AR_aarch64_apple_darwin"]))?;
    if ![&sdk, &linker, &archiver]
        .into_iter()
        .all(|p| p.starts_with(&developer))
        || env["CC_aarch64_apple_darwin"] != linker.to_string_lossy()
    {
        return Err(Refusal::UnsupportedContext);
    }
    let limits = &spec["limits"];
    if !data::keys(limits, &["memory_stop_bytes", "fsize_bytes", "nofile"])
        || ["memory_stop_bytes", "fsize_bytes", "nofile"]
            .into_iter()
            .any(|k| limits[k].as_u64().is_none_or(|v| v == 0))
    {
        return Err(Refusal::UnsupportedContext);
    }
    let mut normalized_argv = argv;
    if let Some(runner) = runner {
        roles.insert(
            runner.path.to_string_lossy().into_owned(),
            "$INPUT_TEST_RUNNER".into(),
        );
        normalized_argv.extend([
            "--config".into(),
            InputTestRunner::override_for("$INPUT_TEST_RUNNER", "$SEALED_TEST_GRANT")
                .map_err(|_| Refusal::UnsupportedContext)?,
        ]);
    }
    normalized_argv[2] = "$SEATBELT_PROFILE".into();
    Ok(Shape {
        toolchain,
        sdk,
        linker,
        archiver,
        profile,
        cargo_home,
        argv: normalized_argv,
        env,
        roles,
        limits: limits.clone(),
    })
}

fn normalize_profile(profile: &str, roles: &BTreeMap<String, String>) -> ReuseResult<String> {
    let mut ancestors = BTreeSet::new();
    for path in roles.keys() {
        for p in Path::new(path).ancestors().skip(1) {
            ancestors.insert(p.to_path_buf());
        }
    }
    let mut result = Vec::new();
    for line in profile.lines() {
        let mut normalized = line.to_string();
        for (path, role) in roles {
            let quoted =
                crate::domain::literal(Path::new(path)).map_err(|_| Refusal::UnsupportedContext)?;
            normalized = normalized.replace(&quoted, &format!("\"{role}\""));
        }
        if let Some(rest) = normalized.strip_prefix("(allow file-read-metadata") {
            let mut rest = rest
                .strip_suffix(')')
                .ok_or(Refusal::UnsupportedContext)?
                .to_string();
            for path in &ancestors {
                let quoted =
                    crate::domain::literal(path).map_err(|_| Refusal::UnsupportedContext)?;
                rest = rest.replace(&format!(" (literal {quoted})"), " (literal \"$ANCESTOR\")");
            }
            // Parse only the generated metadata-literal grammar and use set
            // semantics; depth/order never becomes a Task-location key.
            let mut literals = BTreeSet::new();
            let mut remain = rest.as_str();
            while !remain.is_empty() {
                remain = remain
                    .strip_prefix(" (literal ")
                    .ok_or(Refusal::UnsupportedContext)?;
                let mut stream = serde_json::Deserializer::from_str(remain).into_iter::<String>();
                let literal = stream
                    .next()
                    .ok_or(Refusal::UnsupportedContext)?
                    .map_err(|_| Refusal::UnsupportedContext)?;
                remain = remain
                    .get(stream.byte_offset()..)
                    .and_then(|v| v.strip_prefix(')'))
                    .ok_or(Refusal::UnsupportedContext)?;
                literals.insert(literal);
            }
            normalized = format!(
                "(allow file-read-metadata{})",
                literals
                    .into_iter()
                    .map(|v| format!(" (literal {})", serde_json::to_string(&v).unwrap()))
                    .collect::<String>()
            );
        }
        result.push(normalized);
    }
    Ok(result.join("\n"))
}

fn absolute(p: &Path) -> bool {
    p.is_absolute()
        && p.components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}
fn sha(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}
fn digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(data::hex64)
}

struct Capture {
    guards: Vec<(PathBuf, data::Identity)>,
    bytes: u64,
    entries: usize,
    deadline: Instant,
    hashes: BTreeMap<(u64, u64), (data::Identity, String)>,
    read_buffer: Box<[u8]>,
}
impl Capture {
    fn new(deadline: Instant) -> Self {
        Self {
            guards: Vec::new(),
            bytes: 0,
            entries: 0,
            deadline,
            hashes: BTreeMap::new(),
            read_buffer: vec![0; 64 << 10].into_boxed_slice(),
        }
    }
    fn budget(&mut self) -> ReuseResult<()> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES || self.bytes > MAX_TOTAL || Instant::now() >= self.deadline {
            Err(Refusal::InputBudgetExceeded)
        } else {
            Ok(())
        }
    }
    fn entry(&mut self, path: &Path) -> ReuseResult<()> {
        self.budget()?;
        let id = data::Identity::at(path).map_err(|_| Refusal::InputUnavailable)?;
        self.guards.push((path.into(), id));
        Ok(())
    }
    fn file(&mut self, path: &Path, executable: bool) -> ReuseResult<String> {
        self.budget()?;
        let meta = fs::symlink_metadata(path).map_err(|_| Refusal::InputUnavailable)?;
        self.hash_observed_file(path, executable, &meta)
    }

    /// The direct caller or tree walk has already charged and lstat'ed this
    /// entry. The file we open must match that exact observation on both ends
    /// of the read. An alias can reuse bytes only for the same full identity.
    fn hash_observed_file(
        &mut self,
        path: &Path,
        executable: bool,
        meta: &fs::Metadata,
    ) -> ReuseResult<String> {
        let before = data::Identity::from(meta);
        if !meta.is_file()
            || meta.mode() & 0o022 != 0
            || meta.len() > MAX_FILE
            || (executable && meta.mode() & 0o111 == 0)
        {
            return Err(Refusal::UnsupportedContext);
        }
        if let Some((observed, digest)) = self.hashes.get(&(meta.dev(), meta.ino())) {
            if observed != &before {
                return Err(Refusal::InputChangedDuringRead);
            }
            self.guards.push((path.into(), before));
            return Ok(digest.clone());
        }
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|_| Refusal::InputUnavailable)?;
        if data::Identity::from(&file.metadata().map_err(|_| Refusal::InputUnavailable)?) != before
        {
            return Err(Refusal::InputChangedDuringRead);
        }
        // Same SHA-256 values, accelerated implementation (deps::FastSha256).
        let mut hash = <crate::deps::FastSha256 as sha2_resume::Digest>::new();
        loop {
            let n = file
                .read(&mut self.read_buffer)
                .map_err(|_| Refusal::InputUnavailable)?;
            if n == 0 {
                break;
            }
            self.bytes += n as u64;
            if self.bytes > MAX_TOTAL || Instant::now() >= self.deadline {
                return Err(Refusal::InputBudgetExceeded);
            }
            sha2_resume::Digest::update(&mut hash, &self.read_buffer[..n]);
        }
        if !before.unchanged(path)
            || data::Identity::from(&file.metadata().map_err(|_| Refusal::InputUnavailable)?)
                != before
        {
            return Err(Refusal::InputChangedDuringRead);
        }
        let result = format!(
            "sha256:{}",
            crate::deps::hex(sha2_resume::Digest::finalize(hash).as_slice())
        );
        self.hashes
            .insert((meta.dev(), meta.ino()), (before.clone(), result.clone()));
        self.guards.push((path.into(), before));
        Ok(result)
    }
    fn tree(&mut self, root: &Path, recurse: bool) -> ReuseResult<Value> {
        let canonical = fs::canonicalize(root).map_err(|_| Refusal::InputUnavailable)?;
        self.entry(root)?;
        let mut files = BTreeMap::new();
        let mut active = BTreeSet::new();
        self.walk(
            &canonical,
            &canonical,
            Path::new(""),
            recurse,
            &mut active,
            &mut files,
        )?;
        Ok(json!({"path":canonical,"files":files.len(),"digest":sha(&data::encode(&json!(files)))}))
    }
    fn walk(
        &mut self,
        root: &Path,
        path: &Path,
        relative: &Path,
        recurse: bool,
        active: &mut BTreeSet<PathBuf>,
        entries: &mut BTreeMap<String, Value>,
    ) -> ReuseResult<()> {
        self.budget()?;
        let meta = fs::symlink_metadata(path).map_err(|_| Refusal::InputUnavailable)?;
        let name = relative
            .to_str()
            .ok_or(Refusal::UnsupportedContext)?
            .to_string();
        if meta.is_file() {
            // Same charge as the stand-alone file measurement, in addition to
            // the walked entry. The one guard covers both observations.
            self.budget()?;
            let digest = self.hash_observed_file(path, false, &meta)?;
            entries.insert(name, json!({"bytes":meta.len(),"sha256":digest}));
            return Ok(());
        }
        self.guards.push((path.into(), data::Identity::from(&meta)));
        if meta.file_type().is_symlink() {
            let target = fs::canonicalize(path).map_err(|_| Refusal::InputUnavailable)?;
            if !target.starts_with(root) {
                return Err(Refusal::UnsupportedContext);
            }
            entries.insert(
                format!("{name}@link"),
                json!(fs::read_link(path).map_err(|_| Refusal::InputUnavailable)?),
            );
            return self.walk(root, &target, relative, recurse, active, entries);
        }
        if !meta.is_dir() || meta.mode() & 0o022 != 0 {
            return Err(Refusal::UnsupportedContext);
        }
        if !active.insert(path.into()) {
            // A finite directory graph can contain SDK aliases such as
            // Ruby Headers/ruby/ruby -> ".". Record the exact edge; the
            // original node's complete membership/bytes are already visited.
            entries.insert(
                format!("{name}@directory_ref"),
                json!(
                    path.strip_prefix(root)
                        .map_err(|_| Refusal::UnsupportedContext)?
                ),
            );
            return Ok(());
        }
        let mut names = fs::read_dir(path)
            .map_err(|_| Refusal::InputUnavailable)?
            .map(|e| {
                e.map(|e| e.file_name())
                    .map_err(|_| Refusal::InputUnavailable)
            })
            .collect::<ReuseResult<Vec<_>>>()?;
        names.sort();
        entries.insert(format!("{name}/"), json!(names));
        for child in names {
            let next = path.join(&child);
            if !recurse
                && fs::symlink_metadata(&next)
                    .map_err(|_| Refusal::InputUnavailable)?
                    .is_dir()
            {
                continue;
            }
            self.walk(root, &next, &relative.join(child), recurse, active, entries)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "verification_reuse_context_tests.rs"]
mod tests;
