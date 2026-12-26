//! Broker argv grammar, in the order of the bash `while [[ $# -gt 0 ]]`
//! parser and its post-parse checks (help, query mode, class, scope).

use crate::policy::{
    CHECK_INSTRUCTIONS_FLAG, PRINT_HOST_ADMISSION_CONTRACT_FLAG, PRINT_SOURCE_GENERATION_FLAG,
    Policy,
};
use std::collections::BTreeSet;

/// Exact stderr/stdout effect of an argv rejection; the exit code is the
/// policy parse exit code.
#[derive(Debug, PartialEq, Eq)]
pub enum ArgvRejection {
    /// One line on stderr.
    Line(Vec<u8>),
    /// The usage text on stderr.
    Usage,
    /// One line followed by the usage text on stderr.
    LineThenUsage(Vec<u8>),
}

/// Parsed broker options.  Option values stay raw bytes.
#[derive(Debug, Default)]
pub struct Parsed {
    pub scope: Option<Vec<u8>>,
    pub execution_class: Option<String>,
    pub check_instructions: bool,
    pub print_source_generation: bool,
    pub print_host_admission_contract: bool,
    pub help: bool,
    /// Passthrough value options that were present, by option name.
    pub seen_options: BTreeSet<String>,
    pub timeout_secs: Option<Vec<u8>>,
    pub capture_stdout: bool,
    pub broker_wait_seen: bool,
    /// `--broker-wait-secs` value when given.
    pub broker_wait_secs: Option<Vec<u8>>,
    /// bash `passthrough_args`, in argv order.
    pub passthrough: Vec<Vec<u8>>,
    /// Values of the passthrough value options, by option name.
    pub option_values: std::collections::BTreeMap<String, Vec<u8>>,
    pub command_boundary_seen: bool,
    pub command: Vec<Vec<u8>>,
    passthrough_items: usize,
}

/// What the invocation asks for once argv grammar is accepted.
#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    Help,
    CheckInstructions,
    PrintSourceGeneration,
    PrintHostAdmissionContract,
    Flight,
}

pub fn is_positive_integer(value: &[u8]) -> bool {
    !value.is_empty() && value[0] != b'0' && value.iter().all(u8::is_ascii_digit)
}

fn line(text: &str) -> ArgvRejection {
    ArgvRejection::Line(text.as_bytes().to_vec())
}

/// Parses argv exactly like the bash option loop.
pub fn parse(policy: &Policy, args: &[Vec<u8>]) -> Result<Parsed, ArgvRejection> {
    let tables = &policy.preexec.argv;
    let messages = &tables.messages;
    let rejections = &policy.execution_classes.parse_rejections;
    let class_option = policy.execution_classes.option.as_bytes();
    let mut parsed = Parsed::default();
    let mut index = 0usize;
    while index < args.len() {
        let item = args[index].as_slice();
        let has_value = index + 1 < args.len();
        let item_text = std::str::from_utf8(item).unwrap_or("");
        if item == tables.scope_option.as_bytes() {
            if parsed.scope.is_some() {
                return Err(line(&messages.scope_duplicate));
            }
            if !has_value {
                return Err(ArgvRejection::Usage);
            }
            parsed.scope = Some(args[index + 1].clone());
            index += 2;
        } else if item == class_option {
            if parsed.execution_class.is_some() {
                return Err(line(&rejections.duplicate.blocking_reason));
            }
            if !has_value {
                return Err(line(&rejections.missing.blocking_reason));
            }
            let value = std::str::from_utf8(&args[index + 1]).unwrap_or("");
            if !policy.execution_classes.ids.iter().any(|id| id == value) {
                return Err(line(&rejections.invalid.blocking_reason));
            }
            parsed.execution_class = Some(value.to_string());
            index += 2;
        } else if item == CHECK_INSTRUCTIONS_FLAG.as_bytes() {
            if parsed.check_instructions {
                return Err(line(&messages.query_mode_duplicate));
            }
            parsed.check_instructions = true;
            parsed.passthrough_items += 1;
            parsed.passthrough.push(item.to_vec());
            index += 1;
        } else if item == PRINT_HOST_ADMISSION_CONTRACT_FLAG.as_bytes() {
            if !policy
                .query_modes
                .classless_exact_invocations
                .iter()
                .any(|s| s == PRINT_HOST_ADMISSION_CONTRACT_FLAG)
            {
                return Err(line("query_mode_not_enabled_by_policy"));
            }
            if parsed.print_host_admission_contract {
                return Err(line(&messages.query_mode_duplicate));
            }
            parsed.print_host_admission_contract = true;
            index += 1;
        } else if item == PRINT_SOURCE_GENERATION_FLAG.as_bytes() {
            if parsed.print_source_generation {
                return Err(line(&messages.query_mode_duplicate));
            }
            parsed.print_source_generation = true;
            index += 1;
        } else if let Some(duplicate) = tables.value_option_duplicate_reasons.get(item_text) {
            if !parsed.seen_options.insert(item_text.to_string()) {
                return Err(line(duplicate));
            }
            if !has_value {
                return Err(ArgvRejection::Usage);
            }
            if item_text == tables.timeout_option {
                if !is_positive_integer(&args[index + 1]) {
                    return Err(line(&messages.timeout_not_positive));
                }
                parsed.timeout_secs = Some(args[index + 1].clone());
            }
            parsed.passthrough.push(item.to_vec());
            parsed.passthrough.push(args[index + 1].clone());
            parsed
                .option_values
                .insert(item_text.to_string(), args[index + 1].clone());
            parsed.passthrough_items += 2;
            index += 2;
        } else if item == tables.capture_stdout_option.as_bytes() {
            if !has_value {
                return Err(ArgvRejection::Usage);
            }
            if parsed.capture_stdout {
                return Err(line(&messages.capture_stdout_duplicate));
            }
            parsed.capture_stdout = true;
            parsed.passthrough.push(item.to_vec());
            parsed.passthrough.push(args[index + 1].clone());
            parsed.passthrough_items += 2;
            index += 2;
        } else if item == tables.broker_wait_option.as_bytes() {
            if parsed.broker_wait_seen {
                return Err(line(&messages.broker_wait_duplicate));
            }
            if !has_value || !is_positive_integer(&args[index + 1]) {
                return Err(line(&messages.broker_wait_not_positive));
            }
            parsed.broker_wait_seen = true;
            parsed.broker_wait_secs = Some(args[index + 1].clone());
            index += 2;
        } else if item
            == policy
                .command_grammar
                .broker_options
                .command_boundary
                .as_bytes()
        {
            parsed.command_boundary_seen = true;
            parsed.command = args[index + 1..].to_vec();
            break;
        } else if tables
            .help_options
            .iter()
            .any(|option| option.as_bytes() == item)
        {
            if parsed.help {
                return Err(line(&messages.help_mode_duplicate));
            }
            parsed.help = true;
            index += 1;
        } else {
            let mut text = messages.unknown_option_prefix.as_bytes().to_vec();
            text.extend_from_slice(item);
            return Err(ArgvRejection::LineThenUsage(text));
        }
    }
    Ok(parsed)
}

impl Parsed {
    fn broker_options_present(&self) -> bool {
        self.execution_class.is_some()
            || self.scope.is_some()
            || self.capture_stdout
            || self.broker_wait_seen
            || self.command_boundary_seen
            || !self.command.is_empty()
    }

    /// Post-parse checks in bash order: exact help, exact classless query,
    /// required class, required non-empty scope.  On success the effective
    /// execution class is returned (the internal class for pure queries).
    pub fn admit(&self, policy: &Policy) -> Result<(Mode, String), ArgvRejection> {
        let messages = &policy.preexec.argv.messages;
        if self.help {
            if self.broker_options_present()
                || self.check_instructions
                || self.print_source_generation
                || self.print_host_admission_contract
                || self.passthrough_items != 0
            {
                return Err(line(&messages.help_mode_requires_exact_invocation));
            }
            return Ok((Mode::Help, String::new()));
        }
        if self.print_host_admission_contract {
            if self.check_instructions
                || self.print_source_generation
                || self.broker_options_present()
                || self.passthrough_items != 0
                || !self.seen_options.is_empty()
            {
                return Err(line(&policy.query_modes.mixed_invocation.blocking_reason));
            }
            return Ok((
                Mode::PrintHostAdmissionContract,
                policy.preexec.query.internal_execution_class.clone(),
            ));
        }
        if self.check_instructions || self.print_source_generation {
            let exact = (self.check_instructions
                && !self.print_source_generation
                && self.passthrough_items == 1
                && self.seen_options.is_empty()
                && !self.capture_stdout)
                || (self.print_source_generation
                    && !self.check_instructions
                    && self.passthrough_items == 0);
            if self.broker_options_present() || !exact {
                return Err(line(&policy.query_modes.mixed_invocation.blocking_reason));
            }
            let mode = if self.check_instructions {
                Mode::CheckInstructions
            } else {
                Mode::PrintSourceGeneration
            };
            return Ok((mode, policy.preexec.query.internal_execution_class.clone()));
        }
        let Some(class) = self.execution_class.clone() else {
            return Err(line(
                &policy
                    .execution_classes
                    .parse_rejections
                    .missing
                    .blocking_reason,
            ));
        };
        if self.scope.as_ref().is_none_or(Vec::is_empty) {
            return Err(ArgvRejection::LineThenUsage(
                messages.scope_missing.as_bytes().to_vec(),
            ));
        }
        Ok((Mode::Flight, class))
    }

    /// Presence of a broker option named in the exact command shape tables.
    pub fn option_present(&self, policy: &Policy, name: &str) -> bool {
        if name == CHECK_INSTRUCTIONS_FLAG {
            self.check_instructions
        } else if name == PRINT_HOST_ADMISSION_CONTRACT_FLAG {
            self.print_host_admission_contract
        } else if name == PRINT_SOURCE_GENERATION_FLAG {
            self.print_source_generation
        } else if name == policy.preexec.argv.capture_stdout_option {
            self.capture_stdout
        } else {
            self.seen_options.contains(name)
        }
    }

    /// True when any option of `names` is present.
    pub fn any_option_present(&self, policy: &Policy, names: &[String]) -> bool {
        names.iter().any(|name| self.option_present(policy, name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;

    fn args(items: &[&str]) -> Vec<Vec<u8>> {
        items.iter().map(|item| item.as_bytes().to_vec()).collect()
    }

    fn rejection(policy: &Policy, items: &[&str]) -> ArgvRejection {
        match parse(policy, &args(items)).and_then(|parsed| parsed.admit(policy)) {
            Err(rejection) => rejection,
            Ok(result) => panic!("expected rejection, got {result:?}"),
        }
    }

    #[test]
    fn parse_rejections_follow_bash_order() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        assert_eq!(
            rejection(policy, &["--scope", "x", "--", "true"]),
            line("execution_class_missing")
        );
        assert_eq!(
            rejection(policy, &["--execution-class"]),
            line("execution_class_missing")
        );
        assert_eq!(
            rejection(policy, &["--execution-class", "bogus"]),
            line("execution_class_invalid")
        );
        assert_eq!(
            rejection(
                policy,
                &[
                    "--execution-class",
                    "authority-free-local-diagnostic",
                    "--execution-class"
                ]
            ),
            line("execution_class_duplicate")
        );
        assert_eq!(rejection(policy, &["--scope"]), ArgvRejection::Usage);
        assert_eq!(
            rejection(policy, &["--scope", "a", "--scope"]),
            line("scope_duplicate")
        );
        assert_eq!(
            rejection(policy, &["--timeout-secs", "1", "--timeout-secs"]),
            line("timeout_secs_duplicate")
        );
        assert_eq!(
            rejection(policy, &["--timeout-secs", "01"]),
            line("--timeout-secs must be a positive integer")
        );
        assert_eq!(
            rejection(policy, &["--broker-wait-secs"]),
            line("--broker-wait-secs must be a positive integer")
        );
        assert_eq!(
            rejection(policy, &["--frobnicate"]),
            ArgvRejection::LineThenUsage(b"unknown broker option before --: --frobnicate".to_vec())
        );
        assert_eq!(
            rejection(
                policy,
                &[
                    "--execution-class",
                    "authority-free-local-diagnostic",
                    "--scope",
                    "",
                    "--"
                ]
            ),
            ArgvRejection::LineThenUsage(b"missing required --scope <name>".to_vec())
        );
    }

    #[test]
    fn query_and_help_modes_require_exact_invocations() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let admit = |items: &[&str]| parse(policy, &args(items)).and_then(|p| p.admit(policy));
        assert_eq!(
            admit(&["--check-instructions"]).unwrap().0,
            Mode::CheckInstructions
        );
        assert_eq!(
            admit(&["--print-source-generation"]).unwrap().0,
            Mode::PrintSourceGeneration
        );
        assert_eq!(admit(&["-h"]).unwrap().0, Mode::Help);
        assert_eq!(
            rejection(policy, &["--check-instructions", "--"]),
            line("query_mode_requires_exact_classless_invocation")
        );
        assert_eq!(
            rejection(policy, &["--check-instructions", "--timeout-secs", "5"]),
            line("query_mode_requires_exact_classless_invocation")
        );
        assert_eq!(
            rejection(policy, &["--check-instructions", "--check-instructions"]),
            line("query_mode_duplicate")
        );
        assert_eq!(
            rejection(policy, &["--help", "--scope", "x"]),
            line("help_mode_requires_exact_invocation")
        );
        assert_eq!(
            rejection(policy, &["-h", "--help"]),
            line("help_mode_duplicate")
        );
    }
    #[test]
    fn admission_query_is_explicit_policy_enabled_and_exactly_classless() {
        let mut loaded = checkout_policy();
        loaded
            .policy
            .query_modes
            .classless_exact_invocations
            .retain(|flag| flag != PRINT_HOST_ADMISSION_CONTRACT_FLAG);
        assert!(parse(&loaded.policy, &args(&[PRINT_HOST_ADMISSION_CONTRACT_FLAG])).is_err());
        loaded
            .policy
            .query_modes
            .classless_exact_invocations
            .push(PRINT_HOST_ADMISSION_CONTRACT_FLAG.into());
        let admitted = parse(&loaded.policy, &args(&[PRINT_HOST_ADMISSION_CONTRACT_FLAG]))
            .unwrap()
            .admit(&loaded.policy)
            .unwrap();
        assert_eq!(admitted.0, Mode::PrintHostAdmissionContract);
        for extra in [
            "--check-instructions",
            "--print-source-generation",
            "--help",
            "--",
            "--print-host-admission-contract",
        ] {
            assert!(
                parse(
                    &loaded.policy,
                    &args(&[PRINT_HOST_ADMISSION_CONTRACT_FLAG, extra])
                )
                .and_then(|p| p.admit(&loaded.policy))
                .is_err(),
                "{extra}"
            );
        }
        for args in [
            args(&[PRINT_HOST_ADMISSION_CONTRACT_FLAG, "--scope", "test"]),
            args(&[
                PRINT_HOST_ADMISSION_CONTRACT_FLAG,
                "--execution-class",
                "authority-free-local-diagnostic",
            ]),
        ] {
            assert!(
                parse(&loaded.policy, &args)
                    .and_then(|p| p.admit(&loaded.policy))
                    .is_err()
            );
        }
    }
}
