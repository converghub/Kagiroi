//! Wrapped-command classification of the bash broker: argv secret redaction,
//! the native governed route, and the Cargo shape / formatter audit.

use crate::envscan::contains_ignore_ascii_case;
use crate::glob;
use crate::policy::{Policy, TypedBlock};

/// `${item##*/}`.
pub fn basename(item: &[u8]) -> &[u8] {
    match item.iter().rposition(|byte| *byte == b'/') {
        Some(position) => &item[position + 1..],
        None => item,
    }
}

/// `${item%%=*}`.
fn before_equals(item: &[u8]) -> &[u8] {
    match item.iter().position(|byte| *byte == b'=') {
        Some(position) => &item[..position],
        None => item,
    }
}

/// `[[ "$item" =~ ^[A-Za-z_][A-Za-z0-9_]*= ]]`.
pub fn is_env_assignment(item: &[u8]) -> bool {
    let Some(position) = item.iter().position(|byte| *byte == b'=') else {
        return false;
    };
    let name = &item[..position];
    !name.is_empty()
        && (name[0].is_ascii_alphabetic() || name[0] == b'_')
        && name
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

/// `[[ "$item" =~ ^-[A-Za-z]*c[A-Za-z]*$ ]]` under nocasematch.
fn is_shell_payload_option(item: &[u8]) -> bool {
    item.len() >= 2
        && item[0] == b'-'
        && item[1..].iter().all(u8::is_ascii_alphabetic)
        && item[1..]
            .iter()
            .any(|byte| byte.eq_ignore_ascii_case(&b'c'))
}

fn is_sensitive_option(patterns: &[String], item: &[u8]) -> bool {
    item.starts_with(b"--") && glob::matches_any(patterns, before_equals(item), true)
}

/// True when bash `build_redacted_command` would redact anything.  The scan
/// runs with nocasematch on for every comparison, as in bash.
pub fn redaction_applied(policy: &Policy, command: &[Vec<u8>]) -> bool {
    let table = &policy.secret_posture.argv_redaction;
    let mut redact_next = false;
    let mut shell_payload_next = false;
    let mut shell_seen = false;
    let mut applied = false;
    for item in command {
        let item = item.as_slice();
        if redact_next {
            redact_next = false;
            applied = true;
            continue;
        }
        if shell_payload_next {
            shell_payload_next = false;
            applied = true;
            continue;
        }
        if shell_seen
            && (item.eq_ignore_ascii_case(table.shell_payload_long_option.as_bytes())
                || is_shell_payload_option(item))
        {
            shell_payload_next = true;
            continue;
        }
        if glob::matches_any(&table.shell_executables, basename(item), true) {
            shell_seen = true;
        }
        if is_env_assignment(item)
            && table
                .sensitive_env_assignment_patterns
                .iter()
                .any(|word| contains_ignore_ascii_case(before_equals(item), word.as_bytes()))
        {
            applied = true;
            continue;
        }
        let reference = is_sensitive_option(&table.sensitive_reference_option_names, item);
        if reference || is_sensitive_option(&table.sensitive_option_names, item) {
            applied = true;
            redact_next = !item.contains(&b'=');
            continue;
        }
        if table
            .redact_next_value_options
            .iter()
            .any(|option| glob::matches(option, item, true))
        {
            applied = true;
            redact_next = true;
            continue;
        }
        if glob::matches_any(&table.attached_value_option_globs, item, true)
            || glob::matches(&table.header_assignment_glob, item, true)
            || glob::matches(&table.credential_uri_glob, item, true)
            || (item.contains(&b'=')
                && glob::matches_any(&table.embedded_secret_assignment_globs, item, true))
        {
            applied = true;
            continue;
        }
    }
    applied
}

/// Native governed route: `--strict`/`--governed` anywhere, an option-bearing
/// or empty `env` wrapper, or `cargo [+toolchain] run ... -- <route>`.
pub fn governed_route(policy: &Policy, command: &[Vec<u8>]) -> bool {
    let route = &policy.command_grammar.native_governed_route;
    let shape = &policy.preexec.cargo_shape;
    let terminator = policy
        .preexec
        .native_preexec
        .env_assignment_option_terminator
        .as_bytes();
    if command.iter().any(|item| {
        route
            .argv_markers
            .iter()
            .any(|marker| marker.as_bytes() == item.as_slice())
    }) {
        return true;
    }
    let mut native: &[Vec<u8>] = command;
    if native
        .first()
        .is_some_and(|first| basename(first) == shape.env_wrapper_basename.as_bytes())
    {
        let mut index = 1;
        let mut valid = true;
        while index < native.len() {
            let item = native[index].as_slice();
            if item == terminator {
                index += 1;
                break;
            }
            if is_env_assignment(item) {
                index += 1;
                continue;
            }
            if item.starts_with(b"-") {
                valid = false;
            }
            break;
        }
        while valid && index < native.len() && is_env_assignment(&native[index]) {
            index += 1;
        }
        if !valid || index >= native.len() {
            return true;
        }
        native = &native[index..];
    }
    if native.len() <= 1 || basename(&native[0]) != shape.cargo_basename.as_bytes() {
        return false;
    }
    let mut subcommand = 1;
    if native[subcommand].starts_with(shape.toolchain_prefix.as_bytes()) {
        subcommand += 1;
    }
    if subcommand >= native.len()
        || native[subcommand].as_slice() != shape.run_subcommand.as_bytes()
    {
        return false;
    }
    let Some(boundary) = native[subcommand + 1..]
        .iter()
        .position(|item| item.as_slice() == shape.subcommand_boundary.as_bytes())
        .map(|offset| subcommand + 1 + offset)
    else {
        return false;
    };
    let verb = native.get(boundary + 1);
    let argument = native.get(boundary + 2);
    route.cargo_run_runtime_routes.iter().any(|candidate| {
        let verb_matches = candidate.first().is_some_and(|expected| {
            verb.is_some_and(|verb| verb.as_slice() == expected.as_bytes())
        });
        let argument_matches = match candidate.get(1) {
            None => true,
            Some(expected) => {
                argument.is_some_and(|argument| argument.as_slice() == expected.as_bytes())
            }
        };
        verb_matches && argument_matches
    })
}

/// Result of `normalize_cargo_command_shape`.
struct NormalizedCargo<'a> {
    command: &'a [Vec<u8>],
    reserved_env_override: bool,
    x86_policy_override: bool,
    build_target_override: Option<&'a [u8]>,
}

fn normalize_cargo<'a>(policy: &Policy, command: &'a [Vec<u8>]) -> NormalizedCargo<'a> {
    let shape = &policy.preexec.cargo_shape;
    let reserved = &policy.environment.broker_reserved_env_override_names;
    let mut result = NormalizedCargo {
        command,
        reserved_env_override: false,
        x86_policy_override: false,
        build_target_override: None,
    };
    if command.is_empty() || basename(&command[0]) != shape.env_wrapper_basename.as_bytes() {
        return result;
    }
    let mut index = 1;
    let mut separator_seen = false;
    while index < command.len() {
        let item = command[index].as_slice();
        if is_env_assignment(item) {
            let name = before_equals(item);
            if name == shape.build_target_env.as_bytes() {
                result.build_target_override = Some(&item[name.len() + 1..]);
            }
            if policy
                .command_grammar
                .cargo
                .x86_rustflags_policy_override_names
                .iter()
                .any(|candidate| candidate.as_bytes() == name)
            {
                result.x86_policy_override = true;
            }
            if reserved
                .iter()
                .any(|candidate| candidate.as_bytes() == name)
            {
                result.reserved_env_override = true;
            }
            index += 1;
            continue;
        }
        if item == shape.subcommand_boundary.as_bytes() && !separator_seen {
            separator_seen = true;
            index += 1;
            continue;
        }
        if item.starts_with(b"-") {
            result.command = &[];
            return result;
        }
        break;
    }
    result.command = if index < command.len() {
        &command[index..]
    } else {
        &[]
    };
    result
}

/// `classify_cargo_command_shape`: the verb and a shape rejection reason.
fn classify_cargo<'a>(
    policy: &'a Policy,
    command: &'a [Vec<u8>],
) -> (Option<&'a [u8]>, Option<&'a TypedBlock>, Option<&'a str>) {
    let grammar = &policy.command_grammar.cargo;
    let shape = &policy.preexec.cargo_shape;
    if command.is_empty() || basename(&command[0]) != shape.cargo_basename.as_bytes() {
        return (None, None, None);
    }
    let mut index = 1;
    if command
        .get(index)
        .is_some_and(|item| item.starts_with(shape.toolchain_prefix.as_bytes()))
    {
        index += 1;
    }
    let mut verb: Option<&[u8]> = None;
    while index < command.len() {
        let item = command[index].as_slice();
        if grammar
            .global_value_options
            .iter()
            .any(|option| option.as_bytes() == item)
        {
            if index + 1 >= command.len() {
                return (None, None, Some(shape.global_option_value_missing.as_str()));
            }
            if item == shape.inline_config_option.as_bytes() {
                return (None, Some(&grammar.inline_config), None);
            }
            index += 2;
            continue;
        }
        if glob::matches(&shape.inline_config_assignment_glob, item, false) {
            return (None, Some(&grammar.inline_config), None);
        }
        if glob::matches_any(&grammar.global_flag_options, item, false) {
            index += 1;
            continue;
        }
        if item == shape.subcommand_boundary.as_bytes() {
            return (None, None, Some(shape.subcommand_missing.as_str()));
        }
        if item.starts_with(b"-") {
            return (None, None, Some(shape.global_option_unsupported.as_str()));
        }
        verb = Some(item);
        break;
    }
    // `[[ -n "$normalized_cargo_verb" ]] || return 0`: an empty verb is no verb.
    let Some(verb) = verb.filter(|verb| !verb.is_empty()) else {
        return (None, None, None);
    };
    for item in &command[index + 1..] {
        if item.as_slice() == shape.subcommand_boundary.as_bytes() {
            break;
        }
        if item.as_slice() == shape.inline_config_option.as_bytes()
            || glob::matches(&shape.inline_config_assignment_glob, item, false)
        {
            return (Some(verb), Some(&grammar.inline_config), None);
        }
    }
    let known = grammar
        .compile_subcommands
        .iter()
        .chain(grammar.non_compile_subcommands.iter())
        .any(|name| name.as_bytes() == verb);
    if known {
        (Some(verb), None, None)
    } else {
        (Some(verb), Some(&grammar.unknown_subcommand_or_alias), None)
    }
}

/// Whether a completed flight of `command` may answer a later identical
/// request. The action identity binds the source generation, policy and
/// semantic environment, not mutable output state such as the Cargo target
/// directory, so a state-reclaim command (`cargo clean`) must run each time:
/// adopting an earlier success would leave every cache created after it in
/// place. A live flight is still joined; only completed results are refused.
pub fn completed_flight_adoptable(policy: &Policy, command: &[Vec<u8>]) -> bool {
    let normalized = normalize_cargo(policy, command);
    let (verb, typed, _untyped) = classify_cargo(policy, normalized.command);
    match (verb, typed) {
        (Some(verb), None) => !policy
            .command_grammar
            .cargo
            .state_reclaim_subcommands
            .iter()
            .any(|name| name.as_bytes() == verb),
        _ => true,
    }
}

fn formatter_mutation(policy: &Policy, command: &[Vec<u8>], verb: Option<&[u8]>) -> bool {
    let formatter = &policy.command_grammar.formatter;
    let Some(first) = command.first() else {
        return false;
    };
    let executable = basename(first);
    let selected = formatter.executables.iter().any(|entry| {
        let mut words = entry.split_whitespace();
        let name = words.next().unwrap_or("");
        let subcommand = words.next();
        name.as_bytes() == executable
            && match subcommand {
                None => true,
                Some(expected) => verb.is_some_and(|verb| verb == expected.as_bytes()),
            }
    });
    selected
        && !command[1..].iter().any(|item| {
            formatter
                .non_mutating_markers
                .iter()
                .any(|marker| marker.as_bytes() == item.as_slice())
        })
}

/// Every `normalize_cargo_command_shape` / `classify_cargo_command_shape` /
/// `detect_direct_cargo_target` fact the flight consumes.
#[derive(Debug, Clone, Default)]
pub struct CargoFacts {
    pub normalized: Vec<Vec<u8>>,
    pub reserved_env_override: bool,
    pub x86_policy_override: bool,
    pub compile_action: bool,
    pub direct_target: Option<Vec<u8>>,
}

pub fn cargo_facts(policy: &Policy, command: &[Vec<u8>], env: &crate::envscan::Env) -> CargoFacts {
    let normalized = normalize_cargo(policy, command);
    let (verb, typed, untyped) = classify_cargo(policy, normalized.command);
    let compile_action = typed.is_none()
        && untyped.is_none()
        && verb.is_some_and(|verb| {
            policy
                .command_grammar
                .cargo
                .compile_subcommands
                .iter()
                .any(|name| name.as_bytes() == verb)
        });
    let shape = &policy.preexec.cargo_shape;
    let mut direct_target = None;
    let is_cargo = normalized
        .command
        .first()
        .is_some_and(|first| basename(first) == shape.cargo_basename.as_bytes());
    if is_cargo {
        let mut from_argv = false;
        let mut index = 1;
        let items = normalized.command;
        while index < items.len() {
            let item = items[index].as_slice();
            if item == shape.subcommand_boundary.as_bytes() {
                break;
            }
            if item == b"--target" && index + 1 < items.len() {
                direct_target = Some(items[index + 1].clone());
                from_argv = true;
                index += 2;
                continue;
            }
            if let Some(value) = item.strip_prefix(b"--target=") {
                direct_target = Some(value.to_vec());
                from_argv = true;
            }
            index += 1;
        }
        if !from_argv {
            if let Some(value) = normalized.build_target_override {
                direct_target = Some(value.to_vec());
            } else if let Some(value) = crate::envscan::lookup(env, &shape.build_target_env) {
                direct_target = Some(value.to_vec());
            }
        }
    }
    CargoFacts {
        normalized: normalized.command.to_vec(),
        reserved_env_override: normalized.reserved_env_override,
        x86_policy_override: normalized.x86_policy_override,
        compile_action,
        direct_target,
    }
}

/// The command audit reason that bash later projects into the semantic env
/// (one input of the final broker rejection; Phase 2b decides the receipt).
pub struct CommandAudit {
    pub blocking_reason: String,
    pub exit_code: Option<i32>,
}

pub fn command_audit(policy: &Policy, command: &[Vec<u8>]) -> CommandAudit {
    let normalized = normalize_cargo(policy, command);
    if normalized.reserved_env_override {
        let block = &policy.environment.broker_reserved_env_override;
        return CommandAudit {
            blocking_reason: block.blocking_reason.clone(),
            exit_code: Some(block.exit_code),
        };
    }
    let (verb, typed, untyped) = classify_cargo(policy, normalized.command);
    if let Some(block) = typed {
        return CommandAudit {
            blocking_reason: block.blocking_reason.clone(),
            exit_code: Some(block.exit_code),
        };
    }
    if let Some(reason) = untyped {
        return CommandAudit {
            blocking_reason: reason.to_string(),
            exit_code: None,
        };
    }
    if formatter_mutation(policy, normalized.command, verb) {
        let block = &policy.command_grammar.formatter.mutation;
        return CommandAudit {
            blocking_reason: block.blocking_reason.clone(),
            exit_code: Some(block.exit_code),
        };
    }
    CommandAudit {
        blocking_reason: "not_applicable".to_string(),
        exit_code: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;

    fn argv(items: &[&str]) -> Vec<Vec<u8>> {
        items.iter().map(|item| item.as_bytes().to_vec()).collect()
    }

    #[test]
    fn redaction_matches_bash_quirks() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let redacted = |items: &[&str]| redaction_applied(policy, &argv(items));
        assert!(!redacted(&["cargo", "test", "--package", "xtask"]));
        assert!(redacted(&["tool", "--token", "x"]));
        assert!(redacted(&["tool", "--remote-token-file", "/x"]));
        assert!(redacted(&["tool", "--API-KEY=x"]));
        assert!(redacted(&["/usr/bin/env", "BROKER_AUTH_TOKEN=x", "tool"]));
        assert!(redacted(&["/bin/bash", "-lc", "echo"]));
        assert!(redacted(&["tool", "https://user:pw@example.invalid/"]));
        assert!(redacted(&["tool", "--define=MY_Token=1"]));
        // nocasematch turns the short header option into help.
        assert!(redacted(&["cargo", "metadata", "-h"]));
        assert!(redacted(&["git", "diff", "-U3"]));
        assert!(redacted(&["/usr/bin/env", "-u", "FOO", "tool"]));
        assert!(!redacted(&["cargo", "--help"]));
        assert!(!redacted(&["sh", "--version"]));
    }

    #[test]
    fn a_completed_state_reclaim_flight_is_never_adopted() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let adoptable = |items: &[&str]| completed_flight_adoptable(policy, &argv(items));
        for reclaim in [
            &["cargo", "clean"][..],
            &["cargo", "clean", "--target-dir", "out/cargo"],
            &["cargo", "+nightly", "clean", "--package", "xtask"],
            &["cargo", "--locked", "--offline", "clean"],
            &["/usr/local/bin/cargo", "-Z", "unstable-options", "clean"],
        ] {
            assert!(!adoptable(reclaim), "{reclaim:?}");
        }
        // Pure computations keep the read-only replay; `clean` as a later
        // argument or runtime argument is not the Cargo subcommand.
        for pure in [
            &["cargo", "check", "--workspace"][..],
            &["cargo", "test", "--package", "xtask", "clean"],
            &["cargo", "run", "--package", "xtask", "--", "clean"],
            &["cargo", "metadata", "--format-version", "1"],
            &["/bin/sh", "clean.sh"],
            &["out/cargo/debug/xtask", "clean"],
        ] {
            assert!(adoptable(pure), "{pure:?}");
        }
    }

    #[test]
    fn governed_routes() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let governed = |items: &[&str]| governed_route(policy, &argv(items));
        assert!(governed(&["tool", "--strict"]));
        assert!(governed(&[
            "cargo", "run", "-p", "xtask", "--", "release", "verify"
        ]));
        assert!(governed(&[
            "cargo", "+stable", "run", "--bin", "xtask", "--", "release"
        ]));
        assert!(governed(&[
            "cargo",
            "run",
            "--package=xtask",
            "--",
            "check",
            "boundary-policy"
        ]));
        assert!(!governed(&[
            "cargo",
            "run",
            "--package",
            "xtask",
            "--",
            "check",
            "doc-lint"
        ]));
        assert!(governed(&[
            "/usr/bin/env",
            "FOO=bar",
            "cargo",
            "run",
            "--",
            "release"
        ]));
        assert!(governed(&[
            "/usr/bin/env",
            "-i",
            "FOO=bar",
            "cargo",
            "test"
        ]));
        assert!(governed(&[
            "/usr/bin/env",
            "--",
            "FOO=bar",
            "cargo",
            "run",
            "--",
            "release"
        ]));
        assert!(governed(&["/usr/bin/env", "FOO=bar"]));
        assert!(!governed(&[
            "tool",
            "--strictly",
            "path---governed",
            "release-helper"
        ]));
    }

    #[test]
    fn command_audit_reasons() {
        let loaded = checkout_policy();
        let policy = &loaded.policy;
        let audit = |items: &[&str]| command_audit(policy, &argv(items)).blocking_reason;
        assert_eq!(
            audit(&["cargo", "hidden-kernel-alias"]),
            "direct_cargo_subcommand_unsupported"
        );
        assert_eq!(
            audit(&["cargo", "--config", "build.jobs=1", "check"]),
            "direct_cargo_inline_config_forbidden"
        );
        assert_eq!(
            audit(&["cargo", "check", "--config=build.jobs=1"]),
            "direct_cargo_inline_config_forbidden"
        );
        assert_eq!(
            audit(&["cargo", "fmt"]),
            "formatter_mutation_changes_source_generation"
        );
        assert_eq!(audit(&["cargo", "fmt", "--check"]), "not_applicable");
        assert_eq!(
            audit(&["rustfmt", "src/lib.rs"]),
            "formatter_mutation_changes_source_generation"
        );
        assert_eq!(
            audit(&[
                "/usr/bin/env",
                "KAGIROI_BUILD_BROKER_ACTION_ID=forged",
                "cargo",
                "metadata"
            ]),
            "broker_internal_environment_override_forbidden"
        );
        assert_eq!(audit(&["cargo", "--"]), "direct_cargo_subcommand_missing");
        assert_eq!(
            audit(&["cargo", "--frob"]),
            "direct_cargo_global_option_unsupported"
        );
        assert_eq!(
            audit(&["cargo", "--color"]),
            "direct_cargo_global_option_value_missing"
        );
        assert_eq!(
            audit(&["cargo", "-Zunstable-options", "+x", "build"]),
            "direct_cargo_subcommand_unsupported"
        );
        assert_eq!(
            audit(&["cargo", "+nightly", "-v", "build"]),
            "not_applicable"
        );
    }
}
