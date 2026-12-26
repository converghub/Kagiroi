//! What a person reads on stderr when the broker stops a run: the reason in
//! plain words and what to do next.
//!
//! The records keep the reason code alone, and stdout keeps its lines as they
//! are. A code without an entry here is still shown, with a pointer to the
//! record; `every_policy_reason_is_explained_or_listed` makes that a choice.

use crate::envscan::{self, Env};
use crate::output::{Outcome, Stream};
use crate::policy::{LoadedPolicy, Policy};
use serde_json::Value;

/// Reason codes, why the run stopped, what to do next.
type Entry = (&'static [&'static str], &'static str, &'static str);

const GATES: &str = "docs/ops/runbooks/workflow-gates.md";
const LONGEST_CODE: usize = 128;
const NAMES_SHOWN: usize = 6;

pub const DISK: &str = "host_storage_headroom_insufficient";
pub const QUEUE_TIMEOUT: &str = "broker_queue_timeout";
const SECRETS: &str = "native_execution_domain_required_for_secret_bearing_execution";
const COMMAND_FAILED: &str = "wrapped_command_failed";
const INTERRUPTED: &str = "broker_interrupted";

const ENTRIES: &[Entry] = &[
    // The command line.
    (
        &["direct_cargo_subcommand_unsupported"],
        "the broker starts only the subcommands of cargo itself, not plugins or other aliases",
        "check the spelling of the subcommand; xtask starts with `cargo run --package xtask -- <command>`",
    ),
    (
        &["direct_cargo_inline_config_forbidden"],
        "the command changes the settings of cargo with `--config`",
        "leave `--config` out; the settings of this project are in .cargo/config.toml",
    ),
    (
        &[
            "execution_class_missing",
            "execution_class_invalid",
            "execution_class_duplicate",
        ],
        "a run needs `--execution-class` once, with a class that the broker knows",
        "for a build, a test or a check, put `--execution-class authority-free-local-diagnostic` before `--`",
    ),
    (
        &["formatter_mutation_changes_source_generation"],
        "the command rewrites source files, but the sources must stay the same during a run",
        "check with `cargo fmt --check`, or format with `python3 -I -B scripts/kagiroi_rustfmt_in_place.py <files>` without the broker",
    ),
    (
        &["query_mode_requires_exact_classless_invocation"],
        "`--check-instructions` and the `--print-...` queries take no other argument",
        "start the query alone",
    ),
    (
        &[
            "scope_duplicate",
            "query_mode_duplicate",
            "help_mode_duplicate",
            "broker_wait_duplicate",
            "artifact_dir_duplicate",
            "remote_ops_port_duplicate",
            "hostfwd_udp_duplicate",
            "display_duplicate",
            "web_port_duplicate",
            "timeout_secs_duplicate",
        ],
        "the same broker option is given more than once",
        "give it once; `out/broker/bin/kagiroi-broker --help` lists the options",
    ),
    (
        &["help_mode_requires_exact_invocation"],
        "`--help` takes no other argument",
        "start `out/broker/bin/kagiroi-broker --help` alone",
    ),
    (
        &[
            "broker_internal_environment_override_forbidden",
            "singleflight_override_forbidden",
        ],
        "an environment variable that only the broker itself may set is set",
        "unset the variables whose names start with KAGIROI_BUILD_BROKER_ or KAGIROI_LINUX_COMPAT_GUEST_, then start the command again",
    ),
    (
        &[
            "containerization_guest_contained_command_shape_invalid",
            "containerization_lifecycle_broker_option_forbidden",
            "containerization_lifecycle_command_shape_invalid",
            "containerization_lifecycle_mode_retired",
            "containerization_lifecycle_timeout_invalid",
            "containerization_nested_qemu_requires_guest_contained_class",
            "mac_graphics_exact_command_shape_invalid",
            "mac_graphics_requires_qemu_guest_contained",
            "qemu_guest_contained_command_prefix_invalid",
            "qemu_guest_contained_non_hvf_accel_forbidden",
            "qemu_guest_contained_policy_environment_forbidden",
            "vm_capture_requires_descendant_contained",
        ],
        "this command runs only in one exact form and execution class, and the given form, class or environment is different",
        "copy the command from docs/ops/runbooks/workflow-gates.md",
    ),
    (
        &[
            "containerization_lifecycle_requires_macos",
            "qemu_guest_contained_requires_macos",
            "qemu_guest_contained_requires_macos_arm64",
        ],
        "this command runs only on a Mac with Apple silicon",
        "STATUS.md lists what works on Linux",
    ),
    (
        &[
            "captured_stdout_action_not_authorized",
            "captured_stdout_path_invalid",
        ],
        "`--capture-stdout` works only for one command, with a new file below out/review/",
        "leave it out, or use it with `cargo metadata --locked --offline --format-version 1`",
    ),
    // The computer and the checkout.
    (
        &[
            SECRETS,
            "containerization_lifecycle_ambient_authority_forbidden",
            "mac_graphics_secret_reference_forbidden",
            "qemu_guest_contained_ambient_authority_forbidden",
        ],
        "the environment has variables named like a password, a token or a key, and a run must not get them",
        "start the command again without them; `env -u NAME <command>` leaves one out",
    ),
    (
        &[
            "compiler_wrapper_ambient_wrapper",
            "compiler_wrapper_compiler_override",
        ],
        "a variable or a settings file of cargo names another compiler or a wrapper such as sccache, but the broker uses only the compiler of this project",
        "leave a variable out with `env -u NAME <command>`; a name with a dot is a line in .cargo/config.toml of your home folder or of a folder above this one, so remove it there",
    ),
    (
        &["compiler_wrapper_cargo_config_unobservable"],
        "a settings file of cargo cannot be read, has an error, or uses `include`",
        "check .cargo/config.toml in this folder, in the folders above it and in your home folder",
    ),
    (
        &["external_compile_input_missing"],
        BOOT_ARCHIVE_MISSING,
        BOOT_ARCHIVE_NEXT,
    ),
    (
        &[
            "external_compile_input_nonregular",
            "external_compile_input_size_limit_exceeded",
            "external_compile_input_unreadable",
            "external_compile_input_unstable",
        ],
        "the boot archive dist/compat/rootfs.cpio is not a readable file of the expected size, or it changed while it was read",
        BOOT_ARCHIVE_NEXT,
    ),
    (
        &["native_execution_domain_required_for_governed_execution"],
        "`--strict`, `--governed` and `release` commands need an execution environment that does not exist yet",
        "start the check without them; its result counts as a local check only",
    ),
    (
        &["native_execution_platform_unsupported"],
        "the broker runs only on macOS and Linux",
        "README.md lists the systems that were tried",
    ),
    (
        &["os_owned_governance_runtime_unavailable"],
        "the git or python3 of the operating system is missing, or other users can change it",
        "install it: `xcode-select --install` on a Mac, the packages git and python3 on Linux",
    ),
    (
        &[
            "canonical_git_common_directory_discovery_failed",
            "canonical_repository_discovery_failed",
            "broker_policy_unavailable",
            "broker_policy_root_mismatch",
        ],
        "the current folder is not in a checkout of this project, or files of the checkout are missing",
        "go to the top folder of the source and look at `git status`; if the source came from an archive, run `python3 dev.py setup` there first",
    ),
    (
        &["broker_policy_invalid"],
        "xtask/support/broker-policy.v1.json or its schema cannot be read or is not valid",
        "see your changes with `git diff xtask/support`",
    ),
    (
        &[
            "broker_entry_lock_missing",
            "broker_entry_lock_invalid",
            "broker_entry_binary_digest_mismatch",
            "broker_entry_source_unavailable",
            "broker_entry_source_stale",
        ],
        "the installed broker was not built from the current sources of this checkout, or the folder was moved since",
        "commit your changes to the files of the broker if there are any, then run `python3 dev.py setup`",
    ),
    (
        &[
            "broker_entry_checkout_mismatch",
            "broker_entry_path_invalid",
        ],
        "this broker belongs to another folder, or other users can change it",
        "run `python3 dev.py setup` in the folder that you work in, then start out/broker/bin/kagiroi-broker of that folder",
    ),
    (
        &["cargo_target_directory_symlink_forbidden"],
        "`out` or `out/cargo` is a symbolic link",
        "put a real folder in its place",
    ),
    (
        &["process_scan_unavailable"],
        "the broker could not list the running processes",
        "check that `ps` works; on Linux it comes with the package procps or procps-ng",
    ),
    (
        &["process_custody_wrapper_lane_spawn_failed"],
        "the command could not be started",
        "check the spelling of the program and that it is installed",
    ),
    (
        &[DISK],
        "too little free space on the disk of this checkout",
        "free some space; `out/broker/bin/kagiroi-broker --scope clean --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo clean` empties out/cargo, and \"Storage Lifecycle\" in docs/ops/runbooks/workflow-gates.md has more ways",
    ),
    (
        &["host_storage_available_unknown"],
        "the free space on the disk of this checkout could not be measured",
        "check with `df .` that the disk is connected, then start the command again",
    ),
    (
        &["host_ram_admission_timeout"],
        "other runs on this computer held the memory that this run needs until its time limit",
        "start the command again when they are done, or with a longer `--timeout-secs`",
    ),
    (
        &["host_admission_flight_deadline"],
        "the time limit was reached before the command could start",
        "start the command again with a longer `--timeout-secs`",
    ),
    (
        &["host_admission_bounded_timeout_required"],
        "this checkout shares the memory of the computer with other runs, so a run needs a time limit",
        "put `--timeout-secs <seconds>` before `--`",
    ),
    (
        &[
            "host_admission_config_invalid",
            "host_admission_delegating_resident_invalid",
            "host_admission_ledger_scope_invalid",
            "host_admission_policy_unsupported",
            "host_ram_config_invalid",
        ],
        "the settings for sharing the memory of this computer, .git/kagiroi/host-admission.json, are not valid",
        "move that file away, then make it again with `python3 dev.py setup --dev-cycle`",
    ),
    // Other runs in the checkout.
    (
        &[QUEUE_TIMEOUT],
        "another run in this checkout did not end in time",
        "start the command again when it is done, or wait longer with `--broker-wait-secs <seconds>`",
    ),
    (
        &["active_repository_guard_lock", "active_unguarded_process"],
        "a process outside this run looks like cargo, xtask, rustc or QEMU for this source, or uses the same port, display or output folder",
        "look at it with `ps -p <process>`, and start the command again when it has ended",
    ),
    (
        &[COMMAND_FAILED],
        "the same command was already running, and it failed",
        "its output is where it was started; start the command again to see it here",
    ),
    (
        &[
            "captured_stdout_changed_before_join_adoption",
            "joined_owner_changed_before_locked_decision",
            "joined_owner_missing_before_locked_decision",
            "owner_exact_target_changed_without_terminal",
            "owner_exact_target_missing_without_terminal",
            "prebuilt_consumer_changed_before_join",
            "prebuilt_xtask_materialization_not_complete_or_current",
        ],
        "this run waited for another one, which ended without a result that can be used here",
        "start the command again",
    ),
    // The run itself.
    (
        &[
            "source_generation_changed_before_final_publication",
            "source_generation_changed_before_publish",
            "source_generation_changed_before_runner_start",
        ],
        "a source file changed during the run, so the result does not belong to the current source",
        "start the command again, and do not edit, commit or change branches until it ends",
    ),
    (
        &[
            "docgen_publication_inputs_changed",
            "external_compile_input_changed_before_final_publication",
            "external_compile_input_changed_before_publish",
            "external_compile_input_changed_before_runner_start",
            "prebuilt_xtask_materialization_changed_before_owner",
            "qemu_guest_contained_projection_changed_before_final_publication",
            "qemu_guest_contained_projection_changed_before_runner_start",
            "semantic_environment_changed_before_final_publication",
            "semantic_environment_changed_before_publish",
            "semantic_environment_changed_before_runner_start",
        ],
        "a tool, a dependency or another input of the build changed during the run",
        "start the command again when no tool is being installed or updated",
    ),
    (
        &["wrapped_command_timeout"],
        "the command did not end within `--timeout-secs` and was stopped",
        "see in its output where it waited, or give it more time",
    ),
    (
        &[
            "host_clock_discontinuity",
            "host_suspended_during_wrapped_command",
        ],
        "the computer slept or its clock changed during the run, so the time limit could not be kept",
        "start the command again and keep the computer awake",
    ),
    (
        &[INTERRUPTED, "host_admission_cancelled"],
        "a signal stopped the run",
        "start the command again if you still need it",
    ),
    (
        &["docgen_transaction_recovered_retry_required"],
        "the broker first had to finish an earlier update of the documents that was interrupted",
        "start the command again",
    ),
    // `--check-instructions`.
    (
        &["raw_gate_instruction"],
        "a document shows a cargo, xtask, rustfmt or QEMU command without the broker",
        "the record lists the places under `conflicts`; put `out/broker/bin/kagiroi-broker --scope <name> ... --` before each command",
    ),
    (
        &["instruction_scanner_error"],
        "the commands in the documents could not be checked",
        "the record has the error under `conflicts`",
    ),
    // The broker's own records.
    (
        &["development_history_pointer_invalid"],
        "the record of the last development cycle is damaged or was left by another version of the broker",
        "the record names the file under `detail.path`; move it out of the checkout, and the next cycle starts a new history",
    ),
    (
        &[
            "active_retirement_pending_adoption_invalid",
            "active_retirement_pending_descriptor_invalid",
            "active_retirement_pending_finalize_failed",
            "active_retirement_pending_invalid",
            "active_retirement_pending_terminal_invalid",
            "active_v2_descriptor_invalid",
            "active_v2_invalid",
            "active_v2_publication_stage_invalid",
            "active_v2_strict_remove_failed",
            "active_v2_successor_epoch_nonmonotonic",
            "broker_publication_fence_failed",
            "broker_terminal_publication_failed",
            "child_receipt_baseline_capture_failed",
            "child_receipt_invalid",
            "child_receipt_missing",
            "docgen_transaction_recovery_failed",
            "lease_fence_lost",
            "lease_fence_lost_before_final_publication",
            "lease_fence_unavailable",
            "owner_process_identity_indeterminate",
            "owner_terminal_complete_active_not_retired",
            "owner_terminal_forward_recovery_failed",
            "owner_terminal_frontier_incomplete",
            "owner_terminal_invalid_at_locked_resolution",
            "process_custody_initialization_failed",
            "process_custody_stale_recovery_failed",
            "process_custody_terminal_invalid",
            "repository_lock_metadata_invalid",
            "retired_semantic_flight_resolution_invalid",
            "terminal_publication_intent_unavailable",
            "timeout_decision_lock_unavailable",
        ],
        RECORDS_WHY,
        RECORDS_NEXT,
    ),
];

const RECORDS_WHY: &str =
    "the broker could not read, write or trust its own records of this run or an earlier one";
const RECORDS_NEXT: &str = "check that the disk is not full and that the folder is yours, and run `python3 dev.py setup`, which also removes the write access of other users; then start the command again while nothing else runs in the folder, or work in a new copy of the source";

const BOOT_ARCHIVE_MISSING: &str =
    "this build needs the boot archive dist/compat/rootfs.cpio, which has not been made yet";
const BOOT_ARCHIVE_NEXT: &str = "make it with `python3 dev.py desktop --prepare-only` on a Mac; \"Materialize the external compat rootfs\" in docs/ops/runbooks/build-and-run-runbook.md has the commands for every system";

const INPUT_UNREADABLE: i32 = 74;

/// The same refusal as for a variable, when a part of the command is the cause.
const SECRET_COMMAND_WHY: &str = "a part of the command can hold a password or a token: an option such as `--token`, `--user`, `-u` or `-H` (`-h` counts as `-H`), a value for a name such as MY_TOKEN, an address with a user name, or the text for a shell after `-c`";
const SECRET_COMMAND_NEXT: &str = "leave that part out; ask for help with `--help` instead of `-h`, and put commands for a shell into a script file";

/// Ends of a run that leave no reason code behind.
const EXITS: &[(i32, &str, &str)] = &[
    (
        70,
        "the broker could not identify its own process",
        "start the command again",
    ),
    (73, RECORDS_WHY, RECORDS_NEXT),
    (
        INPUT_UNREADABLE,
        "the broker could not read the source files, the toolchain or another input of the build",
        "check that `git status` and `cargo --version` work in this folder",
    ),
    (
        79,
        "a source file changed while the broker prepared the run",
        "start the command again, and do not edit, commit or change branches until it ends",
    ),
];

fn text(head: &str, why: &str, detail: Option<&str>, next: &str) -> Vec<u8> {
    let detail = detail
        .map(|detail| format!(" ({detail})"))
        .unwrap_or_default();
    format!("kagiroi-broker: {head}: {why}{detail}\nkagiroi-broker: next: {next}\n").into_bytes()
}

/// The codes in a recorded reason, outermost first. A reason can end in the
/// text of an error, which is left to the record.
fn codes(reason: &str) -> Vec<&str> {
    reason
        .split(':')
        .map(str::trim)
        .take_while(|part| {
            !part.is_empty()
                && part.len() <= LONGEST_CODE
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
        .collect()
}

fn entry(code: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|(known, _, _)| known.contains(&code))
}

/// The variable or setting that a compiler refusal names after its code.
fn compiler_setting(reason: &str) -> Option<&str> {
    let name = reason
        .strip_prefix("compiler_wrapper_ambient_wrapper:")
        .or_else(|| reason.strip_prefix("compiler_wrapper_compiler_override:"))?;
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-');
    (!name.is_empty() && name.len() <= LONGEST_CODE && name.bytes().all(plain)).then_some(name)
}

/// The two lines for one recorded reason.
pub fn reason(reason: &str, detail: Option<&str>) -> Vec<u8> {
    let codes = codes(reason);
    let detail = detail.or_else(|| compiler_setting(reason));
    match codes
        .iter()
        .rev()
        .find_map(|code| Some((code, entry(code)?)))
    {
        Some((code, (_, why, next))) => text(code, why, detail, next),
        None => {
            let shown = codes.last().copied().unwrap_or("unnamed reason");
            let next = format!(
                "the record that stdout prints or names has the details; {GATES} describes the checks"
            );
            text(shown, "the broker did not accept this run", detail, &next)
        }
    }
}

/// The lines for the end of a flight: `stop` is the last blocking reason it
/// recorded, with the exit code that belongs to it.
pub fn flight(
    exit_code: i32,
    stop: Option<&(String, i32)>,
    joined: bool,
    detail: Option<&str>,
) -> Vec<u8> {
    if exit_code == 0 || exit_code == crate::signals::exit_code(libc::SIGINT) {
        return Vec::new();
    }
    match stop {
        // The command's own output already says why it failed.
        Some((code, exit)) if *exit == exit_code && code == COMMAND_FAILED && !joined => Vec::new(),
        Some((code, exit)) if *exit == exit_code => reason(code, detail),
        _ => exit(exit_code),
    }
}

fn exit(exit_code: i32) -> Vec<u8> {
    EXITS
        .iter()
        .find(|(code, _, _)| *code == exit_code)
        .map(|(code, why, next)| text(&format!("exit {code}"), why, None, next))
        .unwrap_or_default()
}

/// `28.1 GiB free, 32.8 GiB needed` from the last measurement of an admission
/// failure record.
pub fn disk_detail(record: &Value) -> Option<String> {
    let storage = &record["attempts"].as_array()?.last()?["storage"];
    let tenths = |name: &str| Some(storage[name].as_u64()? as f64 / (1 << 30) as f64 * 10.0);
    // Rounded apart, so that a small shortage never shows the same number twice.
    let (free, needed) = (tenths("available_bytes")?, tenths("required_bytes")?);
    Some(format!(
        "{:.1} GiB free, {:.1} GiB needed",
        free.floor() / 10.0,
        needed.ceil() / 10.0
    ))
}

/// The names, never the values, of the variables that make an environment
/// secret-bearing. npm, for one, makes names with other characters than a shell
/// allows; what a terminal could act on is shown as `?`.
fn secret_names(policy: &Policy, env: &Env) -> Option<String> {
    let kept = envscan::capture_and_scrub(policy, env).scrubbed;
    let exempt = &policy
        .environment
        .ambient_secret_scrub_exempt_internal_names;
    let printable = |name: &[u8]| -> String {
        String::from_utf8_lossy(name)
            .chars()
            .take(LONGEST_CODE)
            .map(|c| if c.is_ascii_graphic() { c } else { '?' })
            .collect()
    };
    let mut names: Vec<String> = env
        .iter()
        .filter(|(name, _)| {
            !kept.iter().any(|(other, _)| other == name)
                && !exempt.iter().any(|item| item.as_bytes() == name.as_slice())
        })
        .map(|(name, _)| printable(name))
        .collect();
    names.sort_unstable();
    let more = names.len().saturating_sub(NAMES_SHOWN);
    names.truncate(NAMES_SHOWN);
    let mut shown = names.join(", ");
    if more > 0 {
        shown.push_str(&format!(" and {more} more"));
    }
    (!shown.is_empty()).then_some(shown)
}

/// Adds the explanation to a request that was refused before its flight. The
/// record stays as it is on its own stream.
pub fn refused(outcome: Outcome, loaded: Option<&LoadedPolicy>, env: &Env) -> Outcome {
    match outcome {
        Outcome::Write {
            stream: Stream::Stdout,
            bytes,
            exit_code,
            close_fd: None,
        } if exit_code != 0 => {
            let code = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|record| record["blocking_reason"].as_str().map(str::to_owned))
                .unwrap_or_default();
            let secrets = entry(&code).is_some_and(|(known, _, _)| known.contains(&SECRETS));
            let stderr = match loaded.filter(|_| secrets) {
                Some(loaded) => match secret_names(&loaded.policy, env) {
                    Some(names) => reason(&code, Some(&names)),
                    None => text(&code, SECRET_COMMAND_WHY, None, SECRET_COMMAND_NEXT),
                },
                None => reason(&code, None),
            };
            Outcome::Finished {
                stdout: bytes,
                stderr,
                exit_code,
            }
        }
        // A bare code from the arguments. A sentence, or the usage text after
        // it, already says what is wrong there.
        Outcome::Write {
            stream: Stream::Stderr,
            mut bytes,
            exit_code,
            close_fd: None,
        } => {
            let code = std::str::from_utf8(&bytes)
                .ok()
                .and_then(|line| line.strip_suffix('\n'))
                .filter(|code| entry(code).is_some());
            let lines = match code {
                Some(code) => reason(code, None),
                None if exit_code == INPUT_UNREADABLE => exit(exit_code),
                None => Vec::new(),
            };
            bytes.extend(lines);
            Outcome::Write {
                stream: Stream::Stderr,
                bytes,
                exit_code,
                close_fd: None,
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;
    use serde_json::json;
    use std::collections::BTreeSet;

    /// Policy reasons that only the project's own tools can meet. They are
    /// shown by code, with a pointer to the record.
    const CODE_ONLY: &[&str] = &[
        "ambient_secret_scrub_unavailable",
        "broker_stage_not_implemented",
        "caller_projected_authority_stdio_fd_forbidden",
        "docgen_source_transition_rejected",
        "native_guest_execution_dispatch_unavailable",
    ];

    fn shown(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).unwrap()
    }

    fn policy_reasons(value: &Value, found: &mut BTreeSet<String>) {
        match value {
            Value::Object(fields) => {
                for (key, value) in fields {
                    if key == "blocking_reason" || key.ends_with("_reason") {
                        found.extend(value.as_str().map(str::to_owned));
                    }
                    policy_reasons(value, found);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| policy_reasons(item, found)),
            _ => {}
        }
    }

    #[test]
    fn every_policy_reason_is_explained_or_listed() {
        let loaded = checkout_policy();
        let path = loaded.root.join(crate::policy::POLICY_RELATIVE_PATH);
        let policy: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let mut reasons = BTreeSet::new();
        policy_reasons(&policy, &mut reasons);
        // 106 policy reasons minus the seven retired diagnostic verdicts.
        assert_eq!(reasons.len(), 99, "{reasons:?}");
        for code in &reasons {
            if codes(code) != [code.as_str()] {
                continue; // `{blocking_reason}`, a slot of a record
            }
            assert_ne!(
                entry(code).is_some(),
                CODE_ONLY.contains(&code.as_str()),
                "{code}: explain it in ENTRIES, or list it in CODE_ONLY"
            );
        }
        for code in CODE_ONLY {
            assert!(reasons.contains(*code), "{code} is gone from the policy");
        }
        for code in &loaded.policy.preexec.argv.value_option_duplicate_reasons {
            assert!(entry(code.1).is_some(), "{}", code.1);
        }
    }

    #[test]
    fn each_code_has_one_entry_and_no_line_looks_like_a_record() {
        let mut seen = BTreeSet::new();
        for (known, why, next) in ENTRIES {
            for code in *known {
                assert!(seen.insert(*code), "{code} twice");
                let lines = shown(reason(code, None));
                assert_eq!(
                    lines,
                    format!("kagiroi-broker: {code}: {why}\nkagiroi-broker: next: {next}\n")
                );
                assert!(!lines.contains("evidence="), "{lines}");
            }
        }
    }

    #[test]
    fn an_unknown_reason_is_shown_without_the_text_of_its_error() {
        let lines = shown(reason("a_new_reason:open /private/name: denied", None));
        assert!(
            lines.starts_with("kagiroi-broker: a_new_reason: "),
            "{lines}"
        );
        assert!(lines.contains(GATES) && !lines.contains("/private/name"));
        let lines = shown(reason("Not a code", None));
        assert!(
            lines.starts_with("kagiroi-broker: unnamed reason: "),
            "{lines}"
        );
        assert!(!lines.contains("Not a code"));
    }

    /// These codes are in no policy field, and a first build can meet them.
    #[test]
    fn a_first_build_learns_what_is_missing_or_in_its_way() {
        for (name, start) in [
            ("RUSTC_WRAPPER", "compiler_wrapper_ambient_wrapper"),
            ("build.rustc-wrapper", "compiler_wrapper_compiler_override"),
        ] {
            let lines = shown(reason(&format!("{start}:{name}"), None));
            assert!(
                lines.starts_with(&format!("kagiroi-broker: {start}: ")),
                "{lines}"
            );
            assert!(lines.contains(&format!("({name})\n")), "{lines}");
        }
        let odd = shown(reason("compiler_wrapper_ambient_wrapper:a b\x1b", None));
        assert!(!odd.contains("a b"), "{odd}");
        let lines = shown(reason("external_compile_input_missing", None));
        assert!(lines.contains("dist/compat/rootfs.cpio"), "{lines}");
        assert!(lines.contains("dev.py desktop --prepare-only"), "{lines}");
    }

    #[test]
    fn a_disk_shortage_shows_what_is_free_and_what_is_needed() {
        let record = json!({"attempts": [{"storage": {"available_bytes": 1}}, {"storage": {
            "available_bytes": 30_199_999_999_u64, "required_bytes": 35_212_254_720_u64}}]});
        let detail = disk_detail(&record).unwrap();
        assert_eq!(detail, "28.1 GiB free, 32.8 GiB needed");
        let lines = shown(flight(
            75,
            Some(&(
                format!("host_admission_refused:host_admission_rejected: {DISK}"),
                75,
            )),
            false,
            Some(&detail),
        ));
        assert!(
            lines.starts_with(&format!("kagiroi-broker: {DISK}: ")),
            "{lines}"
        );
        assert!(
            lines.contains("(28.1 GiB free, 32.8 GiB needed)\n"),
            "{lines}"
        );
        assert!(lines.contains("cargo clean"), "{lines}");
        assert_eq!(disk_detail(&json!({"attempts": []})), None);
        assert_eq!(disk_detail(&json!({"attempts": [{"storage": {}}]})), None);
    }

    #[test]
    fn a_flight_explains_its_end_once() {
        let stop = |code: &str, exit| (code.to_string(), exit);
        let failed = stop(COMMAND_FAILED, 101);
        assert!(flight(0, None, false, None).is_empty());
        assert!(flight(101, Some(&failed), false, None).is_empty());
        assert!(shown(flight(101, Some(&failed), true, None)).contains("already running"));
        let interrupted = |exit| flight(exit, Some(&stop(INTERRUPTED, exit)), false, None);
        assert!(interrupted(130).is_empty());
        assert!(shown(interrupted(143)).contains("signal"));
        // The record itself could not be written: the exit code decides.
        let lines = shown(flight(
            73,
            Some(&stop("host_clock_discontinuity", 76)),
            false,
            None,
        ));
        assert!(lines.starts_with("kagiroi-broker: exit 73: "), "{lines}");
        for exit in [70, 73, 74, 79] {
            assert!(!flight(exit, None, false, None).is_empty(), "{exit}");
        }
    }

    #[test]
    fn a_refusal_names_the_variables_but_never_their_values() {
        let loaded = checkout_policy();
        let env: Env = [
            ("EXAMPLE_API_KEY", "value-one"),
            ("HOME", "/home/user"),
            ("KAGIROI_REMOTE_OPS_TOKEN_FILE", "value-two"),
        ]
        .map(|(name, value)| (name.into(), value.into()))
        .into();
        let record = crate::output::rejection_line(&loaded.policy, SECRETS, "class");
        let rejection = |stream| crate::output::rejection(&loaded.policy, SECRETS, "class", stream);
        let Outcome::Finished {
            stdout,
            stderr,
            exit_code: 78,
        } = refused(rejection(Stream::Stdout), Some(&loaded), &env)
        else {
            panic!("a record with its explanation is required")
        };
        assert_eq!(stdout, record);
        let lines = shown(stderr);
        assert!(
            lines.contains("(EXAMPLE_API_KEY, KAGIROI_REMOTE_OPS_TOKEN_FILE)"),
            "{lines}"
        );
        assert!(
            !lines.contains("value-") && !lines.contains("HOME"),
            "{lines}"
        );
        // Such a name need not be one that a shell allows.
        let odd: Env = vec![(
            b"npm_config_//registry.example/:_authToken\x1b\xff".to_vec(),
            b"value-three".to_vec(),
        )];
        let Outcome::Finished { stderr, .. } =
            refused(rejection(Stream::Stdout), Some(&loaded), &odd)
        else {
            panic!("a record with its explanation is required")
        };
        let lines = shown(stderr);
        assert!(
            lines.contains("(npm_config_//registry.example/:_authToken??)"),
            "{lines}"
        );
        assert!(!lines.contains("value-"), "{lines}");
        // Without such a variable, the command is the cause.
        let Outcome::Finished { stderr, .. } =
            refused(rejection(Stream::Stdout), Some(&loaded), &Env::new())
        else {
            panic!("a record with its explanation is required")
        };
        assert!(shown(stderr).contains("a part of the command"));
        // A record that goes to stderr itself stays the only line there.
        let Outcome::Write { bytes, .. } = refused(rejection(Stream::Stderr), Some(&loaded), &env)
        else {
            panic!("write required")
        };
        assert_eq!(bytes, record);
    }

    #[test]
    fn only_a_bare_code_gets_an_explanation_after_it() {
        let line = |text: &str| Outcome::Write {
            stream: Stream::Stderr,
            bytes: text.as_bytes().to_vec(),
            exit_code: 64,
            close_fd: None,
        };
        let after = |text: &str| match refused(line(text), None, &Env::new()) {
            Outcome::Write { bytes, .. } => shown(bytes),
            _ => panic!("write required"),
        };
        let code = "execution_class_missing\n";
        let explained = after(code);
        assert!(
            explained.starts_with(code) && explained.contains("authority-free-local-diagnostic")
        );
        for text in [
            "--timeout-secs must be a positive integer\n",
            "missing required --scope <name>\nusage: x\n",
        ] {
            assert_eq!(after(text), text);
        }
    }
}
