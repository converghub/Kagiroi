//! The pre-exec stage in bash order (`preexec.stage_order` of the policy),
//! ending in a bash-identical rejection, the source generation query, the
//! check-instructions delegate, the authority-free flight (`flight`), or the
//! typed block `broker_stage_not_implemented` at the boundary stage of a
//! class the binary does not execute.
//!
//! Nothing here spawns the wrapped command, takes a lease, touches the
//! repo-global singleflight guard or writes evidence.  The only helper
//! processes are the scrubbed OS git of canonical repository discovery and of
//! the source generation, exactly where bash runs them.

use crate::argv::{self, ArgvRejection, Mode, Parsed};
use crate::command;
use crate::envscan::{self, Env, FdAction};
use crate::explain;
use crate::flight;
use crate::gitio::Git;
use crate::glob;
use crate::guard::Targets;
use crate::hostproc;
use crate::output::{self, Outcome, Stream, TypedBlock};
use crate::policy::{self, LoadedPolicy, Policy, PolicyError};
use crate::runtime::{self, GovernanceRuntime, HostIdentity};
use crate::shapes::{self, QemuShape};
use crate::sourcegen;
use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicI32;

/// Closes `fd` when it is open; errors are irrelevant (`exec N>&-`).
fn close_fd(fd: i32) {
    // SAFETY: closing a descriptor number has no memory-safety preconditions;
    // the binary holds no Rust-owned handle on these descriptors.
    unsafe {
        libc::close(fd);
    }
}

fn fd_is_open(fd: i32) -> bool {
    // SAFETY: F_GETFD only queries descriptor flags.
    unsafe { libc::fcntl(fd, libc::F_GETFD) != -1 }
}

fn argv_outcome(policy: &Policy, rejection: ArgvRejection) -> Outcome {
    let mut bytes = Vec::new();
    match rejection {
        ArgvRejection::Line(line) => {
            bytes.extend_from_slice(&line);
            bytes.push(b'\n');
        }
        ArgvRejection::Usage => bytes.extend_from_slice(&output::usage_text(policy)),
        ArgvRejection::LineThenUsage(line) => {
            bytes.extend_from_slice(&line);
            bytes.push(b'\n');
            bytes.extend_from_slice(&output::usage_text(policy));
        }
    }
    Outcome::Write {
        stream: Stream::Stderr,
        bytes,
        exit_code: policy.preexec.argv.parse_exit_code,
        close_fd: None,
    }
}

fn policy_failure(error: PolicyError) -> Outcome {
    let (reason, detail, sha256) = match error {
        PolicyError::Unavailable(detail) => (output::POLICY_UNAVAILABLE, detail, None),
        PolicyError::Invalid { detail, sha256 } => (output::POLICY_INVALID, detail, sha256),
    };
    output::typed_block(
        TypedBlock {
            blocking_reason: reason,
            exit_code: output::POLICY_BLOCK_EXIT_CODE,
            stage: "policy_load",
            mode: "not_parsed",
            execution_class: "not_parsed",
            helper_started: false,
            detail: json!({"policy_error": detail}),
        },
        None,
        sha256.as_deref(),
    )
}

/// Platform from bash `$OSTYPE`: an ambient `OSTYPE` overrides the value bash
/// was built with, exactly as bash imports it.
pub(crate) fn native_platform(policy: &Policy, env: &Env) -> Option<String> {
    let builtin: &[u8] = if cfg!(target_os = "macos") {
        b"darwin"
    } else if cfg!(target_os = "linux") {
        b"linux-gnu"
    } else {
        b"unknown"
    };
    let ostype = envscan::lookup(env, "OSTYPE").unwrap_or(builtin);
    policy
        .preexec
        .native_preexec
        .ostype_prefixes
        .iter()
        .find(|(prefix, _)| ostype.starts_with(prefix.as_bytes()))
        .map(|(_, platform)| platform.clone())
}

struct NativeFacts<'a> {
    class: &'a str,
    platform: Option<String>,
    containerization: Option<String>,
    qemu: &'a QemuShape,
    authority_input: bool,
    redaction: bool,
    governed: bool,
}

fn native_preexec_reason(policy: &Policy, facts: &NativeFacts<'_>) -> Option<String> {
    let native = &policy.preexec.native_preexec;
    let Some(platform) = facts.platform.as_deref() else {
        return Some(native.unsupported_platform.blocking_reason.clone());
    };
    let definition = policy.execution_classes.definitions.get(facts.class)?;
    let qemu = &policy.preexec.exact_command_shapes.qemu_guest_contained;
    if native
        .containerization_classes
        .iter()
        .any(|class| class == facts.class)
    {
        if platform != native.containerization_requires_platform {
            return Some(native.containerization_requires_platform_reason.clone());
        }
        if let Some(reason) = &facts.containerization {
            return Some(reason.clone());
        }
        if facts.authority_input {
            return Some(definition.secret_bearing_input.blocking_reason.clone());
        }
        return None;
    }
    if facts.class == qemu.class {
        if let Some(reason) = &facts.qemu.rejection {
            return Some(reason.clone());
        }
        if facts.authority_input {
            return Some(definition.secret_bearing_input.blocking_reason.clone());
        }
        if let Some(workload) = qemu
            .fixed_workloads
            .iter()
            .find(|workload| facts.qemu.workload_kind.as_ref() == Some(&workload.kind))
        {
            return facts.redaction.then(|| workload.redaction_reason.clone());
        }
        return None;
    }
    if facts.authority_input || facts.redaction {
        return Some(definition.secret_bearing_input.blocking_reason.clone());
    }
    if facts.governed {
        return definition
            .governed_route
            .as_ref()
            .map(|route| route.blocking_reason.clone());
    }
    None
}

/// `broker_git rev-parse --show-toplevel` with the scrubbed helper env.
fn discover_repository(
    policy: &Policy,
    runtime: &GovernanceRuntime,
    cwd: &Path,
) -> Option<PathBuf> {
    let environment = &policy.environment;
    let mut git = Command::new(&runtime.git);
    git.current_dir(cwd)
        .env_clear()
        .envs(&environment.helper_git_environment)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for item in &environment.helper_git_config_overrides {
        git.arg("-c").arg(item);
    }
    git.args(
        policy
            .evaluation_roots
            .repository_root
            .discovery
            .split_whitespace(),
    );
    let output = git.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let mut stdout = output.stdout;
    while stdout.last() == Some(&b'\n') {
        stdout.pop();
    }
    Some(PathBuf::from(OsString::from_vec(stdout)))
}

fn retired_diagnostic(command: &[Vec<u8>]) -> bool {
    command
        .iter()
        .any(|arg| arg == b"--feedback-only" || arg.starts_with(b"--feedback-only="))
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// Everything the post-discovery stages need.
struct Admitted<'a> {
    loaded: &'a LoadedPolicy,
    mode: Mode,
    class: String,
    parsed: Parsed,
    scrubbed: Env,
    caller_env: &'a Env,
    governance: GovernanceRuntime,
    interrupt: &'a AtomicI32,
    request_started_mono_ms: u64,
    /// The admitted fixed no-auth qemu workload kind, when the shape matched.
    qemu_workload: Option<String>,
}

/// The singleflight override (`KAGIROI_BUILD_BROKER_SINGLEFLIGHT`) is still
/// rejected before any helper, exactly where bash rejected it, outside the
/// broker test fixture repositories.  The binary no longer resolves, hashes or
/// executes `scripts/kagiroi_build_singleflight.sh` (plan §12.31): its flight
/// runs the repository guard in process and `--check-instructions` is native
/// (`crate::instruction_check`), so the wrapper path is not read at all.
fn singleflight_override(admitted: &Admitted<'_>, repo_root: &Path) -> Result<(), Outcome> {
    let policy = &admitted.loaded.policy;
    let spec = &policy.preexec.singleflight;
    if envscan::lookup(&admitted.scrubbed, &spec.override_env).is_none() {
        return Ok(());
    }
    let forbidden = || {
        output::rejection(
            policy,
            &spec.override_forbidden.blocking_reason,
            &admitted.class,
            Stream::Stdout,
        )
    };
    let tmpdir = envscan::lookup(&admitted.scrubbed, &spec.tmpdir_env)
        .filter(|value| !value.is_empty())
        .map_or_else(
            || PathBuf::from(&spec.tmpdir_default),
            |value| PathBuf::from(OsString::from_vec(value.to_vec())),
        );
    let Ok(tmp_root) = fs::canonicalize(tmpdir) else {
        return Err(forbidden());
    };
    let mut prefix = tmp_root.into_os_string().into_vec();
    prefix.push(b'/');
    let root = repo_root.as_os_str().as_bytes();
    let allowed = envscan::lookup(&admitted.scrubbed, &spec.test_fake_env)
        == Some(spec.test_fake_value.as_bytes())
        && root.starts_with(&prefix)
        && glob::matches(&spec.test_repository_glob, &root[prefix.len()..], false);
    if allowed { Ok(()) } else { Err(forbidden()) }
}

fn mode_name(mode: &Mode) -> &'static str {
    match mode {
        Mode::Flight => "flight",
        Mode::PrintSourceGeneration => "print_source_generation",
        Mode::PrintHostAdmissionContract => "print_host_admission_contract",
        Mode::CheckInstructions => "check_instructions",
        Mode::Help => "help",
    }
}

fn stage_block(admitted: &Admitted<'_>, stage: &str, detail: serde_json::Value) -> Outcome {
    let policy = &admitted.loaded.policy;
    let boundary = &policy.preexec.binary_boundary;
    let mode = mode_name(&admitted.mode);
    output::typed_block(
        TypedBlock {
            blocking_reason: &boundary.stop_reason,
            exit_code: boundary.stop_exit_code,
            stage,
            mode,
            execution_class: &admitted.class,
            helper_started: true,
            detail,
        },
        Some(admitted.loaded),
        None,
    )
}

fn source_failure(policy: &Policy) -> Outcome {
    let mut bytes = policy
        .flight
        .messages
        .source_generation_failed
        .as_bytes()
        .to_vec();
    bytes.push(b'\n');
    Outcome::Write {
        stream: Stream::Stderr,
        bytes,
        exit_code: 74,
        close_fd: None,
    }
}

/// Post-discovery stages up to the query exit, the flight or the boundary
/// stage of a class the binary does not execute.
fn after_discovery(admitted: &Admitted<'_>, repo_root: &Path) -> Outcome {
    let loaded = admitted.loaded;
    let policy = &loaded.policy;
    let class = admitted.class.as_str();
    let canonical_policy_root = fs::canonicalize(&loaded.root).unwrap_or_default();
    if canonical_policy_root != repo_root {
        return output::typed_block(
            TypedBlock {
                blocking_reason: output::POLICY_ROOT_MISMATCH,
                exit_code: output::POLICY_BLOCK_EXIT_CODE,
                stage: "repository_discovery",
                mode: mode_name(&admitted.mode),
                execution_class: class,
                helper_started: true,
                detail: json!({}),
            },
            Some(loaded),
            None,
        );
    }
    let git = Git::new(policy, &admitted.governance.git);
    // The installed standard entry proves it is the checkout's locked build
    // before its first effect (`crate::entry_lock`).
    if cfg!(feature = "standard-entry")
        && let Err((contract, block)) = crate::entry_lock::check_running(&git, repo_root)
    {
        return output::typed_block(
            TypedBlock {
                blocking_reason: contract.reason(block.key),
                exit_code: contract.exit_code,
                stage: crate::entry_lock::STAGE,
                mode: mode_name(&admitted.mode),
                execution_class: class,
                helper_started: true,
                detail: json!({"entry_lock": block.detail}),
            },
            Some(loaded),
            None,
        );
    }
    if admitted.mode == Mode::PrintHostAdmissionContract {
        return Outcome::Write {
            stream: Stream::Stdout,
            bytes: format!("{}\n", crate::host_admission::entry_contract()).into_bytes(),
            exit_code: 0,
            close_fd: None,
        };
    }
    if admitted.mode == Mode::PrintSourceGeneration {
        return match sourcegen::source_generation(&git, repo_root) {
            Ok(generation) => Outcome::Write {
                stream: Stream::Stdout,
                bytes: sourcegen::query_json(&generation).into_bytes(),
                exit_code: 0,
                close_fd: None,
            },
            Err(_) => source_failure(policy),
        };
    }
    let flight_class = admitted.mode == Mode::Flight
        && (policy
            .flight
            .implemented_classes
            .iter()
            .any(|candidate| candidate == class)
            || (class
                == policy
                    .preexec
                    .exact_command_shapes
                    .qemu_guest_contained
                    .class
                && admitted.qemu_workload.as_ref().is_some_and(|kind| {
                    policy
                        .flight
                        .implemented_qemu_guest_workloads
                        .contains(kind)
                })));
    let source_before = if flight_class {
        match sourcegen::source_generation(&git, repo_root) {
            Ok(generation) => Some(generation),
            Err(_) => return source_failure(policy),
        }
    } else {
        None
    };
    let materialized;
    let parsed = if crate::containerization_projection::boundary_request::requested(
        &admitted.parsed,
        class,
        false,
    ) {
        let Some(source) = source_before.as_deref() else {
            return source_failure(policy);
        };
        materialized = match crate::containerization_projection::boundary_request::resolve(
            repo_root, source, policy,
        ) {
            Ok(request) => request,
            Err(_) => {
                return output::rejection(
                    policy,
                    "boundary_policy_prepared_input_unavailable",
                    class,
                    Stream::Stdout,
                );
            }
        };
        &materialized
    } else {
        &admitted.parsed
    };
    let command = &parsed.command;
    if retired_diagnostic(command) {
        return output::rejection(
            policy,
            "feedback_only_command_contract_invalid",
            class,
            Stream::Stdout,
        );
    }
    let symlink = &policy.preexec.cargo_target_symlink;
    if command
        .first()
        .is_some_and(|first| command::basename(first) == symlink.command_basename.as_bytes())
        && symlink
            .paths
            .iter()
            .any(|relative| is_symlink(&repo_root.join(relative)))
    {
        return output::rejection(
            policy,
            &symlink.rejection.blocking_reason,
            class,
            Stream::Stdout,
        );
    }
    if let Err(outcome) = singleflight_override(admitted, repo_root) {
        return outcome;
    }
    if admitted.mode == Mode::CheckInstructions {
        return crate::instruction_check::run(
            policy,
            &admitted.governance.python,
            repo_root,
            &admitted.scrubbed,
        );
    }
    let Some(source_before) = source_before else {
        let audit = command::command_audit(policy, command);
        return stage_block(
            admitted,
            "qemu_guest_contained_projection",
            json!({
                "command_audit": {
                    "blocking_reason": audit.blocking_reason,
                    "exit_code": audit.exit_code,
                },
                "implemented_classes": policy.flight.implemented_classes,
            }),
        );
    };
    let value = |name: &str| {
        parsed
            .option_values
            .get(name)
            .map(|value| String::from_utf8_lossy(value).into_owned())
            .unwrap_or_default()
    };
    let parse_secs = |raw: &Option<Vec<u8>>| {
        raw.as_ref()
            .and_then(|raw| std::str::from_utf8(raw).ok())
            .and_then(|text| text.parse::<u64>().ok())
    };
    flight::run(flight::Request {
        loaded: admitted.loaded,
        git,
        python: admitted.governance.python.clone(),
        repo_root: repo_root.to_path_buf(),
        scope: parsed.scope.clone().unwrap_or_default(),
        class: class.to_string(),
        command: command.clone(),
        passthrough: parsed.passthrough.clone(),
        targets: Targets {
            artifact_dir: value("--artifact-dir"),
            remote_ops_port: value("--remote-ops-port"),
            hostfwd_udp: value("--hostfwd-udp"),
            display: value("--display"),
            web_port: value("--web-port"),
        },
        timeout_secs: parse_secs(&parsed.timeout_secs),
        broker_wait_secs: parse_secs(&parsed.broker_wait_secs)
            .unwrap_or(policy.timeouts.broker_wait_secs_default),
        capture_stdout: parsed.capture_stdout,
        env: admitted.scrubbed.clone(),
        native_platform: native_platform(policy, admitted.caller_env).unwrap_or_default(),
        source_before,
        request_started_mono_ms: admitted.request_started_mono_ms,
        interrupt: admitted.interrupt,
    })
}

fn args_bytes(args: Vec<OsString>) -> Vec<Vec<u8>> {
    args.into_iter().map(OsString::into_vec).collect()
}

/// Runs the broker for `args` (without argv0) and `env` in the process
/// working directory, with the process signal cell.
///
/// # Safety
/// The caller must own the process descriptor table. Reserved descriptors
/// and caller-projected authority descriptors are revoked by number and
/// must not be owned by any Rust handle or used by another thread. Call only
/// at binary startup; library consumers must launch the broker as a process.
pub unsafe fn run(args: Vec<OsString>, env: Env) -> Outcome {
    let original_cwd = std::env::current_dir().unwrap_or_default();
    run_in(args, env, &original_cwd, crate::signals::pending())
}

/// Internal implementation of the process-exclusive startup contract above.
fn run_in(args: Vec<OsString>, env: Env, original_cwd: &Path, interrupt: &AtomicI32) -> Outcome {
    let request_started_mono_ms = hostproc::monotonic_ms();
    match policy::load_from(original_cwd) {
        Ok(loaded) => {
            let outcome = run_loaded(
                &loaded,
                args,
                &env,
                original_cwd,
                interrupt,
                request_started_mono_ms,
            );
            explain::refused(outcome, Some(&loaded), &env)
        }
        Err(error) => explain::refused(policy_failure(error), None, &env),
    }
}

fn run_loaded(
    loaded: &LoadedPolicy,
    args: Vec<OsString>,
    env: &Env,
    original_cwd: &Path,
    interrupt: &AtomicI32,
    request_started_mono_ms: u64,
) -> Outcome {
    let policy = &loaded.policy;
    let args = args_bytes(args);
    let record = &policy.preexec.rejection_record;
    let early = &policy.preexec.early_environment;
    if envscan::qemu_early_class_requested(policy, &args)
        && let Some(reason) = envscan::qemu_policy_environment_block(
            policy,
            env,
            Some(&early.qemu_guest_class_scan.name_initials),
        )
    {
        return output::rejection(
            policy,
            &reason,
            &early.qemu_guest_class_scan.class,
            Stream::Stdout,
        );
    }
    // bash's ambient_secret_unsettable_reexec stage has no counterpart here:
    // capture_and_scrub removes every secret-named name in process.
    let facts = envscan::capture_and_scrub(policy, env);
    match envscan::authority_fd_action(&early.authority_fd, facts.authority_fd_reference.as_deref())
    {
        FdAction::StdioRejection { fd, stream } => {
            let stream = if stream == "stderr" {
                Stream::Stderr
            } else {
                Stream::Stdout
            };
            return Outcome::Write {
                stream,
                bytes: output::rejection_line(
                    policy,
                    &policy
                        .secret_posture
                        .caller_projected_stdio_authority_fd
                        .blocking_reason,
                    &record.unparsed_execution_class,
                ),
                exit_code: record.exit_code,
                close_fd: Some(fd),
            };
        }
        FdAction::CloseIfOpen(fd) => {
            if fd_is_open(fd) {
                close_fd(fd);
            }
        }
        FdAction::None => {}
    }
    for fd in &early.authority_fd.reserved_closed_fds {
        close_fd(*fd);
    }
    let host: HostIdentity = runtime::host_identity();
    let Some(governance) =
        runtime::os_owned_runtime(&policy.preexec.os_owned_runtime, &host.system)
    else {
        return output::rejection(
            policy,
            &policy.preexec.os_owned_runtime.blocking_reason,
            &record.unparsed_execution_class,
            Stream::Stdout,
        );
    };
    let parsed = match argv::parse(policy, &args) {
        Ok(parsed) => parsed,
        Err(rejection) => return argv_outcome(policy, rejection),
    };
    let (mode, class) = match parsed.admit(policy) {
        Ok(admitted) => admitted,
        Err(rejection) => return argv_outcome(policy, rejection),
    };
    if mode == Mode::Help {
        return Outcome::Write {
            stream: Stream::Stdout,
            bytes: output::usage_text(policy),
            exit_code: 0,
            close_fd: None,
        };
    }
    let redaction = command::redaction_applied(policy, &parsed.command);
    let qemu = shapes::classify_qemu(policy, &class, &parsed, &facts.scrubbed, &host);
    let containerization = shapes::classify_containerization(policy, &class, &parsed, redaction);
    // Every route class requirement stops at its rejection record, in bash
    // as here.
    if let Some(reason) = shapes::route_class_violation(policy, &class, &parsed.command) {
        return output::rejection(policy, reason, &class, Stream::Stdout);
    }
    let native = NativeFacts {
        class: &class,
        platform: native_platform(policy, env),
        containerization,
        qemu: &qemu,
        authority_input: facts.remote_ops_input_present || facts.ambient_secret_present,
        redaction,
        governed: command::governed_route(policy, &parsed.command),
    };
    if let Some(reason) = native_preexec_reason(policy, &native) {
        return output::rejection(policy, &reason, &class, Stream::Stdout);
    }
    let qemu_workload = (class
        == policy
            .preexec
            .exact_command_shapes
            .qemu_guest_contained
            .class
        && qemu.rejection.is_none())
    .then(|| qemu.workload_kind.clone())
    .flatten();
    let discovery = &policy.preexec.repository_discovery;
    let Some(discovered) = discover_repository(policy, &governance, original_cwd) else {
        return output::rejection(policy, &discovery.blocking_reason, &class, Stream::Stdout);
    };
    if !discovered.is_dir() || fs::read_dir(&discovered).is_err() {
        let mut bytes = b"cd: ".to_vec();
        bytes.extend_from_slice(discovered.as_os_str().as_bytes());
        bytes.extend_from_slice(b": cannot change directory\n");
        return Outcome::Write {
            stream: Stream::Stderr,
            bytes,
            exit_code: discovery.chdir_failure_exit_code,
            close_fd: None,
        };
    }
    let repo_root = fs::canonicalize(&discovered).unwrap_or(discovered);
    let admitted = Admitted {
        loaded,
        mode,
        class,
        parsed,
        scrubbed: facts.scrubbed,
        caller_env: env,
        governance,
        interrupt,
        request_started_mono_ms,
        qemu_workload,
    };
    after_discovery(&admitted, &repo_root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;

    #[test]
    fn retired_action_rejects_both_forms_before_any_child() {
        for flag in ["--feedback-only", "--feedback-only=1"] {
            assert!(retired_diagnostic(&[
                b"cargo".to_vec(),
                flag.as_bytes().to_vec()
            ]));
        }
        assert!(!retired_diagnostic(&[b"cargo".to_vec(), b"test".to_vec()]));
    }

    #[test]
    fn native_preexec_reason_order() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let qemu = QemuShape {
            rejection: None,
            workload_kind: Some("mac_graphics".to_string()),
        };
        let facts =
            |class: &'static str, authority: bool, redaction: bool, governed: bool| NativeFacts {
                class,
                platform: Some("macos".to_string()),
                containerization: None,
                qemu: &qemu,
                authority_input: authority,
                redaction,
                governed,
            };
        let free = "authority-free-local-diagnostic";
        assert_eq!(
            native_preexec_reason(policy, &facts(free, false, false, false)),
            None
        );
        assert_eq!(
            native_preexec_reason(policy, &facts(free, true, false, true)).as_deref(),
            Some("native_execution_domain_required_for_secret_bearing_execution")
        );
        assert_eq!(
            native_preexec_reason(policy, &facts(free, false, false, true)).as_deref(),
            Some("native_execution_domain_required_for_governed_execution")
        );
        assert_eq!(
            native_preexec_reason(policy, &facts("descendant-contained", true, false, false))
                .as_deref(),
            Some("containerization_lifecycle_ambient_authority_forbidden")
        );
        assert_eq!(
            native_preexec_reason(policy, &facts("qemu-guest-contained", false, true, false))
                .as_deref(),
            Some("mac_graphics_secret_reference_forbidden")
        );
        assert_eq!(
            native_preexec_reason(policy, &facts("qemu-guest-contained", false, false, false)),
            None
        );
        let mut unsupported = facts(free, false, false, false);
        unsupported.platform = None;
        assert_eq!(
            native_preexec_reason(policy, &unsupported).as_deref(),
            Some("native_execution_platform_unsupported")
        );
        let mut linux = facts("containerization-guest-contained", false, false, false);
        linux.platform = Some("linux".to_string());
        assert_eq!(
            native_preexec_reason(policy, &linux).as_deref(),
            Some("containerization_lifecycle_requires_macos")
        );
    }
}
