//! Canonical DevelopmentCycleV1 verification of an agent Task (#138 A02).
//!
//! For a Kagiroi source repository the Task runs the repository's own
//! DevelopmentCycleV1 on its change. A Task-owned lane is created at the base
//! commit by the repository's parallel workspace helper (an independent
//! repository with its own lease). The lane's broker builds the base commit's
//! xtask with the exact producer command it seals
//! (`cargo build --package xtask --bin xtask`, PrebuiltXtaskMaterialization).
//! The candidate is then applied to the lane as data, and the sealed xtask
//! runs `dev --changed --isolated-candidate-execution seatbelt-cargo`: the
//! broker admits it as cycle owner only because it was built from the
//! committed HEAD (PrebuiltIsolatedCycleOwnerV1), and the cycle runs every
//! gate that executes candidate code in the isolated Seatbelt lane
//! (`crate::isolated`) or blocks it as not isolatable. Gate selection,
//! progress records, source checks and the verdict are the cycle's own.
//!
//! The Task binds the xtask digest, the lane tree and generation, the cycle
//! record, every gate verdict and the reflected tree. A cycle that is not a
//! local pass, or any mismatch with the Task, stops it with a typed reason;
//! nothing falls back to host execution of candidate code.
use crate::TaskError;
use crate::domain::rejected;
use autogenesis_core::schema::{
    CANDIDATE_EXECUTION_NOT_ISOLATABLE, CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) const HELPER: &str = "scripts/kagiroi_parallel_workspace.py";
/// The source's storage lifecycle, which retires the Task's released lane
/// (#148 stage 1b).
pub(crate) const LIFECYCLE: &str = "scripts/kagiroi_storage_lifecycle.py";
/// Where the retirement writes its plan and apply records, relative to the
/// Task's state directory (the lifecycle writes only under a cwd's `out`);
/// the records are saved as artifacts and the directory is Task scratch.
pub(crate) const RETIRE_PLAN_DIR: &str = "out/lane-retire-plan";
pub(crate) const RETIRE_APPLY_DIR: &str = "out/lane-retire-apply";
pub(crate) const BROKER_INSTALL: &str = "scripts/kagiroi_broker_install.py";
pub(crate) const IMPACT_MANIFEST: &str =
    "docs/reference/traceability/autogenesis-impact-manifest.json";
pub(crate) const BROKER: &str = "out/broker/bin/kagiroi-broker";
/// The sealed controller the lane's broker builds (the broker's
/// `prebuilt::Profile::ControllerDebug`, Cargo profile `controller`).
pub(crate) const CONTROLLER: &str = "out/cargo/controller/kagiroi-dev-controller";
/// Where the Task's cycle writes its record (relative to the lane).
pub(crate) const CYCLE_DIR: &str = "out/reactor/task-development-cycle";
/// The cycle's record, in its artifact directory.
pub(crate) const CYCLE_RECORD: &str = "development-cycle.json";
/// Where the cycle a person runs on their own change writes its record.
pub(crate) const OWN_CYCLE_DIR: &str = "out/reactor/development-cycle-v1";
pub(crate) const OWN_CYCLE: &str = "scripts/kagiroi_dev_cycle.py";
pub(crate) const SCRIPT_PREFIX: &str = "scripts/";
/// Its gate timing report, in the same directory.
pub(crate) const CYCLE_TIMING: &str = "gate-plan/gate-timing-report.json";
pub(crate) const CYCLE_SCHEMA: &str = "kagiroi.autogenesis.development_cycle.v1";
/// The verdict of a cycle that passed every local phase: its native host
/// execution is never a descendant-lifetime proof, so it stays diagnostic.
const CYCLE_LOCAL_PASS: (&str, &str, &str) = (
    "diagnostic_only",
    "done",
    "NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF",
);
pub(crate) const RECORD_SCHEMA: &str = "kagiroi.task.development_cycle_verification.v1";
pub(crate) const RETIRE_RECORD_SCHEMA: &str = "kagiroi.task.lane_retirement.v1";
const LANE_TTL_HOURS: &str = "6";
const BROKER_TIMEOUT_SECS: &str = "1800";
const PYTHON: &str = "/usr/bin/python3";

/// Whether a source tree carries the cycle's xtask, its impact rules and the
/// lane helper.
pub(crate) fn planner_available(names: &BTreeSet<String>) -> bool {
    [
        HELPER,
        BROKER_INSTALL,
        IMPACT_MANIFEST,
        "tools/kagiroi_dev_controller/Cargo.toml",
        "crates/autogenesis_core/src/gate_plan.rs",
        "crates/autogenesis_core/src/gate_executor.rs",
    ]
    .iter()
    .all(|name| names.contains(*name))
}

pub(crate) const PLANNER_PREFIXES: &[&str] = &[
    "xtask/",
    "tools/kagiroi_dev_controller/",
    "crates/kagiroi_controller_checks/",
    "crates/kagiroi_gate_plan_report/",
    "crates/autogenesis_core/",
    "crates/kagiroi_task_runtime/",
    "crates/kagiroi_host_admission/",
    "tools/kagiroi_broker/",
];

/// A changed path the cycle reads as its own input (its gate rules or its
/// code). The candidate must not choose its own gates.
pub(crate) fn planner_input(path: &str) -> bool {
    path == IMPACT_MANIFEST
        || PLANNER_PREFIXES
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

pub(crate) fn planner_input_changed(changed: &[String]) -> Option<&String> {
    changed.iter().find(|path| planner_input(path))
}

/// The lane's name (the helper accepts `[a-z][a-z0-9]*(-[a-z0-9]+)*`).
pub(crate) fn lane_name(task_id: &str) -> String {
    let hex: String = task_id
        .trim_start_matches("task-")
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .take(20)
        .collect::<String>()
        .to_ascii_lowercase();
    format!("t-{hex}")
}

/// The lane of one run of a resident Task's verification (#452): the Task's
/// lane name, the first 16 hex digits of the verification, and for a run
/// after the first (a validate run again after a generation end) `a<run>`.
/// Every run has its own lane, so a later validate never finds an earlier
/// one's in its way. At most 51 characters, in the helper's pattern.
pub(crate) fn resident_lane_name(task_id: &str, verification_id: &str, run: u32) -> String {
    let hex: String = verification_id
        .trim_start_matches("ver-")
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase();
    match run {
        0 | 1 => format!("{}-{hex}", lane_name(task_id)),
        run => format!("{}-{hex}-a{run}", lane_name(task_id)),
    }
}

fn home() -> Result<PathBuf, TaskError> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| rejected("home_directory_unavailable"))
}

fn text(path: &Path) -> Result<String, TaskError> {
    path.to_str()
        .filter(|text| !text.chars().any(char::is_control))
        .map(str::to_string)
        .ok_or_else(|| rejected("lane_path_not_representable"))
}

/// The account's home from the user database (`getpwuid_r` of the effective
/// uid), never from `HOME`: the home whose `.cargo/bin/cargo` Rustup proxy
/// the lane broker's `CargoTool::discover` accepts.
fn account_home() -> Result<PathBuf, TaskError> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: an all-zero passwd is valid (pointers and integers); getpwuid_r
    // writes only into it and the scratch buffer.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0u8; 65536];
    let mut found = std::ptr::null_mut();
    // SAFETY: every pointer is valid for the call and the buffer length is
    // its own.
    let code = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut found,
        )
    };
    if code != 0 || found.is_null() || entry.pw_dir.is_null() {
        return Err(rejected("account_home_unavailable"));
    }
    // SAFETY: a successful getpwuid_r leaves a NUL-terminated pw_dir in the
    // buffer, which outlives this read.
    let home = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    let home = PathBuf::from(std::ffi::OsStr::from_bytes(home.to_bytes()));
    if !home.is_absolute() {
        return Err(rejected("account_home_unavailable"));
    }
    Ok(home)
}

/// `RunnerConfig::lane_cargo_bin` as checked before every lane command
/// starts (#195). It is a host setting (no Task request or candidate reaches
/// it) and may name exactly one directory: the account's own Rustup proxies,
/// `<account home>/.cargo/bin` with the home from the user database, not
/// from `HOME`. A path that is not text, has a control character or a `:`
/// (more than one PATH element), is relative, names any other directory or
/// is not a directory is refused. The check is needed before the command
/// and not only in the broker: the lane's broker installer runs `cargo` and
/// `rustc` from this PATH before the broker's own proxy and toolchain check
/// (`CargoTool::discover`, which stays as it is), so a later refusal could
/// not undo what a directory placed first on PATH had already run.
pub(crate) fn account_cargo_bin(configured: &Path) -> Result<PathBuf, TaskError> {
    let raw = configured
        .to_str()
        .ok_or_else(|| rejected("lane_cargo_bin_not_representable"))?;
    if raw.chars().any(char::is_control) {
        return Err(rejected("lane_cargo_bin_control_character"));
    }
    if raw.contains(':') {
        return Err(rejected("lane_cargo_bin_not_a_single_directory"));
    }
    if !configured.is_absolute() {
        return Err(rejected("lane_cargo_bin_not_absolute"));
    }
    let expected = account_home()?.join(".cargo").join("bin");
    if configured.as_os_str() != expected.as_os_str() {
        return Err(rejected("lane_cargo_bin_not_the_account_proxy_directory"));
    }
    if !std::fs::metadata(&expected).is_ok_and(|meta| meta.is_dir()) {
        return Err(rejected("lane_cargo_bin_not_a_directory"));
    }
    Ok(expected)
}

/// Puts the account's Rustup proxies first on a lane command's `PATH`
/// (`RunnerConfig::lane_cargo_bin`, checked by [`account_cargo_bin`]); its
/// `HOME` and everything else stay as built. A runner whose `HOME` is a state
/// directory of its own (a measurement that keeps every Kagiroi state under
/// its run root) uses this instead of moving its `HOME`.
pub(crate) fn use_cargo_bin(command: &mut LaneCommand, configured: &Path) -> Result<(), TaskError> {
    let cargo_bin = account_cargo_bin(configured)?;
    let entry = command
        .env
        .iter_mut()
        .find(|(key, _)| key == "PATH")
        .ok_or_else(|| rejected("lane_command_path_missing"))?;
    let rest = entry
        .1
        .split_once(':')
        .map_or("/usr/bin:/bin", |(_, rest)| rest);
    entry.1 = format!("{}:{rest}", text(&cargo_bin)?);
    Ok(())
}

/// A trusted lane command: base code with the user's toolchain and crate
/// cache, as the argv, cwd and complete environment the process-tree
/// supervisor runs (no inherited variable reaches it; cargo stays offline).
/// Its descendants (cargo, rustc, the broker's own children) are stopped and
/// reaped with it, on cancellation and deadline too.
#[derive(Debug)]
pub(crate) struct LaneCommand {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

fn lane_command(program: &str, args: &[String], cwd: &Path) -> Result<LaneCommand, TaskError> {
    let home = home()?;
    let mut argv = vec![program.to_string()];
    argv.extend(args.iter().cloned());
    let env = [
        ("HOME", text(&home)?),
        ("PATH", format!("{}/.cargo/bin:/usr/bin:/bin", text(&home)?)),
        ("CARGO_NET_OFFLINE", "true".into()),
        ("LC_ALL", "C".into()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect();
    Ok(LaneCommand {
        argv,
        cwd: cwd.to_path_buf(),
        env,
    })
}

/// Limits of a lane command's tree: builds of the whole xtask graph and the
/// cycle's gates run in it, so the observed-memory stop is far above one
/// Rust build; the cwd scan also covers `scan_roots`.
pub(crate) fn lane_limits(scan_roots: &[&Path]) -> crate::cargo_domain::TreeLimits {
    crate::cargo_domain::TreeLimits {
        memory_stop_bytes: 32 << 30,
        fsize_bytes: 8 << 30,
        nofile: 16384,
        scan_roots: scan_roots.iter().map(|root| root.to_path_buf()).collect(),
        // The cycle's isolated gates run under their own supervisor, which
        // marks the shared dependency area (#195) with its own value.
        marked_roots: Vec::new(),
        child_record: None,
        wait_for_spawn_record: false,
    }
}

/// Limits of a heavy lane stage that holds `granted` bytes of host RAM
/// (`crate::host_ram`): its tree's observed-memory stop is the grant, at most
/// the lane budget, instead of the lane budget nothing accounts.
pub(crate) fn granted_lane_limits(
    scan_roots: &[&Path],
    granted: u64,
) -> crate::cargo_domain::TreeLimits {
    crate::cargo_domain::TreeLimits {
        memory_stop_bytes: granted.clamp(1, crate::cargo_domain::LANE_MEMORY_STOP_BYTES),
        ..lane_limits(scan_roots)
    }
}

/// The helper runs from `cwd`, a directory this Task owns: the process-tree
/// supervisor scans a command's cwd for escaped descendants, and the shared
/// source repository or lanes root holds other Tasks' and lanes' processes.
pub(crate) fn helper_create(
    source: &Path,
    lanes_root: &Path,
    name: &str,
    commit: &str,
    owner: &str,
    boots: bool,
    cwd: &Path,
) -> Result<LaneCommand, TaskError> {
    let mut args = vec![
        "-I".into(),
        "-S".into(),
        text(&source.join(HELPER))?,
        "create".into(),
        name.into(),
        "--source".into(),
        text(source)?,
        "--root".into(),
        text(lanes_root)?,
        "--ref".into(),
        commit.into(),
        "--owner".into(),
        owner.into(),
        "--ttl-hours".into(),
        LANE_TTL_HOURS.into(),
    ];
    // Only a lane whose OS is booted needs the files it boots with.
    if !boots {
        args.push("--skip-compat-rootfs".into());
    }
    lane_command(PYTHON, &args, cwd)
}

/// Run from the Task's own lane (see [`helper_create`]).
pub(crate) fn helper_release(
    source: &Path,
    lanes_root: &Path,
    name: &str,
    owner: &str,
    lane: &Path,
) -> Result<LaneCommand, TaskError> {
    let args = vec![
        "-I".into(),
        "-S".into(),
        text(&source.join(HELPER))?,
        "release".into(),
        name.into(),
        "--source".into(),
        text(source)?,
        "--root".into(),
        text(lanes_root)?,
        "--owner".into(),
        owner.into(),
    ];
    lane_command(PYTHON, &args, lane)
}

/// The lifecycle's plan for this Task's lane alone, from the Task's own
/// copies of its cycle evidence, written to `artifact_dir` (under the Task's
/// `out`). Run from the Task's state directory. With `tail` (the journal of
/// an apply that started removing the lane's identity skeleton, and its
/// digest) the plan continues that removal only (#160 E11a). With
/// `baseline` (the first plan of this lane's retirement, and its digest) a
/// referenced file still the recorded one is not read again.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lifecycle_plan(
    source: &Path,
    lanes_root: &Path,
    lane: &Path,
    owner: &str,
    evidence: &[PathBuf],
    tail: Option<(&Path, &str)>,
    baseline: Option<(&Path, &str)>,
    task_dir: &Path,
    artifact_dir: &Path,
) -> Result<LaneCommand, TaskError> {
    lifecycle_plan_kind(
        source,
        lanes_root,
        lane,
        owner,
        evidence,
        tail,
        baseline,
        task_dir,
        artifact_dir,
        LaneRetirementKind::WholeLane,
    )
}

/// Two existing lifecycle effects, never an arbitrary caller-selected kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaneRetirementKind {
    WholeLane,
    RetainEvidence,
}
impl LaneRetirementKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::WholeLane => "task_lane_retire",
            Self::RetainEvidence => "task_lane_payload_retire",
        }
    }
}

/// [`lifecycle_plan`] for a kind of retirement. A tail (the removal of the
/// lane's identity skeleton) belongs to the whole-lane kind only: a payload
/// retirement keeps the skeleton (#160 E11a, DESIGN.md §21.2-3).
#[allow(clippy::too_many_arguments)]
pub(crate) fn lifecycle_plan_kind(
    source: &Path,
    lanes_root: &Path,
    lane: &Path,
    owner: &str,
    evidence: &[PathBuf],
    tail: Option<(&Path, &str)>,
    baseline: Option<(&Path, &str)>,
    task_dir: &Path,
    artifact_dir: &Path,
    kind: LaneRetirementKind,
) -> Result<LaneCommand, TaskError> {
    if kind == LaneRetirementKind::RetainEvidence && tail.is_some() {
        return Err(rejected("maintenance_payload_tail_invalid"));
    }
    let mut args = vec![
        "-I".into(),
        "-S".into(),
        text(&source.join(LIFECYCLE))?,
        "plan".into(),
        "--source".into(),
        text(source)?,
        "--workspace-root".into(),
        text(lanes_root)?,
        "--kind".into(),
        kind.as_str().into(),
        "--task-lane".into(),
        text(lane)?,
        "--task-owner".into(),
        owner.into(),
    ];
    for path in evidence {
        args.push("--task-evidence".into());
        args.push(text(path)?);
    }
    if let Some((journal, sha256)) = tail {
        args.push("--task-tail-journal".into());
        args.push(text(journal)?);
        args.push("--task-tail-journal-sha256".into());
        args.push(sha256.into());
    }
    if let Some((plan, sha256)) = baseline {
        args.push("--task-reference-baseline".into());
        args.push(text(plan)?);
        args.push("--task-reference-baseline-sha256".into());
        args.push(sha256.into());
    }
    // A plan records its policy; this kind consults none of it.
    for flag in [
        "--hot-days",
        "--hot-sessions",
        "--cargo-stale-days",
        "--workspace-idle-days",
    ] {
        args.push(flag.into());
        args.push("0".into());
    }
    args.push("--artifact-dir".into());
    args.push(text(artifact_dir)?);
    lane_command(PYTHON, &args, task_dir)
}

/// Where the placement retirement writes its plan and apply records
/// (#195 PR2c), relative to the Task's state directory.
pub(crate) const PLACEMENT_PLAN_DIR: &str = "out/lane-placement-retire-plan";
pub(crate) const PLACEMENT_APPLY_DIR: &str = "out/lane-placement-retire-apply";

/// The lifecycle's plan retiring this Task lane's placement alone (#195
/// PR2c): its placed executable, its pointer and its pin of the origin, read
/// exactly and without walking the lane. Run from the Task's state directory.
pub(crate) fn placement_plan(
    source: &Path,
    lanes_root: &Path,
    lane: &Path,
    owner: &str,
    task_dir: &Path,
    artifact_dir: &Path,
) -> Result<LaneCommand, TaskError> {
    let mut args = vec![
        "-I".into(),
        "-S".into(),
        text(&source.join(LIFECYCLE))?,
        "plan".into(),
        "--source".into(),
        text(source)?,
        "--workspace-root".into(),
        text(lanes_root)?,
        "--kind".into(),
        "xtask_placement_retire".into(),
        "--task-lane".into(),
        text(lane)?,
        "--task-owner".into(),
        owner.into(),
    ];
    // A plan records its policy; this kind consults none of it.
    for flag in [
        "--hot-days",
        "--hot-sessions",
        "--cargo-stale-days",
        "--workspace-idle-days",
    ] {
        args.push(flag.into());
        args.push("0".into());
    }
    args.push("--artifact-dir".into());
    args.push(text(artifact_dir)?);
    lane_command(PYTHON, &args, task_dir)
}

/// Applies that plan, bound by the digest of the file this Task read back.
pub(crate) fn placement_apply(
    source: &Path,
    plan: &Path,
    plan_sha256: &str,
    task_dir: &Path,
    artifact_dir: &Path,
) -> Result<LaneCommand, TaskError> {
    let args = vec![
        "-I".into(),
        "-S".into(),
        text(&source.join(LIFECYCLE))?,
        "apply".into(),
        "--source".into(),
        text(source)?,
        "--plan".into(),
        text(plan)?,
        "--plan-sha256".into(),
        plan_sha256.into(),
        "--kind".into(),
        "xtask_placement_retire".into(),
        "--artifact-dir".into(),
        text(artifact_dir)?,
    ];
    lane_command(PYTHON, &args, task_dir)
}

/// Applies that plan, bound by the digest of the file this Task read back.
pub(crate) fn lifecycle_apply(
    source: &Path,
    plan: &Path,
    plan_sha256: &str,
    task_dir: &Path,
    artifact_dir: &Path,
) -> Result<LaneCommand, TaskError> {
    lifecycle_apply_kind(
        source,
        plan,
        plan_sha256,
        task_dir,
        artifact_dir,
        LaneRetirementKind::WholeLane,
    )
}

pub(crate) fn lifecycle_apply_kind(
    source: &Path,
    plan: &Path,
    plan_sha256: &str,
    task_dir: &Path,
    artifact_dir: &Path,
    kind: LaneRetirementKind,
) -> Result<LaneCommand, TaskError> {
    let args = vec![
        "-I".into(),
        "-S".into(),
        text(&source.join(LIFECYCLE))?,
        "apply".into(),
        "--source".into(),
        text(source)?,
        "--plan".into(),
        text(plan)?,
        "--plan-sha256".into(),
        plan_sha256.into(),
        "--kind".into(),
        kind.as_str().into(),
        "--artifact-dir".into(),
        text(artifact_dir)?,
    ];
    lane_command(PYTHON, &args, task_dir)
}

/// The lease owner of a Task's lane.
pub(crate) fn lane_owner(task_id: &str) -> String {
    format!("kagiroi-task:{task_id}")
}

/// The plan digest the lifecycle printed (`plan_sha256: <hex>`).
pub(crate) fn printed_plan_sha256(stdout: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("plan_sha256: "))
        .map(str::trim)
        .find(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
}

pub(crate) fn broker_install(lane: &Path) -> Result<LaneCommand, TaskError> {
    let args = vec!["-I".into(), "-S".into(), BROKER_INSTALL.into()];
    lane_command(PYTHON, &args, lane)
}

/// A flight of the lane's own broker (its entry lock binds it to the lane).
pub(crate) fn broker_flight(
    lane: &Path,
    scope: &str,
    argv: &[String],
) -> Result<LaneCommand, TaskError> {
    let mut args = vec![
        "--scope".into(),
        scope.into(),
        "--execution-class".into(),
        "authority-free-local-diagnostic".into(),
        "--timeout-secs".into(),
        BROKER_TIMEOUT_SECS.into(),
        "--".into(),
    ];
    args.extend(argv.iter().cloned());
    lane_command(&text(&lane.join(BROKER))?, &args, lane)
}

/// A query of the lane's broker that starts no flight (its source generation).
pub(crate) fn broker_query(lane: &Path, args: &[String]) -> Result<LaneCommand, TaskError> {
    lane_command(&text(&lane.join(BROKER))?, args, lane)
}

/// The lane path the helper reports, checked against where it must be.
pub(crate) fn created_lane(
    stdout: &[u8],
    lanes_root: &Path,
    name: &str,
    commit: &str,
    owner: &str,
) -> Result<PathBuf, TaskError> {
    let manifest: Value =
        serde_json::from_slice(stdout).map_err(|_| rejected("lane_manifest_unreadable"))?;
    let expected = lanes_root.join(name);
    let ok = manifest["complete"] == true
        && manifest["workspace"].as_str() == expected.to_str()
        && manifest["source_commit"] == commit
        && manifest["owner"] == owner
        && manifest["lease"]["state"] == "active"
        && manifest["acceptance_eligible"] == false;
    if !ok {
        return Err(rejected("lane_manifest_mismatch"));
    }
    Ok(expected)
}

fn gate_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// The exact producer command the broker seals: the broker's own
/// `prebuilt::Profile::ControllerDebug` argv (Cargo profile `controller`,
/// which keeps no debuginfo, split objects or incremental state, #195 R1).
pub(crate) fn controller_build_argv() -> Vec<String> {
    kagiroi_broker::prebuilt::Profile::ControllerDebug
        .command()
        .into_iter()
        .map(String::from)
        .collect()
}

/// What the producer flight adds to a lane command's environment (#195):
/// cargo keeps no incremental state for the sealed controller. A Task builds
/// it once, in a lane of its own that no later build reuses, so that state is
/// never read. The `controller` profile already sets `incremental = false`;
/// the environment also overrides an ambient `CARGO_INCREMENTAL=1`. The cycle
/// flight's environment is the cycle's own.
const CONTROLLER_BUILD_ENV: [(&str, &str); 1] = [("CARGO_INCREMENTAL", "0")];

/// The producer flight of the lane's broker: [`controller_build_argv`] with
/// [`CONTROLLER_BUILD_ENV`].
pub(crate) fn controller_build_flight(lane: &Path, scope: &str) -> Result<LaneCommand, TaskError> {
    let mut command = broker_flight(lane, scope, &controller_build_argv())?;
    command
        .env
        .extend(CONTROLLER_BUILD_ENV.map(|(key, value)| (key.to_string(), value.to_string())));
    Ok(command)
}

/// #195 A: the BrokerEntry producer flight of the lane's own (installed)
/// entry: the exact `Profile::BrokerEntry` argv, which Cargo finds fresh
/// after the install and the opted-in flight publishes as an origin.
pub(crate) fn broker_entry_producer_flight(
    lane: &Path,
    scope: &str,
) -> Result<LaneCommand, TaskError> {
    let argv: Vec<String> = kagiroi_broker::prebuilt::Profile::BrokerEntry
        .command()
        .into_iter()
        .map(String::from)
        .collect();
    if kagiroi_broker::prebuilt::BROKER_ENTRY_TARGET.is_none() {
        return Err(rejected("broker_entry_target_unavailable"));
    }
    broker_flight(lane, scope, &argv)
}

/// The canonical cycle of the Task, by the sealed xtask.
pub(crate) fn cycle_argv(xtask: &Path, commit: &str) -> Result<Vec<String>, TaskError> {
    Ok(vec![
        text(xtask)?,
        "dev".into(),
        "--changed".into(),
        "--base".into(),
        commit.into(),
        "--no-live".into(),
        "--isolated-candidate-execution".into(),
        "seatbelt-cargo".into(),
        "--artifact-dir".into(),
        CYCLE_DIR.into(),
    ])
}

/// The lane's own cycle as a person runs it on their change: every gate on
/// the host, then the OS booted (`scripts/kagiroi_dev_cycle.py run`, which
/// takes the Mac's one VM turn itself). It builds and runs the candidate, so
/// only the owner's allowed run uses it.
pub(crate) fn own_cycle(lane: &Path, commit: &str) -> Result<LaneCommand, TaskError> {
    let args = [
        "-I",
        "-S",
        OWN_CYCLE,
        "run",
        "--base",
        commit,
        "--ensure-target",
    ];
    let mut command = lane_command(PYTHON, &args.map(String::from), lane)?;
    for (key, value) in &mut command.env {
        if key == "PATH" {
            // The emulator is Homebrew's.
            value.push_str(":/opt/homebrew/bin");
        }
    }
    Ok(command)
}

/// A changed path the owner's run is judged by: the scripts that run it.
/// Such a change is for a person to run and read by hand.
pub(crate) fn own_cycle_input_changed(changed: &[String]) -> bool {
    changed.iter().any(|path| path.starts_with(SCRIPT_PREFIX))
}

/// The origin store of every lane under one lanes root (#195 PR2c): a private
/// directory beside the lanes, never inside one. A producer flight in a lane
/// opted into it places the origin of its key when it is published, and
/// otherwise builds as v1 and publishes it (the lane broker's
/// PrebuiltXtaskOriginRouteV1).
pub(crate) const ORIGIN_STORE: &str = ".xtask-origins";
/// A lane's opt-in, written before its producer flight (the broker's
/// `prebuilt::route::CONFIG`).
pub(crate) const ORIGIN_OPT_IN: &str = ".git/kagiroi/xtask-origin-store.json";
const ORIGIN_OPT_IN_SCHEMA: &str = "kagiroi.build_flight_broker.xtask_origin_store_config.v1";
/// The producer flight's route record, in its owner directory.
pub(crate) const ORIGIN_ROUTE_RECORD: &str = "prebuilt-xtask-origin-route.json";
const ORIGIN_ROUTE_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_origin_route.v1";
/// The placement pointer beside a placed executable.
pub(crate) const PLACEMENT_POINTER: &str =
    "out/cargo/controller/kagiroi-dev-controller.kagiroi-origin-placement.json";
/// The v1 producer stamp beside a locally built executable.
pub(crate) const V1_STAMP: &str =
    "out/cargo/controller/kagiroi-dev-controller.kagiroi-build-receipt.json";
const MAX_ROUTE_RECORD: u64 = 1 << 20;

fn private_directory(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.is_dir()
            // SAFETY: geteuid has no preconditions.
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o7777 == 0o700
    })
}

/// The lanes root's origin store, created private when absent.
pub(crate) fn origin_store(lanes_root: &Path) -> Result<PathBuf, TaskError> {
    use std::os::unix::fs::DirBuilderExt;
    let store = lanes_root.join(ORIGIN_STORE);
    match std::fs::DirBuilder::new().mode(0o700).create(&store) {
        Ok(()) => {
            std::fs::File::open(lanes_root)
                .and_then(|dir| dir.sync_all())
                .map_err(|e| rejected(format!("origin_store_unsynced:{e}")))?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(rejected(format!("origin_store_uncreatable:{error}"))),
    }
    if !private_directory(&store) || std::fs::canonicalize(&store).ok().as_ref() != Some(&store) {
        return Err(rejected("origin_store_not_private"));
    }
    Ok(store)
}

/// The exact bytes of a lane's opt-in naming `store` (the broker reads only
/// its canonical encoding: sorted keys, no spaces, one newline).
pub(crate) fn origin_opt_in_bytes(store: &Path) -> Result<Vec<u8>, TaskError> {
    let path = text(store)?;
    if !path.is_ascii() || !store.is_absolute() {
        return Err(rejected("origin_store_path_not_representable"));
    }
    let encoded = |value: &str| serde_json::to_string(value).map_err(|e| rejected(e.to_string()));
    Ok(format!(
        "{{\"schema\":{},\"store_root\":{}}}\n",
        encoded(ORIGIN_OPT_IN_SCHEMA)?,
        encoded(&path)?
    )
    .into_bytes())
}

/// Opts the lane into `store` before its producer flight: a new private file
/// in the lane's private `.git/kagiroi` (outside its source generation).
pub(crate) fn write_origin_opt_in(lane: &Path, store: &Path) -> Result<(), TaskError> {
    let bytes = origin_opt_in_bytes(store)?;
    write_private_file(lane, ORIGIN_OPT_IN, &bytes, "origin_opt_in").map(|_| ())
}

/// Writes a new private file; `true` when its directory was created here.
fn write_private_file(
    lane: &Path,
    relative: &str,
    bytes: &[u8],
    prefix: &str,
) -> Result<bool, TaskError> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let path = lane.join(relative);
    let parent = path
        .parent()
        .ok_or_else(|| rejected(format!("{prefix}_path")))?;
    let created = match std::fs::DirBuilder::new().mode(0o700).create(parent) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(rejected(format!("{prefix}_uncreatable:{error}"))),
    };
    if !private_directory(parent) {
        return Err(rejected(format!("{prefix}_directory_not_private")));
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|e| rejected(format!("{prefix}_uncreatable:{e}")))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| rejected(format!("{prefix}_unwritten:{e}")))?;
    Ok(created)
}

/// The route record the lane broker's producer flight sealed in its owner
/// directory, found from the terminal path it printed last (`evidence=`).
/// `None` when it printed none or sealed none (a lane that is not opted in,
/// a broker before PR2c, a stand-in broker).
pub(crate) fn xtask_route(
    lane: &Path,
    stdout: &[u8],
) -> Result<Option<(Value, String)>, TaskError> {
    let Some(terminal) = String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("evidence="))
        .next_back()
        .map(PathBuf::from)
    else {
        return Ok(None);
    };
    let terminal = if terminal.is_absolute() {
        terminal
    } else {
        lane.join(terminal)
    };
    if !terminal.starts_with(lane.join("out/run/build-broker/owner-artifacts-v2"))
        || terminal.file_name().and_then(|name| name.to_str()) != Some("terminal.json")
    {
        return Ok(None);
    }
    let path = terminal.with_file_name(ORIGIN_ROUTE_RECORD);
    if std::fs::symlink_metadata(&path).is_err() {
        return Ok(None);
    }
    let bytes = crate::domain::regular(&path, MAX_ROUTE_RECORD)?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| rejected("xtask_origin_route_unreadable"))?;
    if value["schema"] != ORIGIN_ROUTE_SCHEMA
        || value["acceptance_eligible"] != false
        || !value["route"].is_string()
    {
        return Err(rejected("xtask_origin_route_unreadable"));
    }
    Ok(Some((value, crate::sha256(&bytes))))
}

/// The reason the lane's broker printed for not admitting the cycle owner.
pub(crate) fn owner_refusal(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .find_map(|line| line.strip_prefix("development_prebuilt_owner_not_admitted="))
        .map(|reason| {
            reason
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':'))
                .take(128)
                .collect()
        })
        .unwrap_or_else(|| "unknown".into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GateResultKind {
    Fresh,
    Reuse,
}

/// A fresh receipt and a reuse observation are different evidence kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GateReceipt {
    pub gate_id: String,
    pub path: String,
    pub kind: GateResultKind,
    digest: Option<String>,
}
impl GateReceipt {
    pub(crate) fn check_digest(&self, bytes: &[u8]) -> Result<(), TaskError> {
        if self
            .digest
            .as_ref()
            .is_some_and(|digest| digest != &format!("sha256:{}", crate::sha256(bytes)))
        {
            return Err(rejected("development_cycle_result_digest_mismatch"));
        }
        Ok(())
    }
}

/// Paths remain inside the cycle. Reuse requires its explicit diagnostic
/// measurement contract; it can never be read as a fresh execution receipt.
pub(crate) fn gate_receipts(timing: &[u8], gates: Gates) -> Result<Vec<GateReceipt>, TaskError> {
    let cycle_dir = gates.cycle_dir();
    let report: Value = kagiroi_broker::protected_data::unique_json(timing)
        .map_err(|_| rejected("development_cycle_timing_unreadable"))?;
    let measurements = report["measurements"]
        .as_array()
        .ok_or_else(|| rejected("development_cycle_timing_unreadable"))?;
    let mut receipts: Vec<GateReceipt> = Vec::new();
    for measurement in measurements {
        let gate_id = measurement["gate_id"].as_str().unwrap_or_default();
        let (kind, reference) = match measurement.get("execution_kind") {
            None if measurement.get("reuse_observation").is_none() => {
                (GateResultKind::Fresh, &measurement["execution_receipt"])
            }
            Some(value)
                if value == "reused_result"
                    && gate_id == crate::verification_reuse::POWER_GATE_ID
                    && measurement.get("execution_receipt").is_none()
                    && measurement["process_executed"] == false
                    && measurement["original_process_executed_this_cycle"] == false
                    && measurement["status_success"] == true
                    && measurement["diagnostic_obligation_satisfied"] == true
                    && measurement["role"] == "diagnostic_fallback"
                    && measurement["adoption_scope"] == "isolated_diagnostic"
                    && [
                        "acceptance_eligible",
                        "release_proof",
                        "direct_merge",
                        "deadline_exceeded",
                    ]
                    .iter()
                    .all(|key| measurement[*key] == false)
                    && measurement["reuse_observation"]["exists"] == true =>
            {
                (GateResultKind::Reuse, &measurement["reuse_observation"])
            }
            _ => return Err(rejected("development_cycle_result_kind_invalid")),
        };
        // The owner's run asks for no reuse: every gate of it ran.
        if gates == Gates::Host && kind == GateResultKind::Reuse {
            return Err(rejected("development_cycle_result_kind_invalid"));
        }
        let path = reference["path"].as_str().unwrap_or_default();
        let inside = path.starts_with(&format!("{cycle_dir}/gate-plan/gate-executions/"))
            && path.ends_with(".json")
            && !path.split('/').any(|part| part == ".." || part.is_empty());
        if !gate_id_ok(gate_id)
            || !inside
            || receipts.iter().any(|r| r.gate_id == gate_id)
            || (kind == GateResultKind::Reuse
                && path != format!("{cycle_dir}/gate-plan/gate-executions/{gate_id}.reuse.json"))
        {
            return Err(rejected("development_cycle_timing_unreadable"));
        }
        let digest = reference
            .get("digest")
            .map(|value| {
                let digest = value.as_str().unwrap_or_default();
                if !digest.strip_prefix("sha256:").is_some_and(|s| {
                    s.len() == 64
                        && s.bytes()
                            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                }) {
                    return Err(rejected("development_cycle_result_digest_invalid"));
                }
                Ok(digest.to_string())
            })
            .transpose()?;
        if kind == GateResultKind::Reuse && digest.is_none() {
            return Err(rejected("development_cycle_reuse_digest_missing"));
        }
        receipts.push(GateReceipt {
            gate_id: gate_id.into(),
            path: path.into(),
            kind,
            digest,
        });
    }
    Ok(receipts)
}

/// Where a cycle's gates had to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gates {
    /// In the isolated lane, whoever started the verification.
    Isolated,
    /// On the host: the run the owner allowed, after reading the change.
    Host,
}

impl Gates {
    pub(crate) fn cycle_dir(self) -> &'static str {
        match self {
            Self::Isolated => CYCLE_DIR,
            Self::Host => OWN_CYCLE_DIR,
        }
    }
}

/// [`CycleGate::execution_kind`] of a gate the isolated lane cannot run.
pub(crate) const LEFT_OUTSIDE_ISOLATION: &str = "left_outside_isolation";

/// One gate of the cycle as its verdict records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CycleGate {
    pub gate_id: String,
    pub candidate_execution: String,
    pub accepted: bool,
    pub execution_kind: &'static str,
    pub obligation_satisfied: bool,
}

#[derive(Debug)]
pub(crate) struct Cycle {
    pub cycle_id: String,
    pub verdict: String,
    pub status: String,
    pub blocking_reason: String,
    pub source_generation: String,
    pub phases: Vec<Value>,
    pub gates: Vec<CycleGate>,
    /// Everything the cycle may run for a Task passed, and the change also
    /// needs what runs outside the isolation: the OS booted, which
    /// `--no-live` leaves out, or gates the lane cannot run. Not a pass.
    pub boot_check_remaining: bool,
}

/// What a cycle under `--no-live` records when everything it may run for a
/// Task passed and only what needs the machine is missing: the boot check,
/// the gates the isolated lane cannot run, or both.
const BOOT_CHECK_REMAINING: &str = "LIVE_REQUIRED_BUT_NOT_ACCEPTED";
const GATES_REMAINING: &str = "LOCAL_GATES_NOT_ACCEPTED";
const LIVE_DISABLED: (&str, &str) = ("typed_blocked", "LIVE_REQUIRED_BUT_EXPLICITLY_DISABLED");

/// What a cycle left for a run outside the isolation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Left {
    BootCheck,
    /// Gates the isolated lane cannot run, with or without the boot check.
    Gates,
}

/// Whether the phases that did not pass are exactly those of a cycle that
/// lacks only that, each with its reason.
fn only_left(phases: &[Value], reason: &str) -> Option<Left> {
    let phase = |name: &str| phases.iter().find(|phase| phase["phase"] == name);
    let is = |name: &str, (status, reason): (&str, &str)| {
        phase(name)
            .is_some_and(|phase| phase["status"] == status && phase["blocking_reason"] == reason)
    };
    let has = |name: &str, status: &str| phase(name).is_some_and(|phase| phase["status"] == status);
    if !is(
        "review_decision",
        ("blocked", "DEVELOPMENT_CYCLE_PHASES_NOT_ACCEPTED"),
    ) {
        return None;
    }
    let booted_off = is("live", LIVE_DISABLED);
    let gates_left = is(
        "gate_plan",
        (
            "blocked",
            autogenesis_core::gate_plan::GATES_LEFT_OUTSIDE_ISOLATION_REASON,
        ),
    );
    let (left, unpassed) = if reason == BOOT_CHECK_REMAINING && booted_off {
        (has("gate_plan", "passed").then_some(Left::BootCheck)?, 2)
    } else if reason == GATES_REMAINING && gates_left {
        if booted_off {
            (Left::Gates, 3)
        } else {
            (has("live", "not_required").then_some(Left::Gates)?, 2)
        }
    } else {
        return None;
    };
    let count = phases
        .iter()
        .filter(|phase| !matches!(phase["status"].as_str(), Some("passed" | "not_required")))
        .count();
    (count == unpassed).then_some(left)
}

/// The broker's own record of how a cycle's flight ended, beside the cycle's
/// records. The broker writes it after the cycle ended, once the lane's
/// sources, tools and processes were as it needs them, and only then.
pub(crate) const FLIGHT_END: &str = "broker-process-exit-observation.json";
const FLIGHT_END_SCHEMA: &str = "kagiroi.build_flight_broker.development_cycle_process_exit.v1";
/// The broker's exit for any flight it does not accept, whatever the reason.
pub(crate) const FLIGHT_NOT_ACCEPTED: i32 = 78;

/// Whether the broker's record of the flight's end says that it refused the
/// flight for nothing but `cycle`'s own verdict: its exit alone does not tell
/// that from a flight that broke.
pub(crate) fn refused_for_its_verdict_alone(end: &[u8], cycle: &Cycle) -> bool {
    let Ok(end) = kagiroi_broker::protected_data::unique_json(end) else {
        return false;
    };
    let follows = [
        "DEVELOPMENT_CYCLE_PROCESS_EXIT_NONZERO",
        "DEVELOPMENT_CYCLE_NOT_ACCEPTED",
        "DEVELOPMENT_CYCLE_LOCAL_SLO_NOT_ACCEPTED",
    ];
    end["schema"] == FLIGHT_END_SCHEMA
        && end["cycle_id"] == cycle.cycle_id.as_str()
        && end["source_generation"] == cycle.source_generation.as_str()
        && end["plan_only"] == false
        && end["wrapper_exit_code"] == 1
        && end["child_blocking_reason_preserved"] == true
        && end["child_blocking_reason"] == cycle.blocking_reason.as_str()
        && end["blocking_reason"] == cycle.blocking_reason.as_str()
        && end["failures"].as_array().is_some_and(|failures| {
            !failures.is_empty()
                && failures
                    .iter()
                    .all(|failure| failure.as_str().is_some_and(|f| follows.contains(&f)))
        })
}

/// Reads a cycle's record and its gate verdicts and checks them against this
/// Task: the record describes this base and this lane's generation (before
/// and after the cycle), every phase passed or was not required, the verdict
/// is the local pass, and at least one obligation was satisfied. Normally
/// every gate must have freshly run in the isolated lane. The explicit
/// diagnostic reuse contract permits mixed/all reused results only with a
/// non-deserializable proof from the strict current/original readers.
#[cfg(test)]
pub(crate) fn parse_cycle(
    record: &[u8],
    gates: &[(String, Vec<u8>)],
    base: &str,
    generation: &str,
    reuse: Option<&crate::canonical_reuse::ValidatedReuse>,
) -> Result<Cycle, TaskError> {
    let cycle = read_cycle(record, gates, base, generation, reuse, Gates::Isolated)?;
    if cycle.boot_check_remaining {
        return Err(boot_check_refusal());
    }
    Ok(cycle)
}

/// The refusal of a cycle that lacks only what runs outside the isolation,
/// where nothing but a pass will do.
pub(crate) fn boot_check_refusal() -> TaskError {
    rejected(format!("development_cycle_blocked:{BOOT_CHECK_REMAINING}"))
}

/// [`parse_cycle`], which also reads a cycle that lacks only what runs
/// outside the isolation ([`Cycle::boot_check_remaining`]): the gates it ran
/// are held to the same terms, and one it left started nothing.
pub(crate) fn read_cycle(
    record: &[u8],
    gates: &[(String, Vec<u8>)],
    base: &str,
    generation: &str,
    reuse: Option<&crate::canonical_reuse::ValidatedReuse>,
    ran: Gates,
) -> Result<Cycle, TaskError> {
    let value: Value =
        serde_json::from_slice(record).map_err(|_| rejected("development_cycle_unreadable"))?;
    if value["schema"] != CYCLE_SCHEMA || value["base"] != base {
        return Err(rejected("development_cycle_subject_mismatch"));
    }
    if value["source_generation"] != generation || value["final_source_generation"] != generation {
        return Err(rejected("development_cycle_generation_mismatch"));
    }
    let field = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    let phases = value["phases"]
        .as_array()
        .ok_or_else(|| rejected("development_cycle_unreadable"))?
        .iter()
        .map(|phase| {
            serde_json::json!({
                "phase": phase["phase"], "status": phase["status"],
                "blocking_reason": phase["blocking_reason"],
            })
        })
        .collect::<Vec<_>>();
    let unpassed = phases
        .iter()
        .find(|phase| !matches!(phase["status"].as_str(), Some("passed" | "not_required")));
    let verdict = (field("verdict"), field("status"), field("blocking_reason"));
    // The owner's run is the one nothing is left for.
    let left = match ran {
        Gates::Isolated => only_left(&phases, &verdict.2),
        Gates::Host => None,
    };
    // The Mac's one VM stayed in use: the OS was not booted, so nothing is
    // known of the change.
    if ran == Gates::Host
        && phases.iter().any(|phase| {
            phase["phase"] == "live"
                && phase["blocking_reason"]
                    .as_str()
                    .is_some_and(|reason| reason.starts_with("SHARED_GUEST_SLOT_"))
        })
    {
        return Err(rejected("boot_check_vm_busy"));
    }
    let boot_check_remaining = left.is_some();
    if !boot_check_remaining
        && (unpassed.is_some()
            || (verdict.0.as_str(), verdict.1.as_str(), verdict.2.as_str()) != CYCLE_LOCAL_PASS)
    {
        let reason = if verdict.2.is_empty() || verdict.2 == CYCLE_LOCAL_PASS.2 {
            unpassed
                .and_then(|phase| phase["blocking_reason"].as_str())
                .unwrap_or("unknown")
                .to_string()
        } else {
            verdict.2.clone()
        };
        return Err(rejected(format!("development_cycle_blocked:{reason}")));
    }
    let mut checked = Vec::new();
    if let Some(proof) = reuse {
        proof.check(record, gates, generation)?;
    }
    for (gate_id, bytes) in gates {
        let verdict: Value = serde_json::from_slice(bytes)
            .map_err(|_| rejected("development_cycle_gate_verdict_unreadable"))?;
        if verdict["schema"] == crate::verification_reuse::OBSERVATION_SCHEMA
            || verdict.get("execution_kind").is_some()
        {
            if !reuse.is_some_and(|proof| proof.contains(gate_id, bytes)) {
                return Err(rejected("development_cycle_reuse_not_validated"));
            }
            checked.push(CycleGate {
                gate_id: gate_id.clone(),
                candidate_execution: "reused_result".into(),
                accepted: false,
                execution_kind: "reused_result",
                obligation_satisfied: true,
            });
            continue;
        }
        let gate = CycleGate {
            gate_id: gate_id.clone(),
            candidate_execution: verdict["candidate_execution"]
                .as_str()
                .unwrap_or("host")
                .to_string(),
            accepted: verdict["acceptance_eligible"] == true,
            execution_kind: "fresh_execution",
            obligation_satisfied: verdict["acceptance_eligible"] == true,
        };
        if verdict["gate_id"] != gate_id.as_str() {
            return Err(rejected("development_cycle_gate_verdict_unreadable"));
        }
        if left == Some(Left::Gates)
            && gate.candidate_execution == CANDIDATE_EXECUTION_NOT_ISOLATABLE
            && !gate.accepted
            && verdict["blocking_reason"] == CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON
            && verdict["process_exit_code"].is_null()
            && verdict["process_exit_success"] == false
        {
            checked.push(CycleGate {
                execution_kind: LEFT_OUTSIDE_ISOLATION,
                ..gate
            });
            continue;
        }
        match ran {
            Gates::Isolated if gate.candidate_execution != crate::isolated::SEATBELT_RUST_CARGO => {
                return Err(rejected(format!(
                    "development_cycle_gate_not_isolated:{gate_id}"
                )));
            }
            Gates::Host if gate.candidate_execution != "host" => {
                return Err(rejected(format!(
                    "development_cycle_gate_not_on_host:{gate_id}"
                )));
            }
            _ => {}
        }
        if !gate.accepted {
            return Err(rejected(format!(
                "development_cycle_gate_not_accepted:{gate_id}"
            )));
        }
        checked.push(gate);
    }
    let not_run = checked
        .iter()
        .filter(|gate| gate.execution_kind == LEFT_OUTSIDE_ISOLATION)
        .count();
    if checked.len() == not_run {
        return Err(rejected("development_cycle_executed_no_isolated_gate"));
    }
    if left == Some(Left::Gates) && not_run == 0 {
        return Err(rejected("development_cycle_left_gate_missing"));
    }
    Ok(Cycle {
        cycle_id: field("cycle_id"),
        verdict: verdict.0,
        status: verdict.1,
        blocking_reason: verdict.2,
        source_generation: generation.to_string(),
        phases,
        gates: checked,
        boot_check_remaining,
    })
}

/// Steps the development-cycle profile adds to an agent Task, in place of its
/// single verification step: lane-create, lane-broker, xtask-build,
/// lane-apply, lane-tree, lane-status, lane-generation, cycle, cycle-record,
/// lane-after-tree, lane-after-status, lane-release, (for a lane whose xtask
/// was placed from the origin store, #195 PR2c) lane-placement-retire-plan
/// and lane-placement-retire, lane-retire-plan, lane-retire,
/// lane-retire-record and verify-status. The gates run inside the cycle.
pub(crate) const LANE_STEPS: u32 = 18;

/// The operator-configured directory the lanes are created in: an existing,
/// canonical directory of this user that others cannot write.
pub(crate) fn lanes_root(configured: Option<&Path>) -> Result<PathBuf, TaskError> {
    use std::os::unix::fs::MetadataExt;
    let root = configured.ok_or_else(|| rejected("canonical_lanes_root_not_configured"))?;
    let meta = std::fs::symlink_metadata(root)
        .map_err(|_| rejected("canonical_lanes_root_identity_invalid"))?;
    if !root.is_absolute()
        || std::fs::canonicalize(root).ok().as_deref() != Some(root)
        || !meta.is_dir()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o022 != 0
    {
        return Err(rejected("canonical_lanes_root_identity_invalid"));
    }
    text(root)?;
    Ok(root.to_path_buf())
}

/// Whether `git status --porcelain=v1 -z --no-renames --untracked-files=all`
/// shows only staged changes: every tracked file equals the index (content
/// and mode) and nothing unignored is untracked. Ignored files are not part
/// of the tree, as for the source generation. Used for the lane (its
/// generation is then the index) and for the verification copy after the
/// gates (the tree they verified is still the recorded one).
pub(crate) fn only_staged_changes(porcelain: &[u8]) -> bool {
    porcelain
        .split(|b| *b == 0)
        .filter(|entry| !entry.is_empty())
        .all(|entry| entry.len() > 3 && entry[1] == b' ' && !matches!(entry[0], b'?' | b'!' | b' '))
}

/// The sha256 of the xtask the lane's broker built. The binary is cargo's
/// own output (it may be hard-linked into `deps/`), never a link.
pub(crate) fn controller_digest(path: &Path) -> Result<String, TaskError> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| rejected("xtask_binary_missing"))?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(rejected("xtask_binary_missing"));
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| rejected(e.to_string()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

/// The reason a refused helper call printed (its rejection record), if any.
pub(crate) fn helper_refusal(stdout: &[u8]) -> String {
    serde_json::from_slice::<Value>(stdout)
        .ok()
        .and_then(|value| value["blocking_reason"].as_str().map(str::to_string))
        .filter(|reason| {
            reason.len() <= 128
                && reason
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'.'))
        })
        .unwrap_or_else(|| "unknown".into())
}

/// The source generation the lane's broker reports for the lane as it is.
pub(crate) fn broker_source_generation(stdout: &[u8]) -> Result<String, TaskError> {
    let value: Value = serde_json::from_slice(stdout)
        .map_err(|_| rejected("lane_source_generation_unreadable"))?;
    value["digest"]
        .as_str()
        .filter(|g| value["schema"] == "kagiroi.build_source_generation.v1" && g.len() == 71)
        .map(str::to_string)
        .ok_or_else(|| rejected("lane_source_generation_unreadable"))
}

#[cfg(test)]
#[path = "canonical_tests.rs"]
mod tests;
