//! Loading of `xtask/support/broker-policy.v1.json`.
//!
//! The binary carries no copy of the bash tables.  It finds the policy in the
//! checkout it is invoked from, validates it against the policy schema of the
//! same checkout, records both sha256 digests and deserializes the parts the
//! pre-exec stage reads.  Every failure is a typed block before argv grammar.

use crate::glob;
use crate::schema;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Repository-relative location of the policy.  This path and the schema path
/// are the only bootstrap constants: everything else is read from the policy.
pub const POLICY_RELATIVE_PATH: &str = "xtask/support/broker-policy.v1.json";
pub const POLICY_SCHEMA_RELATIVE_PATH: &str = "xtask/support/broker-policy.v1.schema.json";
const MAX_POLICY_BYTES: u64 = 4 * 1024 * 1024;

/// The positive-integer grammar is the only argv number grammar implemented.
pub const POSITIVE_INTEGER_GRAMMAR: &str = "^[1-9][0-9]*$";

#[derive(Debug)]
pub enum PolicyError {
    /// No checkout (no ancestor with `.git`) or the policy files are absent.
    Unavailable(String),
    /// The policy or its schema is unreadable, malformed or inconsistent.
    Invalid {
        detail: String,
        sha256: Option<String>,
    },
}

/// A loaded, schema-checked policy with its provenance.
pub struct LoadedPolicy {
    pub root: PathBuf,
    pub sha256: String,
    pub schema_sha256: String,
    pub policy: Policy,
}

#[derive(Debug, Deserialize)]
pub struct TypedBlock {
    pub blocking_reason: String,
    pub exit_code: i32,
}

#[derive(Debug, Deserialize)]
pub struct Policy {
    pub execution_classes: ExecutionClasses,
    pub query_modes: QueryModes,
    pub command_grammar: CommandGrammar,
    pub environment: Environment,
    pub secret_posture: SecretPosture,
    pub timeouts: Timeouts,
    pub evaluation_roots: EvaluationRoots,
    pub preexec: Preexec,
    pub flight: Flight,
}

#[derive(Debug, Deserialize)]
pub struct ExecutionClasses {
    pub option: String,
    pub parse_rejections: ParseRejections,
    pub ids: Vec<String>,
    pub definitions: BTreeMap<String, ClassDefinition>,
}

#[derive(Debug, Deserialize)]
pub struct ParseRejections {
    pub missing: TypedBlock,
    pub invalid: TypedBlock,
    pub duplicate: TypedBlock,
}

#[derive(Debug, Deserialize)]
pub struct ClassDefinition {
    pub secret_bearing_input: TypedBlock,
    pub governed_route: Option<TypedBlock>,
}

#[derive(Debug, Deserialize)]
pub struct QueryModes {
    pub classless_exact_invocations: Vec<String>,
    pub mixed_invocation: TypedBlock,
}

#[derive(Debug, Deserialize)]
pub struct CommandGrammar {
    pub broker_options: BrokerOptions,
    pub cargo: CargoGrammar,
    pub formatter: Formatter,
    pub native_governed_route: GovernedRoute,
}

#[derive(Debug, Deserialize)]
pub struct BrokerOptions {
    pub value_options: Vec<String>,
    pub flag_options: Vec<String>,
    pub command_boundary: String,
}

#[derive(Debug, Deserialize)]
pub struct CargoGrammar {
    pub compile_subcommands: Vec<String>,
    pub x86_rustflags_policy_override_names: Vec<String>,
    pub non_compile_subcommands: Vec<String>,
    /// Subcommands whose effect reclaims mutable output state outside the
    /// source identity (`cargo clean`). A completed flight of one is never
    /// adopted for a later request: each request executes.
    pub state_reclaim_subcommands: Vec<String>,
    pub unknown_subcommand_or_alias: TypedBlock,
    pub global_value_options: Vec<String>,
    pub global_flag_options: Vec<String>,
    pub inline_config: TypedBlock,
}

#[derive(Debug, Deserialize)]
pub struct Formatter {
    pub executables: Vec<String>,
    pub non_mutating_markers: Vec<String>,
    pub mutation: TypedBlock,
}

#[derive(Debug, Deserialize)]
pub struct GovernedRoute {
    pub argv_markers: Vec<String>,
    pub cargo_run_runtime_routes: Vec<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct Environment {
    pub ambient_secret_name_patterns: Vec<String>,
    pub ambient_secret_scrub_exempt_internal_names: Vec<String>,
    pub broker_process_path: String,
    pub helper_python_scrub_unset: Vec<String>,
    pub broker_reserved_env_override_names: Vec<String>,
    pub broker_reserved_env_override: TypedBlock,
    pub qemu_guest_contained_forbidden_env_patterns: Vec<String>,
    pub qemu_guest_contained_forbidden_env: TypedBlock,
    pub helper_git_environment: BTreeMap<String, String>,
    pub helper_git_config_overrides: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct SecretPosture {
    pub remote_ops_inputs_revoked_before_first_helper: Vec<String>,
    pub caller_projected_stdio_authority_fd: TypedBlock,
    pub argv_redaction: ArgvRedaction,
}

#[derive(Debug, Deserialize)]
pub struct ArgvRedaction {
    pub sensitive_option_names: Vec<String>,
    pub sensitive_reference_option_names: Vec<String>,
    pub sensitive_env_assignment_patterns: Vec<String>,
    pub shell_executables: Vec<String>,
    pub shell_payload_long_option: String,
    pub redact_next_value_options: Vec<String>,
    pub attached_value_option_globs: Vec<String>,
    pub header_assignment_glob: String,
    pub credential_uri_glob: String,
    pub embedded_secret_assignment_globs: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct Timeouts {
    pub timeout_secs_grammar: String,
    pub broker_wait_secs_default: u64,
    pub broker_wait_secs_grammar: String,
    pub qemu_guest_contained_max_secs: u64,
    pub fixed_guest_workload_exact_secs: u64,
}

#[derive(Debug, Deserialize)]
pub struct EvaluationRoots {
    pub repository_root: RepositoryRoot,
}

#[derive(Debug, Deserialize)]
pub struct RepositoryRoot {
    pub discovery: String,
}

#[derive(Debug, Deserialize)]
pub struct Preexec {
    pub rejection_record: RejectionRecord,
    pub early_environment: EarlyEnvironment,
    pub os_owned_runtime: OsOwnedRuntime,
    pub argv: ArgvTables,
    pub query: QueryTables,
    pub cargo_shape: CargoShape,
    pub route_class_requirements: Vec<RouteClassRequirement>,
    pub exact_command_shapes: ExactCommandShapes,
    pub native_preexec: NativePreexec,
    pub repository_discovery: RepositoryDiscovery,
    pub cargo_target_symlink: CargoTargetSymlink,
    pub singleflight: Singleflight,
    pub binary_boundary: BinaryBoundary,
}

#[derive(Debug, Deserialize)]
pub struct RejectionRecord {
    pub exit_code: i32,
    pub unparsed_execution_class: String,
    pub fields: Vec<(String, Value)>,
}

#[derive(Debug, Deserialize)]
pub struct EarlyEnvironment {
    pub qemu_guest_class_scan: QemuGuestClassScan,
    pub qemu_accel: QemuAccel,
    pub internal_authority_inputs: Vec<String>,
    pub authority_fd: AuthorityFd,
}

#[derive(Debug, Deserialize)]
pub struct QemuGuestClassScan {
    pub class: String,
    pub stops_at: String,
    pub name_initials: String,
}

#[derive(Debug, Deserialize)]
pub struct QemuAccel {
    pub env: String,
    pub required_value: String,
    pub blocking_reason: String,
}

#[derive(Debug, Deserialize)]
pub struct AuthorityFd {
    pub env: String,
    pub max_digits: usize,
    pub max_value: u64,
    pub stdio_rejection_streams: Vec<String>,
    pub preserved_fd: u64,
    pub reserved_closed_fds: Vec<i32>,
}

#[derive(Debug, Deserialize)]
pub struct OsOwnedRuntime {
    pub platforms: BTreeMap<String, RuntimePaths>,
    pub owner_uid: u32,
    pub forbidden_mode_bits: u32,
    pub blocking_reason: String,
}

#[derive(Debug, Deserialize)]
pub struct RuntimePaths {
    pub python: String,
    pub git: String,
}

#[derive(Debug, Deserialize)]
pub struct ArgvTables {
    pub parse_exit_code: i32,
    pub scope_option: String,
    pub capture_stdout_option: String,
    pub broker_wait_option: String,
    pub timeout_option: String,
    pub help_options: Vec<String>,
    pub value_option_duplicate_reasons: BTreeMap<String, String>,
    pub messages: ArgvMessages,
    pub usage_lines: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ArgvMessages {
    pub scope_duplicate: String,
    pub scope_missing: String,
    pub query_mode_duplicate: String,
    pub help_mode_duplicate: String,
    pub help_mode_requires_exact_invocation: String,
    pub broker_wait_duplicate: String,
    pub broker_wait_not_positive: String,
    pub timeout_not_positive: String,
    pub capture_stdout_duplicate: String,
    pub unknown_option_prefix: String,
}

#[derive(Debug, Deserialize)]
pub struct QueryTables {
    pub internal_execution_class: String,
}

#[derive(Debug, Deserialize)]
pub struct CargoShape {
    pub env_wrapper_basename: String,
    pub cargo_basename: String,
    pub run_subcommand: String,
    pub toolchain_prefix: String,
    pub subcommand_boundary: String,
    pub inline_config_option: String,
    pub inline_config_assignment_glob: String,
    pub build_target_env: String,
    pub global_option_value_missing: String,
    pub subcommand_missing: String,
    pub global_option_unsupported: String,
}

#[derive(Debug, Deserialize)]
pub struct PositionRule {
    pub index: usize,
    pub any_of: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct RouteClassRequirement {
    pub positions: Vec<PositionRule>,
    pub required_class: String,
    pub blocking_reason: String,
}

#[derive(Debug, Deserialize)]
pub struct Matcher {
    pub kind: String,
    pub value: Option<String>,
    pub values: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct ExactCommandShapes {
    pub broker_option_presence_forbidden: Vec<String>,
    pub qemu_guest_contained: QemuGuestShapes,
    pub containerization_lifecycle: ContainerizationShapes,
}

#[derive(Debug, Deserialize)]
pub struct QemuGuestShapes {
    pub class: String,
    pub requires_system: String,
    pub requires_system_reason: String,
    pub requires_machine: String,
    pub requires_machine_reason: String,
    pub fixed_workloads: Vec<FixedWorkload>,
    /// Every command that is not one of `fixed_workloads`.
    pub other_command_reason: String,
}

#[derive(Debug, Deserialize)]
pub struct FixedWorkload {
    pub kind: String,
    pub selector: PositionRule,
    pub argv: Vec<Matcher>,
    pub blocking_reason: String,
    pub redaction_reason: String,
}

#[derive(Debug, Deserialize)]
pub struct ContainerizationShapes {
    pub class: String,
    pub argv: Vec<Matcher>,
    pub shape_reason: String,
    pub broker_option_reason: String,
    /// Every command of the class that no longer has a workload.
    pub guest_contained_reason: String,
}

#[derive(Debug, Deserialize)]
pub struct NativePreexec {
    pub ostype_prefixes: BTreeMap<String, String>,
    pub unsupported_platform: TypedBlock,
    pub containerization_classes: Vec<String>,
    pub containerization_requires_platform: String,
    pub containerization_requires_platform_reason: String,
    pub env_assignment_option_terminator: String,
}

#[derive(Debug, Deserialize)]
pub struct RepositoryDiscovery {
    pub blocking_reason: String,
    pub chdir_failure_exit_code: i32,
}

#[derive(Debug, Deserialize)]
pub struct CargoTargetSymlink {
    pub command_basename: String,
    pub paths: Vec<String>,
    pub rejection: TypedBlock,
}

#[derive(Debug, Deserialize)]
pub struct Singleflight {
    pub path: String,
    pub check_instructions_argv: Vec<String>,
    pub override_env: String,
    pub test_fake_env: String,
    pub test_fake_value: String,
    pub test_repository_glob: String,
    pub tmpdir_env: String,
    pub tmpdir_default: String,
    pub override_forbidden: TypedBlock,
    pub not_executable: MessageExit,
    pub identity_invalid: MessageExit,
    pub resolution_failure_exit_code: i32,
}

#[derive(Debug, Deserialize)]
pub struct MessageExit {
    pub message_prefix: String,
    pub exit_code: i32,
}

#[derive(Debug, Deserialize)]
pub struct BinaryBoundary {
    pub stop_reason: String,
    pub stop_exit_code: i32,
    pub deferred_stages: Vec<String>,
}

/// `flight` (Phase 2b-1): the authority-free-local-diagnostic flight.
#[derive(Debug, Deserialize)]
pub struct Flight {
    pub implemented_classes: Vec<String>,
    /// The `qemu-guest-contained` workload kinds (of
    /// `preexec.exact_command_shapes.qemu_guest_contained.fixed_workloads`)
    /// the native flight executes.
    pub implemented_qemu_guest_workloads: Vec<String>,
    pub singleflight_identity_mode: String,
    pub execution_input_contract: ContractLocation,
    pub native_replacement_contracts: BTreeMap<String, String>,
    pub scheduler: SchedulerTunables,
    pub messages: FlightMessages,
    pub reasons: BTreeMap<String, FlightReason>,
    pub deferred: Vec<DeferredStage>,
}

#[derive(Debug, Deserialize)]
pub struct ContractLocation {
    pub path: String,
    pub override_env: String,
}

#[derive(Debug, Deserialize)]
pub struct SchedulerTunables {
    pub transition_wait_ms: u64,
    pub wait_poll_ms: u64,
    pub liveness_probe_interval: u64,
}

#[derive(Debug, Deserialize)]
pub struct FlightMessages {
    pub source_generation_failed: String,
    pub external_identity_failed: String,
    pub semantic_identity_failed: String,
}

/// A flight reason; `exit_code` is null where the observed status is the
/// exit code (signals, the wrapped command).
#[derive(Debug, Deserialize, Clone)]
pub struct FlightReason {
    pub blocking_reason: String,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct DeferredStage {
    pub id: String,
    pub stage: String,
    pub statement: String,
}

impl Flight {
    /// The reason recorded under `key` (policy load guarantees presence).
    pub fn reason(&self, key: &str) -> (String, i32) {
        self.reasons
            .get(key)
            .map(|reason| {
                (
                    reason.blocking_reason.clone(),
                    reason.exit_code.unwrap_or(78),
                )
            })
            .unwrap_or_else(|| ("broker_policy_invalid".to_string(), 78))
    }
}

/// Reason keys the flight engine reads; the policy must define all of them.
pub const FLIGHT_REASON_KEYS: &[&str] = &[
    "queue_timeout",
    "timeout_decision_lock_unavailable",
    "owner_identity_indeterminate",
    "active_invalid",
    "native_guest_dispatch_unavailable",
    "active_descriptor_invalid",
    "active_stage_invalid",
    "active_successor_nonmonotonic",
    "pending_retirement_invalid",
    "pending_retirement_descriptor_invalid",
    "pending_retirement_terminal_invalid",
    "pending_retirement_adoption_invalid",
    "pending_retirement_finalize_failed",
    "retired_resolution_invalid",
    "prebuilt_intent_changed",
    "prebuilt_join_incomplete",
    "prebuilt_consumer_join_changed",
    "target_missing_without_terminal",
    "joined_owner_missing",
    "target_changed_without_terminal",
    "joined_owner_changed",
    "terminal_invalid",
    "terminal_active_not_retired",
    "terminal_frontier_incomplete",
    "join_adoption_changed",
    "source_changed_before_runner",
    "source_changed_before_publish",
    "source_changed_before_final",
    "external_changed_before_runner",
    "qemu_projection_changed_before_runner",
    "qemu_projection_changed_before_final",
    "external_changed_before_publish",
    "external_changed_before_final",
    "semantic_changed_before_runner",
    "semantic_changed_before_publish",
    "semantic_changed_before_final",
    "child_receipt_missing",
    "child_receipt_invalid",
    "child_baseline_failed",
    "docgen_recovery_failed",
    "docgen_recovered_retry",
    "stale_custody_failed",
    "stale_owner_terminal_failed",
    "stale_retirement_failed",
    "docgen_transition_rejected",
    "docgen_inputs_changed",
    "development_pointer_invalid",
    "publication_intent_unavailable",
    "lease_fence_unavailable",
    "lease_fence_lost",
    "lease_fence_lost_before_final",
    "publication_fence_failed",
    "terminal_publication_failed",
    "process_custody_terminal_invalid",
    "wrapper_spawn_failed",
    "custody_initialization_failed",
    "interrupted",
    "guard_active_lock",
    "guard_lock_metadata_invalid",
    "guard_scan_unavailable",
    "guard_unguarded_process",
    "wrapped_command_failed",
    "host_clock_discontinuity",
    "host_suspended",
];

/// All authority-free lanes are implemented; nonempty deferred policy is invalid.
pub const FLIGHT_DEFERRED_IDS: &[&str] = &[];

/// Query flags the binary implements semantics for.  Their presence in the
/// policy grammar is checked at load time.
pub const CHECK_INSTRUCTIONS_FLAG: &str = "--check-instructions";
pub const PRINT_SOURCE_GENERATION_FLAG: &str = "--print-source-generation";
pub const PRINT_HOST_ADMISSION_CONTRACT_FLAG: &str = "--print-host-admission-contract";

pub fn sha256_label(payload: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(payload)))
}

/// Nearest ancestor of `start` (inclusive) that contains a `.git` entry.
pub fn checkout_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|candidate| fs::symlink_metadata(candidate.join(".git")).is_ok())
        .map(Path::to_path_buf)
}

/// One `O_NOFOLLOW | O_NONBLOCK` open of a regular file of this uid with one
/// link, read to at most `MAX_POLICY_BYTES` (`fsio::stable_read`).
fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    crate::fsio::stable_read(path, MAX_POLICY_BYTES as usize, &[1], None)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Locates and loads the policy of the checkout that contains `cwd`.
pub fn load_from(cwd: &Path) -> Result<LoadedPolicy, PolicyError> {
    let root = checkout_root(cwd)
        .ok_or_else(|| PolicyError::Unavailable("no ancestor with .git".to_string()))?;
    let policy_path = root.join(POLICY_RELATIVE_PATH);
    let schema_path = root.join(POLICY_SCHEMA_RELATIVE_PATH);
    if fs::symlink_metadata(&policy_path).is_err() || fs::symlink_metadata(&schema_path).is_err() {
        return Err(PolicyError::Unavailable(
            "policy or policy schema absent in the checkout".to_string(),
        ));
    }
    let invalid = |detail: String, sha256: Option<String>| PolicyError::Invalid { detail, sha256 };
    let payload = read_bounded(&policy_path).map_err(|detail| invalid(detail, None))?;
    let sha256 = sha256_label(&payload);
    let schema_payload =
        read_bounded(&schema_path).map_err(|detail| invalid(detail, Some(sha256.clone())))?;
    let schema_sha256 = sha256_label(&schema_payload);
    let value: Value = serde_json::from_slice(&payload)
        .map_err(|error| invalid(format!("policy JSON: {error}"), Some(sha256.clone())))?;
    let schema_value: Value = serde_json::from_slice(&schema_payload)
        .map_err(|error| invalid(format!("schema JSON: {error}"), Some(sha256.clone())))?;
    let schema_errors = schema::errors(&schema_value, &value);
    if !schema_errors.is_empty() {
        let shown: Vec<&String> = schema_errors.iter().take(5).collect();
        return Err(invalid(
            format!("schema validation failed: {shown:?}"),
            Some(sha256),
        ));
    }
    let policy: Policy = serde_json::from_value(value)
        .map_err(|error| invalid(format!("policy shape: {error}"), Some(sha256.clone())))?;
    check_consistency(&policy).map_err(|detail| invalid(detail, Some(sha256.clone())))?;
    Ok(LoadedPolicy {
        root,
        sha256,
        schema_sha256,
        policy,
    })
}

fn require(condition: bool, detail: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(format!("policy consistency: {detail}"))
    }
}

fn set(items: &[String]) -> BTreeSet<&str> {
    items.iter().map(String::as_str).collect()
}

/// Semantic checks the schema cannot express.  They keep the binary from
/// silently interpreting data it does not implement.
fn check_consistency(policy: &Policy) -> Result<(), String> {
    let cargo = &policy.command_grammar.cargo;
    require(
        set(&cargo.state_reclaim_subcommands).is_subset(&set(&cargo.non_compile_subcommands)),
        "state reclaim subcommands must be known non-compile Cargo subcommands",
    )?;
    let argv = &policy.preexec.argv;
    let options = &policy.command_grammar.broker_options;
    require(
        options.command_boundary == "--",
        "command boundary must be --",
    )?;
    let mut value_options: BTreeSet<&str> = argv
        .value_option_duplicate_reasons
        .keys()
        .map(String::as_str)
        .collect();
    for name in [
        argv.scope_option.as_str(),
        policy.execution_classes.option.as_str(),
        argv.capture_stdout_option.as_str(),
        argv.broker_wait_option.as_str(),
    ] {
        require(
            value_options.insert(name),
            "duplicate broker value option role",
        )?;
    }
    require(
        value_options == set(&options.value_options),
        "broker value option roles differ from command_grammar.broker_options.value_options",
    )?;
    require(
        argv.value_option_duplicate_reasons
            .contains_key(&argv.timeout_option),
        "timeout option must be a passthrough value option",
    )?;
    let mut flags: BTreeSet<&str> = set(&argv.help_options);
    flags.extend(set(&policy.query_modes.classless_exact_invocations));
    require(
        flags == set(&options.flag_options),
        "help and query flags differ from command_grammar.broker_options.flag_options",
    )?;
    let query_flags = set(&policy.query_modes.classless_exact_invocations);
    let existing_queries = BTreeSet::from([CHECK_INSTRUCTIONS_FLAG, PRINT_SOURCE_GENERATION_FLAG]);
    let with_admission = BTreeSet::from([
        CHECK_INSTRUCTIONS_FLAG,
        PRINT_SOURCE_GENERATION_FLAG,
        PRINT_HOST_ADMISSION_CONTRACT_FLAG,
    ]);
    require(
        query_flags == existing_queries || query_flags == with_admission,
        "only the existing queries and the explicit host-admission contract query are implemented",
    )?;
    require(
        policy.timeouts.timeout_secs_grammar == POSITIVE_INTEGER_GRAMMAR
            && policy.timeouts.broker_wait_secs_grammar == POSITIVE_INTEGER_GRAMMAR,
        "only the positive integer grammar is implemented",
    )?;
    let ids = set(&policy.execution_classes.ids);
    require(
        ids == policy
            .execution_classes
            .definitions
            .keys()
            .map(String::as_str)
            .collect(),
        "execution class ids and definitions differ",
    )?;
    require(
        ids.contains(policy.preexec.query.internal_execution_class.as_str()),
        "query internal class is not a class id",
    )?;
    let record = &policy.preexec.rejection_record;
    let keys: Vec<&str> = record.fields.iter().map(|(key, _)| key.as_str()).collect();
    require(
        keys.iter().collect::<BTreeSet<_>>().len() == keys.len()
            && record
                .fields
                .iter()
                .any(|(_, value)| value == "{blocking_reason}")
            && record
                .fields
                .iter()
                .any(|(_, value)| value == "{execution_class}"),
        "rejection record needs unique keys and both slots",
    )?;
    require(
        policy
            .preexec
            .early_environment
            .authority_fd
            .stdio_rejection_streams
            .iter()
            .all(|stream| stream == "stdout" || stream == "stderr"),
        "authority fd stdio streams must be stdout or stderr",
    )?;
    let redaction = &policy.secret_posture.argv_redaction;
    let shapes = &policy.preexec.exact_command_shapes;
    let mut patterns: Vec<&String> = Vec::new();
    for list in [
        &policy.environment.ambient_secret_name_patterns,
        &policy
            .environment
            .qemu_guest_contained_forbidden_env_patterns,
        &redaction.sensitive_option_names,
        &redaction.sensitive_reference_option_names,
        &redaction.sensitive_env_assignment_patterns,
        &redaction.attached_value_option_globs,
        &redaction.embedded_secret_assignment_globs,
        &policy.command_grammar.cargo.global_flag_options,
    ] {
        patterns.extend(list.iter());
    }
    patterns.push(&redaction.header_assignment_glob);
    patterns.push(&redaction.credential_uri_glob);
    patterns.push(&policy.preexec.cargo_shape.inline_config_assignment_glob);
    patterns.push(&policy.preexec.singleflight.test_repository_glob);
    require(
        patterns.iter().all(|pattern| glob::supported(pattern)),
        "glob pattern uses syntax the binary does not implement",
    )?;
    for matcher in shapes
        .qemu_guest_contained
        .fixed_workloads
        .iter()
        .flat_map(|workload| workload.argv.iter())
        .chain(shapes.containerization_lifecycle.argv.iter())
    {
        let well_formed = match matcher.kind.as_str() {
            "literal" => matcher.value.is_some() && matcher.values.is_none(),
            "one_of" => matcher.values.is_some() && matcher.value.is_none(),
            "any" | "absolute_path" | "hex64" | "sha256_digest" => {
                matcher.value.is_none() && matcher.values.is_none()
            }
            _ => false,
        };
        require(well_formed, "malformed command shape matcher")?;
    }
    let discovery: Vec<&str> = policy
        .evaluation_roots
        .repository_root
        .discovery
        .split_whitespace()
        .collect();
    require(!discovery.is_empty(), "repository discovery argv is empty")?;
    let revoked = set(&policy
        .secret_posture
        .remote_ops_inputs_revoked_before_first_helper);
    require(
        set(&policy.preexec.early_environment.internal_authority_inputs).is_subset(&revoked)
            && revoked.contains(policy.preexec.early_environment.authority_fd.env.as_str()),
        "internal authority inputs must be revoked RemoteOps inputs",
    )?;
    let native = &policy.preexec.native_preexec;
    let qemu_class = policy
        .preexec
        .exact_command_shapes
        .qemu_guest_contained
        .class
        .as_str();
    require(
        policy
            .execution_classes
            .definitions
            .iter()
            .all(|(id, definition)| {
                native
                    .containerization_classes
                    .iter()
                    .any(|class| class == id)
                    || id == qemu_class
                    || definition.governed_route.is_some()
            }),
        "every generic native class needs a governed route block",
    )?;
    let flight = &policy.flight;
    require(
        FLIGHT_REASON_KEYS
            .iter()
            .all(|key| flight.reasons.contains_key(*key))
            && flight.reasons.len() == FLIGHT_REASON_KEYS.len(),
        "flight reasons differ from the reasons the binary implements",
    )?;
    require(
        set(&flight
            .deferred
            .iter()
            .map(|stage| stage.id.clone())
            .collect::<Vec<_>>())
            == FLIGHT_DEFERRED_IDS.iter().copied().collect(),
        "flight deferred ids differ from the lanes the binary detects",
    )?;
    require(
        flight
            .implemented_classes
            .iter()
            .all(|class| ids.contains(class.as_str())),
        "flight implements an unknown execution class",
    )?;
    let fixed = &policy
        .preexec
        .exact_command_shapes
        .qemu_guest_contained
        .fixed_workloads;
    require(
        !flight.implemented_qemu_guest_workloads.is_empty()
            && set(&flight.implemented_qemu_guest_workloads).len()
                == flight.implemented_qemu_guest_workloads.len()
            && flight
                .implemented_qemu_guest_workloads
                .iter()
                .all(|kind| fixed.iter().any(|workload| &workload.kind == kind)),
        "flight implements a qemu workload that is not a fixed shape",
    )?;
    let vm = &policy
        .preexec
        .exact_command_shapes
        .containerization_lifecycle;
    require(
        flight.implemented_classes.contains(&vm.class),
        "flight does not implement the class of the VM command",
    )?;
    require(
        ["macos", "linux"]
            .iter()
            .all(|platform| flight.native_replacement_contracts.contains_key(*platform)),
        "flight needs a replacement contract per native platform",
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// The policy of this checkout, for unit tests.
    pub fn checkout_policy() -> LoadedPolicy {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let loaded = load_from(manifest);
        match loaded {
            Ok(loaded) => loaded,
            Err(error) => panic!("checkout policy must load: {error:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkout_policy_loads_and_records_digests() {
        let loaded = testing::checkout_policy();
        assert!(loaded.sha256.starts_with("sha256:"));
        assert_eq!(loaded.sha256.len(), "sha256:".len() + 64);
        assert!(loaded.schema_sha256.starts_with("sha256:"));
        let payload = fs::read(loaded.root.join(POLICY_RELATIVE_PATH)).unwrap();
        assert_eq!(loaded.sha256, sha256_label(&payload));
    }

    /// #239: the policy and its schema are read through one
    /// `O_NOFOLLOW | O_NONBLOCK` open; a symbolic link (which `fs::metadata`
    /// followed before) or an oversized file is invalid, never loaded.
    #[test]
    fn a_symlinked_or_oversized_policy_is_invalid() {
        let loaded = testing::checkout_policy();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir(root.join(".git")).unwrap();
        let policy = root.join(POLICY_RELATIVE_PATH);
        let schema = root.join(POLICY_SCHEMA_RELATIVE_PATH);
        fs::create_dir_all(policy.parent().unwrap()).unwrap();
        fs::create_dir_all(schema.parent().unwrap()).unwrap();
        fs::copy(loaded.root.join(POLICY_SCHEMA_RELATIVE_PATH), &schema).unwrap();
        let real = root.join("policy-elsewhere.json");
        fs::copy(loaded.root.join(POLICY_RELATIVE_PATH), &real).unwrap();
        std::os::unix::fs::symlink(&real, &policy).unwrap();
        assert!(matches!(load_from(root), Err(PolicyError::Invalid { .. })));
        fs::remove_file(&policy).unwrap();
        fs::write(&policy, vec![b' '; MAX_POLICY_BYTES as usize + 1]).unwrap();
        assert!(matches!(load_from(root), Err(PolicyError::Invalid { .. })));
        fs::rename(&real, &policy).unwrap();
        assert_eq!(
            read_bounded(&policy).unwrap(),
            fs::read(loaded.root.join(POLICY_RELATIVE_PATH)).unwrap()
        );
    }

    #[test]
    fn checkout_without_policy_is_unavailable() {
        let directory = tempfile::tempdir().unwrap();
        fs::create_dir(directory.path().join(".git")).unwrap();
        match load_from(directory.path()) {
            Err(PolicyError::Unavailable(_)) => {}
            other => panic!("expected unavailable, got {:?}", other.err()),
        }
    }

    #[test]
    fn admission_query_fixture_requires_both_exact_policy_lists() {
        let loaded = testing::checkout_policy();
        let mut value: Value =
            serde_json::from_slice(&fs::read(loaded.root.join(POLICY_RELATIVE_PATH)).unwrap())
                .unwrap();
        for pointer in [
            "/query_modes/classless_exact_invocations",
            "/command_grammar/broker_options/flag_options",
        ] {
            let flags = value.pointer_mut(pointer).unwrap().as_array_mut().unwrap();
            flags.retain(|flag| flag != PRINT_HOST_ADMISSION_CONTRACT_FLAG);
        }
        value
            .pointer_mut("/query_modes/classless_exact_invocations")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(Value::String(PRINT_HOST_ADMISSION_CONTRACT_FLAG.into()));
        let half: Policy = serde_json::from_value(value.clone()).unwrap();
        assert!(check_consistency(&half).is_err());
        value
            .pointer_mut("/command_grammar/broker_options/flag_options")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(Value::String(PRINT_HOST_ADMISSION_CONTRACT_FLAG.into()));
        let schema: Value = serde_json::from_slice(
            &fs::read(loaded.root.join(POLICY_SCHEMA_RELATIVE_PATH)).unwrap(),
        )
        .unwrap();
        assert!(crate::schema::errors(&schema, &value).is_empty());
        let complete: Policy = serde_json::from_value(value.clone()).unwrap();
        check_consistency(&complete).unwrap();
        value
            .pointer_mut("/query_modes/classless_exact_invocations")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(Value::String(PRINT_HOST_ADMISSION_CONTRACT_FLAG.into()));
        assert!(!crate::schema::errors(&schema, &value).is_empty());
    }
}
